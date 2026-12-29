//! Parts nobody can see are named; anything that may show is left alone.
use reze_ship::glb::Doc;
use reze_ship::{profile, ship, Options, Shipped};
use serde_json::{json, Value};

fn empty() -> Doc {
    let materials = json!([{}, {"alphaMode": "BLEND"}, {"extensions": {"KHR_materials_transmission": {"transmissionFactor": 0.9}}}, {"alphaMode": "MASK"}]);
    Doc { json: json!({"asset": {"version": "2.0"}, "materials": materials, "scenes": [{"nodes": []}], "scene": 0}), bin: Vec::new() }
}

/// A box with middle `c` and half size `h`, each side cut in `cuts` squared; `skip` leaves one side open.
fn block(d: &mut Doc, name: &str, c: [f32; 3], h: [f32; 3], cuts: u32, material: usize, skip: Option<usize>) -> usize {
    let (mut p, mut t) = (Vec::<f32>::new(), Vec::<u32>::new());
    for side in (0..6).filter(|s| Some(*s) != skip) {
        let (k, s) = (side / 2, if side % 2 == 0 { 1.0 } else { -1.0f32 });
        let first = p.len() as u32 / 3;
        for i in 0..=cuts {
            for j in 0..=cuts {
                let mut q = [0.0; 3];
                q[k] = s;
                q[(k + 1) % 3] = (i as f32 / cuts as f32 * 2.0 - 1.0) * s;
                q[(k + 2) % 3] = j as f32 / cuts as f32 * 2.0 - 1.0;
                p.extend((0..3).map(|n| c[n] + q[n] * h[n]));
                if i < cuts && j < cuts {
                    let a = first + i * (cuts + 1) + j;
                    t.extend([a, a + cuts + 1, a + cuts + 2, a, a + cuts + 2, a + 1]);
                }
            }
        }
    }
    let prim = json!({"attributes": {"POSITION": d.add_floats(&p, "VEC3")}, "indices": d.add_indices(&t), "material": material});
    let mesh = d.push("meshes", json!({"primitives": [prim]}));
    let node = d.push("nodes", json!({"name": name, "mesh": mesh}));
    d.json["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(node));
    node
}

fn slide(d: &mut Doc, node: usize, to: [f32; 3]) {
    let time = d.add_floats(&[0.0, 1.0], "SCALAR");
    let way = d.add_floats(&[[0.0; 3], to].concat(), "VEC3");
    d.push("animations", json!({"name": "go", "samplers": [{"input": time, "output": way}], "channels": [{"sampler": 0, "target": {"node": node, "path": "translation"}}]}));
}

fn shipped(d: &Doc) -> Shipped {
    ship(&d.write().unwrap(), &profile::load("engine-a").unwrap(), &Options { name: "m".into(), kind: "prop".into(), preview: false }).unwrap()
}

/// The warning, if there is one.
fn warned(d: &Doc) -> Option<String> {
    shipped(d).rules.iter().find(|r| r.rule == "hidden parts" && r.warn).map(|r| r.detail.clone())
}

const MID: [f32; 3] = [0.0, 0.5, 0.0];

fn sunk(shell: usize, skip: Option<usize>) -> (Doc, usize, usize) {
    let mut d = empty();
    let shell = block(&mut d, "shell", MID, [0.5; 3], 1, shell, skip);
    let plug = block(&mut d, "plug", MID, [0.2; 3], 6, 0, None);
    (d, shell, plug)
}

#[test]
fn a_sunk_part_is_named_with_its_triangles() {
    assert!(shipped(&sunk(0, None).0).pass, "it only warns");
    let said = warned(&sunk(0, None).0).expect("a warning");
    assert!(said.contains("432 of 444 triangles") && said.contains("plug (all 432)") && !said.contains("shell"), "{said}");
}

#[test]
fn a_part_that_moves_or_is_uncovered_by_one_that_moves_is_left_alone() {
    let (mut d, _, plug) = sunk(0, None);
    slide(&mut d, plug, [2.0, 0.0, 0.0]);
    assert_eq!(warned(&d), None);
    let (mut d, shell, _) = sunk(0, None);
    slide(&mut d, shell, [2.0, 0.0, 0.0]);
    assert_eq!(warned(&d), None);
    // carried by a group that moves
    let (mut d, _, plug) = sunk(0, None);
    let arm: Value = json!({"name": "arm", "children": [plug]});
    let arm = d.push("nodes", arm);
    d.json["scenes"][0]["nodes"] = json!([0, arm]);
    slide(&mut d, arm, [2.0, 0.0, 0.0]);
    assert_eq!(warned(&d), None);
}

#[test]
fn a_part_behind_glass_or_cut_out_paint_is_left_alone() {
    for glass in [1, 2, 3] {
        assert_eq!(warned(&sunk(glass, None).0), None, "material {glass}");
    }
}

#[test]
fn a_part_that_shows_is_left_alone() {
    for side in 0..6 {
        assert_eq!(warned(&sunk(0, Some(side)).0), None, "open side {side}");
    }
    // only through a slot too narrow and too slanted for a look from the usual sides
    let mut d = empty();
    for (i, (c, h)) in [
        ([0.0, 0.01, 0.0], [0.5, 0.01, 0.5]),
        ([0.0, 0.99, 0.0], [0.5, 0.01, 0.5]),
        ([-0.49, 0.5, 0.0], [0.01, 0.48, 0.5]),
        ([0.49, 0.5, 0.0], [0.01, 0.48, 0.5]),
        ([0.0, 0.5, -0.49], [0.48, 0.48, 0.01]),
        ([0.0, 0.41, 0.49], [0.48, 0.39, 0.01]),
        ([0.0, 0.92, 0.49], [0.48, 0.06, 0.01]),
    ]
    .into_iter()
    .enumerate()
    {
        block(&mut d, &format!("wall{i}"), c, h, 1, 0, None);
    }
    block(&mut d, "plug", [0.0, 0.12, -0.2], [0.1; 3], 6, 0, None);
    assert_eq!(warned(&d), None);
}
