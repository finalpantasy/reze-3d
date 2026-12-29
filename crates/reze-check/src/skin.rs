//! Bodies that bend with a skeleton. The skin is cut into limbs, one for each bone, and bent the
//! way a viewer bends it at many moments of every clip. Limbs that do not touch as drawn must not
//! pass through each other, nor through any stiff part.

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use glam::{DMat4, DVec3};
use rayon::prelude::*;

use crate::hit::{Allowed, Hit, Pair};
use crate::load::{put, undo, Clip, Model, Soup, STILL};
use crate::report::Finding;
use crate::solid::{surface, touching, Node, Solid, View};
use crate::Options;

/// Looks per second, and the most triangles to bend in one check.
const RATE: f64 = 30.0;
const BUDGET: usize = 30_000_000;
/// Memory budget for live animated-frame solids, in bytes.
const FRAME_BUDGET_BYTES: usize = 256 * 1024 * 1024;
/// Conservative estimate of live + scratch bytes per triangle in one frame's solids.
const SOLID_BYTES_PER_TRI: usize = 512;
/// Above this active triangle count, build a frame's limbs sequentially so sort scratch
/// is held for one limb at a time (Solid::new still parallelizes large limbs internally).
const PAR_LIMB_TRIS_LIMIT: usize = 200_000;

fn frame_chunk_size(active_tris: usize, budget_bytes: usize, max_threads: usize) -> usize {
    let per_frame = active_tris.saturating_mul(SOLID_BYTES_PER_TRI).max(1);
    let by_budget = (budget_bytes / per_frame).max(1);
    by_budget.min(max_threads.max(1))
}

/// Evaluates `0..=n` with at most `chunk_size` concurrent frames in flight.
/// Uses scoped OS threads when `chunk_size > 1` so rayon work-stealing inside `Solid::new`
/// cannot start additional frames on top of frames already held on the stack.
fn eval_frames<T: Send>(n: usize, chunk_size: usize, eval: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let total = n + 1;
    let chunk = chunk_size.clamp(1, total);
    if chunk == 1 {
        return (0..total).map(eval).collect();
    }
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<T>>> = (0..total).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..chunk {
            s.spawn(|| loop {
                let k = next.fetch_add(1, Ordering::Relaxed);
                if k >= total {
                    break;
                }
                let v = eval(k);
                *slots[k].lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
            });
        }
    });
    slots.into_iter().map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()).expect("frame evaluated")).collect()
}

pub struct Bone {
    pub name: String,
    /// The bone above it, as a place in the same list.
    pub parent: Option<usize>,
    pub mover: Option<usize>,
    /// From the stored mesh to where the bone puts it at rest.
    pub bind: DMat4,
}
#[derive(Default)]
pub struct Skin {
    pub id: usize,
    pub name: String,
    /// The parts of the script it covers.
    pub parts: Vec<String>,
    pub bones: Vec<Bone>,
    pub points: Vec<DVec3>,
    pub pull: Vec<[(u16, f64); 4]>,
    pub tris: Vec<[u32; 3]>,
}

/// Triangles of one bone of one skin.
struct Limb {
    skin: usize,
    bone: usize,
    tris: Vec<u32>,
}

impl Skin {
    fn bent(&self, model: &Model, clip: Option<(&Clip, f64)>) -> Vec<DVec3> {
        let bones: Vec<DMat4> = self
            .bones
            .iter()
            .map(|b| {
                let (q, o) = clip.map_or(STILL, |(c, t)| model.pose(c, b.mover, t));
                DMat4::from_rotation_translation(q, o) * b.bind
            })
            .collect();
        let place = |(p, w): (&DVec3, &[(u16, f64); 4])| {
            let sum: f64 = w.iter().map(|w| w.1).sum();
            let to = w.iter().filter(|w| w.1 > 0.0).map(|w| bones[w.0 as usize].transform_point3(*p) * w.1).sum::<DVec3>();
            if sum > 0.0 { to / sum } else { *p }
        };
        self.points.iter().zip(&self.pull).map(place).collect()
    }
    fn strongest(&self, t: &[u32; 3]) -> usize {
        let mut acc: [(u16, f64); 12] = [(0, 0.0); 12];
        let mut len = 0;
        for w in t.iter().flat_map(|&k| self.pull[k as usize]) {
            if let Some(slot) = acc[..len].iter_mut().find(|e| e.0 == w.0) {
                slot.1 += w.1;
            } else {
                acc[len] = w;
                len += 1;
            }
        }
        let mut best = (0u16, -1.0f64);
        let mut seen = false;
        for &(id, w) in &acc[..len] {
            if w > best.1 || (seen && w == best.1 && id < best.0) {
                best = (id, w);
                seen = true;
            }
        }
        best.0 as usize
    }
    /// One bone above the other by two steps or less: the crease between them is no crossing.
    fn close_kin(&self, a: usize, b: usize) -> bool {
        let up = |k: usize| self.bones[k].parent;
        let over = |x: usize, y: usize| up(y) == Some(x) || up(y).and_then(up) == Some(x);
        over(a, b) || over(b, a)
    }
}

fn limb_tris(at: &[Vec<DVec3>], skins: &[Skin], l: &Limb) -> Vec<[DVec3; 3]> {
    let tris = &skins[l.skin].tris;
    let pts = &at[l.skin];
    let mut out = Vec::with_capacity(l.tris.len());
    for &k in &l.tris {
        let t = tris[k as usize].map(|c| pts[c as usize]);
        if (t[1] - t[0]).cross(t[2] - t[0]).length_squared() > 1e-24 {
            out.push(t);
        }
    }
    out
}

fn limb_box(at: &[Vec<DVec3>], skins: &[Skin], l: &Limb) -> Option<Node> {
    let tris = &skins[l.skin].tris;
    let pts = &at[l.skin];
    let (mut lo, mut hi) = (DVec3::INFINITY, DVec3::NEG_INFINITY);
    let mut any = false;
    for &k in &l.tris {
        let t = tris[k as usize].map(|c| pts[c as usize]);
        if (t[1] - t[0]).cross(t[2] - t[0]).length_squared() > 1e-24 {
            for p in &t {
                lo = lo.min(*p);
                hi = hi.max(*p);
            }
            any = true;
        }
    }
    any.then(|| {
        let half = (hi - lo) / 2.0;
        Node { mid: (lo + hi) / 2.0, half, radius: half.length(), start: 0, count: 1, piece: 0 }
    })
}

fn soup(s: &[Vec<DVec3>], skins: &[Skin], l: &Limb) -> Soup {
    let tris = limb_tris(s, skins, l);
    let part = vec![0; tris.len()];
    Soup { tris, part }
}

/// The skins as drawn, so that things may hang on them.
pub fn at_rest(model: &Model) -> Vec<Soup> {
    let whole = |s: &Skin| {
        let p = s.bent(model, None);
        let tris: Vec<[DVec3; 3]> = s
            .tris
            .iter()
            .map(|t| t.map(|c| p[c as usize]))
            .filter(|t| (t[1] - t[0]).cross(t[2] - t[0]).length_squared() > 1e-24)
            .collect();
        Soup { part: vec![0; tris.len()], tris }
    };
    model.skins.par_iter().map(whole).collect()
}

pub fn check(model: &Model, stiff: &[Solid], o: &Options, out: &mut Vec<Finding>, notes: &mut Vec<String>) {
    let skins = &model.skins;
    let mut limbs: Vec<Limb> = Vec::new();
    for (k, s) in skins.iter().enumerate() {
        let mut by_bone: BTreeMap<usize, Vec<u32>> = BTreeMap::new();
        for (i, t) in s.tris.iter().enumerate() {
            by_bone.entry(s.strongest(t)).or_default().push(i as u32);
        }
        limbs.extend(by_bone.into_iter().map(|(bone, tris)| Limb { skin: k, bone, tris }));
    }
    let clips: Vec<&Clip> = model.clips.iter().filter(|c| c.length > 0.0 && c.travel.iter().any(Option::is_some)).collect();
    if limbs.is_empty() || clips.is_empty() {
        return;
    }
    let rest_at: Vec<Vec<DVec3>> = skins.iter().map(|s| s.bent(model, None)).collect();
    let (lo, hi) = rest_at.iter().flatten().copied().fold((DVec3::MAX, DVec3::MIN), |(a, b), p| (a.min(p), b.max(p)));
    let size = (hi - lo).length();
    // skin is soft: a light press is no fault
    let (gap, tol) = (o.gap.max(size * 0.005), o.tol.max(size * 0.002));
    let own_tol = o.tol.max(size * 0.01);
    let still = View::new(STILL);
    let tris: usize = skins.iter().map(|s| s.tris.len()).sum();
    let rest_boxes: Vec<Option<Node>> = if tris > PAR_LIMB_TRIS_LIMIT {
        limbs.iter().map(|l| limb_box(&rest_at, skins, l)).collect()
    } else {
        limbs.par_iter().map(|l| limb_box(&rest_at, skins, l)).collect()
    };
    let mut rest_need = vec![false; limbs.len()];
    for a in 0..limbs.len() {
        let Some(ba) = rest_boxes[a].as_ref() else { continue };
        for b in a + 1..limbs.len() {
            let kin = limbs[a].skin == limbs[b].skin && skins[limbs[a].skin].close_kin(limbs[a].bone, limbs[b].bone);
            if !kin {
                if let Some(bb) = rest_boxes[b].as_ref() {
                    if !still.apart(ba, bb, gap) {
                        rest_need[a] = true;
                        rest_need[b] = true;
                    }
                }
            }
        }
        if !rest_need[a] && stiff.iter().any(|s| !s.is_empty() && !still.apart(ba, &s.nodes[0], gap)) {
            rest_need[a] = true;
        }
    }
    let rest: Vec<Option<Solid>> = if tris > PAR_LIMB_TRIS_LIMIT {
        limbs.iter().enumerate().map(|(i, l)| rest_need[i].then(|| surface(limb_tris(&rest_at, skins, l)))).collect()
    } else {
        limbs.par_iter().enumerate().map(|(i, l)| rest_need[i].then(|| surface(limb_tris(&rest_at, skins, l)))).collect()
    };
    drop(rest_at);
    let free = |a: usize, b: usize, hard: bool| -> bool {
        let Some(ba) = rest_boxes[a].as_ref() else { return false };
        let bb = if hard {
            if stiff[b].is_empty() {
                return false;
            }
            &stiff[b].nodes[0]
        } else {
            match rest_boxes[b].as_ref() {
                Some(x) => x,
                None => return false,
            }
        };
        if still.apart(ba, bb, gap) {
            return true;
        }
        let other = if hard { &stiff[b] } else { rest[b].as_ref().expect("rest limb built") };
        !touching(rest[a].as_ref().expect("rest limb built"), other, &still, gap)
    };
    // (limb, other limb or stiff group)
    let mut pairs: Vec<(usize, usize, bool)> = Vec::new();
    for a in 0..limbs.len() {
        for b in a + 1..limbs.len() {
            let kin = limbs[a].skin == limbs[b].skin && skins[limbs[a].skin].close_kin(limbs[a].bone, limbs[b].bone);
            if !kin && free(a, b, false) {
                pairs.push((a, b, false));
            }
        }
        pairs.extend((0..stiff.len()).filter(|&g| free(a, g, true)).map(|g| (a, g, true)));
    }
    drop(rest);
    drop(rest_boxes);
    // `touch` between a part this skin covers and a stiff one: (the stiff part, where)
    let rules = |limb: usize, g: usize| {
        let own = &skins[limbs[limb].skin].parts;
        model.notes.touch.iter().filter_map(move |t| {
            let other = if own.contains(&t.a) { &t.b } else if own.contains(&t.b) { &t.a } else { return None };
            (model.mover_of(other).map_or(0, |m| m + 1) == g).then_some((other, t))
        })
    };
    let anywhere = |limb: usize, g: usize, part: &str| rules(limb, g).any(|(p, t)| p == part && (t.near.is_none() || t.within.is_none()));
    let near: Vec<Vec<Allowed>> = pairs
        .iter()
        .map(|&(a, g, hard)| {
            let spots = rules(a, g).filter(|_| hard).filter_map(|(_, t)| {
                Some(Allowed { on_b: true, near: t.near?.into(), axis: t.axis.map(DVec3::from), within: t.within? })
            });
            spots.collect()
        })
        .collect();
    let looks: Vec<usize> = clips.iter().map(|c| (c.length * RATE).ceil().clamp(8.0, 3600.0) as usize).collect();
    let wanted = looks.iter().sum::<usize>() * tris;
    let thin = (wanted as f64 / BUDGET as f64).max(1.0);
    if thin > 1.0 {
        notes.push(format!("skins: only {:.0} looks a second, since there is so much to bend", RATE / thin));
    }
    if pairs.is_empty() {
        return;
    }
    let mut limb_used = vec![false; limbs.len()];
    for &(a, b, hard) in &pairs {
        limb_used[a] = true;
        if !hard {
            limb_used[b] = true;
        }
    }
    let mut skin_used = vec![false; skins.len()];
    let mut active_tris = 0usize;
    for (i, l) in limbs.iter().enumerate() {
        if limb_used[i] {
            skin_used[l.skin] = true;
            active_tris += l.tris.len();
        }
    }
    let chunk_size = frame_chunk_size(active_tris, FRAME_BUDGET_BYTES, rayon::current_num_threads());
    let single_frame = chunk_size == 1;
    for (clip, n) in clips.into_iter().zip(looks) {
        let n = ((n as f64 / thin) as usize).max(4);
        let hits: Vec<Vec<(usize, Hit)>> = eval_frames(n, chunk_size, |k| {
            let t = clip.length * k as f64 / n as f64;
            let at: Vec<Vec<DVec3>> = skins
                .iter()
                .enumerate()
                .map(|(i, s)| if skin_used[i] { s.bent(model, Some((clip, t))) } else { Vec::new() })
                .collect();
            let boxes: Vec<Option<Node>> = if single_frame && active_tris <= PAR_LIMB_TRIS_LIMIT {
                limbs.par_iter().enumerate().map(|(i, l)| limb_used[i].then(|| limb_box(&at, skins, l)).flatten()).collect()
            } else {
                limbs.iter().enumerate().map(|(i, l)| limb_used[i].then(|| limb_box(&at, skins, l)).flatten()).collect()
            };
            let mut active_pairs: Vec<(usize, crate::load::Rigid)> = Vec::new();
            let mut need_limb = vec![false; limbs.len()];
            for (pk, &(a, b, hard)) in pairs.iter().enumerate() {
                let Some(ba) = boxes[a].as_ref() else { continue };
                let (other_box, place) = if hard {
                    if stiff[b].is_empty() || model.is_off(clip, b.checked_sub(1), t) {
                        continue;
                    }
                    (&stiff[b].nodes[0], model.pose(clip, b.checked_sub(1), t))
                } else {
                    match boxes[b].as_ref() {
                        Some(bb) => (bb, STILL),
                        None => continue,
                    }
                };
                if !View::new(place).apart(ba, other_box, 0.0) {
                    active_pairs.push((pk, place));
                    need_limb[a] = true;
                    if !hard {
                        need_limb[b] = true;
                    }
                }
            }
            if active_pairs.is_empty() {
                return Vec::new();
            }
            let need_tris: usize = limbs.iter().enumerate().filter(|(i, _)| need_limb[*i]).map(|(_, l)| l.tris.len()).sum();
            let now: Vec<Option<Solid>> = if single_frame && need_tris <= PAR_LIMB_TRIS_LIMIT {
                limbs.par_iter().enumerate().map(|(i, l)| need_limb[i].then(|| Solid::new(&soup(&at, skins, l)))).collect()
            } else {
                limbs.iter().enumerate().map(|(i, l)| need_limb[i].then(|| Solid::new(&soup(&at, skins, l)))).collect()
            };
            drop(at);
            let test_pair = |&(pk, place): &(usize, crate::load::Rigid)| {
                let (a, b, hard) = pairs[pk];
                let sa = now[a].as_ref().expect("active limb built");
                let other = if hard { &stiff[b] } else { now[b].as_ref().expect("active limb built") };
                Pair { a: sa, b: other, allowed: &near[pk], tol: if hard { tol } else { own_tol } }.overlap(place, t).map(|h| {
                    // an edge can stick out far past a thin body; it is no deeper than that body is thick
                    let thick = |s: &Solid| s.nodes[0].half.min_element() * 2.0;
                    (pk, Hit { depth: h.depth.min(thick(sa).min(thick(other)).max(tol)), ..h })
                })
            };
            if single_frame {
                active_pairs.par_iter().filter_map(test_pair).collect()
            } else {
                active_pairs.iter().filter_map(test_pair).collect()
            }
        });
        // the first and the worst moment of each pair
        let mut found: BTreeMap<usize, (Hit, Hit)> = BTreeMap::new();
        for (k, h) in hits.into_iter().flatten() {
            let f = found.entry(k).or_insert((h, h));
            if h.depth > f.1.depth {
                f.1 = h;
            }
        }
        let mut found: Vec<(usize, (Hit, Hit))> = found.into_iter().collect();
        found.sort_by(|a, b| b.1 .1.depth.total_cmp(&a.1 .1.depth));
        // neighbors of a limb that crosses often cross as well; the deepest says it
        let mut said: HashSet<(usize, usize, bool)> = HashSet::new();
        for (k, (first, worst)) in found {
            let (a, b, hard) = pairs[k];
            let at_b = if hard { put(undo(model.pose(clip, b.checked_sub(1), worst.t)), worst.at) } else { worst.at };
            let stiff_part = hard.then(|| crate::part_near(model, &stiff[b], b, at_b));
            if stiff_part.as_ref().is_some_and(|p| anywhere(a, b, p)) {
                continue;
            }
            let family = |l: usize| {
                let (s, bone) = (&skins[limbs[l].skin], limbs[l].bone);
                [Some(bone), s.bones[bone].parent].into_iter().flatten().chain((0..s.bones.len()).filter(move |&c| s.bones[c].parent == Some(bone)))
            };
            let (la, lb) = (limbs[a].skin * 100_000, if hard { 0 } else { limbs[b].skin * 100_000 });
            let others: Vec<usize> = if hard { vec![b] } else { family(b).map(|x| x + lb).collect() };
            if family(a).any(|x| others.iter().any(|&y| said.contains(&(x + la, y, hard)) || !hard && said.contains(&(y, x + la, hard)))) {
                continue;
            }
            said.insert((limbs[a].bone + la, if hard { b } else { limbs[b].bone + lb }, hard));
            let bone = |l: usize| skins[limbs[l].skin].bones[limbs[l].bone].name.clone();
            let allow = stiff_part.as_ref().zip(skins[limbs[a].skin].parts.first()).map_or(String::new(), |(p, own)| format!(". Is it meant to hold on or lean there? Then add: touch {own} {p}"));
            let (x, y) = (bone(a), stiff_part.unwrap_or_else(|| bone(b)));
            out.push(Finding {
                kind: "crossing",
                // a body that brushes itself is a matter of taste, a stiff part through it is not
                warning: !hard,
                clip: Some(clip.name.clone()),
                time: Some(first.t),
                worst: Some(worst.t),
                depth_mm: worst.depth * 1e3,
                at: worst.at,
                what: format!("the skin at {x} passes through {y}{}, at least {:.1} mm deep", if hard { "" } else { " of the same skeleton" }, worst.depth * 1e3),
                fix: format!("move {x} less at {:.2} s, or spread the two further apart{allow}", worst.t),
                a: x,
                b: Some(y),
                ..Finding::default()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::load::{Course, Mover, Notes, TouchNote, Travel};
    use glam::DQuat;

    fn unit_box(center: DVec3, half: DVec3) -> (Vec<DVec3>, Vec<[u32; 3]>) {
        let signs = [
            [-1.0, -1.0, -1.0],
            [1.0, -1.0, -1.0],
            [1.0, 1.0, -1.0],
            [-1.0, 1.0, -1.0],
            [-1.0, -1.0, 1.0],
            [1.0, -1.0, 1.0],
            [1.0, 1.0, 1.0],
            [-1.0, 1.0, 1.0],
        ];
        let pts = signs.iter().map(|s| center + DVec3::from(*s) * half).collect();
        let tris = vec![
            [0, 2, 1], [0, 3, 2],
            [4, 5, 6], [4, 6, 7],
            [0, 1, 5], [0, 5, 4],
            [2, 3, 7], [2, 7, 6],
            [0, 4, 7], [0, 7, 3],
            [1, 2, 6], [1, 6, 5],
        ];
        (pts, tris)
    }

    #[test]
    fn frame_chunk_size_respects_budget() {
        assert_eq!(frame_chunk_size(0, FRAME_BUDGET_BYTES, 8), 8);
        assert_eq!(frame_chunk_size(1_000, FRAME_BUDGET_BYTES, 8), 8);
        assert_eq!(frame_chunk_size(347_808, FRAME_BUDGET_BYTES, 32), 1);
        assert_eq!(frame_chunk_size(1_618_618, FRAME_BUDGET_BYTES, 32), 1);
        assert_eq!(frame_chunk_size(100_000, FRAME_BUDGET_BYTES, 32), 5);
        assert_eq!(frame_chunk_size(usize::MAX, FRAME_BUDGET_BYTES, 32), 1);
        assert_eq!(frame_chunk_size(1, 1, 0), 1);
    }

    #[test]
    fn eval_frames_bounds_live_concurrency_with_nested_rayon() {
        let n = 39;
        for cap in [1usize, 3usize] {
            let live = AtomicUsize::new(0);
            let peak = AtomicUsize::new(0);
            let out = eval_frames(n, cap, |k| {
                let now = live.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                let sum: usize = (0..1024).into_par_iter().map(|i| i ^ k).sum();
                std::thread::sleep(std::time::Duration::from_millis(2));
                live.fetch_sub(1, Ordering::SeqCst);
                (k, sum)
            });
            assert_eq!(out.len(), n + 1);
            for (i, &(k, sum)) in out.iter().enumerate() {
                assert_eq!(k, i);
                assert_eq!(sum, (0..1024).map(|x| x ^ i).sum::<usize>());
            }
            let max_live = peak.load(Ordering::SeqCst);
            assert!(
                max_live <= cap,
                "live frames {max_live} exceeded cap {cap}"
            );
            assert_eq!(live.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn strongest_matches_btreemap_reference() {
        let reference = |skin: &Skin, t: &[u32; 3]| {
            let mut sum: BTreeMap<u16, f64> = BTreeMap::new();
            for w in t.iter().flat_map(|&k| skin.pull[k as usize]) {
                *sum.entry(w.0).or_default() += w.1;
            }
            sum.into_iter().fold((0, -1.0), |m, w| if w.1 > m.1 { w } else { m }).0 as usize
        };
        let cases: Vec<[(u16, f64); 4]> = vec![
            [(5, 0.5), (2, 0.5), (0, 0.0), (0, 0.0)],
            [(9, 0.25), (3, 0.25), (9, 0.25), (3, 0.25)],
            [(7, 0.0), (4, 0.0), (1, 0.0), (2, 0.0)],
            [(6, -1.0), (3, -2.0), (8, -1.5), (2, -1.0)],
            [(10, 0.1), (11, 0.2), (12, 0.3), (13, 0.4)],
            [(2, 0.4), (5, 0.1), (5, 0.2), (5, 0.3)],
        ];
        let skin = Skin {
            pull: cases,
            ..Skin::default()
        };
        for a in 0..skin.pull.len() as u32 {
            for b in 0..skin.pull.len() as u32 {
                for c in 0..skin.pull.len() as u32 {
                    let t = [a, b, c];
                    assert_eq!(skin.strongest(&t), reference(&skin, &t), "mismatch on {t:?}");
                }
            }
        }
    }

    #[test]
    fn limb_box_matches_solid_root_bits() {
        let v = |x, y, z| DVec3::new(x, y, z);
        let skin = Skin {
            points: vec![
                v(0.0, 0.0, 0.0), v(1.0, 0.0, 0.0), v(0.0, 0.0, 0.0), // degenerate
                v(-0.25, 0.5, 1.25), v(0.75, 0.5, 1.25), v(0.25, 1.5, -0.5),
            ],
            tris: vec![[0, 1, 2], [3, 4, 5]],
            ..Skin::default()
        };
        let at = vec![skin.points.clone()];
        let skins = vec![skin];
        let empty = Limb { skin: 0, bone: 0, tris: vec![0] };
        assert!(limb_box(&at, &skins, &empty).is_none());
        assert!(Solid::new(&soup(&at, &skins, &empty)).is_empty());

        let limb = Limb { skin: 0, bone: 0, tris: vec![0, 1] };
        let b = limb_box(&at, &skins, &limb).expect("box");
        let s = Solid::new(&soup(&at, &skins, &limb));
        let r = s.nodes[0];
        assert_eq!(b.mid.to_array().map(f64::to_bits), r.mid.to_array().map(f64::to_bits));
        assert_eq!(b.half.to_array().map(f64::to_bits), r.half.to_array().map(f64::to_bits));
        assert_eq!(b.radius.to_bits(), r.radius.to_bits());
    }

    #[test]
    fn check_reports_limb_and_stiff_crossings_deterministically() {
        let (p0, t0) = unit_box(DVec3::new(0.0, 0.0, 0.0), DVec3::splat(0.1));
        let (p1, t1) = unit_box(DVec3::new(0.5, 0.0, 0.0), DVec3::splat(0.1));
        let (p2, t2) = unit_box(DVec3::new(0.0, 0.5, 0.0), DVec3::splat(0.1));
        let (stiff_pts, stiff_tris) = unit_box(DVec3::new(0.0, -0.5, 0.0), DVec3::splat(0.1));

        let mut points = Vec::new();
        let mut pull = Vec::new();
        let mut tris = Vec::new();
        for (bone, (pts, ts)) in [(p0, t0), (p1, t1), (p2, t2)].into_iter().enumerate() {
            let base = points.len() as u32;
            points.extend(pts);
            pull.extend(std::iter::repeat_n([(bone as u16, 1.0), (0, 0.0), (0, 0.0), (0, 0.0)], 8));
            tris.extend(ts.into_iter().map(|t| t.map(|i| i + base)));
        }

        let bones = vec![
            Bone { name: "root".into(), parent: None, mover: Some(0), bind: DMat4::IDENTITY },
            Bone { name: "arm".into(), parent: None, mover: Some(1), bind: DMat4::IDENTITY },
            Bone { name: "tail".into(), parent: Some(0), mover: Some(2), bind: DMat4::IDENTITY },
        ];
        let skin = Skin { id: 0, name: "body".into(), parts: vec!["skin".into()], bones, points, pull, tris };
        let stiff_soup = Soup {
            tris: stiff_tris.into_iter().map(|t| t.map(|i| stiff_pts[i as usize])).collect(),
            part: vec![0; 12],
        };
        let stiff = vec![Solid::new(&stiff_soup)];

        let movers = vec![
            Mover { node: 0, parent: None, name: "root".into(), pivot: DVec3::ZERO, note: None },
            Mover { node: 1, parent: None, name: "arm".into(), pivot: DVec3::new(0.5, 0.0, 0.0), note: None },
            Mover { node: 2, parent: None, name: "tail".into(), pivot: DVec3::new(0.0, 0.5, 0.0), note: None },
        ];
        let arm_shift = Course {
            t: vec![0.0, 0.5, 1.0],
            v: vec![DVec3::ZERO, DVec3::new(-0.5, 0.0, 0.0), DVec3::new(-0.5, -0.5, 0.0)],
            step: false,
            rate: vec![1.0, 1.0],
        };
        let tail_shift = Course {
            t: vec![0.0, 1.0],
            v: vec![DVec3::ZERO, DVec3::new(0.0, -0.5, 0.0)],
            step: false,
            rate: vec![0.5],
        };
        let clip = Clip {
            name: "swing".into(),
            length: 1.0,
            repeats: false,
            travel: vec![
                None,
                Some(Travel { shift: arm_shift, turn: Course { t: vec![0.0], v: vec![DQuat::IDENTITY], ..Course::default() }, ..Travel::default() }),
                Some(Travel { shift: tail_shift, turn: Course { t: vec![0.0], v: vec![DQuat::IDENTITY], ..Course::default() }, ..Travel::default() }),
            ],
            jumps: Vec::new(),
        };
        let model = Model {
            notes: Notes::default(),
            part_names: vec!["post".into()],
            movers,
            soups: vec![stiff_soup],
            clips: vec![clip],
            skipped: Vec::new(),
            skins: vec![skin],
            flaws: Vec::new(),
            shown: Vec::new(),
        };
        let opts = Options::default();
        let (mut findings, mut notes) = (Vec::new(), Vec::new());
        check(&model, &stiff, &opts, &mut findings, &mut notes);
        assert!(findings.iter().any(|f| !f.warning && f.a == "arm" && f.b.as_deref() == Some("post")), "expected stiff crossing: {findings:?}");
        assert!(findings.iter().any(|f| f.warning && f.a == "root" && f.b.as_deref() == Some("arm")), "expected self crossing: {findings:?}");
        assert!(!findings.iter().any(|f| f.warning && ((f.a == "root" && f.b.as_deref() == Some("tail")) || (f.a == "tail" && f.b.as_deref() == Some("root")))), "close_kin must be ignored: {findings:?}");

        // Repeat with touch allowance suppressing the stiff crossing.
        let mut allowed_model = model;
        allowed_model.notes = Notes {
            touch: vec![TouchNote { a: "skin".into(), b: "post".into(), on: None, near: None, axis: None, within: None }],
            ..Notes::default()
        };
        let (mut f2, mut n2) = (Vec::new(), Vec::new());
        check(&allowed_model, &stiff, &opts, &mut f2, &mut n2);
        assert!(f2.iter().all(|f| f.warning), "touch must suppress stiff error: {f2:?}");
        assert_eq!(n2, notes);
    }
}
