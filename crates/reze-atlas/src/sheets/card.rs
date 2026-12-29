//! Vulkan only answers visibility queries. The original double precision
//! projection, material and tangent frame remain authoritative. On a device
//! failure the pending samples still contain every input to the CPU query.
use super::{d3, hidden, projection, High, Mesh, Page, Surface, RAYS};
use glam::DVec3;
use reze_tex::pages::Reservation;
use reze_tex_gpu::{estimate_ao_scene_bytes, AoBatchResult, AoSample, AoScene, GpuBakeContext};
use std::sync::{OnceLock, atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed}};

const MB: u64 = 1_000_000;
const DEFAULT_MB: u64 = 2000;
// Leave room for the device, pipelines, driver blocks and aligned allocations.
// Charge the upload as well as the final buffers. Reservations cover concurrent
// bakes, including nested Rayon work during sample packing.
const HEADROOM: u64 = 256 * MB;
static RESERVED: AtomicU64 = AtomicU64::new(0);

fn budget(limit: Option<&str>) -> Option<u64> {
    let mb = match limit {
        Some(s) => s.parse::<u64>().ok()?,
        None => DEFAULT_MB,
    };
    mb.checked_mul(MB)?.checked_sub(HEADROOM).filter(|&n| n > 0)
}

struct Resident {
    scene: AoScene,
    narrow: Option<super::Tree>,
    _reservation: Reservation<'static>,
}

pub(super) struct Card<'a> {
    meshes: Vec<&'a Mesh>,
    triangles: usize,
    available: u64,
    resident: OnceLock<Result<Resident, String>>,
    failed: AtomicBool,
    verify: bool,
    queries: AtomicUsize,
    refined: AtomicUsize,
    different: AtomicUsize,
}

impl<'a> Card<'a> {
    pub fn candidate(meshes: Vec<&'a Mesh>, triangles: usize) -> Option<Self> {
        if matches!(std::env::var("REZE_GPU").as_deref(), Ok("off" | "0")) { return None; }
        let verify = match std::env::var("REZE_ATLAS_GPU").as_deref() {
            Ok("try") => false,
            Ok("verify") => true,
            _ => return None,
        };
        let available = budget(std::env::var("REZE_GPU_MB").ok().as_deref())?;
        Self::new(meshes, triangles, available, verify)
    }

    fn new(meshes: Vec<&'a Mesh>, triangles: usize, available: u64, verify: bool) -> Option<Self> {
        if scene_charge(triangles) > available { return None; }
        Some(Self {
            meshes, triangles, available, resident: OnceLock::new(), failed: AtomicBool::new(false),
            verify, queries: AtomicUsize::new(0), refined: AtomicUsize::new(0), different: AtomicUsize::new(0),
        })
    }

    fn upload(&self, _reservation: Reservation<'static>) -> Result<Resident, String> {
        let charge = scene_charge(self.triangles);
        let mut narrow = Vec::new();
        let mut geometry = Vec::new();
        geometry.try_reserve_exact(self.triangles).map_err(|_| "no room for visibility geometry")?;
        for m in &self.meshes {
            let d = &m.data;
            for tri in &d.indices {
                if tri.iter().any(|&i| i as usize >= d.positions.len()) { continue; }
                let p = tri.map(|i| d3(d.positions[i as usize]).to_array());
                if p.iter().any(|p| !safe_position(*p)) { return Err("geometry outside visibility range".into()); }
                if needs_guard(p) { narrow.push(p.map(DVec3::from)); }
                geometry.push(p);
            }
        }
        if geometry.len() != self.triangles { return Err("different triangle count".into()); }
        let ctx = GpuBakeContext::shared()?;
        let scene = AoScene::new(ctx, &geometry, charge / 2)?;
        if trace() { eprintln!("atlas GPU: {} narrow triangles", narrow.len()); }
        let narrow = (!narrow.is_empty()).then(|| super::Tree::new(narrow));
        Ok(Resident { scene, narrow, _reservation })
    }

    fn query(&self, samples: &[AoSample]) -> Option<AoBatchResult> {
        if self.failed.load(Relaxed) || samples.len() < 256 || !samples.iter().all(safe_sample) {
            return None;
        }
        let answer = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> Result<_, String> {
            // Reserve the scene before batch buffers. Temporary contention
            // belongs to this batch and must not poison the shared OnceLock.
            let resident = if let Some(resident) = self.resident.get() { resident } else {
                let Some(space) = Reservation::take(&RESERVED, scene_charge(self.triangles), self.available)
                    else { return Ok(None) };
                self.resident.get_or_init(|| self.upload(space))
            };
            let gpu = resident.as_ref().map_err(Clone::clone)?;
            // No lock across blocked_counts. It uses Rayon internally.
            let charge = 65536 + samples.len() as u64 * 144;
            let Some(_reservation) = Reservation::take(&RESERVED, charge, self.available)
                else { return Ok(None) };
            let max_bytes = gpu.scene.scene_bytes().saturating_add(charge / 2);
            let mut result = gpu.scene.blocked_counts(samples, RAYS, max_bytes)?;
            if !valid(&result, samples.len()) { return Err("invalid response".into()); }
            if let Some(tree) = &gpu.narrow { refine_near(&mut result, samples, tree); }
            Ok(Some(result))
        })).unwrap_or_else(|_| Err("Vulkan visibility failed".into()));
        match answer {
            Ok(None) => None,
            Ok(Some(data)) => {
                self.queries.fetch_add(samples.len(), Relaxed);
                self.refined.fetch_add(data.uncertain.len(), Relaxed);
                Some(data)
            }
            Err(reason) => {
                if !self.failed.swap(true, Relaxed) && trace() {
                    eprintln!("atlas GPU fallback: {reason}");
                }
                None
            }
        }
    }

    pub fn report(&self) {
        if self.verify || trace() {
            eprintln!("atlas GPU: {} queries, {} refined, {} certain mismatches, {} scene bytes",
                self.queries.load(Relaxed), self.refined.load(Relaxed), self.different.load(Relaxed),
                self.resident.get().and_then(|r| r.as_ref().ok()).map_or(0, |r| r.scene.scene_bytes()));
        }
    }
}

// The shader tests the determinant against 1e-12 and 1e-5 times
// |edge1|*|edge2|. For very thin triangles this can skip a real hit
// outside its 0.002*reach plane slab. Keep a factor of two in reserve.
fn needs_guard(p: [[f64; 3]; 3]) -> bool {
    let [a, b, c] = p.map(DVec3::from);
    let (u, v) = (b - a, c - a);
    let area = u.cross(v).length();
    area > 0.0 && area <= (u.length() * v.length() * 0.01).max(1e-9)
}

fn refine_near(result: &mut AoBatchResult, samples: &[AoSample], tree: &super::Tree) {
    let mut uncertain = result.uncertain.iter().copied().peekable();
    let mut refined = Vec::new();
    for (i, s) in samples.iter().enumerate() {
        // Include the ray origin offset and barycentric edge tolerance.
        if uncertain.next_if_eq(&(i as u32)).is_some()
            || !tree.nearest(s.p.into()).is_some_and(|h| h.t > s.reach * 1.004 + 0.001)
        {
            refined.push(i as u32);
        }
    }
    result.uncertain = refined;
}

fn trace() -> bool {
    std::env::var("REZE_GPU_TRACE").is_ok_and(|v| v != "0" && !v.is_empty())
}

fn scene_charge(triangles: usize) -> u64 {
    estimate_ao_scene_bytes(triangles).saturating_add(65536).saturating_mul(2)
}

// The shortest ray origin offset is 0.2 mm. Keep the shader's coordinate
// rounding well below it, including the origin shift across the scene.
fn safe_position(p: [f64; 3]) -> bool {
    p.into_iter().all(|x| x.abs() <= 32.0)
}

fn safe_sample(s: &AoSample) -> bool {
    safe_position(s.p) && (DVec3::from(s.n).length_squared() - 1.0).abs() < 1e-6
        && (0.05..=0.3).contains(&s.reach) && (0.0..=std::f64::consts::TAU).contains(&s.turn)
}

fn valid(result: &AoBatchResult, count: usize) -> bool {
    result.counts.len() == count && result.counts.iter().all(|&n| n <= RAYS)
        && result.uncertain.iter().all(|&i| (i as usize) < count)
        && result.uncertain.windows(2).all(|p| p[0] < p[1])
}

pub(super) fn cpu(high: &High, point: DVec3, normal: DVec3, turn: f64) -> u8 {
    let fraction = hidden(&high.tree, point, normal, projection::reach(high.cage), RAYS, turn);
    (fraction * RAYS as f64).round() as u8
}

pub(super) fn ambient(base: f64, blocked: u8) -> f64 {
    base * (1.0 - 0.85 * (blocked as f64 / RAYS as f64))
}

#[derive(Default)]
pub(super) struct Batch {
    samples: Vec<AoSample>,
    pending: Vec<(usize, Surface, f64)>,
}

impl Batch {
    pub fn push(&mut self, slot: usize, hit: Surface, base: f64, sample: AoSample) {
        self.samples.push(sample);
        self.pending.push((slot, hit, base));
    }

    pub fn finish(self, card: &Card<'_>, high: &High, out: &mut [Option<[[u8; 3]; 3]>], page: &mut Page<'_>) {
        if self.samples.is_empty() { return; }
        let result = card.query(&self.samples);
        self.apply(card, high, out, page, result);
    }

    fn apply(self, card: &Card<'_>, high: &High, out: &mut [Option<[[u8; 3]; 3]>], page: &mut Page<'_>,
             result: Option<AoBatchResult>) {
        // Never publish trial visibility to the ordinary projection cache.
        if !card.verify && result.is_some() { *page = Page::Off; }
        let mut uncertain = result.iter().flat_map(|r| &r.uncertain).copied().peekable();
        for (i, ((slot, mut hit, base), s)) in self.pending.into_iter().zip(self.samples).enumerate() {
            let refine = uncertain.next_if_eq(&(i as u32)).is_some();
            let count = result.as_ref().filter(|_| !refine).map(|r| r.counts[i] as u8);
            hit.blocked = match count {
                Some(n) if !card.verify => n,
                _ => {
                    let n = cpu(high, DVec3::from(s.p), DVec3::from(s.n), s.turn);
                    if count.is_some_and(|v| v != n) { card.different.fetch_add(1, Relaxed); }
                    n
                }
            };
            if let Some([_, _, orm]) = &mut out[slot] {
                orm[0] = super::byte(DVec3::splat(ambient(base, hit.blocked)))[0];
            }
            page.record(hit);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_keeps_headroom_and_rejects_bad_limits() {
        assert_eq!(budget(None), Some(2_000_000_000 - HEADROOM));
        for s in ["-1", "0", "not-a-number", "256", "18446744073709551615"] {
            assert_eq!(budget(Some(s)), None);
        }
        assert!(scene_charge(20_000_000) > budget(None).unwrap());
        assert_eq!(budget(Some("512")), Some(256 * MB));
    }

    #[test]
    fn reject_bad_counts_or_refinement_order() {
        let mut result = AoBatchResult { counts: vec![RAYS, 0, 2], uncertain: vec![0, 2] };
        assert!(valid(&result, 3));
        assert!(!valid(&result, 4));
        for bad in [vec![0, 0], vec![2, 1], vec![3]] {
            result.uncertain = bad;
            assert!(!valid(&result, 3));
        }
        result.uncertain.clear();
        result.counts[0] += 1;
        assert!(!valid(&result, 3));
    }

    #[test]
    fn narrow_triangles_force_exact_queries_only_within_reach() {
        let t = [[0.; 3], [1., 0., 0.], [1., 0., 1e-6]];
        assert!(needs_guard(t));
        assert!(needs_guard([[0.; 3], [1e-5, 0., 0.], [0., 1e-5, 0.]]));
        assert!(!needs_guard([[0.; 3], [1., 0., 0.], [0., 1., 0.]]));
        let tree = super::super::Tree::new(vec![t.map(DVec3::from)]);
        let near = AoSample { p: [0.75, 0.01, 2.5e-7], ..sample() };
        let far = AoSample { p: [0.75, 1., 0.], ..sample() };
        assert!(tree.blocked(near.p.into(), DVec3::NEG_Y, near.reach));
        let mut result = AoBatchResult { counts: vec![0; 4], uncertain: vec![0, 2] };
        refine_near(&mut result, &[near, far, far, near], &tree);
        assert_eq!(result.uncertain, vec![0, 2, 3]);
    }

    #[test]
    fn contention_is_local_to_one_batch() {
        let card = Card::new(vec![], 1, scene_charge(1), false).unwrap();
        let busy = Reservation::take(&RESERVED, 1, u64::MAX).unwrap();
        assert!(card.query(&[sample(); 256]).is_none());
        assert!(!card.failed.load(Relaxed));
        assert!(card.resident.get().is_none());
        drop(busy);
    }

    fn sample() -> AoSample {
        AoSample { p: [0.0; 3], n: [0.0, 1.0, 0.0], reach: 0.1, turn: 1.0 }
    }

    #[test]
    fn invalid_samples_and_low_budgets_do_not_open_a_device() {
        assert!(Card::new(vec![], 1, 4096, false).is_none());
        let card = Card::new(vec![], 1, budget(None).unwrap(), false).unwrap();
        for s in [
            AoSample { p: [1e30; 3], ..sample() },
            AoSample { n: [f64::NAN; 3], ..sample() },
            AoSample { n: [0.0; 3], ..sample() },
            AoSample { reach: f64::INFINITY, ..sample() },
            AoSample { turn: -1.0, ..sample() },
        ] {
            assert!(card.query(&[s; 256]).is_none());
        }
        assert!(card.query(&[sample(); 255]).is_none());
        assert!(card.resident.get().is_none());
    }

    #[test]
    fn unavailable_device_disables_further_queries() {
        let card = Card::new(vec![], 1, budget(None).unwrap(), false).unwrap();
        assert!(card.resident.set(Err("no adapter".into())).is_ok());
        assert!(card.query(&[sample(); 256]).is_none());
        assert!(card.failed.load(Relaxed));
        assert!(card.query(&[sample(); 256]).is_none());
    }

    #[test]
    fn refinement_and_fallback_use_the_original_pixel_and_ambient() {
        use crate::bvh::Tree;
        let tri = [DVec3::NEG_Y, DVec3::NEG_Y + DVec3::X, DVec3::NEG_Y + DVec3::Z];
        let high = High { tree: Tree::new(vec![tri]), tris: vec![], looks: vec![], cage: 0.025 };
        let hit = Surface { tri: 0, u: 0.1, v: 0.2, blocked: 0 };
        let base = 0.706;
        for (verify, present, first) in [(false, false, 0), (true, true, 0), (false, true, 11)] {
            let card = Card::new(vec![], 1, budget(None).unwrap(), verify).unwrap();
            let mut batch = Batch::default();
            for slot in [1, 4] { batch.push(slot, hit, base, sample()); }
            let mut out = [None; 5];
            for slot in [1, 4] { out[slot] = Some([[27; 3]; 3]); }
            let answer = present.then(|| AoBatchResult { counts: vec![11, 11], uncertain: vec![1] });
            batch.apply(&card, &high, &mut out, &mut Page::Off, answer);
            for (slot, blocked) in [(1, first), (4, 0)] {
                let value = (ambient(base, blocked) * 255.0).round() as u8;
                assert_eq!(out[slot], Some([[27; 3], [27; 3], [value, 27, 27]]));
            }
            assert!(out[0].is_none() && out[2].is_none() && out[3].is_none());
            assert_eq!(card.different.load(Relaxed), usize::from(verify));
        }
    }
}
