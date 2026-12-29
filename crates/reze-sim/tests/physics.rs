use rapier3d::parry::query;
use rapier3d::parry::shape::SharedShape;
use rapier3d::prelude::Pose as Place;
use reze_sim::solid::World;
use reze_sim::{cloth, rigid, rope, Mesh, Pose, Vector};

/// A closed box, built here so the check does not lean on the code under test.
fn block(c: Vector, h: Vector) -> Mesh {
    let v = (0..8)
        .map(|k| c + h * Vector::new(if k & 1 == 0 { -1.0 } else { 1.0 }, if k & 2 == 0 { -1.0 } else { 1.0 }, if k & 4 == 0 { -1.0 } else { 1.0 }))
        .collect();
    let quads = [[0, 4, 6, 2], [1, 3, 7, 5], [0, 1, 5, 4], [2, 6, 7, 3], [0, 2, 3, 1], [4, 5, 7, 6]];
    let t = quads.iter().flat_map(|q| [[q[0], q[1], q[2]], [q[0], q[2], q[3]]]).collect();
    Mesh { v, t }
}

/// Depth of `p` inside the box (0 outside).
fn depth(p: Vector, c: Vector, h: Vector) -> f32 {
    let d = h - (p - c).abs();
    d.x.min(d.y).min(d.z).max(0.0)
}

fn closed(m: &Mesh) {
    let mut edges = std::collections::HashMap::new();
    for t in &m.t {
        for k in 0..3 {
            *edges.entry((t[k], t[(k + 1) % 3])).or_insert(0) += 1;
        }
    }
    for (&(a, b), &n) in &edges {
        assert!(n == 1 && edges.get(&(b, a)) == Some(&1), "open or doubled edge {a}-{b}");
    }
}

const C: Vector = Vector::new(0.0, 0.25, 0.0);
const H: Vector = Vector::new(0.3, 0.25, 0.3);

fn tarp() -> Mesh {
    let world = World::new(&[block(C, H)]).unwrap();
    let v = |x, z| Vector::new(x, 0.62, z);
    let corners = [v(-0.6, -0.55), v(0.6, -0.55), v(-0.6, 0.55), v(0.6, 0.55)];
    cloth::drape(corners, &world, 2.0, 0.05, cloth::fabric("canvas").unwrap(), &[]).unwrap().solid().0
}

#[test]
fn a_tarp_covers_a_box_without_entering_it() {
    let m = tarp();
    closed(&m);
    let mut worst = 0.0f32;
    for t in &m.t {
        let p = t.map(|i| m.v[i as usize]);
        for a in 0..=12 {
            for b in 0..=12 - a {
                let q = (p[0] * a as f32 + p[1] * b as f32 + p[2] * (12 - a - b) as f32) / 12.0;
                worst = worst.max(depth(q, C, H)).max(-q.y);
            }
        }
    }
    assert!(worst <= 0.0005, "tarp enters by {} mm", worst * 1000.0);
    let (lo, hi) = m.bounds();
    assert!(hi.y > 0.5 && hi.y < 0.56 && lo.y < 0.4, "did not drape: {lo} {hi}");
    assert!(cloth::crossed(&m).is_empty(), "the tarp passes through itself");
    assert_eq!(m.v, tarp().v, "two runs differ");
}

#[test]
fn every_fabric_drapes_clean_and_ties_hold() {
    let world = World::new(&[block(C, H)]).unwrap();
    let v = |x, y, z| Vector::new(x, y, z);
    let corners = [v(-0.6, 0.62, -0.55), v(0.6, 0.62, -0.55), v(-0.6, 0.62, 0.55), v(0.6, 0.62, 0.55)];
    let ties = [v(-0.65, 0.05, -0.55), v(0.65, 0.05, 0.55)];
    for f in cloth::FABRICS {
        let s = cloth::drape(corners, &world, 2.0, 0.05, f, &ties).unwrap();
        let (m, _) = s.solid();
        closed(&m);
        assert!(cloth::crossed(&m).is_empty(), "{} passes through itself", f.name);
        for p in &m.v {
            assert!(depth(*p, C, H) <= 0.0005 && -p.y <= 0.0005, "{} enters at {p}", f.name);
        }
        for t in ties {
            let near = s.mid.v.iter().map(|p| p.distance(t)).fold(f32::MAX, f32::min);
            assert!(near < 0.001, "{}: tie missed by {near}", f.name);
        }
    }
}

fn line() -> Vec<Vector> {
    let world = World::new(&[block(C, H)]).unwrap();
    let points = [Vector::new(-0.8, 0.9, 0.0), Vector::new(0.8, 0.9, 0.0)];
    let link = rope::Link::new(0.008);
    let h = rope::Hang { points: &points, length: 2.3, spacing: link.pitch, margin: link.margin(), stiffness: 0.0 };
    rope::hang(&h, &world, 6.0).unwrap()
}

#[test]
fn a_chain_keeps_its_length_rests_on_the_box_and_links_stay_apart() {
    let p = line();
    assert_eq!(p, line(), "two runs differ");
    let length: f32 = p.windows(2).map(|w| w[0].distance(w[1])).sum();
    assert!((length - 2.3).abs() < 0.03, "length {length}");
    let link = rope::Link::new(0.008);
    let mesh = link.mesh(8);
    closed(&mesh);
    let links: Vec<Vec<Vector>> = rope::link_poses(&p)
        .iter()
        .map(|k| mesh.v.iter().map(|v| k.at + k.turn * *v).collect())
        .collect();
    for v in links.iter().flatten() {
        assert!(depth(*v, C, H) <= 0.0005, "link enters the box by {} mm", depth(*v, C, H) * 1000.0);
    }
    assert!(p.iter().any(|p| p.y < 0.53 && p.x.abs() < 0.3), "does not rest on the box");
    // wire surfaces of neighbors: each corner of one stays outside the other's wire
    let poses = rope::link_poses(&p);
    let middle: Vec<Vector> = (0..400).map(|i| stadium(&link, i as f32 / 400.0)).collect();
    for i in 0..poses.len() - 1 {
        let other: Vec<Vector> = middle.iter().map(|m| poses[i + 1].at + poses[i + 1].turn * *m).collect();
        for v in &links[i] {
            let near = other.iter().map(|o| o.distance(*v)).fold(f32::MAX, f32::min);
            assert!(near >= link.wire / 2.0 - 0.0005, "links {i} and {} cross by {} mm", i + 1, (link.wire / 2.0 - near) * 1000.0);
        }
    }
}

fn stadium(l: &rope::Link, t: f32) -> Vector {
    let straight = l.a - l.b;
    let total = 4.0 * straight + std::f32::consts::TAU * l.b;
    let mut s = t * total;
    if s < 2.0 * straight {
        return Vector::new(-straight + s, -l.b, 0.0);
    }
    s -= 2.0 * straight;
    if s < std::f32::consts::PI * l.b {
        let a = s / l.b - std::f32::consts::FRAC_PI_2;
        return Vector::new(straight + l.b * a.cos(), l.b * a.sin(), 0.0);
    }
    s -= std::f32::consts::PI * l.b;
    if s < 2.0 * straight {
        return Vector::new(straight - s, l.b, 0.0);
    }
    s -= 2.0 * straight;
    let a = s / l.b + std::f32::consts::FRAC_PI_2;
    Vector::new(-straight + l.b * a.cos(), l.b * a.sin(), 0.0)
}

#[test]
fn the_ground_does_not_end_at_one_hundred_meters() {
    for x in [0.0, 101.0, -101.0] {
        let cube = block(Vector::new(x, 1.0, 0.0), Vector::splat(0.5));
        let fall = rigid::drop(&[rigid::Body { meshes: vec![cube] }], &[], 1.0).unwrap();
        for key in &fall.keys[0] {
            assert!(key.at.y >= 0.49, "cube went through the ground at x={x}");
        }
        assert!((fall.keys[0].last().unwrap().at.y - 0.5).abs() < 0.01);
    }
}

fn pile() -> (Vec<rigid::Body>, rigid::Fall) {
    let bodies: Vec<rigid::Body> = (0..12)
        .map(|i| {
            let c = Vector::new((i % 3) as f32 * 0.22 - 0.22, 0.3 + (i / 3) as f32 * 0.3, (i % 2) as f32 * 0.07);
            rigid::Body { meshes: vec![block(c, Vector::new(0.1, 0.07 + 0.01 * (i % 3) as f32, 0.09))] }
        })
        .collect();
    let fall = rigid::drop(&bodies, &[], 6.0).unwrap();
    (bodies, fall)
}

#[test]
fn dropped_boxes_end_touching_and_not_crossing() {
    let (bodies, fall) = pile();
    let placed: Vec<(SharedShape, Place, Vec<Vector>)> = bodies
        .iter()
        .enumerate()
        .map(|(i, b)| {
            let local: Vec<Vector> = b.meshes[0].v.iter().map(|v| *v - fall.centers[i]).collect();
            let k: &Pose = fall.keys[i].last().unwrap();
            let at = Place::from_parts(k.at, k.turn);
            let world = local.iter().map(|v| at * *v).collect();
            (SharedShape::convex_hull(&local).unwrap(), at, world)
        })
        .collect();
    for (i, a) in placed.iter().enumerate() {
        let low = a.2.iter().map(|v| v.y).fold(f32::MAX, f32::min);
        assert!(low >= -0.0005, "box {i} is {} mm under the ground", -low * 1000.0);
        let mut support = low;
        for (j, b) in placed.iter().enumerate().filter(|(j, _)| *j != i) {
            if let Some(c) = query::contact(&a.1, &*a.0, &b.1, &*b.0, 0.01).unwrap() {
                assert!(c.dist >= -0.0005, "boxes {i} and {j} cross by {} mm", -c.dist * 1000.0);
                support = support.min(c.dist);
            }
        }
        assert!(support < 0.003, "box {i} floats {} mm", support * 1000.0);
    }
    let again = pile().1;
    assert_eq!(fall.keys, again.keys, "two runs differ");
}

#[test]
fn a_flag_loops_exactly_and_keeps_its_cloth() {
    let f = cloth::flag(1.2, 0.8, 2.0, 7.0, cloth::fabric("canvas").unwrap()).unwrap();
    for k in &f.keys {
        assert_eq!(k.first(), k.last());
    }
    let tip = f.keys.last().unwrap();
    let swing = tip.iter().map(|p| p.at.z).fold(f32::MIN, f32::max) - tip.iter().map(|p| p.at.z).fold(f32::MAX, f32::min);
    assert!(swing > 0.03, "the flag does not wave: {swing}");
    let (mut long, mut all) = (0, 0);
    for t in &f.last.mid.t {
        for k in 0..3 {
            let (a, b) = (t[k] as usize, t[(k + 1) % 3] as usize);
            let rest = f.rest.mid.v[a].distance(f.rest.mid.v[b]);
            if !(0.012..0.022).contains(&rest) {
                continue; // diagonals give so the cloth can shear
            }
            let stretch = f.last.mid.v[a].distance(f.last.mid.v[b]) / rest;
            assert!(stretch < 1.4, "stretched {stretch}");
            all += 1;
            long += (stretch > 1.15) as usize;
        }
    }
    assert!(long * 100 < all, "{long} of {all} edges stretched over 15%");
    let g = cloth::flag(1.2, 0.8, 2.0, 7.0, cloth::fabric("canvas").unwrap()).unwrap();
    assert_eq!(f.last.mid.v, g.last.mid.v, "two runs differ");
}

#[test]
fn a_spring_follows_its_carrier_and_loops() {
    let mut commands: Vec<serde_json::Value> = vec![
        serde_json::json!({"op": "create_node", "id": "car", "translation": [0, 0, 0]}),
        serde_json::json!({"op": "create_node", "id": "antenna", "parent": "car", "translation": [0, 1, 0]}),
        serde_json::json!({"op": "create_clip", "id": "drive", "duration_s": 2.0, "tracks": [{"node_id": "car", "path": "translation", "keyframes": [
            {"time_s": 0.0, "value": [0, 0, 0]}, {"time_s": 0.5, "value": [0.3, 0, 0]}, {"time_s": 2.0, "value": [0, 0, 0]}]}]}),
    ];
    let spring = serde_json::json!({"clip": "drive", "node": "antenna", "length": 0.6});
    reze_sim::spring::apply(&mut commands, &spring).unwrap();
    let keys = commands[2]["tracks"][1]["keyframes"].as_array().unwrap();
    assert_eq!(keys.len(), 121);
    assert_eq!(keys[0]["time_s"], 0.0);
    let z = |i: usize| keys[i]["value"][2].as_f64().unwrap();
    assert!((z(1) - z(0)).abs() > (z(2) - z(1)).abs() * 0.1, "stands still at the start: {} {} {}", z(0), z(1), z(2));
    assert_eq!(keys.first().unwrap()["value"], keys.last().unwrap()["value"]);
    let lean = keys.iter().map(|k| k["value"][2].as_f64().unwrap().abs()).fold(0.0, f64::max);
    assert!(lean > 0.02, "no follow-through: {lean}");
}

#[test]
fn rope_never_silently_drops_an_anchor() {
    let a = Vector::Y;
    let close = [a, a + Vector::X * 0.005, a + Vector::X];
    let same = [a, a];
    for points in [&close[..], &same[..]] {
        let h = rope::Hang { points, length: 1.0, spacing: 0.015, margin: 0.002, stiffness: 0.0 };
        assert!(rope::hang(&h, &World::default(), 1.0).is_err());
        assert!(rope::swing(&h, 1.0, 1.0).is_err());
    }
}

#[test]
fn spring_rejects_short_keys_without_mutating_the_clip() {
    use serde_json::json;
    for path in ["translation", "rotation", "axis_angle"] {
        let mut commands = [
            json!({"op":"create_node","id":"a"}),
            json!({"op":"create_node","id":"b","parent":"a"}),
            json!({"op":"create_clip","id":"c","duration_s":1,"tracks":[
                {"node_id":"a","path":path,"keyframes":[{"time_s":0,"value":[]}]}
            ]}),
        ];
        let before = commands.clone();
        assert!(reze_sim::spring::apply(&mut commands, &json!({"clip":"c","node":"b"})).is_err());
        assert_eq!(commands, before);
    }
}

/// A square of side `s` at height `y`.
fn corners(s: f32, y: f32) -> [Vector; 4] {
    [(0.0, 0.0), (s, 0.0), (0.0, s), (s, s)].map(|(x, z)| Vector::new(x, y, z))
}

#[test]
fn reject_saturated_grid_dimensions_before_allocating() {
    assert!(cloth::sheet(1.0, 1.0, 1e-20).is_err());
    assert!(cloth::drape(corners(1e18, 0.62), &World::default(), 1.0, 0.05, cloth::FABRICS[0], &[]).is_err());
    assert_eq!(cloth::sheet(199.0, 199.0, 1.0).unwrap().v.len(), 40_000);
}

#[test]
fn gravity_survives_world_space_rounding() {
    let world = World::default();
    let s = cloth::drape(corners(1.0, 2000.0), &world, 1.0, 0.25, cloth::FABRICS[0], &[]).unwrap();
    let top = s.mid.bounds().1.y;
    assert!(top < 1999.0, "the cloth hangs in the air at {top}");

    let h = rope::Hang {
        points: &[Vector::Y * 40.0], length: 0.6, spacing: 0.3, margin: 0.101, stiffness: 0.0,
    };
    let line = rope::hang(&h, &world, 6.0).unwrap();
    assert!(line.last().unwrap().y < 39.6);
}

#[test]
fn thin_things_that_poke_through_are_noticed_and_ties_on_them_are_not() {
    // a needle between the points of the cloth, and one well below it
    let sheet = Mesh { v: corners(0.4, 0.3).to_vec(), t: vec![[0, 1, 2], [1, 3, 2]] };
    let needle = |top: f32| World::new(&[block(Vector::new(0.1, top / 2.0, 0.12), Vector::new(0.001, top / 2.0, 0.001))]).unwrap();
    assert!(needle(0.4).pierces_sheet(&sheet, &[]));
    assert!(!needle(0.2).pierces_sheet(&sheet, &[]));
    let line = [Vector::new(0.0, 0.1, 0.12), Vector::new(0.4, 0.1, 0.12), Vector::new(0.8, 0.1, 0.12)];
    assert!(needle(0.4).pierces_line(&line, &[]));
    assert!(!needle(0.4).pierces_line(&line, &line[..1]), "the line is tied there");
    // resting on a box is not poking
    let world = World::new(&[block(C, H)]).unwrap();
    let v = |x, z| Vector::new(x, 0.62, z);
    let s = cloth::drape([v(-0.6, -0.55), v(0.6, -0.55), v(-0.6, 0.55), v(0.6, 0.55)], &world, 2.0, 0.05, cloth::FABRICS[0], &[]).unwrap();
    assert!(!world.pierces_sheet(&s.mid, &[]));
}

/// The way out of a box, at points on, just off and just inside its faces, edges and corners.
#[test]
fn the_way_out_of_a_box_is_right_on_faces_edges_and_corners() {
    let (c, h) = (Vector::new(0.4, 2.0, -0.3), Vector::new(0.5, 0.35, 0.1));
    let world = World::new(&[block(c, h)]).unwrap();
    for k in 0..27 {
        let side = Vector::new((k % 3) as f32 - 1.0, (k / 3 % 3) as f32 - 1.0, (k / 9) as f32 - 1.0);
        if side == Vector::ZERO {
            continue;
        }
        // off the middle of a face, where its two triangles meet
        let along = (Vector::ONE - side.abs()) * h * Vector::new(0.3, 0.1, 0.2);
        for off in [0.0, 1e-7, -1e-7, 1e-4, -1e-4] {
            let (d, n) = world.distance(c + side * h + along + side * off, 1.0);
            assert!((d - off * if off > 0.0 { side.length() } else { 1.0 }).abs() < 2e-6, "side {side} off {off}: distance {d}");
            assert!((n.length() - 1.0).abs() < 1e-4, "side {side} off {off}: {n}");
            // every face it touches is left behind, or at least never entered
            for a in 0..3 {
                assert!(side[a] == 0.0 || n[a] * side[a] > -1e-3, "side {side} off {off}: pushed in by {n}");
            }
            assert!(n.dot(side.normalize()) > 0.5, "side {side} off {off}: {n}");
        }
    }
    let (d, n) = world.distance(Vector::splat(f32::NAN), 1.0);
    assert!(n.is_finite(), "{d} {n}");
}

/// Ordinary cloths over ordinary boxes: (cloth width, depth, spacing) and box sizes, in meters.
fn over_box(cloth: [f32; 3], size: [f32; 3]) -> Result<(), String> {
    let h = Vector::from_array(size) * 0.5;
    let c = Vector::new(0.0, h.y, 0.0);
    let world = World::new(&[block(c, h)]).unwrap();
    let v = |x: f32, z: f32| Vector::new(x * cloth[0] / 2.0, 1.0, z * cloth[1] / 2.0);
    let corners = [v(-1.0, -1.0), v(1.0, -1.0), v(-1.0, 1.0), v(1.0, 1.0)];
    let s = cloth::drape(corners, &world, 1.5, (cloth[2] * 1.25).clamp(0.02, 0.12), cloth::FABRICS[0], &[])?;
    let (m, _) = s.solid();
    let mut worst = 0.0f32;
    for t in &m.t {
        let p = t.map(|i| m.v[i as usize]);
        for a in 0..=6 {
            for b in 0..=6 - a {
                let q = (p[0] * a as f32 + p[1] * b as f32 + p[2] * (6 - a - b) as f32) / 6.0;
                if !q.is_finite() {
                    return Err("a point is not a number".into());
                }
                worst = worst.max(depth(q, c, h)).max(-q.y);
            }
        }
    }
    // the solid sheet keeps about 2 mm of room under it; none of its faces may reach the box
    if worst > 0.001 {
        return Err(format!("enters by {:.2} mm", worst * 1000.0));
    }
    Ok(())
}

fn sweep(cloths: &[[f32; 3]], sizes: &[[f32; 3]]) {
    let jobs: Vec<_> = cloths.iter().flat_map(|c| sizes.iter().map(move |s| (*c, *s))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let bad = std::sync::Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..std::thread::available_parallelism().map_or(4, |n| n.get().min(8)) {
            scope.spawn(|| {
                while let Some(&(c, s)) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let done = std::panic::catch_unwind(|| over_box(c, s)).unwrap_or(Err("crashed".into()));
                    if let Err(e) = done {
                        bad.lock().unwrap().push(format!("cloth {c:?} over box {s:?}: {e}"));
                    }
                }
            });
        }
    });
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{} of {} failed:\n{}", bad.len(), jobs.len(), bad.join("\n"));
}

/// Part of the 96 pairs an outside review tried.
fn reviewed(widths: &[f32], spacings: &[f32]) {
    let mut cloths = Vec::new();
    for &w in widths {
        for d in [0.4, 0.6, 1.0] {
            cloths.extend(spacings.iter().map(|&s| [w, d, s]));
        }
    }
    sweep(&cloths, &[[1.0, 0.7, 0.2], [1.0, 0.7, 0.4]]);
}

#[test]
fn ordinary_cloths_over_ordinary_boxes_never_crash_or_enter() {
    reviewed(&[1.0, 1.6], &[0.03, 0.04, 0.05]);
}

#[test]
#[ignore = "the whole review sweep"]
fn all_reviewed_cloths_over_boxes_never_crash_or_enter() {
    reviewed(&[1.0, 1.6, 2.0, 3.0], &[0.01, 0.03, 0.04, 0.05]);
}

/// The guide says 3 to 5 cm between points; 3 m of cloth at 3 cm was refused after the whole solve.
#[test]
fn a_big_cloth_at_a_fine_spacing_gets_a_surface_it_can_hold() {
    let v = |x: f32, z: f32| Vector::new(x * 1.5, 1.0, z * 1.5);
    let corners = [v(-1.0, -1.0), v(1.0, -1.0), v(-1.0, 1.0), v(1.0, 1.0)];
    let s = cloth::drape(corners, &World::default(), 0.02, 0.0375, cloth::FABRICS[0], &[]).unwrap();
    assert!((38_000..=40_000).contains(&s.mid.v.len()), "{}", s.mid.v.len());
    let (lo, hi) = s.mid.bounds();
    assert!((hi.x - lo.x - 3.0).abs() < 0.01 && (hi.z - lo.z - 3.0).abs() < 0.01, "{lo} {hi}");
}

/// A round part with flat facets, as scripts make them.
fn marble(c: Vector, r: f32) -> Mesh {
    let (rows, around) = (6, 10);
    let mut v = vec![c + Vector::Y * r, c - Vector::Y * r];
    for i in 1..rows {
        let a = std::f32::consts::PI * i as f32 / rows as f32;
        for k in 0..around {
            let b = std::f32::consts::TAU * k as f32 / around as f32;
            v.push(c + Vector::new(a.sin() * b.cos(), a.cos(), a.sin() * b.sin()) * r);
        }
    }
    Mesh { v, t: vec![[0, 1, 2]] }
}

#[test]
fn small_marbles_settle_as_steadily_as_large_ones() {
    // the same heap in an open box, once in marbles of 25 cm and once of 2.5 cm
    let heap = |k: f32| {
        let wall = |c: [f32; 3], h: [f32; 3]| block(Vector::from(c) * k, Vector::from(h) * k);
        let still = [
            wall([0.75, 0.6, 0.0], [0.05, 0.6, 0.8]), wall([-0.75, 0.6, 0.0], [0.05, 0.6, 0.8]),
            wall([0.0, 0.6, 0.75], [0.8, 0.6, 0.05]), wall([0.0, 0.6, -0.75], [0.8, 0.6, 0.05]),
        ];
        let bodies: Vec<_> = (0..75).map(|i| {
            let at = Vector::new((i % 5) as f32 * 0.27 - 0.54, 0.2 + (i / 25) as f32 * 0.3, (i / 5 % 5) as f32 * 0.27 - 0.54);
            rigid::Body { meshes: vec![marble(at * k, 0.125 * k)] }
        }).collect();
        let fall = rigid::drop(&bodies, &still, 6.0).unwrap();
        // deepest overlap of any two on the way down, and how far the last tenth of a second still moves, both as a share of the radius
        let (mut deep, mut last) = (0.0f32, 0.0f32);
        for i in 0..75 {
            let n = fall.keys[i].len();
            last = last.max((fall.keys[i][n - 1].at - fall.keys[i][n - 4].at).length() / (0.125 * k));
            for j in 0..i {
                for f in (0..n).step_by(5) {
                    let gap = (fall.keys[i][f].at - fall.keys[j][f].at).length() / (0.125 * k);
                    deep = deep.max(1.85 - gap);
                }
            }
        }
        println!("scale {k}: deepest overlap {deep}, still moving {last}, {} s", fall.end_s);
        (deep, last)
    };
    let (large, small) = (heap(1.0), heap(0.1));
    assert!(small.0 < large.0.max(0.0) + 0.1, "{small:?} against {large:?}");
    assert!(small.1 < 0.1, "{small:?} against {large:?}");
}
