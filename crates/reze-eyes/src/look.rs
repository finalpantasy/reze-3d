//! `reze look-check`: what a careful eye finds without a reference.
use crate::bvh::{middles, points_on, Bvh};
use crate::cli::{args, display, Output};
use crate::compare::len_text;
use crate::raster::{draw, edges, picture, surface, Cam, Look};
use crate::refpic::{distance, lab, lab_lin};
use crate::scene::{self, hex, Model, Uf, NONE};
use glam::{Mat3, Vec2, Vec3};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::time::Instant;

pub const HELP: &str = "reze look-check MODEL.glb [-o FOLDER] [--only KIND,KIND] [--json]
  Looks a model over without a reference and names what a careful eye would find, worst first, with a close-up of each.
  Kinds: ripple shading flicker floating hidden repeat stretch blank symmetry
Exit code 0 = nothing serious, 3 = something serious found, 1 = bad input.";

pub struct Issue {
    pub kind: &'static str,
    pub part: String,
    pub text: String,
    /// 0..1: how much it hurts the picture.
    pub weight: f32,
    pub at: Vec3,
    pub dir: Vec3,
    pub radius: f32,
    pub pieces: Vec<u32>,
}

/// Findings of this weight and up are called serious.
pub const SERIOUS: f32 = 0.5;

struct Cx<'a> {
    m: &'a Model,
    bvh: std::sync::OnceLock<Bvh>,
    names: Vec<String>,
}
impl Cx<'_> {
    fn bvh(&self) -> &Bvh { self.bvh.get_or_init(|| Bvh::new(self.m)) }
}
fn want_check(only: &[String], k: &str) -> bool {
    only.is_empty() || only.iter().any(|o| o == k || (k == "repeat" && o == "stretch"))
}
fn needs_spatial_bvh(only: &[String], pieces: usize) -> bool {
    want_check(only,"flicker") || want_check(only,"hidden")
      || (pieces >= 2 && want_check(only,"floating"))
      || (pieces <= 6000 && want_check(only,"symmetry"))
}

fn at_text(p: Vec3) -> String {
    format!("near x {:.2}, y {:.2}, z {:.2}", p.x, p.y, p.z)
}

fn mid_of(m: &Model, t: u32) -> Vec3 {
    m.tris[t as usize].iter().map(|v| m.pos[*v as usize]).sum::<Vec3>() / 3.0
}

fn area_of(m: &Model, t: u32) -> f32 {
    let [a, b, c] = m.tris[t as usize].map(|v| m.pos[v as usize]);
    (b - a).cross(c - a).length() * 0.5
}

/// Middle, facing and half width of a set of triangles.
fn spot(m: &Model, tris: &[u32]) -> (Vec3, Vec3, f32) {
    let (mut c, mut n, mut a) = (Vec3::ZERO, Vec3::ZERO, 0.0);
    let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for t in tris {
        let k = area_of(m, *t).max(1e-12);
        c += mid_of(m, *t) * k;
        n += m.tri_n[*t as usize] * k;
        a += k;
        for v in m.tris[*t as usize] {
            lo = lo.min(m.pos[v as usize]);
            hi = hi.max(m.pos[v as usize]);
        }
    }
    (c / a.max(1e-20), n.normalize_or(Vec3::Y), (hi - lo).length() * 0.5)
}

/// Every two surfaces that lie in the same place, worst first; [`look`] shows one of each part.
pub fn same_place(m: &Model) -> Vec<Issue> {
    let c = Cx { m, bvh: std::sync::OnceLock::new(), names: (0..m.pieces.len() as u32).map(|p| m.piece_name(p)).collect() };
    let mut v = flicker(&c);
    v.sort_by(|a, b| b.weight.total_cmp(&a.weight).then(a.text.cmp(&b.text)));
    v
}

/// Every piece that shows from no side, one by one: [`look`] shows one of each part. Each is looked
/// at again from its own skin, because a slot or a doorway can open between the sides [`hidden`]
/// draws: one straight way out is enough to leave it alone.
pub fn unseen(m: &Model) -> Vec<Issue> {
    let c = Cx { m, bvh: std::sync::OnceLock::new(), names: (0..m.pieces.len() as u32).map(|p| m.piece_name(p)).collect() };
    let mut v = hidden(&c);
    const WAYS: usize = 128;
    let ways: Vec<Vec3> = (0..WAYS)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / WAYS as f32;
            let (s, k) = (i as f32 * 2.399_963 + 0.1).sin_cos();
            Vec3::new((1.0 - y * y).sqrt() * k, y, (1.0 - y * y).sqrt() * s)
        })
        .collect();
    let gets_out = |q: Vec3| ways.iter().any(|d| c.bvh().ray(m, q + *d * (1e-4 * m.size), *d, 2.0 * m.size, |_| true).is_none());
    v.retain(|i| !i.pieces.iter().any(|p| points_on(m, &m.pieces[*p as usize].tris, 400).par_iter().any(|(q, _)| gets_out(*q))));
    v
}

pub fn look(m: &Model, only: &[String]) -> Vec<Issue> {
    let bvh = std::sync::OnceLock::new();
    // Checks run side by side: build the tree first when one of them is sure to need it.
    if needs_spatial_bvh(only, m.pieces.len()) {
        let _ = bvh.set(Bvh::new(m));
    }
    let c = Cx { m, bvh, names: (0..m.pieces.len() as u32).map(|p| m.piece_name(p)).collect() };
    enum Check {
        Plain(fn(&Cx) -> Vec<Issue>),
        Shading(fn(&Cx) -> Vec<(ShadingSubtype, Issue)>),
    }
    let all: [(&str, Check); 8] = [
        ("ripple", Check::Plain(ripple)),
        ("shading", Check::Shading(shading)),
        ("flicker", Check::Plain(flicker)),
        ("floating", Check::Plain(floating)),
        ("hidden", Check::Plain(hidden)),
        ("repeat", Check::Plain(texture)),
        ("blank", Check::Plain(blank)),
        ("symmetry", Check::Plain(symmetry)),
    ];
    let want = |k: &str| want_check(only, k);
    let mut v: Vec<(Option<ShadingSubtype>, Issue)> = all.par_iter().filter(|(k, _)| want(k)).flat_map_iter(|(_, f)| {
        match f {
            Check::Plain(f) => f(&c).into_iter().map(|i| (None, i)).collect::<Vec<_>>(),
            Check::Shading(f) => f(&c).into_iter().map(|(subtype, i)| (Some(subtype), i)).collect(),
        }
    }).collect();
    if !only.is_empty() {
        v.retain(|(_,i)| only.iter().any(|o| o == i.kind));
    }
    v.sort_by(|a, b| b.1.weight.total_cmp(&a.1.weight).then(a.1.text.cmp(&b.1.text)));
    // Compact identical remedies on one part, not distinct shading causes.
    // Sort raw texts before compaction, exactly as before.
    let mut first: HashMap<(&'static str, Option<ShadingSubtype>, String), usize> = HashMap::new();
    let mut more: Vec<usize> = Vec::new();
    let mut out: Vec<Issue> = Vec::new();
    for (subtype, i) in v {
        let part = i.pieces.first().map_or(i.part.clone(), |p| m.parts[m.pieces[*p as usize].part as usize].name.clone());
        match first.get(&(i.kind, subtype, part.clone())) {
            Some(o) => more[*o] += 1,
            None => {
                first.insert((i.kind, subtype, part), out.len());
                more.push(0);
                out.push(i);
            }
        }
    }
    for (i, n) in out.iter_mut().zip(more) {
        if n > 0 {
            i.text += &format!("; and {n} more like it on the same part");
        }
    }
    out
}

/// Waves on surfaces that should run smoothly: the facing of the surface
/// jumps to and fro instead of turning steadily.
fn ripple(c: &Cx) -> Vec<Issue> {
    let m = c.m;
    let n = m.pos.len();
    let mut nrm = vec![Vec3::ZERO; n];
    for (i, t) in m.tris.iter().enumerate() {
        let a = area_of(m, i as u32);
        for v in t {
            nrm[m.weld[*v as usize] as usize] += m.tri_n[i] * a;
        }
    }
    let mut sharp = vec![false; n];
    let mut near: Vec<Vec<u32>> = vec![Vec::new(); n];
    for t in &m.tris {
        let w = t.map(|v| m.weld[v as usize]);
        for i in 0..3 {
            let (a, b) = (w[i], w[(i + 1) % 3]);
            if a != b {
                near[a as usize].push(b);
                near[b as usize].push(a);
            }
        }
    }
    for (v, l) in near.iter_mut().enumerate() {
        nrm[v] = nrm[v].normalize_or_zero();
        l.sort_unstable();
        l.dedup();
    }
    let mut by_pos: HashMap<[u32; 3], u32> = HashMap::new();
    for (i, p) in m.pos.iter().enumerate() {
        by_pos.entry(p.to_array().map(f32::to_bits)).or_insert(m.weld[i]);
    }
    for e in m.edges.iter().filter(|e| e.crease) {
        for p in [e.a, e.b] {
            if let Some(v) = by_pos.get(&p.to_array().map(f32::to_bits)) {
                sharp[*v as usize] = true;
            }
        }
    }
    let off: Vec<f32> = (0..n)
        .into_par_iter()
        .map_init(Vec::<u32>::new, |ring, v| {
            if sharp[v] || near[v].len() < 4 || nrm[v] == Vec3::ZERO {
                return 0.0;
            }
            fill_ripple_ring(&near, v, ring);
            if ring.len() < 10 || ring.iter().any(|k| sharp[*k as usize]) {
                return 0.0;
            }
            // Best steadily turning facing through the neighbors, against the real one here.
            let z = nrm[v];
            let x = z.any_orthonormal_vector();
            let y = z.cross(x);
            let mut a = [[0f32; 6]; 6];
            let mut b = [Vec3::ZERO; 6];
            let far = ring.iter().map(|k| m.pos[*k as usize].distance(m.pos[v])).fold(0.0, f32::max).max(1e-12);
            let mut span = 0f32;
            for k in ring.iter() {
                let d = (m.pos[*k as usize] - m.pos[v]) / far;
                let (u, w) = (d.dot(x), d.dot(y));
                let r = [1.0, u, w, u * u, u * w, w * w];
                for i in 0..6 {
                    for j in 0..6 {
                        a[i][j] += r[i] * r[j];
                    }
                    b[i] += nrm[*k as usize] * r[i];
                }
                span = span.max(nrm[*k as usize].angle_between(z));
            }
            for (i, row) in a.iter_mut().enumerate() {
                row[i] += 1e-3 * ring.len() as f32;
            }
            let flat = std::array::from_fn(|i| a[i / 6][i % 6] as f64);
            let rhs = std::array::from_fn(|k| std::array::from_fn(|i| b[i][k] as f64));
            let Some(cols) = solve_ripple_axes(flat, rhs) else { return 0.0 };
            let (px, py, pz) = (cols[0][0] as f32, cols[1][0] as f32, cols[2][0] as f32);
            let g = Vec3::new(px, py, pz).normalize_or(z).angle_between(z).to_degrees();
            if g > 0.7 && g > 0.22 * span.to_degrees() { g } else { 0.0 }
        })
        .collect();
    // Bad points next to each other form one patch.
    let mut uf = Uf::new(n);
    for v in 0..n {
        if off[v] > 0.0 {
            for k in &near[v] {
                if off[*k as usize] > 0.0 {
                    uf.join(v as u32, *k);
                }
                for q in &near[*k as usize] {
                    if off[*q as usize] > 0.0 {
                        uf.join(v as u32, *q);
                    }
                }
            }
        }
    }
    let mut patch: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for t in 0..m.tris.len() as u32 {
        if let Some(v) = m.tris[t as usize].iter().map(|v| m.weld[*v as usize]).find(|v| off[*v as usize] > 0.0) {
            patch.entry(uf.find(v)).or_default().push(t);
        }
    }
    let mut out = Vec::new();
    for tris in patch.values() {
        let pts: BTreeSet<u32> = tris.iter().flat_map(|t| m.tris[*t as usize]).map(|v| m.weld[v as usize]).filter(|v| off[*v as usize] > 0.0).collect();
        let (at, dir, radius) = spot(m, tris);
        if pts.len() < 10 || radius < 0.012 * m.size {
            continue;
        }
        let mut d: Vec<f32> = pts.iter().map(|v| off[*v as usize]).collect();
        d.sort_by(f32::total_cmp);
        let deg = d[d.len() * 8 / 10];
        let p = m.tri_piece[tris[0] as usize];
        out.push(Issue {
            kind: "ripple",
            part: c.names[p as usize].clone(),
            text: format!("{} is wavy over about {}: its facing wobbles by {deg:.1} degrees, reflections will ripple ({})", c.names[p as usize], len_text(radius * 2.0), at_text(at)),
            weight: (0.25 + deg / 12.0 + radius / m.size).min(0.9),
            at,
            dir,
            radius,
            pieces: vec![p],
        });
    }
    out
}

// Private dedup identity; public Issue fields, --only kinds and JSON
// are unchanged. Different causes need separate actionable reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ShadingSubtype {
    WindingConflict,
    InwardShell,
    DeclaredNormal,
    BackfaceSmear,
    RoundedSmear,
    Faceted,
    Seam,
}

// An authored normal can agree with a backwards-facing triangle. Inspect
// winding separately only on exact-position edge-closed single pieces.
fn closed_winding(c: &Cx) -> Vec<(ShadingSubtype, Issue)> {
    let m = c.m;
    let mut out = Vec::new();
    for (i,p) in m.pieces.iter().enumerate() {
        if !p.edge_closed { continue; }
        let name = &c.names[i];
        if p.winding_conflicts > 0 {
            let k = p.winding_witness;
            let (at,dir,radius) = spot(m,&[k]);
            out.push((ShadingSubtype::WindingConflict, Issue {
                kind: "shading", part: name.clone(),
                text: format!("{name} has inconsistent triangle winding on {} shared edges of an edge-closed piece ({})",p.winding_conflicts,at_text(at)),
                weight: 0.8, at, dir, radius:radius.max(0.03*m.size), pieces:vec![i as u32],
            }));
            continue;
        }
        let mat = &m.mats[p.mat as usize];
        if mat.double_sided || mat.see_through { continue; }
        let o = (p.lo.as_dvec3()+p.hi.as_dvec3())*0.5;
        let mut six = 0.0f64;
        let mut absolute = 0.0f64;
        for &t in &p.tris {
            let [a,b,d] = m.tris[t as usize].map(|v|m.pos[v as usize].as_dvec3()-o);
            let v = a.dot(b.cross(d));
            six += v; absolute += v.abs();
        }
        let span = (p.hi.as_dvec3()-p.lo.as_dvec3()).length();
        // Avoid guessing with singular/near-cancelling or nonfinite sums.
        if !six.is_finite() || !absolute.is_finite() ||
            six >= -(1e-10*absolute).max(1e-12*span.powi(3)) { continue; }
        // A nested AABB is not proof of a cavity, but warrants extra caution.
        let enclosed = m.pieces.iter().enumerate().any(|(j,q)| j!=i && q.lo.cmplt(p.lo).all() && q.hi.cmpgt(p.hi).all());
        let k = p.tris[0];
        let (at,dir,radius)=spot(m,&[k]);
        out.push((ShadingSubtype::InwardShell, Issue {
            kind: "shading", part: name.clone(),
            text: format!("{name} has inward winding (negative signed volume); exterior faces are back-facing, unless deliberately inside-facing{} ({})",
                if enclosed { "; another piece's bounds enclose it, so it may be a cavity" } else { "" },at_text(at)),
            weight: if enclosed {0.3} else {0.6}, at, dir, radius:radius.max(0.03*m.size), pieces:vec![i as u32],
        }));
    }
    out
}

/// Stored shading directions that disagree with the shape.
fn shading(c: &Cx) -> Vec<(ShadingSubtype, Issue)> {
    let m = c.m;
    let small = (0.004 * m.size).powi(2);
    let mut smear: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for (i, t) in m.tris.iter().enumerate() {
        if area_of(m, i as u32) < small * 0.05 || m.tri_n[i] == Vec3::ZERO {
            continue;
        }
        let worst = t.iter().map(|v| m.nrm[*v as usize].dot(m.tri_n[i])).fold(1.0, f32::min);
        if worst < 0.64 {
            smear.entry(m.tri_piece[i]).or_default().push(i as u32);
        }
    }
    let mut out = closed_winding(c);
    // Only an actual emitted smear issue should suppress a seam report.
    let mut reported_smear = BTreeSet::new();
    for (p, t) in &smear {
        let a: f32 = t.iter().map(|t| area_of(m, *t)).sum();
        let pa = m.pieces[*p as usize].area;
        if a < small || a < 0.02 * pa {
            continue;
        }
        reported_smear.insert(*p);
        let worst = t.iter().max_by(|x, y| area_of(m, **x).total_cmp(&area_of(m, **y))).copied().unwrap_or(t[0]);
        let back = m.tris[worst as usize].iter().all(|v| m.nrm[*v as usize].dot(m.tri_n[worst as usize]) < -0.2);
        let (_, dir, radius) = spot(m, &[worst]);
        let at = mid_of(m, worst);
        let what = if back { "is shaded inside out: its shading points into the surface" } else { "is shaded as if its sharp edges were round, so flat faces show dark smears" };
        out.push((if back { ShadingSubtype::BackfaceSmear } else { ShadingSubtype::RoundedSmear }, Issue {
            kind: "shading",
            part: c.names[*p as usize].clone(),
            text: format!("{} {what} ({:.0}% of it, {})", c.names[*p as usize], 100.0 * a / pa, at_text(at)),
            weight: (0.35 + 0.4 * a / pa).min(0.9),
            at,
            dir,
            radius: radius.max(0.03 * m.size),
            pieces: vec![*p],
        }));
    }
    // Edges that should be smooth but have a break in the stored shading.
    let corner = |t: u32, p: Vec3| {
        let v = m.tris[t as usize];
        let k = (0..3).min_by(|a, b| m.pos[v[*a] as usize].distance_squared(p).total_cmp(&m.pos[v[*b] as usize].distance_squared(p))).unwrap_or(0);
        m.nrm[v[k] as usize]
    };
    let mut breaks: BTreeMap<u32, (f32, f32, f32, Vec3, u32, bool)> = BTreeMap::new();
    for e in m.edges.iter().filter(|e| e.t1 != NONE) {
        let (n0, n1) = (m.tri_n[e.t0 as usize], m.tri_n[e.t1 as usize]);
        let bend = n0.dot(n1).clamp(-1.0, 1.0).acos().to_degrees();
        if !(3.0..25.0).contains(&bend) {
            continue;
        }
        let len = e.a.distance(e.b);
        let b = breaks.entry(m.tri_piece[e.t0 as usize]).or_insert((0.0, 0.0, 0.0, Vec3::ZERO, e.t0, true));
        b.0 += len;
        let jump = [e.a, e.b].iter().map(|p| corner(e.t0, *p).dot(corner(e.t1, *p)).clamp(-1.0, 1.0).acos().to_degrees()).fold(0.0, f32::max);
        if jump > 3.0 {
            b.1 += len;
            if jump > b.2 {
                (b.2, b.3, b.4) = (jump, (e.a + e.b) * 0.5, e.t0);
            }
            b.5 &= (jump - bend).abs() < 2.0;
        }
    }
    for (p, (all, bad, jump, at, t, flat)) in breaks {
        let faceted = flat && bad > 0.6 * all;
        if bad < 0.04 * m.size || (!faceted && jump < 12.0) || reported_smear.contains(&p) {
            continue;
        }
        let name = &c.names[p as usize];
        out.push((if faceted { ShadingSubtype::Faceted } else { ShadingSubtype::Seam }, Issue {
            kind: "shading",
            part: name.clone(),
            text: if faceted {
                format!("{name} is curved but shows its flat facets (steps of up to {jump:.0} degrees); give it smooth shading or more sides ({})", at_text(at))
            } else {
                format!("{name} has a visible shading seam where it should run smooth ({} of edge, up to {jump:.0} degrees, {})", len_text(bad), at_text(at))
            },
            weight: if faceted { 0.3 } else { (0.3 + bad / m.size * 0.2).min(0.7) },
            at,
            dir: m.tri_n[t as usize],
            radius: 0.06 * m.size,
            pieces: vec![p],
        }));
    }
    // Do not mistake loader-generated fallback normals for valid authored
    // data. Missing NORMAL is permitted; an unusable declared value is not
    // evidence that the actual exported shading is correct.
    for part in &m.parts {
        if part.unusable_normal_corners == 0 { continue; }
        let t = part.unusable_normal_tri;
        let p = m.tri_piece[t as usize];
        let (at, dir, radius) = spot(m, &[t]);
        out.push((ShadingSubtype::DeclaredNormal, Issue {
            kind: "shading", part: c.names[p as usize].clone(),
            text: format!("{} has {} of {} declared normal corners unusable after reading/transform; Eyes uses fallback normals for inspection ({})",
                part.name, part.unusable_normal_corners, part.declared_normal_corners, at_text(at)),
            weight: (0.6 + 0.2 * (part.unusable_normal_corners as f64 / part.declared_normal_corners as f64) as f32).min(0.8),
            at, dir, radius: radius.max(0.03*m.size), pieces: vec![p],
        }));
    }
    out
}

/// Shared area of two triangles seen along n.
fn shared(m: &Model, a: u32, b: u32, n: Vec3) -> (f32, Vec3, [Vec3; 6], usize) {
    let x = n.any_orthonormal_vector();
    let y = n.cross(x);
    let o = m.pos[m.tris[a as usize][0] as usize];
    let f = |t: u32| m.tris[t as usize].map(|v| Vec2::new((m.pos[v as usize] - o).dot(x), (m.pos[v as usize] - o).dot(y)));
    let mut poly: Vec<Vec2> = f(a).to_vec();
    let mut k = f(b);
    if (k[1] - k[0]).perp_dot(k[2] - k[0]) < 0.0 {
        k.swap(1, 2);
    }
    for i in 0..3 {
        let (p, q) = (k[i], k[(i + 1) % 3]);
        let side = |v: Vec2| (q - p).perp_dot(v - p);
        let mut next = Vec::with_capacity(poly.len() + 1);
        for j in 0..poly.len() {
            let (u, v) = (poly[j], poly[(j + 1) % poly.len()]);
            let (su, sv) = (side(u), side(v));
            if su >= 0.0 {
                next.push(u);
            }
            if (su > 0.0 && sv < 0.0) || (su < 0.0 && sv > 0.0) {
                next.push(u + (v - u) * (su / (su - sv)));
            }
        }
        poly = next;
        if poly.len() < 3 {
            return (0.0, o, [o; 6], 0);
        }
    }
    let area = (1..poly.len() - 1).map(|i| (poly[i] - poly[0]).perp_dot(poly[i + 1] - poly[0])).sum::<f32>().abs() * 0.5;
    let c = poly.iter().sum::<Vec2>() / poly.len() as f32;
    let at = o + x * c.x + y * c.y;
    let mut samples = [at; 6];
    let count = poly.len().min(samples.len());
    for i in 0..count {
        let v = poly[i];
        samples[i] = at.lerp(o + x * v.x + y * v.y, 0.5);
    }
    (area, at, samples, count)
}

/// Two surfaces in the same place fight over the pixels.
fn flicker(c: &Cx) -> Vec<Issue> {
    let m = c.m;
    let bvh = c.bvh();
    let eps = (m.size * 1e-4).clamp(1e-4, 2e-3);
    let hits: Vec<(u32, u32, f32, Vec3, Vec3, f32)> = (0..m.tris.len() as u32)
        .into_par_iter()
        .flat_map_iter(|t| {
            let n = m.tri_n[t as usize];
            let mut v = Vec::new();
            if n == Vec3::ZERO {
                return v.into_iter();
            }
            let p = m.tris[t as usize].map(|v| m.pos[v as usize]);
            let (lo, hi) = (p[0].min(p[1]).min(p[2]) - eps, p[0].max(p[1]).max(p[2]) + eps);
            bvh.touching(m, lo, hi, |o| {
                if o <= t || m.tri_n[o as usize].dot(n) < 0.99995 {
                    return;
                }
                let gap = (m.pos[m.tris[o as usize][0] as usize] - p[0]).dot(n).abs();
                if gap > eps {
                    return;
                }
                let (a, at, samples, count) = shared(m, t, o, n);
                if a > 1e-9 * m.size * m.size {
                    let blocked = |p: Vec3| c.bvh().ray(m, p + n * eps * 2.0, n, 0.01 * m.size, |_| true).is_some();
                    // One covered center does not establish that the overlap
                    // is covered. Interior points can reveal exposed overlap;
                    // all covered is still a heuristic, not a proof.
                    let witness = if !blocked(at) { Some(at) } else {
                        samples[..count].iter().copied().find(|p| !blocked(*p))
                    };
                    if let Some(at) = witness {
                        v.push((m.tri_piece[t as usize], m.tri_piece[o as usize], a, at, n, gap));
                    }
                }
            });
            v.into_iter()
        })
        .collect();
    let mut pairs: BTreeMap<(u32, u32), Vec<(f32, Vec3, Vec3, f32)>> = BTreeMap::new();
    for (a, b, s, at, n, gap) in hits {
        pairs.entry((a.min(b), a.max(b))).or_default().push((s, at, n, gap));
    }
    let mut out = Vec::new();
    for ((a, b), v) in pairs {
        let area: f32 = v.iter().map(|x| x.0).sum();
        if area < (0.006 * m.size).powi(2) {
            continue;
        }
        let (_, at, n, gap) = v.iter().copied().max_by(|x, y| x.0.total_cmp(&y.0)).unwrap();
        let (ma, mb) = (&m.mats[m.pieces[a as usize].mat as usize], &m.mats[m.pieces[b as usize].mat as usize]);
        let alike = ma.color.distance(mb.color) < 0.04 && ma.tex.is_none() && mb.tex.is_none();
        let who = if c.names[a as usize] == c.names[b as usize] { format!("two surfaces of {}", c.names[a as usize]) } else { format!("{} and {}", c.names[a as usize], c.names[b as usize]) };
        out.push(Issue {
            kind: "flicker",
            part: c.names[a as usize].clone(),
            text: format!(
                "{who} potentially overlap ({} apart) over up to {:.0} square cm, with at least one exposed sample; may flicker{} ({})",
                if gap < 1e-5 { "0 mm".into() } else { len_text(gap) },
                area * 1e4,
                if alike { "; both have the same plain color, so it shows little" } else { "" },
                at_text(at)
            ),
            weight: if alike { 0.2 } else { (0.6 + area.sqrt() / m.size).min(1.0) },
            at,
            dir: n,
            radius: (area.sqrt() * 0.8).max(0.03 * m.size),
            pieces: vec![a, b],
        });
    }
    out
}

// Bounded refinement for otherwise unsupported pieces. A positive projected
// overlap on the same plane is geometric contact, not mechanical support.
fn coplanar_held_contact(c: &Cx, group: &[u32], held: &BTreeSet<u32>, roots: &[u32]) -> Option<bool> {
    let m = c.m;
    let eps = (m.size * 1e-7).clamp(1e-7, 1e-5);
    let min_area = 1e-9 * m.size * m.size;
    let mut queries = 0usize;
    let mut pairs = 0usize;
    for &p in group {
        for &t in &m.pieces[p as usize].tris {
            if queries >= 20_000 || pairs >= 20_000 { return None; }
            queries += 1;
            let n = m.tri_n[t as usize];
            if !n.is_finite() || n == Vec3::ZERO { continue; }
            let v = m.tris[t as usize].map(|i| m.pos[i as usize]);
            let (lo, hi) = (v[0].min(v[1]).min(v[2]) - eps, v[0].max(v[1]).max(v[2]) + eps);
            let mut hit = false;
            c.bvh().touching(m, lo, hi, |o| {
                if hit || pairs >= 20_000 { return; }
                pairs += 1;
                let other = m.tri_piece[o as usize];
                if !held.contains(&roots[other as usize]) { return; }
                let nn = m.tri_n[o as usize];
                if !nn.is_finite() || nn.dot(n).abs() < 0.999999 { return; }
                let w = m.tris[o as usize].map(|i| m.pos[i as usize]);
                let close = |d: f32| d.is_finite() && d.abs() <= eps;
                if !w.iter().all(|q| close((*q - v[0]).dot(n))) ||
                   !v.iter().all(|q| close((*q - w[0]).dot(nn))) { return; }
                let area = shared(m, t, o, n).0;
                hit = area.is_finite() && area > min_area;
            });
            if hit { return Some(true); }
            // touching() itself may still traverse its current AABB fully.
            if pairs >= 20_000 { return None; }
        }
    }
    Some(false)
}

/// Pieces that touch nothing that is held.
fn floating(c: &Cx) -> Vec<Issue> {
    let m = c.m;
    let n = m.pieces.len();
    if n < 2 {
        return vec![];
    }
    let bvh = c.bvh();
    let tol = (0.0012 * m.size).clamp(5e-4, 0.02);
    let touch: Vec<Vec<u32>> = (0..n as u32)
        .into_par_iter()
        .map(|p| {
            let pc = &m.pieces[p as usize];
            let other = |t: u32| m.tri_piece[t as usize] != p;
            let mut v = BTreeSet::new();
            for (q, _) in points_on(m, &pc.tris, 400) {
                if let Some((_, t, _)) = bvh.nearest(m, q, tol, other) {
                    v.insert(m.tri_piece[t as usize]);
                }
            }
            // Long pieces run through others without a corner near them.
            for t in pc.tris.iter().step_by((pc.tris.len() / 300).max(1)) {
                let k = m.tris[*t as usize].map(|v| m.pos[v as usize]);
                for i in 0..3 {
                    let d = k[(i + 1) % 3] - k[i];
                    if let Some((_, t)) = bvh.ray(m, k[i], d, 1.0, other) {
                        v.insert(m.tri_piece[t as usize]);
                    }
                }
            }
            v.into_iter().collect()
        })
        .collect();
    let mut uf = Uf::new(n);
    for (p, v) in touch.iter().enumerate() {
        for o in v {
            uf.join(p as u32, *o);
        }
    }
    let mut set: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for p in 0..n as u32 {
        set.entry(uf.find(p)).or_default().push(p);
    }
    let area = |v: &Vec<u32>| v.iter().map(|p| m.pieces[*p as usize].area).sum::<f32>();
    let main = set.iter().max_by(|a, b| area(a.1).total_cmp(&area(b.1))).map(|x| *x.0).unwrap_or(0);
    let held: BTreeSet<u32> = set.iter().filter(|(r, v)| **r == main || v.iter().any(|p| m.pieces[*p as usize].lo.y < m.lo.y + tol)).map(|x| *x.0).collect();
    let root: Vec<u32> = (0..n as u32).map(|p| uf.find(p)).collect();
    // Most of the tree can be irrelevant when only a few pieces are held.
    // The ordinary query remains the exact fallback if the mask will not fit.
    const HELD_MASK_CAP: usize = 8 * 1024 * 1024;
    let held_query = if held.len() < set.len() {
        bvh.held_nearest(m, HELD_MASK_CAP, |t| held.contains(&root[m.tri_piece[t as usize] as usize]))
    } else { None };
    let mut out = Vec::new();
    for (r, v) in &set {
        if held.contains(r) {
            continue;
        }
        let refined_contact = coplanar_held_contact(c, v, &held, &root);
        if refined_contact == Some(true) { continue; }
        let mut gap: Option<(f32, u32, Vec3, Vec3)> = None;
        for p in v {
            for (q, _) in points_on(m, &m.pieces[*p as usize].tris, 200) {
                let max = gap.map_or(m.size, |g| g.0);
                let hit = if let Some(query) = held_query.as_ref() {
                    query.nearest(q, max)
                } else {
                    bvh.nearest(m, q, max, |t| held.contains(&root[m.tri_piece[t as usize] as usize]))
                };
                if let Some((d, t, at)) = hit {
                    gap = Some((d, t, q, at));
                }
            }
        }
        let Some((d, t, q, at)) = gap else { continue };
        let big = v.iter().max_by(|a, b| m.pieces[**a as usize].area.total_cmp(&m.pieces[**b as usize].area)).copied().unwrap_or(v[0]);
        let (lo, hi) = v.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |a, p| (a.0.min(m.pieces[*p as usize].lo), a.1.max(m.pieces[*p as usize].hi)));
        let who = if v.len() == 1 { c.names[big as usize].clone() } else { format!("{} with {} pieces attached to it", c.names[big as usize], v.len() - 1) };
        out.push(Issue {
            kind: "floating",
            part: c.names[big as usize].clone(),
            text: format!("{who} appears to float: no contact found, nearest sampled held point is on {}, {} away ({}){}", c.names[m.tri_piece[t as usize] as usize], len_text(d), at_text(q), if refined_contact.is_none() { "; coplanar contact refinement incomplete" } else { "" }),
            weight: (0.5 + 3.0 * d / m.size + 0.5 * (hi - lo).length() / m.size).min(1.0),
            at: (q + at) * 0.5,
            dir: Vec3::ZERO,
            radius: ((hi - lo).length() * 0.6).max(d * 2.0).max(0.04 * m.size),
            pieces: v.clone(),
        });
    }
    out
}

const SIDES: [(f32, f32); 14] = [
    (0.0, 0.0), (90.0, 0.0), (180.0, 0.0), (270.0, 0.0), (0.0, 90.0), (0.0, -90.0),
    (45.0, 30.0), (135.0, 30.0), (225.0, 30.0), (315.0, 30.0), (45.0, -30.0), (135.0, -30.0), (225.0, -30.0), (315.0, -30.0),
];

fn whole(m: &Model, az: f32, el: f32, px: usize) -> (Cam, usize, usize) {
    let mut cam = Cam::look(m.center(), az, el, 1.0, 0.0, Vec2::ZERO);
    let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
    for i in 0..8 {
        let p = Vec3::new(if i & 1 == 0 { m.lo.x } else { m.hi.x }, if i & 2 == 0 { m.lo.y } else { m.hi.y }, if i & 4 == 0 { m.lo.z } else { m.hi.z });
        let q = cam.project(p).0;
        lo = lo.min(q);
        hi = hi.max(q);
    }
    let s = px as f32 / m.size;
    cam.s = s;
    let (w, h) = (((hi.x - lo.x) * s) as usize + 12, ((hi.y - lo.y) * s) as usize + 12);
    cam.mid = Vec2::new(w as f32, h as f32) * 0.5;
    (cam, w, h)
}

/// Pieces that never show from any side.
fn hidden(c: &Cx) -> Vec<Issue> {
    let m = c.m;
    let bvh = c.bvh();
    let seen: BTreeSet<u32> = SIDES
        .par_iter()
        .flat_map_iter(|(a, e)| {
            let (cam, w, h) = whole(m, *a, *e, 900);
            let b = draw(m, &cam, w, h);
            b.tri.iter().filter(|t| **t != NONE).map(|t| m.tri_piece[*t as usize]).collect::<BTreeSet<u32>>().into_iter()
        })
        .collect();
    let mut out = Vec::new();
    for (i, p) in m.pieces.iter().enumerate() {
        let d = p.hi - p.lo;
        let mut s = d.to_array();
        s.sort_by(f32::total_cmp);
        // Too thin to show at this size anyway.
        if seen.contains(&(i as u32)) || s[1] < 0.004 * m.size {
            continue;
        }
        let q = (p.lo + p.hi) * 0.5;
        let by = bvh.ray(m, q, Vec3::new(0.01, 1.0, 0.013).normalize(), m.size, |t| m.tri_piece[t as usize] != i as u32).map_or(String::new(), |(_, t)| format!(" inside {}", c.names[m.tri_piece[t as usize] as usize]));
        out.push(Issue {
            kind: "hidden",
            part: c.names[i].clone(),
            text: format!("{} ({} across) is sunk{by} and shows from no side ({})", c.names[i], len_text(d.length()), at_text(q)),
            weight: 0.3,
            at: q,
            dir: Vec3::ZERO,
            radius: d.length(),
            pieces: vec![i as u32],
        });
    }
    out
}

// Base-color geometric mean texel density: valid mapped area only.
// Exclude existing degenerate-UV cases handled by the separate stretch test.
fn mapped_density(ar: f32, det: f32) -> Option<f32> {
    if !ar.is_finite() || ar <= 0.0 || !det.is_finite() || det.abs() < 1e-4 { return None; }
    let d = ((det.abs() as f64 * 0.5) / ar as f64).sqrt() as f32;
    if d.is_normal() && d > 0.0 { Some(d) } else { None }
}

fn density_bin(d: f32) -> usize { ((d.to_bits() >> 23) & 255) as usize }

/// A brightness step in a picture as it shows under the paint on top of it: dark paint hides blotches.
fn seen_step(step: f32, paint: [f32; 4]) -> f32 {
    let light = 0.2126 * paint[0] + 0.7152 * paint[1] + 0.0722 * paint[2];
    step * light.clamp(0.0, 1.0).cbrt()
}

/// Repeats that catch the eye, stretched pictures, pictures much coarser than the rest.
fn texture(c: &Cx) -> Vec<Issue> {
    let m = c.m;
    struct Tx {
        blotch: f32,
        busy: f32,
    }
    let info: Vec<Tx> = m
        .texs
        .par_iter()
        .map(|t| {
            let g = 6;
            let mut cell = vec![(0.0f32, 0.0f32); g * g];
            let (mut s, mut s2, mut n) = (0.0, 0.0, 0.0);
            for y in (0..t.h).step_by((t.h / 192).max(1)) {
                for x in (0..t.w).step_by((t.w / 192).max(1)) {
                    let l = lab(t.px[y * t.w + x]).x;
                    s += l;
                    s2 += l * l;
                    n += 1.0;
                    let k = &mut cell[y * g / t.h * g + x * g / t.w];
                    k.0 += l;
                    k.1 += 1.0;
                }
            }
            let v: Vec<f32> = cell.iter().map(|k| k.0 / k.1.max(1.0)).collect();
            let mean = v.iter().sum::<f32>() / v.len() as f32;
            Tx { blotch: v.iter().map(|x| (x - mean).abs()).fold(0.0, f32::max), busy: (s2 / n - (s / n) * (s / n)).max(0.0f32).sqrt() }
        })
        .collect();
    let mut dens: Vec<(u32, f32, f32)> = Vec::new();
    let mut out = Vec::new();
    for (i, p) in m.pieces.iter().enumerate() {
        let Some(tx) = m.mats[p.mat as usize].tex else { continue };
        if info[tx].busy < 1.5 || p.area < (0.02 * m.size).powi(2) {
            continue;
        }
        let t = &m.texs[tx];
        let px = Vec2::new(t.w as f32, t.h as f32);
        let (mut lo, mut hi) = (Vec2::INFINITY, Vec2::NEG_INFINITY);
        let (mut bad, mut dead, mut worst) = (Vec::new(), 0.0, 0.0f32);
        let (mut texels, mut area) = (0.0, 0.0);
        // Positive normal f32 density exponent bins, weighted by world area.
        // Bounded scratch even for very dense meshes; no triangle-sized list.
        let mut density_area = [0.0f64; 256];
        for k in &p.tris {
            let v = m.tris[*k as usize];
            let [a, b, d] = v.map(|x| m.pos[x as usize]);
            let [ua, ub, ud] = v.map(|x| m.uv[x as usize]);
            for u in [ua, ub, ud] {
                lo = lo.min(u);
                hi = hi.max(u);
            }
            let ar = area_of(m, *k);
            let (e, f) = ((ub - ua) * px, (ud - ua) * px);
            let det = e.perp_dot(f);
            area += ar;
            texels += det.abs() * 0.5;
            if let Some(d) = mapped_density(ar, det) {
                density_area[density_bin(d)] += ar as f64;
            }
            if det.abs() < 1e-4 {
                dead += ar;
                bad.push(*k);
                continue;
            }
            // World step per texture pixel along both picture directions.
            let (x, y) = (((b - a) * f.y - (d - a) * e.y) / det, ((d - a) * e.x - (b - a) * f.x) / det);
            let (xx, yy, xy) = (x.length_squared(), y.length_squared(), x.dot(y));
            let r = (((xx - yy) * 0.5).powi(2) + xy * xy).sqrt();
            let ratio = (((xx + yy) * 0.5 + r) / ((xx + yy) * 0.5 - r).max(1e-20)).sqrt();
            if ratio > 2.5 {
                bad.push(*k);
                worst = worst.max(ratio);
            }
        }
        let ba: f32 = bad.iter().map(|k| area_of(m, *k)).sum();
        let name = &c.names[i];
        if ba > 0.06 * p.area && ba > (0.03 * m.size).powi(2) {
            let big = bad.iter().copied().max_by(|a, b| area_of(m, *a).total_cmp(&area_of(m, *b))).unwrap();
            let (at, dir, radius) = spot(m, &[big]);
            let what = if dead > 0.5 * ba { "has no texture position on it: one pixel is smeared over it".to_string() } else { format!("is stretched up to {:.0} times longer one way than the other", worst.min(999.0)) };
            out.push(Issue {
                kind: "stretch",
                part: name.clone(),
                text: format!("the texture on {name} {what}, over {:.0}% of it ({})", 100.0 * ba / p.area, at_text(at)),
                weight: (0.35 + 0.3 * ba / p.area + 0.15 * ba.sqrt() / m.size).min(0.85),
                at,
                dir,
                radius: radius.max(0.05 * m.size),
                pieces: vec![i as u32],
            });
        }
        if area > 0.0 && texels > 0.0 {
            dens.push((i as u32, (texels / area).sqrt(), area));
        }
        // Existing aggregate can hide a coarse UV island on the very same
        // connected piece. Use the lower edge of the area-weighted median
        // exponent bucket as a conservative comparison, not an exact median.
        let total = density_area.iter().sum::<f64>();
        let mut cumulative = 0.0;
        let median = density_area.iter().position(|a| {
            cumulative += a;
            total > 0.0 && cumulative >= 0.5 * total
        });
        if let Some(b) = median.filter(|&b| b > 2 && density_area[..b - 2].iter().any(|a| *a > 0.0)) {
            let lower = f32::from_bits((b as u32) << 23);
            let threshold = 0.25 * lower;
            let mut low_area = 0.0f64;
            let mut witness: Option<(u32, f32, f32)> = None;
            for &k in &p.tris {
                let ar = area_of(m, k);
                let [u,v,w] = m.tris[k as usize].map(|i|m.uv[i as usize]);
                let det = ((v-u)*px).perp_dot((w-u)*px);
                if let Some(d) = mapped_density(ar, det).filter(|d| *d < threshold) {
                    low_area += ar as f64;
                    if witness.is_none_or(|(_, a, _)| ar > a) { witness = Some((k, ar, d)); }
                }
            }
            let share = (low_area / p.area as f64) as f32;
            if share > 0.06 && low_area > (0.03*m.size).powi(2) as f64 {
                if let Some((k, _, d)) = witness {
                    let ratio = lower as f64 / d as f64;
                    let (at, dir, radius) = spot(m, &[k]);
                    out.push(Issue {
                        kind: "stretch", part: name.clone(),
                        text: format!("the texture on {name} has much coarser UV density on {:.0}% of this piece; this sampled region is at least {:.0} times coarser than the area-weighted mapped median (may be intentional) ({})", 100.0*share, ratio.floor(), at_text(at)),
                        weight: (0.4 + 0.4*share + 0.05*(ratio.log2() as f32).min(3.0)).min(0.8),
                        at, dir, radius: radius.max(0.05*m.size), pieces: vec![i as u32],
                    });
                }
            }
        }
        // Full address-period spans, not the count of partially covered tiles.
        // Mirror has period 2 in UV space; clamp has no periodic repeat.
        let wraps = m.mats[p.mat as usize].wrap;
        let cycles = |span: f32, wrap| match wrap {
            gltf::texture::WrappingMode::Repeat => span,
            gltf::texture::WrappingMode::MirroredRepeat => span * 0.5,
            gltf::texture::WrappingMode::ClampToEdge => 0.0,
        };
        let times = cycles(hi.x - lo.x, wraps[0]).max(cycles(hi.y - lo.y, wraps[1]));
        let blotch = seen_step(info[tx].blotch, m.mats[p.mat as usize].base);
        if times > 3.5 && blotch > 2.2 && p.area > (0.08 * m.size).powi(2) {
            let big = p.tris.iter().copied().max_by(|a, b| area_of(m, *a).total_cmp(&area_of(m, *b))).unwrap();
            let (_, dir, _) = spot(m, &[big]);
            out.push(Issue {
                kind: "repeat",
                part: name.clone(),
                text: format!("the texture on {name} repeats {times:.0} times and has blotches that make the repeat visible (brightness step {blotch:.0} of 100)"),
                weight: (0.2 + blotch / 40.0 + times / 100.0).min(0.7),
                at: mid_of(m, big),
                dir,
                radius: (p.hi - p.lo).length() * 0.4,
                pieces: vec![i as u32],
            });
        }
    }
    // Texture pixels per meter against the bulk of the model.
    let mut v = dens.clone();
    v.sort_by(|a, b| a.1.total_cmp(&b.1));
    let total: f32 = v.iter().map(|x| x.2).sum();
    let mut run = 0.0;
    let typical = v.iter().find(|x| {
        run += x.2;
        run >= total * 0.5
    });
    if let Some((_, mid, _)) = typical {
        for (p, d, a) in &dens {
            if *d < mid / 4.0 && *a > (0.05 * m.size).powi(2) {
                let pc = &m.pieces[*p as usize];
                let (at, dir, _) = spot(m, &pc.tris);
                out.push(Issue {
                    kind: "stretch",
                    part: c.names[*p as usize].clone(),
                    text: format!("the texture on {} is {:.0} times coarser than on the rest and will look blurred", c.names[*p as usize], mid / d),
                    weight: 0.4,
                    at,
                    dir,
                    radius: (pc.hi - pc.lo).length() * 0.5,
                    pieces: vec![*p],
                });
            }
        }
    }
    out
}

/// Large areas with no edge, seam or pattern while the rest has them.
fn blank(c: &Cx) -> Vec<Issue> {
    let m = c.m;
    let views: Vec<(Vec<(u32, f32, Vec3)>, f32, f32)> = SIDES[..10]
        .par_iter()
        .filter(|s| s.1 >= 0.0)
        .map(|(a, e)| {
            let (cam, w, h) = whole(m, *a, *e, 420);
            let b = draw(m, &cam, w, h);
            let mut on = vec![false; w * h];
            for s in edges(m, &cam, &b, 1.0, true) {
                on[s.q.y as usize * w + s.q.x as usize] = true;
            }
            let light: Vec<f32> = (0..w * h)
                .map(|i| {
                    if b.tri[i] == NONE {
                        return -99.0;
                    }
                    let (_, uv, mat) = surface(m, &cam, b.tri[i], Vec2::new((i % w) as f32 + 0.5, (i / w) as f32 + 0.5), b.depth[i]);
                    lab_lin(crate::raster::albedo(m, mat, uv)).x
                })
                .collect();
            for y in 1..h - 1 {
                for x in 1..w - 1 {
                    let i = y * w + x;
                    if (light[i + 1] - light[i]).abs() > 2.5 || (light[i + w] - light[i]).abs() > 2.5 {
                        on[i] = true;
                    }
                }
            }
            let d = distance(&on, w, h);
            let mut best: BTreeMap<u32, (f32, usize)> = BTreeMap::new();
            let (mut sum, mut n) = (0.0, 0.0);
            for i in 0..w * h {
                if b.tri[i] == NONE {
                    continue;
                }
                sum += d[i];
                n += 1.0;
                let k = best.entry(m.tri_piece[b.tri[i] as usize]).or_insert((0.0, i));
                if d[i] > k.0 {
                    *k = (d[i], i);
                }
            }
            let v = best.into_iter().map(|(p, (r, i))| (p, r / cam.s, cam.point(Vec2::new((i % w) as f32 + 0.5, (i / w) as f32 + 0.5), b.depth[i]))).collect();
            (v, sum / cam.s, n)
        })
        .collect();
    let typical = views.iter().map(|v| v.1).sum::<f32>() / views.iter().map(|v| v.2).sum::<f32>().max(1.0);
    let mut big: BTreeMap<u32, (f32, Vec3, Vec3)> = BTreeMap::new();
    for ((v, _, _), (a, e)) in views.iter().zip(SIDES[..10].iter().filter(|s| s.1 >= 0.0)) {
        for (p, r, at) in v {
            if *r > big.get(p).map_or(0.0, |x| x.0) {
                big.insert(*p, (*r, *at, Cam::look(Vec3::ZERO, *a, *e, 1.0, 0.0, Vec2::ZERO).back()));
            }
        }
    }
    big.into_iter()
        .filter(|(p, (r, _, _))| *r > 0.055 * m.size && *r > 3.0 * typical && !m.mats[m.pieces[*p as usize].mat as usize].see_through)
        .map(|(p, (r, at, dir))| Issue {
            kind: "blank",
            part: c.names[p as usize].clone(),
            text: format!("{} has an empty area about {} across with no edge, seam or pattern, {:.0} times emptier than the rest ({})", c.names[p as usize], len_text(r * 2.0), r / typical.max(1e-6), at_text(at)),
            weight: (0.15 + 2.0 * r / m.size).min(0.6),
            at,
            dir,
            radius: r * 1.3,
            pieces: vec![p],
        })
        .collect()
}

/// How far piece `b` is from being the mirror image of piece `a`, both by box and area, or None when it
/// is some other thing: on the same side, across the middle, elsewhere or of another shape.
fn off_mirror(a: (Vec3, Vec3), area_a: f32, b: (Vec3, Vec3), area_b: f32, x: f32, tol: f32, size: f32) -> Option<f32> {
    let ((mid_a, mid_b), (big_a, big_b)) = (((a.0 + a.1) * 0.5, (b.0 + b.1) * 0.5), (a.1 - a.0, b.1 - b.0));
    let across = |v: (Vec3, Vec3)| v.0.x < x - tol && v.1.x > x + tol;
    if (mid_a.x - x) * (mid_b.x - x) >= 0.0 || across(b) {
        return None;
    }
    let ratio = (area_b / area_a.max(1e-12)).ln().abs();
    let off = mid_b.distance(Vec3::new(2.0 * x - mid_a.x, mid_a.y, mid_a.z));
    let bigger = (big_b - big_a).abs();
    let copy = ratio < 0.05 && bigger.max_element() < tol * 0.5;
    let alike = ratio < 0.45 && bigger.cmple((big_a.max(big_b) * 0.35).max(Vec3::splat(2.0 * tol))).all();
    let reach = if copy { 0.12 * size } else { (0.35 * big_a.length()).max(4.0 * tol).min(0.12 * size) };
    ((copy || alike) && off < reach).then_some(off + bigger.length())
}

/// Left against right on things that are nearly the same on both sides.
fn symmetry(c: &Cx) -> Vec<Issue> {
    let m = c.m;
    let tol = 0.004 * m.size;
    let flip = |p: Vec3, x: f32| Vec3::new(2.0 * x - p.x, p.y, p.z);
    let boxes: Vec<(Vec3, Vec3)> = m.pieces.iter().map(|p| (p.lo, p.hi)).collect();
    let total: f32 = m.pieces.iter().map(|p| p.area).sum();
    let twins = |x: f32| -> (f32, Vec<Option<u32>>) {
        let v: Vec<Option<u32>> = (0..m.pieces.len())
            .into_par_iter()
            .map(|i| {
                let (a, b) = (flip(boxes[i].0, x), flip(boxes[i].1, x));
                let (lo, hi) = (a.min(b), a.max(b));
                (0..m.pieces.len() as u32)
                    .filter(|j| (m.pieces[*j as usize].area / m.pieces[i].area.max(1e-12) - 1.0).abs() < 0.05)
                    .map(|j| (j, (boxes[j as usize].0 - lo).abs().max((boxes[j as usize].1 - hi).abs()).max_element()))
                    .filter(|x| x.1 < tol)
                    .min_by(|x, y| x.1.total_cmp(&y.1))
                    .map(|x| x.0)
            })
            .collect();
        let s = v.iter().zip(&m.pieces).filter(|(t, _)| t.is_some()).map(|(_, p)| p.area).sum::<f32>() / total.max(1e-12);
        (s, v)
    };
    if m.pieces.len() > 6000 {
        return vec![];
    }
    let (mut x, mut best) = (0.0, twins(0.0));
    let cx = m.center().x;
    if best.0 < 0.95 && cx.abs() > tol * 0.25 {
        let t = twins(cx);
        if t.0 > best.0 + 0.02 {
            (x, best) = (cx, t);
        }
    }
    let (share, twin) = best;
    if share < 0.55 {
        return vec![];
    }
    // The slow part, side by side: how far the surface of a piece is from the one it should mirror, itself
    // for a piece on the middle line. A tree per piece, since the one of the whole model leads through
    // everything that lies in between.
    let middle = middles(m);
    let furthest: Vec<(f32, Vec3)> = (0..m.pieces.len())
        .into_par_iter()
        .map(|i| {
            let (lo, hi) = boxes[i];
            let (of, points, none) = match twin[i] {
                Some(j) if j as usize >= i => (j as usize, 3000, 0.2 * m.size),
                None if lo.x < x && hi.x > x && ((lo.x + hi.x) * 0.5 - x).abs() <= tol * 0.5 => (i, 2000, 0.0),
                _ => return (0.0, Vec3::ZERO),
            };
            let tris = &m.pieces[of].tris;
            let tree = (!tris.is_empty()).then(|| Bvh::of(m, &middle, tris.to_vec()));
            let mut worst = (0.0, Vec3::ZERO);
            for (q, _) in points_on(m, &m.pieces[i].tris, points) {
                let d = tree.as_ref().and_then(|t| t.nearest(m, flip(q, x), 0.2 * m.size, |_| true)).map_or(none, |r| r.0);
                if d > worst.0 {
                    worst = (d, q);
                }
            }
            worst
        })
        .collect();
    let mut out = Vec::new();
    let mut used = BTreeSet::new();
    for i in 0..m.pieces.len() {
        let p = &m.pieces[i];
        let (lo, hi) = boxes[i];
        let mid = (lo + hi) * 0.5;
        let name = &c.names[i];
        let radius = (hi - lo).length() * 0.7;
        let mut push = |text: String, weight: f32, at: Vec3, radius: f32, pieces: Vec<u32>| {
            out.push(Issue { kind: "symmetry", part: name.clone(), text, weight, at, dir: Vec3::ZERO, radius, pieces });
        };
        if let Some(j) = twin[i] {
            let o = &m.pieces[j as usize];
            let (ca, cb) = (m.mats[p.mat as usize].color, m.mats[o.mat as usize].color);
            if (j as usize) > i && ca.distance(cb) > 0.12 {
                push(format!("{name} is {} but its twin {} on the other side is {}", hex(ca), c.names[j as usize], hex(cb)), 0.35, mid, radius, vec![i as u32, j]);
            }
            // Same box: compare the surfaces themselves.
            if j as usize >= i {
                let worst = furthest[i];
                if worst.0 > 0.006 * m.size {
                    push(format!("{name} is not the same left and right: up to {} difference ({})", len_text(worst.0), at_text(worst.1)), (0.3 + 6.0 * worst.0 / m.size).min(0.8), worst.1, radius * 0.6, vec![i as u32]);
                }
            }
            continue;
        }
        if used.contains(&i) || p.area < (0.02 * m.size).powi(2) {
            continue;
        }
        // A piece on the middle line, a little off it?
        if lo.x < x && hi.x > x {
            let d = mid.x - x;
            if d.abs() > tol * 0.5 && d.abs() < 0.25 * (hi.x - lo.x) {
                push(format!("{name} sits {} off the middle, to the {}", len_text(d), if d > 0.0 { "left (+x)" } else { "right (-x)" }), 0.35, mid, radius, vec![i as u32]);
            } else if d.abs() <= tol * 0.5 {
                let worst = furthest[i];
                if worst.0 > tol {
                    push(format!("{name} is not the same left and right: up to {} difference ({})", len_text(worst.0), at_text(worst.1)), 0.4, worst.1, radius * 0.6, vec![i as u32]);
                }
            }
            continue;
        }
        let want = flip(mid, x);
        // The other one stands where the mirror image would, on the other side, and looks much like it.
        // Two copies of one shape may be further apart than two shapes that only resemble each other.
        let near = (0..m.pieces.len())
            .filter(|j| *j != i && twin[*j].is_none() && !used.contains(j))
            .filter_map(|j| off_mirror(boxes[i], p.area, boxes[j], m.pieces[j].area, x, tol, m.size).map(|off| (j, off)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        match near {
            Some((j, _)) => {
                used.insert(j);
                let d = (boxes[j].0 + boxes[j].1) * 0.5 - want;
                let s = (boxes[j].1 - boxes[j].0) - (hi - lo);
                let mut say = Vec::new();
                for (v, plus, minus) in [(d.y, "higher", "lower"), (d.z, "further forward", "further back"), (if want.x > x { d.x } else { -d.x }, "further out", "further in")] {
                    if v.abs() > tol * 0.5 {
                        say.push(format!("{} {}", len_text(v), if v > 0.0 { plus } else { minus }));
                    }
                }
                for (v, plus, minus) in [(s.x, "wider", "narrower"), (s.y, "taller", "lower in height"), (s.z, "longer", "shorter")] {
                    if v.abs() > tol * 0.5 {
                        say.push(format!("{} {}", len_text(v), if v > 0.0 { plus } else { minus }));
                    }
                }
                let off = d.length() + s.length();
                push(
                    format!("{} is not the mirror image of {name}: it is {}", c.names[j], if say.is_empty() { "shaped differently".into() } else { say.join(", ") }),
                    (0.4 + 5.0 * off / m.size).min(0.85),
                    (boxes[j].0 + boxes[j].1) * 0.5,
                    radius,
                    vec![j as u32, i as u32],
                );
            }
            None => push(format!("{name} is only on one side, the other side has no such piece ({}); fine if that is wanted", at_text(mid)), 0.12, mid, radius, vec![i as u32]),
        }
    }
    out
}

/// A picture of the spot from the side where it shows best.
fn close_up(m: &Model, i: &Issue) -> crate::image::Img {
    let r = i.radius.clamp(0.02 * m.size, 0.6 * m.size);
    let view = |back: Vec3, px: f32, w: usize, h: usize| {
        let el = back.y.clamp(-1.0, 1.0).asin().to_degrees();
        let az = if back.y.abs() > 0.999 { 0.0 } else { back.x.atan2(back.z).to_degrees() };
        Cam::look(i.at, az, el, px / (2.6 * r), 0.0, Vec2::new(w as f32, h as f32) * 0.5)
    };
    let mut best = (f32::MIN, Vec3::new(0.5, 0.4, 0.75).normalize());
    for a in 0..12 {
        for e in [-25.0f32, 10.0, 35.0, 70.0] {
            let b = Mat3::from_rotation_y((a as f32 * 30.0 + 15.0).to_radians()) * Mat3::from_rotation_x(-e.to_radians()) * Vec3::Z;
            let cam = view(b, 60.0, 80, 60);
            let d = draw(m, &cam, 80, 60);
            let mut seen = 0.0;
            for y in 0..60 {
                for x in 0..80 {
                    let t = d.tri[y * 80 + x];
                    if t != NONE && i.pieces.contains(&m.tri_piece[t as usize]) {
                        let off = Vec2::new(x as f32 - 40.0, y as f32 - 30.0).length() / 50.0;
                        seen += 1.0 - 0.7 * off;
                    }
                }
            }
            let score = seen / 4800.0 + 0.45 * i.dir.dot(b) - if e < 0.0 { 0.06 } else { 0.0 };
            if score > best.0 {
                best = (score, b);
            }
        }
    }
    let (w, h) = (480, 360);
    let cam = view(best.1, 360.0, w, h);
    let tint = matches!(i.kind, "floating" | "hidden" | "symmetry" | "flicker");
    let first = i.pieces.first().copied();
    let mark = move |p: u32| tint && Some(p) == first;
    let mut o = picture(m, &Look { cam, w, h, mark: &mark });
    let ring = 360.0 / 2.6 * (i.radius / r).min(1.0);
    for k in 0..720 {
        let a = k as f32 * std::f32::consts::PI / 360.0;
        o.dot(w as f32 * 0.5 + ring * a.cos(), h as f32 * 0.5 + ring * a.sin(), 0.8, [225, 45, 35]);
    }
    o
}

const KINDS: [&str; 9] = ["ripple", "shading", "flicker", "floating", "hidden", "repeat", "stretch", "blank", "symmetry"];
const PICTURES: usize = 16;

fn picture_name(n: usize, kind: &str) -> String {
    format!("{:02}-{kind}.png", n + 1)
}

/// All possible reports and close-ups. The MCP host reserves these destinations
/// before starting the child, which chooses the actual findings and their order.
pub fn output_names() -> impl Iterator<Item = String> {
    ["look.json".into(), "look.txt".into()].into_iter()
        .chain((0..PICTURES).flat_map(|n| KINDS.map(|kind| picture_name(n, kind))))
}

pub fn run(a: &[String]) -> i32 {
    display(go(a))
}

pub fn go(a: &[String]) -> Result<Output, String> {
    let t0 = Instant::now();
    let a = args(a, &["--only"], &["--json"], HELP)?;
    let only: Vec<String> = a.map.get("only").map(|s| s.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default();
    if let Some(k) = only.iter().find(|k| !KINDS.contains(&k.as_str())) {
        return Err(format!("--only {k}: the kinds are {}", KINDS.join(", ")));
    }
    let m = scene::load(&a.file)?;
    let found = look(&m, &only);
    let mut files = vec![None; found.len()];
    let mut staged = Vec::new();
    if let Some(o) = a.map.get("out") {
        let dir = Path::new(o);
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot make folder {o}: {e}"))?;
        let made: Vec<Result<_, String>> = found
            .par_iter()
            .take(PICTURES)
            .enumerate()
            .map(|(n, i)| {
                let f = dir.join(picture_name(n, i.kind));
                let picture = close_up(&m, i).stage(&f)?;
                Ok((f.display().to_string(), picture))
            })
            .collect();
        for (i, f) in made.into_iter().enumerate() {
            let (path, picture) = f?;
            files[i] = Some(path);
            staged.push(picture);
        }
    }
    let grade = |w: f32| if w >= SERIOUS { "serious" } else if w >= 0.25 { "visible" } else { "minor" };
    let bad = found.iter().any(|i| i.weight >= SERIOUS);
    let mut t = String::new();
    for n in &m.notes {
        t += &format!("Note: {n}\n");
    }
    t += &match found.len() {
        0 => "Nothing found.\n".to_string(),
        n => format!("{n} things to look at, worst first:\n"),
    };
    for (n, (i, f)) in found.iter().zip(&files).enumerate() {
        t += &format!("{:2}. [{} {}] {}\n", n + 1, grade(i.weight), i.kind, i.text);
        if let Some(f) = f {
            t += &format!("    picture: {f}\n");
        }
    }
    let rows: Vec<Value> = found
        .iter()
        .zip(&files)
        .map(|(i, f)| json!({"kind": i.kind, "part": i.part, "text": i.text, "grade": grade(i.weight), "weight": i.weight, "at": [i.at.x, i.at.y, i.at.z], "picture": f}))
        .collect();
    let v = json!({"found": rows, "notes": m.notes, "fine_print": m.fine_print, "ms": (t0.elapsed().as_secs_f64() * 1000.0).round()});
    if let Some(o) = a.map.get("out") {
        // A partial set of close-ups could make earlier findings point
        // at the wrong geometry. Prepare both reports before publishing.
        let stage = |n: &str, s: &str| reze_files::staged(Path::new(o).join(n), s).map_err(|e| format!("cannot write {n}: {e}"));
        staged.push(stage("look.txt", &t)?);
        staged.push(stage("look.json", &serde_json::to_string_pretty(&v).unwrap_or_default())?);
        for file in staged {
            file.done().map_err(|e| format!("cannot publish close-ups in {o}: {e}"))?;
        }
    }
    let text = (!a.map.contains_key("json")).then(|| format!("{t}Took {:.2} s\n", t0.elapsed().as_secs_f64()));
    Ok(Output { code: if bad { 3 } else { 0 }, json: v, text })
}

/// Solve the same six-variable normal equations for all three normal axes.
/// Shares elimination, but retains the scalar solver's pivot ties, arithmetic
/// order and per-axis back substitution. No heap allocation is needed.
fn solve_ripple_axes(mut a: [f64;36], mut b: [[f64;6];3]) -> Option<[[f64;6];3]> {
    const N: usize = 6;
    for i in 0..N {
        let p = (i..N).max_by(|x,y| a[x*N+i].abs().total_cmp(&a[y*N+i].abs()))?;
        if a[p*N+i].abs() < 1e-14 { return None; }
        if p != i {
            for c in 0..N { a.swap(p*N+c,i*N+c); }
            for v in &mut b { v.swap(p,i); }
        }
        for r in i+1..N {
            let f=a[r*N+i]/a[i*N+i];
            if f != 0.0 {
                for c in i..N { a[r*N+c] -= f*a[i*N+c]; }
                for v in &mut b { v[r] -= f*v[i]; }
            }
        }
    }
    for i in (0..N).rev() {
        for v in &mut b {
            for c in i+1..N { v[i] -= a[i*N+c]*v[c]; }
            v[i] /= a[i*N+i];
        }
    }
    b.iter().flatten().all(|v|v.is_finite()).then_some(b)
}

#[cfg(test)]
mod ripple_solve_axes_tests {
    use super::*;
    fn verify(a:[f64;36],b:[[f64;6];3]) {
        let mut st=[[0.0f64;6];3]; let mut any_none=false;
        for k in 0..3 {
            if let Some(v)=crate::solve::solve_sym(a.to_vec(),b[k].to_vec()) { st[k]=v.try_into().unwrap(); }
            else { any_none=true; }
        }
        let c=solve_ripple_axes(a,b);
        assert_eq!((!any_none).then_some(st.map(|v|v.map(f64::to_bits))),c.map(|r|r.map(|v|v.map(f64::to_bits))));
    }
    #[test]
    fn dark_paint_hides_blotches_and_white_paint_does_not() {
        assert_eq!(super::seen_step(4.0, [1.0; 4]), 4.0);
        let dark = super::seen_step(4.0, [0.087, 0.054, 0.035, 1.0]);
        assert!((1.4..1.7).contains(&dark), "{dark}");
        assert_eq!(super::seen_step(4.0, [0.0, 0.0, 0.0, 1.0]), 0.0);
    }

    #[test]
    fn singular_ties_nonfinite_and_mixed_cases() {
        let b=[[0.0,-0.0,1.0,-1.0,3.0,2.0],[1.0,2.0,3.0,4.0,5.0,6.0],[-1.0,-2.0,-3.0,-4.0,-5.0,-6.0]];
        verify([0.0;36],b);
        let mut id=[0.0;36]; for i in 0..6 { id[i*6+i]=1.0; }
        verify(id,b);
        let mut a=id; a[0]=1e-20; verify(a,b);
        a=id; a[0]=1.0; a[6]=-1.0; verify(a,b);
        a=id; a[1]=f64::NAN; verify(a,b);
        let mut bad=b; bad[1][3]=f64::INFINITY; verify(id,bad);
        let mut rng=0x723bcbaa1b423feeu64;
        let mut rnd=|| {rng^=rng<<13; rng^=rng>>7; rng^=rng<<17; ((rng>>32) as i32) as f64 / 2147483648.0};
        for _ in 0..2000 {
            let a=std::array::from_fn(|_|rnd());
            let b=std::array::from_fn(|_|std::array::from_fn(|_|rnd()));
            verify(a,b);
        }
    }
}

#[cfg(test)]
mod selective_bvh_tests {
    use super::*;
    fn only(a:&[&str])->Vec<String> { a.iter().map(|x|x.to_string()).collect() }
    #[test]
    fn requested_spatial_stage_is_conservative_and_stretch_alias_preserved() {
        assert!(needs_spatial_bvh(&[],1));
        for k in ["ripple","shading","repeat","stretch","blank","unknown"] {
            assert!(!needs_spatial_bvh(&only(&[k]),10));
        }
        for k in ["flicker","hidden","floating","symmetry"] {
            assert!(needs_spatial_bvh(&only(&[k]),10));
        }
        assert!(needs_spatial_bvh(&only(&["ripple","flicker"]),10));
        assert!(!needs_spatial_bvh(&only(&["ripple","floating"]),1));
        assert!(!needs_spatial_bvh(&only(&["symmetry","blank"]),6001));
        assert!(needs_spatial_bvh(&only(&["symmetry"]),6000));
        assert!(want_check(&only(&["stretch"]),"repeat"));
        assert!(!want_check(&only(&["repeat"]),"stretch"));
    }
}

// Keep one scratch list per Rayon job, not a fresh allocation per vertex.
// The neighbor set and its ascending order are identical to the old clone.
#[inline]
fn fill_ripple_ring(near: &[Vec<u32>], v: usize, ring: &mut Vec<u32>) {
    ring.clear();
    ring.extend_from_slice(&near[v]);
    for k in &near[v] {
        ring.extend(&near[*k as usize]);
    }
    ring.sort_unstable();
    ring.dedup();
    ring.retain(|k| *k as usize != v);
}

#[cfg(test)]
mod ripple_ring_reuse_tests {
    use super::*;
    fn old(near: &[Vec<u32>], v: usize) -> Vec<u32> {
        let mut ring: Vec<u32> = near[v].clone();
        for k in &near[v] {
            ring.extend(&near[*k as usize]);
        }
        ring.sort_unstable();
        ring.dedup();
        ring.retain(|k| *k as usize != v);
        ring
    }

    #[test]
    fn reused_scratch_matches_sorted_unique_stock_rings() {
        let near = vec![vec![1, 2, 2, 0], vec![0, 3, 4], vec![4, 1, 0], vec![], vec![4, 3, 2, 1]];
        let mut scratch = vec![999, 1000, 999];
        for v in [0, 3, 4, 1, 2, 0, 3] {
            fill_ripple_ring(&near, v, &mut scratch);
            assert_eq!(scratch, old(&near, v));
        }
        // Indexed collection must preserve input vertex order even for many jobs.
        let indices: Vec<usize> = (0..8192).map(|k| k % near.len()).collect();
        let want: Vec<_> = indices.iter().map(|v| old(&near, *v)).collect();
        let got: Vec<_> = indices.par_iter().map_init(Vec::<u32>::new, |ring, v| {
            fill_ripple_ring(&near, *v, ring);
            ring.clone() // Test output only, not part of the production path.
        }).collect();
        assert_eq!(got, want);
    }
}

#[cfg(test)]
mod mirror_tests {
    use super::*;

    #[test]
    fn only_a_like_piece_on_the_other_side_is_a_pair() {
        let at = |x: f32, y: f32, z: f32, w: f32, h: f32, d: f32| (Vec3::new(x - w / 2.0, y - h / 2.0, z - d / 2.0), Vec3::new(x + w / 2.0, y + h / 2.0, z + d / 2.0));
        let area = |b: (Vec3, Vec3)| { let s = b.1 - b.0; 2.0 * (s.x * s.y + s.y * s.z + s.z * s.x) };
        let pair = |a, b| off_mirror(a, area(a), b, area(b), 0.0, 0.02, 6.0).is_some();
        let lamp = at(0.8, 0.9, 2.5, 0.3, 0.2, 0.1);
        assert!(pair(lamp, at(-0.8, 0.95, 2.5, 0.3, 0.2, 0.1)), "a little higher");
        assert!(pair(lamp, at(-0.8, 0.9, 2.5, 0.36, 0.2, 0.1)), "a little wider");
        assert!(pair(lamp, at(-0.8, 0.9, 2.1, 0.3, 0.2, 0.1)), "a copy that slid back");
        assert!(!pair(lamp, at(0.7, 0.9, 2.5, 0.3, 0.2, 0.1)), "on the same side");
        assert!(!pair(lamp, at(0.0, 0.9, 2.5, 0.3, 0.2, 0.1)), "across the middle");
        assert!(!pair(lamp, at(-0.8, 0.9, 2.5, 0.05, 0.6, 0.12)), "another shape");
        assert!(!pair(lamp, at(-0.8, 0.9, 1.5, 0.3, 0.2, 0.1)), "far from where it belongs");
    }
}
