//! A bevel on a flat face with holes is as wide as the outline of the face allows, however thin the
//! triangles inside are. Areas and volumes here are worked out by hand.
use glam::DVec3;
use reze_geom::{bevel::bevel_mesh, eval_geom_op};
use reze_types::MeshData;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::f64::consts::PI;

const SIDES: u32 = 24;

fn run(v: Value) -> (MeshData, Vec<String>) {
    let op: reze_ops::GeomOp = serde_json::from_value(v).unwrap();
    eval_geom_op(&op, true).unwrap()
}
fn slab(w: f64, h: f64, d: f64) -> Value {
    json!({"op": "box", "w": w, "h": h, "d": d})
}
fn moved(p: [f64; 3], inner: Value) -> Value {
    json!({"op": "transform", "translation": p, "inner": inner})
}
fn rod(r: f64, h: f64, segs: u32) -> Value {
    json!({"op": "cylinder", "r": r, "h": h, "segs": segs})
}
fn without(lhs: Value, rhs: Value) -> Value {
    json!({"op": "boolean", "kind": "difference", "lhs": lhs, "rhs": rhs})
}
/// `body` with round holes straight down through all of its height `h`.
fn drilled(body: Value, h: f64, r: f64, at: &[[f64; 2]]) -> Value {
    at.iter().fold(body, |b, &[x, z]| without(b, moved([x, -2.0 * h, z], rod(r, 6.0 * h, SIDES))))
}
fn rows(nx: usize, nz: usize, step: f64) -> Vec<[f64; 2]> {
    let at = |i: usize, n: usize| (i as f64 - (n - 1) as f64 / 2.0) * step;
    (0..nx * nz).map(|k| [at(k % nx, nx), at(k / nx, nz)]).collect()
}

/// Area of a regular outline whose sides are `a` from the middle, over `a` squared.
fn shape(n: u32) -> f64 {
    f64::from(n) * (PI / f64::from(n)).tan()
}
/// How far the sides of a round shape are from its middle.
fn apothem(r: f64, n: u32) -> f64 {
    r * (PI / f64::from(n)).cos()
}
/// A box with a flat bevel `b` on all twelve edges. Each corner cube of side b keeps a sixth.
fn beveled_box(w: f64, h: f64, d: f64, b: f64) -> f64 {
    w * h * d - 2.0 * b * b * (w + h + d - 6.0 * b) - 8.0 * 5.0 / 6.0 * b.powi(3)
}
/// A round hole that opens by `b` over the last `b` at both ends.
fn opened_hole(a: f64, h: f64, b: f64, n: u32) -> f64 {
    shape(n) * (a * a * h + 2.0 * (a * b * b + b.powi(3) / 3.0))
}

fn key(p: [f32; 3]) -> [i64; 3] {
    p.map(|v| (v as f64 * 1e7).round() as i64)
}
fn closed(m: &MeshData) {
    m.validate().unwrap();
    let mut sides: HashMap<([i64; 3], [i64; 3]), i32> = HashMap::new();
    for t in &m.indices {
        let p = t.map(|i| key(m.positions[i as usize]));
        for k in 0..3 {
            *sides.entry((p[k], p[(k + 1) % 3])).or_default() += 1;
        }
    }
    for ((a, b), n) in &sides {
        assert!(a == b || sides.get(&(*b, *a)) == Some(n), "open at {a:?} {b:?}");
    }
}
/// Area of all triangles that look along `up`. None may look the other way in the plane `high`.
fn area(m: &MeshData, up: [f64; 3], high: f64) -> f64 {
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let mut sum = 0.0;
    for t in &m.indices {
        let p = t.map(|i| m.positions[i as usize].map(f64::from));
        if p.iter().any(|p| (dot(*p, up) - high).abs() > 2e-6) {
            continue;
        }
        let [d, e] = [1, 2].map(|k| [0, 1, 2].map(|i| p[k][i] - p[0][i]));
        let n = [d[1] * e[2] - d[2] * e[1], d[2] * e[0] - d[0] * e[2], d[0] * e[1] - d[1] * e[0]];
        assert!(dot(n, up) > -1e-9, "a triangle on the face is turned over: {}", dot(n, up));
        sum += dot(n, up) * 0.5;
    }
    sum
}
fn close(have: f64, want: f64, share: f64) {
    assert!((have / want - 1.0).abs() < share, "{have} is not {want}");
}
fn top(m: &MeshData) -> f64 {
    f64::from(m.bounds().1[1])
}

fn bevel(m: &MeshData, w: f64, steps: u32) -> MeshData {
    let mut notes = Vec::new();
    let out = bevel_mesh(m, w, steps, 30.0, &mut notes).unwrap();
    assert!(notes.is_empty(), "{notes:?}");
    closed(&out);
    out
}

/// Count collapsed triangles separately so the matrix reports both step counts.
fn check_plate(m: &MeshData) -> usize {
    let mut directed = std::collections::HashSet::new();
    let mut collapsed = 0;
    assert_eq!(m.normals.len(), m.positions.len());
    for t in &m.indices {
        let [a, b, c] = t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)));
        let face = (b - a).cross(c - a);
        assert!(face.is_finite());
        let corners = t.map(|i| m.positions[i as usize].map(f32::to_bits));
        for k in 0..3 {
            assert!(directed.insert((corners[k], corners[(k + 1) % 3])), "duplicate edge at {a:?} {b:?} {c:?}");
            let normal = DVec3::from_array(m.normals[t[k] as usize].map(f64::from));
            assert!((normal.length() - 1.0).abs() < 1e-5, "invalid normal {normal:?}");
            assert!(face == DVec3::ZERO || face.dot(normal) > 0.0, "reversed face at {a:?} {b:?} {c:?}");
        }
        collapsed += usize::from(face == DVec3::ZERO);
    }
    assert!(directed.iter().all(|&(a, b)| directed.contains(&(b, a))));
    collapsed
}

#[test]
fn drilled_plates_from_one_to_sixty_holes_get_the_full_width() {
    let mut failures = Vec::new();
    let (h, r, b) = (0.03, 0.01, 0.0015);
    for (nx, nz) in [(1, 1), (2, 1), (3, 1), (2, 2), (5, 1), (3, 2), (7, 1), (4, 2), (3, 3), (5, 2), (4, 3), (5, 3), (5, 4), (6, 5), (10, 6)] {
        let (w, d, holes) = (nx as f64 * 0.04 + 0.06, nz as f64 * 0.04 + 0.04, (nx * nz) as f64);
        let (m, _) = run(drilled(slab(w, h, d), h, r, &rows(nx, nz, 0.04)));
        let a = apothem(r, SIDES);
        for steps in [1, 3] {
            let out = bevel(&m, b, steps);
            if (nx, nz) == (10, 6) {
                assert_eq!(out.indices.len(), if steps == 1 { 11_804 } else { 23_580 });
            }
            let collapsed = check_plate(&out);
            if collapsed != 0 {
                failures.push((nx, nz, steps, out.indices.len(), collapsed));
            }
            let face = (w - 2.0 * b) * (d - 2.0 * b) - holes * shape(SIDES) * (a + b).powi(2);
            close(area(&out, [0.0, 1.0, 0.0], top(&out)), face, 1e-4);
            if steps == 1 {
                close(out.signed_volume(), beveled_box(w, h, d, b) - holes * opened_hole(a, h, b, SIDES), 1e-4);
            }
        }
    }
    assert!(failures.is_empty(), "(nx, nz, steps, triangles, collapsed) = {failures:?}");
}

#[test]
fn square_slots_get_the_full_width() {
    let (w, h, d, b) = (0.3, 0.02, 0.12, 0.002);
    let slot = [0.02, 0.07];
    let m = (0..6).fold(slab(w, h, d), |s, i| {
        without(s, moved([i as f64 * 0.045 - 0.1125, 0.0, 0.0], slab(slot[0], 6.0 * h, slot[1])))
    });
    let out = bevel(&run(m).0, b, 3);
    let face = (w - 2.0 * b) * (d - 2.0 * b) - 6.0 * (slot[0] + 2.0 * b) * (slot[1] + 2.0 * b);
    close(area(&out, [0.0, 1.0, 0.0], top(&out)), face, 1e-4);
}

#[test]
fn a_flange_with_twelve_holes_gets_the_full_width() {
    let (h, b, n) = (0.02, 0.002, 48);
    let ring: Vec<[f64; 2]> = (0..12).map(|i| f64::from(i) * PI / 6.0).map(|a| [0.075 * a.cos(), 0.075 * a.sin()]).collect();
    let body = without(rod(0.1, h, n), moved([0.0, -2.0 * h, 0.0], rod(0.04, 6.0 * h, n)));
    let out = bevel(&run(drilled(body, h, 0.006, &ring)).0, b, 1);
    let (rim, bore, hole) = (apothem(0.1, n), apothem(0.04, n), apothem(0.006, SIDES));
    let face = shape(n) * ((rim - b).powi(2) - (bore + b).powi(2)) - 12.0 * shape(SIDES) * (hole + b).powi(2);
    close(area(&out, [0.0, 1.0, 0.0], top(&out)), face, 1e-4);
    let disc = shape(n) * (rim * rim * h - 2.0 * (rim * b * b - b.powi(3) / 3.0));
    close(out.signed_volume(), disc - opened_hole(bore, h, b, n) - 12.0 * opened_hole(hole, h, b, SIDES), 1e-4);
}

/// The plate of 26 by 3 by 16 cm with 15 holes.
fn plate() -> MeshData {
    run(drilled(slab(0.26, 0.03, 0.16), 0.03, 0.01, &rows(5, 3, 0.04))).0
}
fn plate_face(b: f64) -> f64 {
    (0.26 - 2.0 * b) * (0.16 - 2.0 * b) - 15.0 * shape(SIDES) * (apothem(0.01, SIDES) + b).powi(2)
}

#[test]
fn a_turned_plate_far_from_the_middle_gets_the_full_width() {
    let mut m = plate();
    // about an axis that is not a side, then moved
    let (u, a) = ([2.0 / 7.0, 3.0 / 7.0, 6.0 / 7.0], 0.7_f64);
    let turn = |p: [f64; 3]| {
        let dot = u[0] * p[0] + u[1] * p[1] + u[2] * p[2];
        let cross = [u[1] * p[2] - u[2] * p[1], u[2] * p[0] - u[0] * p[2], u[0] * p[1] - u[1] * p[0]];
        [0, 1, 2].map(|i| p[i] * a.cos() + cross[i] * a.sin() + u[i] * dot * (1.0 - a.cos()))
    };
    let shift = [0.4, 0.2, -0.3];
    let y = top(&m);
    for p in &mut m.positions {
        let q = turn(p.map(f64::from));
        *p = [0, 1, 2].map(|i| (q[i] + shift[i]) as f32);
    }
    for n in &mut m.normals {
        *n = turn(n.map(f64::from)).map(|v| v as f32);
    }
    let up = turn([0.0, 1.0, 0.0]);
    let high = y + up[0] * shift[0] + up[1] * shift[1] + up[2] * shift[2];
    let b = 0.0015;
    let out = bevel(&m, b, 1);
    close(area(&out, up, high), plate_face(b), 2e-4);
    close(out.signed_volume(), beveled_box(0.26, 0.03, 0.16, b) - 15.0 * opened_hole(apothem(0.01, SIDES), 0.03, b, SIDES), 2e-4);
}

#[test]
fn even_paint_is_kept_and_other_paint_keeps_its_triangles() {
    let (plain, b) = (plate(), 0.0015);
    let bare = bevel(&plain, b, 3);
    // one color, then one that runs evenly across the plate
    let color = [0.2, 0.6, 0.4, 0.5];
    let run_on = |p: [f32; 3]| [0.5 + p[0], 0.5 - p[2], 0.3, 1.0];
    for even in [false, true] {
        let paint = |p: [f32; 3]| if even { run_on(p) } else { color };
        let mut m = plain.clone();
        m.colors = m.positions.iter().map(|&p| paint(p)).collect();
        let out = bevel(&m, b, 3);
        assert_eq!(out.colors.len(), out.positions.len());
        assert_eq!(out.indices.len(), bare.indices.len());
        for (p, c) in out.positions.iter().zip(&out.colors) {
            // a corner keeps its color while it moves in
            assert!((0..4).all(|k| (c[k] - paint(*p)[k]).abs() < if even { 0.004 } else { 1e-6 }), "{p:?} {c:?}");
        }
    }
    // paint that jumps inside the face can't be put on other triangles: it stays, and the width is less
    let mut m = plain.clone();
    m.colors = vec![[1.0; 4]; m.positions.len()];
    for t in m.indices.iter_mut().step_by(2) {
        *t = t.map(|i| {
            m.positions.push(m.positions[i as usize]);
            m.normals.push(m.normals[i as usize]);
            m.uvs.push(m.uvs[i as usize]);
            m.colors.push([0.0, 0.0, 0.0, 1.0]);
            m.positions.len() as u32 - 1
        });
    }
    let mut notes = Vec::new();
    let out = bevel_mesh(&m, b, 3, 30.0, &mut notes).unwrap();
    closed(&out);
    assert!(notes.iter().any(|n| n.contains("clamped")), "{notes:?}");
    for (t, tri) in m.indices.iter().enumerate() {
        assert_eq!(out.indices[t].map(|i| out.colors[i as usize]), tri.map(|i| m.colors[i as usize]));
    }
}

#[test]
fn the_new_face_is_shaded_flat_and_its_uvs_fit() {
    let out = bevel(&plate(), 0.0015, 3);
    let y = top(&out);
    let mut seen = 0;
    for t in &out.indices {
        let [a, b, c] = t.map(|i| i as usize);
        if [a, b, c].iter().any(|&i| (f64::from(out.positions[i][1]) - y).abs() > 1e-7) {
            continue;
        }
        seen += 1;
        for i in [a, b, c] {
            assert!(out.normals[i][1] > 0.9999, "{:?}", out.normals[i]);
        }
        // the box projection is in meters, so sides are as long in the picture
        for (i, j) in [(a, b), (b, c)] {
            let (p, q) = (out.positions[i], out.positions[j]);
            let (s, t) = (out.uvs[i], out.uvs[j]);
            let (long, flat) = ((p[0] - q[0]).hypot(p[2] - q[2]), (s[0] - t[0]).hypot(s[1] - t[1]));
            assert!((long - flat).abs() < 1e-5, "{long} {flat}");
        }
    }
    assert!(seen > 300);
}

#[test]
fn holes_that_come_too_close_still_narrow_the_bevel() {
    // 2 mm between the holes: 5 mm on each side can't fit, 0.9 mm can
    let m = run(drilled(slab(0.2, 0.03, 0.1), 0.03, 0.01, &rows(2, 1, 0.022))).0;
    let mut notes = Vec::new();
    let out = bevel_mesh(&m, 0.005, 2, 30.0, &mut notes).unwrap();
    closed(&out);
    assert_eq!(notes.len(), 1, "{notes:?}");
    let got: f64 = notes[0].split("clamped to ").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
    assert!((0.5..1.2).contains(&got), "{notes:?}");
}

#[test]
fn a_bevel_that_fitted_before_is_the_same() {
    let m = run(slab(0.2, 0.1, 0.3)).0;
    let out = bevel(&m, 0.01, 2);
    assert_eq!(out.indices.len(), 12 + 12 * 4 + 8 * 6);
}

fn plate_with_thin_triangle() -> MeshData {
    let mut base = reze_geom::primitives::make_box(0.16, 0.1, 0.04, [1; 3]).unwrap();
    // Insert an interior point eight microns from the front edge of the
    // top face. Rotation and storage at 128 m can tip the narrow triangle
    // by more than 30 degrees, although its three normals still agree.
    let face = base
        .indices
        .iter()
        .position(|t| {
            let points = t.map(|i| base.positions[i as usize]);
            points.iter().all(|p| p[1] > 0.) && points.iter().filter(|p| p[2] > 0.).count() == 2
        })
        .unwrap();
    let [a, c, e] = base.indices[face];
    let tip = base.positions.len() as u32;
    base.positions.push([0., 0.05, 0.019992]);
    base.normals.push([0., 1., 0.]);
    base.uvs.push([0.5, 0.0002]);
    base.indices[face] = [a, c, tip];
    base.indices.extend([[c, e, tip], [e, a, tip]]);
    base.mat_slots.resize(base.indices.len(), 0);
    closed(&base);

    base
}

#[test]
fn a_thin_triangle_does_not_cut_a_crease_into_a_rotated_plate() {
    use glam::{DQuat, DVec3};
    use reze_geom::ops::transform_raw;
    let base = plate_with_thin_triangle();
    let (w, h, d, b) = (0.16, 0.1, 0.04, 0.0015);
    for (degrees, offset) in [(0_f64, 0.), (45., 0.), (0., 128.), (45., 128.)] {
        let turn = DQuat::from_axis_angle(DVec3::new(1., 2., 3.).normalize(), degrees.to_radians());
        let at = DVec3::splat(offset);
        let m = transform_raw(&base, at, turn, DVec3::ONE);
        closed(&m);
        for steps in [1, 3] {
            let out = bevel(&m, b, steps);
            let top = out
                .indices
                .iter()
                .map(|t| {
                    let p = t.map(|i| {
                        turn.inverse()
                            * (DVec3::from_array(out.positions[i as usize].map(f64::from)) - at)
                    });
                    if p.iter().any(|q| (q.y - 0.5 * h).abs() > 3e-5) {
                        return 0.;
                    }
                    let twice = (p[1] - p[0]).cross(p[2] - p[0]).y;
                    assert!(twice > 0.);
                    0.5 * twice
                })
                .sum();
            close(top, (w - 2. * b) * (d - 2. * b), 0.002);
        }
    }
}

#[test]
fn a_real_crease_stays_even_with_a_flat_shading_normal() {
    let mut plate = plate_with_thin_triangle();
    // The same point now rises eight microns. A flat shading normal is
    // inconsistent with the stored positions, so geometry takes precedence.
    plate.positions.last_mut().unwrap()[1] += 8e-6;
    let with_normals = bevel(&plate, 5e-7, 1);
    plate.normals.clear();
    let geometric = bevel(&plate, 5e-7, 1);
    assert!(geometric.indices.len() > 44);
    assert_eq!(with_normals.positions, geometric.positions);
    assert_eq!(with_normals.indices, geometric.indices);
}
