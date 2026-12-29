//! What a game may walk into on a plant: the wood, not the leaves.
use parry3d::math::Vector;
use parry3d::query::PointQuery;
use parry3d::shape::TriMesh;
use reze_ship::glb::{list, Doc};
use reze_ship::{profile, ship, Options, Shipped};
use reze_types::MeshData;
use serde_json::{json, Value};

fn empty() -> Doc {
    Doc { json: json!({"asset": {"version": "2.0"}, "scenes": [{"nodes": [0]}], "scene": 0}), bin: Vec::new() }
}

fn prim(d: &mut Doc, positions: &[[f32; 3]], tris: &[[u32; 3]], material: usize) -> Value {
    let (p, t) = (positions.as_flattened(), tris.as_flattened());
    json!({"attributes": {"POSITION": d.add_floats(p, "VEC3")}, "indices": d.add_indices(t), "material": material})
}

fn organic(recipe: Value) -> MeshData {
    reze_organic::build(&recipe).unwrap()
}

/// Wood and leaves as two materials with names that say nothing.
fn tree(kind: &str, height: f64, seed: u64) -> (Vec<u8>, MeshData, usize) {
    let part = |part: &str| organic(json!({"kind": "tree", "tree": kind, "height": height, "seed": seed, "part": part}));
    let (wood, leaves) = (part("wood"), if kind == "dead" { MeshData::default() } else { part("leaves") });
    let mut d = empty();
    for name in ["a", "b"] {
        d.push("materials", json!({"name": name}));
    }
    let mut prims = vec![prim(&mut d, &wood.positions, &wood.indices, 0)];
    if !leaves.indices.is_empty() {
        prims.push(prim(&mut d, &leaves.positions, &leaves.indices, 1));
    }
    d.push("meshes", json!({"primitives": prims}));
    d.push("nodes", json!({"name": "tree", "mesh": 0}));
    (d.write().unwrap(), wood, leaves.indices.len())
}

fn as_plant(bytes: &[u8]) -> Shipped {
    let mut p = profile::load("engine-a").unwrap();
    p.origin = "keep".into();
    ship(bytes, &p, &Options { name: "t".into(), kind: "plant".into(), preview: false }).unwrap()
}

fn detail<'a>(s: &'a Shipped, rule: &str) -> &'a str {
    &s.rules.iter().find(|r| r.rule == rule).unwrap().detail
}

/// Corner points of every piece in the collision file, in file order.
fn pieces(s: &Shipped) -> Vec<Vec<Vector>> {
    let d = Doc::read(&s.files.iter().find(|f| f.0 == "t_col.glb").unwrap().1).unwrap();
    list(&d.json, "meshes")
        .iter()
        .map(|m| {
            let at = m["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap() as usize;
            d.floats(at).unwrap().0.chunks_exact(3).map(|c| Vector::new(c[0], c[1], c[2])).collect()
        })
        .collect()
}

#[test]
fn every_tree_kind_collides_with_its_wood_inside_the_budget() {
    for (kind, height) in [("broadleaf", 6.0), ("conifer", 11.0), ("palm", 8.0), ("dead", 7.0), ("bush", 1.5)] {
        for seed in [1, 3] {
            let (bytes, wood, leaves) = tree(kind, height, seed);
            let done = as_plant(&bytes);
            assert!(done.pass, "{kind} {seed}: {}", done.text);
            let found = pieces(&done);
            assert!((1..=4).contains(&found.len()), "{kind} {seed}: {} pieces", found.len());
            // measured here on the wood alone, not taken from the report
            let points: Vec<Vector> = wood.positions.iter().map(|p| Vector::new(p[0], p[1], p[2])).collect();
            let skin = TriMesh::new(points, wood.indices.clone()).unwrap();
            let worst = found.iter().flatten().map(|&p| skin.project_local_point(p, false).point.distance(p)).fold(0.0, f32::max);
            assert!(worst < 0.4, "{kind} {seed}: a corner is {worst} m from the wood\n{}", done.text);
            // the trunk comes first and starts at the ground
            let low = found[0].iter().map(|p| p.y).fold(f32::MAX, f32::min);
            let high = found[0].iter().map(|p| p.y).fold(f32::MIN, f32::max);
            assert!(low < 0.1 * height as f32 && high > 0.12 * height as f32, "{kind} {seed}: first piece from {low} to {high}");
            // and it is whole: no ring of trunk between two pieces, up to 1 m or a fifth of the tree
            let solid: Vec<_> = found.iter().map(|p| parry3d::shape::ConvexPolyhedron::from_convex_hull(p).unwrap()).collect();
            let top = (0.2 * height as f32).min(1.0);
            if kind != "bush" {
                let bare = wood.positions.iter().filter(|p| p[1] < top).map(|p| solid.iter().map(|s| s.distance_to_local_point(Vector::new(p[0], p[1], p[2]), true)).fold(f32::MAX, f32::min)).fold(0.0, f32::max);
                assert!(bare < 0.05, "{kind} {seed}: wood {bare} m from any piece near the ground\n{}", done.text);
            }
            if leaves > 0 {
                let said = detail(&done, "collision pieces");
                assert!(said.contains(&format!("leaves have no collision ({leaves} triangles)")), "{kind}: {said}");
            }
        }
    }
}

#[test]
fn grass_and_ferns_get_no_collision_and_say_so() {
    for recipe in [json!({"kind": "grass", "width": 1.0, "depth": 1.0, "height": 0.2, "seed": 1, "blades": 300}), json!({"kind": "fern", "size": 0.6, "seed": 1, "fronds": 9})] {
        let m = organic(recipe.clone());
        let mut d = empty();
        d.push("materials", json!({}));
        let p = prim(&mut d, &m.positions, &m.indices, 0);
        d.push("meshes", json!({"primitives": [p]}));
        d.push("nodes", json!({"name": "patch", "mesh": 0}));
        let done = as_plant(&d.write().unwrap());
        assert!(done.pass, "{recipe}: {}", done.text);
        assert_eq!(pieces(&done).len(), 0, "{recipe}");
        let rule = done.rules.iter().find(|r| r.rule == "collision pieces").unwrap();
        assert!(rule.warn && rule.detail.contains("no wood"), "{}", rule.detail);
    }
}

/// A closed post, `sides` round.
fn post(r: f32, low: f32, high: f32, x: f32) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let n = 12u32;
    let mut p = vec![[x, low, 0.0], [x, high, 0.0]];
    for i in 0..n {
        let (s, c) = (i as f32 / n as f32 * std::f32::consts::TAU).sin_cos();
        p.extend([[x + r * c, low, r * s], [x + r * c, high, r * s]]);
    }
    let mut t = Vec::new();
    for i in 0..n {
        let (a, b) = (2 + 2 * i, 2 + 2 * ((i + 1) % n));
        t.extend([[0, a, b], [1, b + 1, a + 1], [a, a + 1, b + 1], [a, b + 1, b]]);
    }
    (p, t)
}

#[test]
fn a_cut_out_crown_is_leaves_whatever_its_shape() {
    // the crown is a closed solid, but its paint is cut out: a picture of leaves
    let mut d = empty();
    d.push("materials", json!({}));
    d.push("materials", json!({"alphaMode": "MASK"}));
    let (p, t) = post(0.15, 0.0, 3.0, 0.0);
    let trunk = prim(&mut d, &p, &t, 0);
    let (p, t) = post(1.5, 2.0, 5.0, 0.0);
    let crown = prim(&mut d, &p, &t, 1);
    d.push("meshes", json!({"primitives": [crown, trunk]}));
    d.push("nodes", json!({"name": "tree", "mesh": 0}));
    let done = as_plant(&d.write().unwrap());
    assert!(done.pass, "{}", done.text);
    let found = pieces(&done);
    assert_eq!(found.len(), 1);
    assert!(found[0].iter().all(|p| p.x.abs() < 0.25 && p.y < 3.1), "{}", done.text);
}
