//! Random cuts and bevels in mixed order, some on bodies that are folded to begin with. After every
//! step the shape is closed, finite and no more folded than before; otherwise the step was refused.
use glam::DVec3;
use reze_geom::{bevel::bevel_mesh, csg::boolean_csg, eval_geom_op};
use reze_ops::BooleanOp;
use reze_types::MeshData;
use serde_json::{json, Value};
use std::collections::HashMap;

fn mix(h: u64, x: u64) -> u64 {
    let m = ((h ^ x) as u128).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
    (m ^ (m >> 64)) as u64 ^ h.rotate_left(23)
}
struct Rng(u64);
impl Rng {
    fn n(&mut self, n: u64) -> u64 {
        self.0 = mix(self.0, 77);
        (self.0 >> 20) % n
    }
    fn f(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * (self.n(1 << 20) as f64 / (1u64 << 20) as f64)
    }
}

fn build(v: Value) -> MeshData {
    eval_geom_op(&serde_json::from_value(v).unwrap(), true).unwrap().0
}
fn cube(w: f64, h: f64, d: f64) -> MeshData {
    build(json!({"op": "box", "w": w, "h": h, "d": d}))
}
fn shape(k: u64, r: &mut Rng) -> MeshData {
    let (x, y, z) = (r.f(0.4, 1.6), r.f(0.4, 1.6), r.f(0.4, 1.6));
    let segs = 8 + 2 * r.n(9);
    let lathe = |top: f64| {
        json!({"op": "lathe", "profile": [[0, 0], [x / 2.0, 0], [top, y], [0, y]],
            "angle": std::f64::consts::TAU, "segs": segs})
    };
    match k {
        0 => cube(x, y, z),
        1 => build(json!({"op": "cylinder", "r": x / 2.0, "h": y, "segs": segs})),
        2 => build(lathe(if r.n(3) == 0 { 0.0 } else { z / 4.0 })),
        3 => build(json!({"op": "sphere", "r": x / 2.0, "segs": segs})),
        _ => build(json!({"op": "torus", "major_r": x / 2.0 + 0.2, "minor_r": z / 8.0, "maj_segs": segs + 4, "min_segs": 8})),
    }
}
fn place(m: &mut MeshData, r: &mut Rng, reach: f64) {
    let turn = [r.f(0.0, 6.28), r.f(0.0, 6.28), r.f(0.0, 6.28)];
    let to = [r.f(-reach, reach), r.f(-reach, reach), r.f(-reach, reach)];
    let rotate = |p: &mut [f32; 3], to: [f64; 3]| {
        let mut v = p.map(f64::from);
        for (axis, a) in turn.iter().enumerate() {
            let ((s, c), i, j) = (a.sin_cos(), (axis + 1) % 3, (axis + 2) % 3);
            (v[i], v[j]) = (c * v[i] - s * v[j], s * v[i] + c * v[j]);
        }
        *p = [0, 1, 2].map(|k| (v[k] + to[k]) as f32);
    };
    m.positions.iter_mut().for_each(|p| rotate(p, to));
    m.normals.iter_mut().for_each(|p| rotate(p, [0.0; 3]));
}

fn open_edges(m: &MeshData) -> usize {
    let key = |i: u32| m.positions[i as usize].map(|x| (x + 0.0).to_bits());
    let mut n = HashMap::new();
    for t in &m.indices {
        for k in 0..3 {
            let (a, b) = (key(t[k]), key(t[(k + 1) % 3]));
            *n.entry(if a < b { (a, b) } else { (b, a) }).or_insert(0) += (a < b) as i32 - (b < a) as i32;
        }
    }
    n.values().filter(|v| **v != 0).count()
}

/// Every point where an edge goes through a triangle, found by trying all of them.
fn piercings(m: &MeshData, eps: f64, inside: f64) -> Vec<DVec3> {
    let tris: Vec<[DVec3; 3]> = m
        .indices
        .iter()
        .map(|t| t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from))))
        .collect();
    let bounds: Vec<_> = tris.iter().map(|t| (t[0].min(t[1]).min(t[2]), t[0].max(t[1]).max(t[2]))).collect();
    let mut out = Vec::new();
    for (i, a) in tris.iter().enumerate() {
        for (j, b) in tris.iter().enumerate() {
            if i == j || bounds[i].0.cmpgt(bounds[j].1).any() || bounds[j].0.cmpgt(bounds[i].1).any() {
                continue;
            }
            let n = (b[1] - b[0]).cross(b[2] - b[0]).normalize_or_zero();
            for e in 0..3 {
                let (p, q) = (a[e], a[(e + 1) % 3]);
                let (dp, dq) = ((p - b[0]).dot(n), (q - b[0]).dot(n));
                if dp.min(dq) > -eps || dp.max(dq) < eps {
                    continue;
                }
                let x = p + (q - p) * (dp / (dp - dq));
                if (0..3).all(|k| n.cross((b[(k + 1) % 3] - b[k]).normalize_or_zero()).dot(x - b[k]) > inside) {
                    out.push(x);
                }
            }
        }
    }
    out
}

/// What a step did wrong, if anything. `reach` is how far the step may move a surface.
fn wrong(out: &MeshData, inputs: &[&MeshData], reach: f64) -> Option<String> {
    if out.positions.iter().chain(&out.normals).flatten().any(|x| !x.is_finite()) {
        return Some("not a number".into());
    }
    let open = open_edges(out);
    if open > 0 {
        return Some(format!("{open} open edges"));
    }
    if out.signed_volume() <= 0.0 {
        return Some(format!("volume {}", out.signed_volume()));
    }
    let (lo, hi) = out.bounds();
    let size = (0..3).map(|k| (hi[k] - lo[k]).powi(2) as f64).sum::<f64>().sqrt();
    // single precision holds about 1e-7 of a coordinate
    let far = lo.iter().chain(&hi).fold(0.0, |m: f32, x| m.max(x.abs())) as f64;
    let eps = (size * 1e-5).max(far * 1e-6);
    let now = piercings(out, eps, eps);
    if now.is_empty() {
        return None;
    }
    let old: Vec<DVec3> = inputs.iter().flat_map(|m| piercings(m, size * 1e-6, -size * 1e-6)).collect();
    if old.is_empty() {
        return Some(format!("folds near {}", now[0]));
    }
    // A cut splits triangles, which gives new points on the old lines; these stay close to old ones
    // only as far as the old triangles are large, so look at the whole region the old folds span.
    let slack = reach + size * 0.02;
    let (l, h) = old.iter().fold((old[0], old[0]), |b, p| (b.0.min(*p), b.1.max(*p)));
    now.iter()
        .find(|p| p.cmplt(l - slack).any() || p.cmpgt(h + slack).any())
        .map(|p| format!("folds more, near {p}"))
}

#[derive(Default)]
struct Tally {
    cuts: usize,
    bevels: usize,
    folded: usize,
    refused: HashMap<String, usize>,
    bad: Vec<String>,
}

fn cut(op: BooleanOp, a: &MeshData, b: &MeshData, name: &str, t: &mut Tally) -> Option<MeshData> {
    t.cuts += 1;
    match boolean_csg(op, a, b) {
        Ok(m) => {
            if let Some(e) = wrong(&m, &[a, b], 0.0) {
                t.bad.push(format!("{name}: {op:?}: {e}"));
            }
            Some(m)
        }
        Err(e) => {
            *t.refused.entry(e.message.chars().take(60).collect()).or_default() += 1;
            None
        }
    }
}
fn bevel(a: &MeshData, width: f64, steps: u32, name: &str, t: &mut Tally) -> Option<MeshData> {
    t.bevels += 1;
    match bevel_mesh(a, width, steps, 30.0, &mut Vec::new()) {
        Ok(m) => {
            if let Some(e) = wrong(&m, &[a], width * 2.2) {
                t.bad.push(format!("{name}: bevel {width:.4} {steps}: {e}"));
            }
            Some(m)
        }
        Err(e) => {
            *t.refused.entry(e.message.chars().take(60).collect()).or_default() += 1;
            None
        }
    }
}

fn mixed(seed: u64, t: &mut Tally) {
    let mut r = Rng(mix(0x57e95, seed));
    let k = r.n(5);
    let mut body = shape(k, &mut r);
    place(&mut body, &mut r, 0.1);
    if seed % 4 == 3 {
        // folded from the start: a second solid stuck through the first, not joined
        let k = r.n(5);
        let mut other = shape(k, &mut r);
        place(&mut other, &mut r, 0.3);
        body = reze_geom::ops::merge_meshes(&[body, other]).unwrap();
        t.folded += 1;
    }
    for step in 0..2 + r.n(3) {
        let name = format!("seed {seed} step {step}");
        let next = if r.n(5) < 2 {
            let width = if r.n(5) == 0 { r.f(0.5, 20.0) } else { r.f(0.005, 0.15) };
            let steps = 1 + r.n(4) as u32;
            bevel(&body, width, steps, &name, t)
        } else {
            let k = r.n(5);
            let mut tool = shape(k, &mut r);
            place(&mut tool, &mut r, 0.7);
            let op = [BooleanOp::Difference, BooleanOp::Difference, BooleanOp::Union, BooleanOp::Intersection][r.n(4) as usize];
            cut(op, &body, &tool, &name, t)
        };
        if let Some(m) = next {
            body = m;
        }
        if body.indices.len() > 3000 {
            break;
        }
    }
}

fn report(t: &Tally) {
    println!("{} cuts, {} bevels, {} folded bodies, refused {:#?}", t.cuts, t.bevels, t.folded, t.refused);
    assert!(t.bad.is_empty(), "{} bad steps:\n{}", t.bad.len(), t.bad.iter().take(20).cloned().collect::<Vec<_>>().join("\n"));
}
fn run(seeds: std::ops::Range<u64>) {
    use rayon::prelude::*;
    let parts: Vec<Tally> = seeds
        .into_par_iter()
        .map(|s| {
            let mut t = Tally::default();
            mixed(s, &mut t);
            t
        })
        .collect();
    let mut all = Tally::default();
    for t in parts {
        all.cuts += t.cuts;
        all.bevels += t.bevels;
        all.folded += t.folded;
        all.bad.extend(t.bad);
        t.refused.into_iter().for_each(|(k, n)| *all.refused.entry(k).or_default() += n);
    }
    report(&all);
}

#[test]
fn no_step_makes_a_shape_worse() {
    run(0..300);
}

#[test]
#[ignore = "minutes; for a change to cuts or bevels"]
fn no_step_makes_a_shape_worse_many() {
    run(300..20_000);
}

/// A shape that failed in an older tool: a cut part, beveled, then cut again.
#[test]
fn a_cut_after_a_bevel_on_a_cut_part() {
    let mut t = Tally::default();
    for seed in [424_874, 2, 8, 14, 20] {
        let mut r = Rng(mix(0xbe7e1, seed));
        let width = r.f(0.005, 0.15);
        let steps = 1 + r.n(4) as u32;
        let mut p = Rng(mix(0xb0d9e, seed));
        let k = p.n(5);
        let mut a = shape(k, &mut p);
        let k = p.n(5);
        let mut b = shape(k, &mut p);
        place(&mut b, &mut p, 0.7);
        place(&mut a, &mut p, 0.1);
        let name = format!("seed {seed}");
        let Some(part) = cut(BooleanOp::Difference, &a, &b, &name, &mut t) else { continue };
        let round = bevel(&part, width, steps, &name, &mut t).unwrap_or(part);
        let mut c = cube(0.5, 0.5, 0.5);
        place(&mut c, &mut r, 0.6);
        cut(BooleanOp::Difference, &round, &c, &name, &mut t);
    }
    report(&t);
}

/// Being folded already is no pass for the next step.
#[test]
fn a_folded_body_is_still_checked() {
    // two boxes stuck through each other far from where a too wide bevel folds a third, thin one
    let mut far = cube(1.0, 1.0, 1.0);
    let mut across = cube(0.4, 0.4, 2.0);
    let thin = bevel_mesh(&cube(0.6, 0.2, 1.0), 0.067427, 1, 30.0, &mut Vec::new()).unwrap();
    for m in [&mut far, &mut across] {
        m.positions.iter_mut().for_each(|p| p[0] += 5.0);
    }
    let body = reze_geom::ops::merge_meshes(&[far, across, thin]).unwrap();
    assert!(!piercings(&body, 1e-5, 1e-5).is_empty());
    let mut notes = Vec::new();
    let m = bevel_mesh(&body, 0.1, 3, 30.0, &mut notes).unwrap();
    assert_eq!(wrong(&m, &[&body], 0.1), None);
    assert!(notes.iter().any(|n| n.contains("clamped to")), "{notes:?}");
}
