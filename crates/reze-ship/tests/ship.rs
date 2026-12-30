use reze_ship::glb::{list, Doc};
use reze_ship::{profile, scene, ship, Options};
use serde_json::json;

/// A closed UV-less ball of radius `r` standing on the origin.
fn ball(d: &mut Doc, r: f32, segs: u32) -> usize {
    let rings = segs / 2;
    let mut pos = vec![0.0, 0.0, 0.0];
    for j in 1..rings {
        let a = std::f32::consts::PI * j as f32 / rings as f32;
        for i in 0..segs {
            let b = std::f32::consts::TAU * i as f32 / segs as f32;
            pos.extend([r * a.sin() * b.cos(), r - r * a.cos(), r * a.sin() * b.sin()]);
        }
    }
    pos.extend([0.0, 2.0 * r, 0.0]);
    let top = pos.len() as u32 / 3 - 1;
    let mut idx = Vec::new();
    for i in 0..segs {
        let n = (i + 1) % segs;
        idx.extend([0, 1 + i, 1 + n]);
        for j in 0..rings - 2 {
            let (a, b) = (1 + j * segs, 1 + (j + 1) * segs);
            idx.extend([a + i, b + i, b + n, a + i, b + n, a + n]);
        }
        let last = 1 + (rings - 2) * segs;
        idx.extend([top, last + n, last + i]);
    }
    let prim = json!({"attributes": {"POSITION": d.add_floats(&pos, "VEC3")}, "indices": d.add_indices(&idx)});
    d.push("meshes", json!({"primitives": [prim]}))
}

fn model() -> Vec<u8> {
    let mut d = Doc { json: json!({"asset": {"version": "2.0"}, "scenes": [{"nodes": [0]}], "scene": 0}), bin: Vec::new() };
    let mesh = ball(&mut d, 0.5, 64);
    d.push("nodes", json!({"name": "body", "mesh": mesh, "children": [1]}));
    d.push("nodes", json!({"name": "SOCKET_top", "translation": [0.0, 1.0, 0.25]}));
    let time = d.add_floats(&[0.0, 2.0], "SCALAR");
    let turn = d.add_floats(&[0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0], "VEC4");
    d.push("animations", json!({"name": "spin", "samplers": [{"input": time, "output": turn}], "channels": [{"sampler": 0, "target": {"node": 0, "path": "rotation"}}]}));
    d.write().unwrap()
}

fn options() -> Options {
    Options { name: "ball".into(), kind: "prop".into(), preview: false }
}

#[test]
fn zero_detail_error_terminates_with_the_exact_source() {
    let mut d = Doc {
        json: json!({"asset":{"version":"2.0"},"scenes":[{"nodes":[0]}],"scene":0,"nodes":[{"mesh":0}]}),
        bin: vec![],
    };
    ball(&mut d, 0.5, 8);
    let bytes = d.write().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for tolerance in [0.0, 1e-100, 1e-45] {
            let mut profile = profile::load("engine-a").unwrap();
            let prop = profile.kind.get_mut("prop").unwrap();
            prop.max_error = tolerance;
            prop.triangles = 12;
            let done = ship(&bytes, &profile, &options()).unwrap();
            let lods = list(&done.manifest, "lods");
            assert_eq!(lods.len(), 1);
            assert_eq!(lods[0]["triangles"], 48);
            assert_eq!(lods[0]["shape_error_cm"], 0.0);
            assert_eq!(lods[0]["largest_gap_cm"], 0.0);
            assert!(!done.pass, "the exact source exceeds the triangle budget");
            assert!(!done.text.contains("reduced from"));
        }
        send.send(()).unwrap();
    });
    receive.recv_timeout(std::time::Duration::from_secs(30)).expect("detail retries must stop");
}

#[test]
fn invalid_detail_error_is_rejected_by_profiles_and_ship() {
    let preset = profile::text("engine-a").unwrap();
    let bytes = model();
    for value in ["nan", "inf", "-0.01"] {
        let text = preset.replace("max_error = 0.05", &format!("max_error = {value}"));
        assert!(profile::parse(&text).unwrap_err().contains("max_error"));
        let mut p = profile::load("engine-a").unwrap();
        let prop = p.kind.get_mut("prop").unwrap();
        prop.max_error = value.parse().unwrap();
        prop.lods = vec![1.0];
        assert!(ship(&bytes, &p, &options()).err().unwrap().contains("max_error"));
    }
}

#[test]
fn ships_levels_collision_sockets_and_clips() {
    let p = profile::load("engine-a").unwrap();
    let done = ship(&model(), &p, &options()).unwrap();
    assert!(done.pass, "{}", done.text);
    let names: Vec<&str> = done.files.iter().map(|f| f.0.as_str()).collect();
    assert_eq!(names, ["ball_lod0.glb", "ball_lod1.glb", "ball_lod2.glb", "ball_col.glb", "ball.ship.json"]);
    // a file without pictures says nothing about them; strict readers refuse a null list
    for (name, bytes) in done.files.iter().filter(|f| f.0.ends_with(".glb")) {
        assert!(!bytes.windows(4).any(|w| w == b"null"), "{name} holds a null");
    }
    let lods = done.manifest["lods"].as_array().unwrap();
    for w in lods.windows(2) {
        assert!(w[1]["triangles"].as_u64() < w[0]["triangles"].as_u64());
        assert!(w[1]["switch_distance"].as_f64() > w[0]["switch_distance"].as_f64());
    }
    // the outline is kept: every level is still about one metre across
    for f in &done.files[..3] {
        let s = scene::read(&Doc::read(&f.1).unwrap()).unwrap();
        let (lo, hi) = s.bounds();
        assert!((hi.y - lo.y - 1.0).abs() < 0.08 && (hi.x - lo.x - 1.0).abs() < 0.08, "{} {lo} {hi}", f.0);
    }
    assert_eq!(done.manifest["sockets"][0]["name"], "SOCKET_top");
    assert_eq!(done.manifest["clips"][0]["seconds"], 2.0);
    let col = Doc::read(&done.files[3].1).unwrap();
    assert!(list(&col.json, "nodes").iter().any(|n| n["name"].as_str().unwrap().starts_with("U")));
    // the same input gives the same bytes
    let again = ship(&model(), &p, &options()).unwrap();
    assert!(done.files[..4].iter().zip(&again.files).all(|(a, b)| a == b));
}

#[test]
fn only_generated_ship_files_need_distinct_names() {
    let source = model();
    let mut p = profile::load("engine-a").unwrap();
    p.naming.lod_file = "{name}.glb".into();
    let error = ship(&source, &p, &options()).err().unwrap();
    assert!(error.contains("ball.glb"), "{error}");

    // one file on Windows, though the letters differ in case
    let mut same = profile::load("engine-a").unwrap();
    same.naming.collision_file = "{name}_LOD0.glb".into();
    let error = ship(&source, &same, &options()).err().unwrap();
    assert!(error.contains("ball_LOD0.glb"), "{error}");

    p.kind.get_mut("prop").unwrap().lods.truncate(1);
    p.naming.collision_file = "{name}.preview_col.glb".into();
    let done = ship(&source, &p, &options()).unwrap();
    assert_eq!(done.files.len(), 3);
    let preview = Options { preview: true, ..options() };
    let error = ship(&source, &p, &preview).err().unwrap();
    assert!(error.contains("ball.preview_col.glb"), "{error}");
}

#[test]
fn second_profile_turns_the_model_and_keeps_one_file() {
    let p = profile::load("engine-b").unwrap();
    let done = ship(&model(), &p, &options()).unwrap();
    assert!(done.pass, "{}", done.text);
    assert_eq!(done.files.len(), 2);
    let d = Doc::read(&done.files[0].1).unwrap();
    assert!(list(&d.json, "extensionsUsed").iter().any(|e| e == "MSFT_lod"));
    let socket = &done.manifest["sockets"][0]["model_translation"];
    assert!((socket[2].as_f64().unwrap() + 0.25).abs() < 1e-4, "socket {socket} should now be at -z");
}

#[test]
fn node_lods_animate_weights_on_each_mesh_and_keep_rotation_on_the_parent() {
    let mut d = Doc::read(&model()).unwrap();
    let pos = d.json["meshes"][0]["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap() as usize;
    let (mut deltas, _) = d.floats(pos).unwrap();
    for v in deltas.chunks_exact_mut(3) {
        v[0] = 0.0;
        v[1] *= 0.25;
        v[2] = 0.0;
    }
    let delta = d.add_floats(&deltas, "VEC3");
    d.json["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":delta}]);
    d.json["nodes"][0]["weights"] = json!([0.0]);
    let weights = d.add_floats(&[0.0, 1.0], "SCALAR");
    let clip = &mut d.json["animations"][0];
    let time = clip["samplers"][0]["input"].clone();
    clip["samplers"].as_array_mut().unwrap().push(json!({"input":time, "output":weights}));
    clip["channels"].as_array_mut().unwrap().push(json!({"sampler":1, "target":{"node":0,"path":"weights"}}));

    let profile = profile::load("engine-b").unwrap();
    let done = ship(&d.write().unwrap(), &profile, &options()).unwrap();
    let out = Doc::read(&done.files[0].1).unwrap();
    let nodes = list(&out.json, "nodes");
    let clip = &out.json["animations"][0];
    let channels = list(clip, "channels");
    let levels: Vec<_> = nodes.iter().enumerate().filter(|(_, n)| n["extras"]["lod"].is_number()).collect();
    assert!(levels.len() > 1);
    assert_eq!(channels.len(), levels.len() + 1);
    assert_eq!(channels[0]["target"], json!({"node":0, "path":"rotation"}));
    assert!(nodes[0].get("mesh").is_none());
    let values = clip["samplers"][1]["output"].as_u64().unwrap() as usize;
    assert_eq!(out.floats(values).unwrap().0, vec![0.0, 1.0]);
    for (index, node) in levels {
        let mesh = node["mesh"].as_u64().unwrap() as usize;
        let prim = &out.json["meshes"][mesh]["primitives"][0];
        assert_eq!(node["weights"], json!([0.0]));
        let target = prim["targets"][0]["POSITION"].as_u64().unwrap() as usize;
        let pos = prim["attributes"]["POSITION"].as_u64().unwrap() as usize;
        let offsets = out.floats(target).unwrap().0;
        let positions = out.floats(pos).unwrap().0;
        assert_eq!(offsets.len(), positions.len());
        for (point, delta) in positions.chunks_exact(3).zip(offsets.chunks_exact(3)) {
            assert_eq!(delta[0], 0.0);
            assert!((delta[1] - 0.25 * point[1]).abs() < 1e-6, "wrong morph at {point:?} on node {index}");
            assert_eq!(delta[2], 0.0);
        }
        assert!(offsets.iter().any(|y| *y > 0.1));
        let expected = json!({"node":index,"path":"weights"});
        assert!(channels.iter().any(|c| c["target"] == expected && c["sampler"] == 1));
    }
}

#[test]
fn broken_rules_say_how_to_fix_and_bad_input_is_an_error() {
    let mut p = profile::load("engine-a").unwrap();
    p.kind.get_mut("prop").unwrap().file_mb = 0.001;
    let done = ship(&model(), &p, &options()).unwrap();
    assert!(!done.pass);
    assert!(done.rules.iter().any(|r| r.rule == "file size" && !r.pass && !r.fix.is_empty()));
    assert!(ship(b"not a model", &p, &options()).is_err());
    assert!(profile::load("nope.toml").is_err());
}

/// A JPEG texture (what a photo scan carries) goes through `ship` and stays a JPEG.
#[test]
fn a_jpeg_texture_is_read_and_stays_a_jpeg() {
    let rgb: Vec<u8> = (0..256 * 256).flat_map(|i| [(i % 256) as u8, (i / 256) as u8, 128]).collect();
    let jpeg = reze_tex::picture::encode_jpeg(256, 256, &rgb).unwrap();
    let mut d = Doc::read(&model()).unwrap();
    let view = d.add_view(&jpeg);
    d.push("images", json!({"bufferView": view, "mimeType": "image/jpeg"}));
    d.push("textures", json!({"source": 0}));
    d.push("materials", json!({"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}));
    d.json["meshes"][0]["primitives"][0]["material"] = json!(0);
    let done = ship(&d.write().unwrap(), &profile::load("engine-a").unwrap(), &options()).unwrap();
    let out = Doc::read(&done.files[0].1).unwrap();
    assert_eq!(list(&out.json, "images")[0]["mimeType"], "image/jpeg", "{}", done.text);
}

/// Four parts standing side by side under these names, `detail` sides around each.
fn parts(names: [&str; 4], detail: u32) -> Vec<u8> {
    let mut d = Doc { json: json!({"asset": {"version": "2.0"}, "scenes": [{"nodes": [0, 1, 2, 3]}], "scene": 0}), bin: Vec::new() };
    for (i, name) in names.iter().enumerate() {
        let mesh = ball(&mut d, 0.3, detail);
        d.push("nodes", json!({"name": name, "mesh": mesh, "translation": [i as f32, 0.0, 0.0]}));
    }
    d.write().unwrap()
}

#[test]
fn names_the_importer_acts_on_warn_with_a_safe_name() {
    let glb = parts(["front_wheel", "front_wheel_2", "wheelbase", "wheel"], 32);
    let done = ship(&glb, &profile::load("engine-b").unwrap(), &options()).unwrap();
    let names = done.rules.iter().find(|r| r.rule == "names").unwrap();
    assert!(done.text.contains("warn names"), "{}", done.text);
    assert!(names.pass, "a warning does not fail the run");
    assert!(names.detail.contains("'front_wheel' ends in wheel") && names.detail.contains("'wheel_front'"), "{}", names.detail);
    assert!(names.detail.contains("'front_wheel_2' ends in wheel") && names.detail.contains("'wheel_front_2'"), "{}", names.detail);
    assert!(!names.detail.contains("'wheelbase'") && !names.detail.contains("'wheel' ends"), "{}", names.detail);
    // the collision nodes ship names for the importer are meant to be acted on
    assert!(!names.detail.contains("convcolonly"), "{}", names.detail);
    assert!(done.text.contains("warn detail levels") && done.text.contains("does not read MSFT_lod"), "{}", done.text);

    // the suggested names are quiet, and so is a profile for another engine
    let renamed = parts(["wheel_front", "wheel_front_2", "wheelbase", "wheel"], 32);
    let after = ship(&renamed, &profile::load("engine-b").unwrap(), &options()).unwrap();
    assert!(!after.text.contains("warn names"), "{}", after.text);
    let other = ship(&glb, &profile::load("engine-a").unwrap(), &options()).unwrap();
    assert!(other.rules.iter().all(|r| !r.warn), "{}", other.text);
}

#[test]
fn a_mesh_name_and_a_taken_safe_name_are_handled() {
    let mut d = Doc::read(&parts(["a_wheel", "wheel_a", "b-Vehicle.001", "c"], 16)).unwrap();
    d.json["meshes"][3]["name"] = json!("Cube_col");
    let done = ship(&d.write().unwrap(), &profile::load("engine-b").unwrap(), &options()).unwrap();
    let names = &done.rules.iter().find(|r| r.rule == "names").unwrap().detail;
    assert!(names.contains("'a_wheel_part'"), "{names}");
    assert!(names.contains("'Vehicle_b.001'"), "{names}");
    assert!(names.contains("mesh 'Cube_col' ends in col") && names.contains("'col_Cube'"), "{names}");
}

/// A closed box from `lo` to `hi`, four corners per side, with normals, UVs and tangents.
fn block(d: &mut Doc, lo: [f32; 3], hi: [f32; 3], material: usize) -> usize {
    let (mut pos, mut nor, mut uv, mut tan, mut idx) = (vec![], vec![], vec![], vec![], vec![]);
    for axis in 0..3 {
        for up in [false, true] {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let first = pos.len() as u32 / 3;
            for (a, b) in [(0, 0), (1, 0), (1, 1), (0, 1)] {
                let mut p = [0.0f32; 3];
                p[axis] = if up { hi[axis] } else { lo[axis] };
                p[u] = if a == 1 { hi[u] } else { lo[u] };
                p[v] = if b == 1 { hi[v] } else { lo[v] };
                pos.extend(p);
                let (mut n, mut t) = ([0.0f32; 3], [0.0f32, 0.0, 0.0, if up { 1.0 } else { -1.0 }]);
                n[axis] = if up { 1.0 } else { -1.0 };
                t[u] = 1.0;
                nor.extend(n);
                tan.extend(t);
                uv.extend([a as f32, b as f32]);
            }
            let order = if up { [0, 1, 2, 0, 2, 3] } else { [0, 2, 1, 0, 3, 2] };
            idx.extend(order.map(|i| first + i));
        }
    }
    let prim = json!({"attributes": {"POSITION": d.add_floats(&pos, "VEC3"), "NORMAL": d.add_floats(&nor, "VEC3"),
        "TEXCOORD_0": d.add_floats(&uv, "VEC2"), "TANGENT": d.add_floats(&tan, "VEC4")}, "indices": d.add_indices(&idx), "material": material});
    d.push("meshes", json!({"primitives": [prim]}))
}

fn empty() -> Doc {
    Doc { json: json!({"asset": {"version": "2.0"}, "scenes": [{"nodes": []}], "scene": 0}), bin: Vec::new() }
}

/// A slab from 15 cm below ground to 3 cm above it, half a metre off to the side.
fn slab() -> Vec<u8> {
    let mut d = empty();
    d.push("materials", json!({}));
    let mesh = block(&mut d, [0.0, -0.15, -0.5], [1.0, 0.03, 0.5], 0);
    d.push("nodes", json!({"name": "slab", "mesh": mesh}));
    d.json["scenes"][0]["nodes"] = json!([0]);
    d.write().unwrap()
}

/// A built-in profile with some of its text changed.
fn changed(from: &str, to: &[(&str, &str)]) -> profile::Profile {
    let mut text = from.to_string();
    for (a, b) in to {
        assert!(text.contains(a), "{a}");
        text = text.replace(a, b);
    }
    profile::parse(&text).unwrap()
}

const A: &str = include_str!("../profiles/engine-a.toml");

fn lowest(done: &reze_ship::Shipped) -> f32 {
    scene::read(&Doc::read(&done.files[0].1).unwrap()).unwrap().bounds().0.y
}

#[test]
fn a_profile_is_found_by_name_and_a_wrong_name_lists_them() {
    let dir = std::env::temp_dir().join(format!("reze-profiles-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("my-game.toml"), A.replace("name = \"engine-a\"", "name = \"mine\"")).unwrap();
    std::fs::write(dir.join("notes.txt"), "not a profile").unwrap();
    std::env::set_var("REZE_PROFILES", &dir);
    let found = profile::load("my-game");
    let path = profile::load(dir.join("my-game.toml").to_str().unwrap());
    let wrong = profile::load("my-gmae").unwrap_err();
    let built_in = profile::load("engine-b");
    std::env::remove_var("REZE_PROFILES");
    std::fs::remove_file(dir.join("my-game.toml")).unwrap();
    std::fs::remove_file(dir.join("notes.txt")).unwrap();
    std::fs::remove_dir(&dir).unwrap();
    assert_eq!(found.unwrap().name, "mine");
    assert_eq!(path.unwrap().name, "mine");
    assert_eq!(built_in.unwrap().name, "engine-b");
    for part in ["my-gmae", "engine-a", "engine-b", "my-game", "REZE_PROFILES", dir.to_str().unwrap()] {
        assert!(wrong.contains(part), "no {part} in: {wrong}");
    }
    assert!(!wrong.contains("crates/") && !wrong.contains("notes"), "{wrong}");
}

#[test]
fn a_buried_base_is_said_out_loud_and_can_be_kept() {
    let done = ship(&slab(), &profile::load("engine-a").unwrap(), &options()).unwrap();
    let origin = done.rules.iter().find(|r| r.rule == "origin").unwrap();
    assert!(origin.pass && origin.warn, "{}", done.text);
    assert!(origin.detail.contains("15.0 cm below ground"), "{}", origin.detail);
    assert!(done.text.contains("origin = \"keep\"") && done.text.contains("origin = \"center\""), "{}", done.text);
    assert!(lowest(&done).abs() < 1e-5);

    let done = ship(&slab(), &changed(A, &[("origin = \"ground-center\"", "origin = \"center\"")]), &options()).unwrap();
    assert!(done.pass, "{}", done.text);
    let (lo, hi) = scene::read(&Doc::read(&done.files[0].1).unwrap()).unwrap().bounds();
    assert!((lo.y + 0.15).abs() < 1e-5 && (hi.y - 0.03).abs() < 1e-5, "{lo} {hi}");
    assert!((lo.x + 0.5).abs() < 1e-5 && (hi.x - 0.5).abs() < 1e-5, "{lo} {hi}");
}

#[test]
fn one_detail_level_is_enough_when_one_is_asked() {
    let one = changed(A, &[("lods = [1.0, 0.4, 0.15]", "lods = [1.0]")]);
    let done = ship(&model(), &one, &options()).unwrap();
    assert!(done.text.contains("1 levels of 1 asked"), "{}", done.text);
    assert!(done.pass, "{}", done.text);
    assert!(!done.files.iter().any(|f| f.0 == "ball_lod1.glb"));
}

/// A ball with normals, UVs and tangents.
fn globe(d: &mut Doc, r: f32, segs: u32) -> usize {
    let (rings, across) = (segs / 2, segs + 1);
    let (mut pos, mut nor, mut uv, mut tan, mut idx) = (vec![], vec![], vec![], vec![], vec![]);
    for j in 0..=rings {
        let (up, out) = (std::f32::consts::PI * j as f32 / rings as f32).sin_cos();
        for i in 0..across {
            let (s, c) = (std::f32::consts::TAU * i as f32 / segs as f32).sin_cos();
            let n = [up * c, -out, up * s];
            nor.extend(n);
            pos.extend([r * n[0], r + r * n[1], r * n[2]]);
            uv.extend([i as f32 / segs as f32, 1.0 - j as f32 / rings as f32]);
            tan.extend([-s, 0.0, c, 1.0]);
        }
    }
    for j in 0..rings {
        for i in 0..segs {
            let (a, b) = (j * across + i, (j + 1) * across + i);
            if j > 0 {
                idx.extend([a, b, a + 1]);
            }
            if j + 1 < rings {
                idx.extend([a + 1, b, b + 1]);
            }
        }
    }
    let prim = json!({"attributes": {"POSITION": d.add_floats(&pos, "VEC3"), "NORMAL": d.add_floats(&nor, "VEC3"),
        "TEXCOORD_0": d.add_floats(&uv, "VEC2"), "TANGENT": d.add_floats(&tan, "VEC4")}, "indices": d.add_indices(&idx), "material": 0});
    d.push("meshes", json!({"primitives": [prim]}))
}

/// Two parts that share one painted material; the second is turned, mirrored and off to the side.
fn painted() -> Doc {
    let mut d = empty();
    for color in [[200, 40, 40, 255], [160, 110, 250, 255], [90, 128, 30, 255]] {
        let png = reze_ktx::encode_rgba_to_png(&[color; 64 * 64].concat(), 64, 64).unwrap();
        let view = d.add_view(&png);
        let image = d.push("images", json!({"bufferView": view, "mimeType": "image/png"}));
        d.push("textures", json!({"source": image}));
    }
    d.push("materials", json!({"name": "skin", "normalTexture": {"index": 1}, "occlusionTexture": {"index": 2},
        "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicRoughnessTexture": {"index": 2}}}));
    let mesh = globe(&mut d, 0.5, 48);
    d.push("nodes", json!({"name": "left", "mesh": mesh}));
    let mesh = globe(&mut d, 0.25, 48);
    d.push("nodes", json!({"name": "right", "mesh": mesh, "translation": [1.0, 0.5, 0.25], "rotation": [0.0, 0.0, 0.70710677, 0.70710677], "scale": [-1.0, 1.0, 2.0]}));
    d.json["scenes"][0]["nodes"] = json!([0, 1]);
    d
}

const KIT: [(&str, &str); 2] = [("layout = \"files\"", "layout = \"kit\""), ("texture_format = \"png\"", "texture_format = \"ktx2_bc7\"\nnormal_format = \"ktx2_bc5\"")];

#[test]
fn a_kit_is_bare_meshes_with_loose_pictures() {
    let glb = painted().write().unwrap();
    let done = ship(&glb, &changed(A, &KIT), &options()).unwrap();
    let names: Vec<&str> = done.files.iter().map(|f| f.0.as_str()).collect();
    assert_eq!(names, ["ball.glb", "base.ktx2", "normal.ktx2", "orm.ktx2", "ball_col.glb", "ball.ship.json"]);
    let kit = Doc::read(&done.files[0].1).unwrap();
    assert!(kit.json.as_object().unwrap().values().all(|v| !v.is_null()), "{}", kit.json);
    for gone in ["materials", "images", "textures", "samplers", "extensionsUsed", "extensionsRequired"] {
        assert!(list(&kit.json, gone).is_empty(), "{gone}");
    }
    let lods = done.manifest["lods"].as_array().unwrap();
    let (meshes, nodes) = (list(&kit.json, "meshes"), list(&kit.json, "nodes"));
    assert!(meshes.len() > 1 && meshes.len() == lods.len() && nodes.len() == lods.len());
    for (i, (mesh, node)) in meshes.iter().zip(nodes).enumerate() {
        assert_eq!(mesh["name"], format!("lod{i}"));
        assert_eq!(*node, json!({"name": format!("lod{i}"), "mesh": i}));
        let prims = list(mesh, "primitives");
        assert!(prims.len() == 1 && prims[0].get("material").is_none());
        let read = |a: &str| kit.floats(prims[0]["attributes"][a].as_u64().unwrap() as usize).unwrap().0;
        let (pos, nor, tan) = (read("POSITION"), read("NORMAL"), read("TANGENT"));
        assert_eq!(read("TEXCOORD_0").len() / 2, pos.len() / 3);
        let at = |v: &[f32], n: usize, i: u32| glam::Vec3::from_slice(&v[i as usize * n..]);
        let idx = kit.ints(prims[0]["indices"].as_u64().unwrap() as usize).unwrap().0;
        assert_eq!(idx.len() as u64 / 3, lods[i]["triangles"].as_u64().unwrap());
        for v in 0..pos.len() as u32 / 3 {
            assert!((at(&nor, 3, v).length() - 1.0).abs() < 1e-3 && at(&nor, 3, v).dot(at(&tan, 4, v)).abs() < 1e-3);
        }
        for t in idx.chunks_exact(3).filter(|_| i == 0) {
            let [a, b, c] = [0, 1, 2].map(|k| at(&pos, 3, t[k]));
            assert!((b - a).cross(c - a).dot(at(&nor, 3, t[0])) >= 0.0, "a triangle faces inward");
        }
        // the mirrored part keeps its handedness: half of the first level has w = -1
        assert!(tan.chunks_exact(4).any(|t| t[3] == 1.0) && tan.chunks_exact(4).any(|t| t[3] == -1.0));
    }
    // baked in: the same place as with nodes
    let nodes = ship(&glb, &profile::load("engine-a").unwrap(), &options()).unwrap();
    let bounds = |b: &[u8]| scene::read(&Doc::read(b).unwrap()).unwrap().bounds();
    let mut first = kit.clone();
    first.json["nodes"] = json!([nodes_first(&kit)]);
    let ((a, b), (c, d)) = (bounds(&first.write().unwrap()), bounds(&nodes.files[0].1));
    assert!(a.abs_diff_eq(c, 1e-4) && b.abs_diff_eq(d, 1e-4), "{a} {b} {c} {d}");

    let picture = |i: usize| {
        let head = reze_ktx::parse_ktx2_header(&done.files[i].1).unwrap();
        assert_eq!((head.width, head.height, head.level_count), (64, 64, 7), "{}", names[i]);
        (head.vk_format, [0, 6].map(|l| reze_ktx::decode_ktx2_level_rgba(&done.files[i].1, l).unwrap().2))
    };
    let near = |px: &[u8], want: &[u8]| px.iter().zip(want).all(|(a, b)| a.abs_diff(*b) <= 2);
    for (i, format, color) in [(1, 146, &[200u8, 40, 40][..]), (2, 141, &[160, 110]), (3, 145, &[90, 128, 30])] {
        let (vk, levels) = picture(i);
        assert_eq!(vk, format, "{}", names[i]);
        assert!(levels.iter().all(|l| l.chunks_exact(4).all(|px| near(px, color))), "{} {:?}", names[i], &levels[1]);
    }
    let kit_rule = done.rules.iter().find(|r| r.rule == "kit").unwrap();
    assert!(kit_rule.pass && !kit_rule.warn, "{}", kit_rule.detail);
}

fn nodes_first(d: &Doc) -> serde_json::Value {
    list(&d.json, "nodes")[0].clone()
}

#[test]
fn a_kit_says_what_it_cannot_carry() {
    let kit = changed(A, &KIT);
    // no shade picture: red of the metal picture means nothing there, so it is written as unshaded
    let mut d = painted();
    d.json["materials"][0].as_object_mut().unwrap().remove("occlusionTexture");
    d.json["materials"][0]["emissiveFactor"] = json!([1.0, 0.0, 0.0]);
    let done = ship(&d.write().unwrap(), &kit, &options()).unwrap();
    let orm = reze_ktx::decode_ktx2_level_rgba(&done.files[3].1, 0).unwrap().2;
    assert!(orm.chunks_exact(4).all(|p| p[0] >= 253 && p[1].abs_diff(128) <= 2), "{:?}", &orm[..4]);
    let rule = done.rules.iter().find(|r| r.rule == "kit").unwrap();
    assert!(rule.warn && rule.detail.contains("emissiveFactor"), "{}", rule.detail);

    let refused = |change: &dyn Fn(&mut Doc)| {
        let mut d = painted();
        change(&mut d);
        ship(&d.write().unwrap(), &kit, &options()).err().expect("refused")
    };
    // the same material under two names is one set
    let mut d = painted();
    let mut twin = d.json["materials"][0].clone();
    twin["name"] = json!("twin");
    let twin = d.push("materials", twin);
    d.json["meshes"][1]["primitives"][0]["material"] = json!(twin);
    assert!(ship(&d.write().unwrap(), &kit, &options()).is_ok());
    let two = refused(&|d| {
        let other = d.push("materials", json!({"name": "rubber"}));
        d.json["meshes"][1]["primitives"][0]["material"] = json!(other);
    });
    assert!(two.contains("one material set") && two.contains("skin") && two.contains("rubber"), "{two}");
    let bare = refused(&|d| d.json["materials"][0] = json!({"name": "plain"}));
    assert!(bare.contains("no base and no normal and no orm"), "{bare}");

    for (from, to) in [("ktx2_bc7", "png"), ("collision = \"separate\"", "collision = \"model\""), ("layout = \"kit\"", "layout = \"files\"")] {
        let text = KIT.iter().fold(A.to_string(), |t, (a, b)| t.replace(a, b)).replace(from, to);
        let why = profile::parse(&text).unwrap_err();
        assert!(why.contains("kit"), "{why}");
    }
}

/// One shape for each named part can go over a small budget. That passes, but never in silence.
#[test]
fn more_parts_than_the_collision_budget_warn() {
    let model = parts(["a", "b", "c", "d"], 24);
    let said = |budget: u32| {
        let mut p = profile::load("engine-a").unwrap();
        p.kind.get_mut("prop").unwrap().collision_pieces = budget;
        let done = ship(&model, &p, &options()).unwrap();
        done.rules.into_iter().find(|r| r.rule == "collision pieces").unwrap()
    };
    let over = said(2);
    assert!(over.pass && over.warn && over.detail.contains("budget 2: over it"), "{}", over.detail);
    assert!(!over.fix.is_empty());
    let within = said(64);
    assert!(within.pass && !within.warn, "{}", within.detail);
}

/// Two faces coincide at rest. Only the second lifts in target 1.
/// A separate ball in the same mesh must still receive a cheaper level.
#[test]
fn morph_split_and_reducible_neighbor_ship_together() {
    let mut d = Doc::read(&model()).unwrap();
    let ball_pos = d.json["meshes"][0]["primitives"][0]["attributes"]["POSITION"].as_u64().unwrap() as usize;
    let count = d.floats(ball_pos).unwrap().0.len();
    let zeros = d.add_floats(&vec![0.0; count], "VEC3");
    d.json["meshes"][0]["primitives"][0]["targets"] = json!([{"POSITION":zeros}, {"POSITION":zeros}]);
    let corners = [-0.125, 0.375, 0., 0.125, 0.375, 0., 0., 0.625, 0.];
    let pos = d.add_floats(&corners.repeat(2), "VEC3");
    let rest = d.add_floats(&[0.; 18], "VEC3");
    let mut lift = [0.; 18];
    for row in lift[9..].chunks_exact_mut(3) {
        row[2] = 0.25;
    }
    let delta = d.add_floats(&lift, "VEC3");
    let pair = json!({"attributes":{"POSITION":pos}, "targets":[{"POSITION":rest}, {"POSITION":delta}]});
    d.json["meshes"][0]["primitives"].as_array_mut().unwrap().push(pair);
    d.json["meshes"][0]["weights"] = json!([0.0, 0.0]);
    let input = d.write().unwrap();

    for profile_name in ["engine-a", "engine-b"] {
        let profile = profile::load(profile_name).unwrap();
        let shipped = ship(&input, &profile, &options()).unwrap();
        let levels = list(&shipped.manifest, "lods").len();
        assert!(levels >= 2, "{profile_name}: {}", shipped.text);
        let mut first = None;
        for l in 0..levels {
            let files = profile.layout == "files";
            let doc = Doc::read(&shipped.files[if files { l } else { 0 }].1).unwrap();
            let nodes = list(&doc.json, "nodes");
            let node = if files { &nodes[0] } else {
                nodes.iter().find(|n| n["extras"]["lod"].as_u64() == Some(l as u64)).unwrap()
            };
            let mesh = &doc.json["meshes"][node["mesh"].as_u64().unwrap() as usize];
            let prims = list(mesh, "primitives");
            assert_eq!(prims.len(), 2);
            let read_indices = |i: usize| doc.ints(prims[i]["indices"].as_u64().unwrap() as usize).unwrap().0;
            let ball_count = read_indices(0).len() / 3;
            if l == 0 {
                first = Some(ball_count);
            } else {
                assert!(ball_count < first.unwrap(), "{profile_name}: ball did not reduce at LOD {l}");
            }
            let idx = read_indices(1);
            let offsets = doc.floats(prims[1]["targets"][1]["POSITION"].as_u64().unwrap() as usize).unwrap().0;
            assert_eq!(idx.len(), 6, "{profile_name}: lost a face at LOD {l}");
            assert_eq!(offsets.len(), 18, "{profile_name}: lost a corner at LOD {l}");
            let mut corners = idx.clone();
            corners.sort_unstable();
            assert_eq!(corners, [0, 1, 2, 3, 4, 5]);
            let sign = if profile.facing == "-z" { -1.0 } else { 1.0 };
            let mut lifted = Vec::new();
            for t in idx.chunks_exact(3) {
                let z = |i: u32| offsets[i as usize * 3 + 2] * sign;
                assert!(t.iter().all(|&v| z(v) == z(t[0])), "mixed samples on one face");
                lifted.push(z(t[0]));
            }
            lifted.sort_by(f32::total_cmp);
            assert_eq!(lifted, [0., 0.25], "{profile_name}: wrong pose at LOD {l}");
        }
    }
}

#[test]
fn compact_instance_attributes_and_ship_each_copy() {
    const EXT: &str = "EXT_mesh_gpu_instancing";
    for quantized in [false, true] {
        let mut d = Doc { json: json!({"asset":{"version":"2.0"}, "scenes":[{"nodes":[0,1]}], "scene":0}), bin: vec![] };
        let pos = if quantized {
            let bytes: Vec<_> = [0u16,0,0,0, 65535,0,0,0, 0,65535,0,0, 0,0,65535,0].into_iter().flat_map(u16::to_le_bytes).collect();
            let i = d.add_accessor(&bytes, 5123, "VEC3", 4);
            d.json["bufferViews"][i]["byteStride"] = json!(8);
            d.json["accessors"][i]["min"] = json!([0,0,0]);
            d.json["accessors"][i]["max"] = json!([65535,65535,65535]);
            i
        } else {
            d.add_floats(&[0.,0.,0., 1.,0.,0., 0.,1.,0., 0.,0.,1.], "VEC3")
        };
        let idx = d.add_indices(&[0,2,1, 0,1,3, 0,3,2, 1,2,3]);
        d.push("meshes", json!({"primitives":[{"attributes":{"POSITION":pos},"indices":idx}]}));
        d.add_floats(&[99.], "SCALAR"); // unused, forcing instance indices to change
        let t = d.add_floats(&[0.,0.,0., 3.,0.,0.], "VEC3");
        let s = if quantized { 1. / 65535. } else { 1. };
        let scale = d.add_floats(&[s;6], "VEC3");
        // Two batches of two copies. The second group has a mirrored parent transform.
        for (x, sign) in [(0,1),(9,-1)] {
            d.push("nodes", json!({"mesh":0,"translation":[x,0.5,-2],"scale":[sign,1,1],
                "extensions":{(EXT):{"attributes":{"TRANSLATION":t,"SCALE":scale}}}}));
        }
        let mut allowed = vec![EXT.to_string()];
        if quantized { allowed.push("KHR_mesh_quantization".into()); }
        d.json["extensionsUsed"] = json!(allowed);
        d.json["extensionsRequired"] = json!(allowed);
        let bytes = d.write().unwrap();
        let read = Doc::read(&bytes).unwrap();
        let attrs = &read.json["nodes"][0]["extensions"][EXT]["attributes"];
        for (name, old) in [("TRANSLATION", t), ("SCALE", scale)] {
            let new = attrs[name].as_u64().unwrap() as usize;
            assert_eq!(new, old - 1);
            assert_eq!(read.floats(new).unwrap(), d.floats(old).unwrap());
        }
        for engine in ["engine-a", "engine-b"] {
            let mut p = profile::load(engine).unwrap();
            p.extensions.extend(allowed.clone());
            p.kind.get_mut("prop").unwrap().lods = vec![1.];
            p.origin = "keep".into();
            let done = ship(&bytes, &p, &options()).unwrap();
            assert!(done.pass, "{}", done.text);
            assert_eq!(done.manifest["size_m"], json!([9.,1.,1.]));
            assert_eq!(done.manifest["lods"][0]["triangles"], 16);
            let shapes: usize = list(&done.manifest, "collision").iter().map(|p| list(p, "shapes").len()).sum();
            assert_eq!(shapes, 4);
            for (_, bytes) in done.files.iter().filter(|f| f.0.ends_with(".glb")) {
                let out = Doc::read(bytes).unwrap();
                assert!(!out.json.to_string().contains(EXT));
                for i in 0..list(&out.json, "accessors").len() {
                    out.raw(i).unwrap();
                }
            }
        }
    }
}

#[test]
fn repeated_parts_share_geometry_but_keep_independent_level_nodes() {
    let mut d = Doc::read(&model()).unwrap();
    let second = d.push("nodes", json!({"name":"copy","translation":[3,0,0],"scale":[-1,1,1],"mesh":0}));
    d.json["scenes"][0]["nodes"] = json!([0, second]);
    let profile = profile::load("engine-b").unwrap();
    let done = ship(&d.write().unwrap(), &profile, &options()).unwrap();
    let out = Doc::read(&done.files[0].1).unwrap();
    let nodes = list(&out.json, "nodes");
    let levels = list(&done.manifest, "lods");
    assert!(levels.len() > 1);
    let placements = |i: usize| {
        let first = list(&nodes[i], "children").iter().map(|n| n.as_u64().unwrap() as usize)
            .find(|&c| nodes[c]["extras"]["lod"] == 0).unwrap();
        let rest = list(&nodes[first]["extensions"]["MSFT_lod"], "ids");
        std::iter::once(first).chain(rest.iter().map(|n| n.as_u64().unwrap() as usize)).collect::<Vec<_>>()
    };
    let (left, right) = (placements(0), placements(second));
    assert_eq!(left.len(), levels.len());
    assert_eq!(right.len(), levels.len());
    assert_eq!(nodes[second]["scale"], json!([-1,1,1]));
    assert_eq!(out.json["animations"][0]["channels"][0]["target"]["node"], 0);
    for (l, (&a, &b)) in left.iter().zip(&right).enumerate() {
        assert_ne!(a, b);
        assert_ne!(nodes[a]["name"], nodes[b]["name"]);
        assert_eq!(nodes[a]["mesh"], nodes[b]["mesh"]);
        let m = nodes[a]["mesh"].as_u64().unwrap() as usize;
        let idx = out.json["meshes"][m]["primitives"][0]["indices"].as_u64().unwrap() as usize;
        assert_eq!(levels[l]["triangles"], out.ints(idx).unwrap().0.len() / 3 * 2);
    }
}

fn shared_maps(one_texture: bool) -> Vec<u8> {
    let mut d = painted();
    // All three texture roles read the same image bytes. Renormalizing them
    // as a normal vector materially changes the color and scalar channels.
    let png = reze_ktx::encode_rgba_to_png(&[140, 145, 171, 255].repeat(64 * 64), 64, 64).unwrap();
    let view = d.add_view(&png);
    d.json["images"][0]["bufferView"] = json!(view);
    d.json["textures"][1]["source"] = json!(0);
    d.json["textures"][2]["source"] = json!(0);
    if one_texture {
        d.json["materials"][0]["normalTexture"]["index"] = json!(0);
        d.json["materials"][0]["pbrMetallicRoughness"]["metallicRoughnessTexture"]["index"] = json!(0);
        d.json["materials"][0]["occlusionTexture"]["index"] = json!(0);
    }
    d.write().unwrap()
}

#[test]
fn shared_maps_keep_color_and_scalar_channels_when_normals_are_resized() {
    let mut profile = profile::load("engine-a").unwrap();
    let kind = profile.kind.get_mut("prop").unwrap();
    kind.texture_min = 4;
    kind.texture_max = 4;
    kind.lods = vec![1.];
    let done = ship(&shared_maps(true), &profile, &options()).unwrap();
    let d = Doc::read(&done.files[0].1).unwrap();
    let m = &d.json["materials"][0];
    let pixels = |path: &str| {
        let t = m.pointer(path).unwrap()["index"].as_u64().unwrap() as usize;
        let i = d.json["textures"][t]["source"].as_u64().unwrap() as usize;
        let v = d.json["images"][i]["bufferView"].as_u64().unwrap() as usize;
        let view = &d.json["bufferViews"][v];
        let start = view["byteOffset"].as_u64().unwrap_or(0) as usize;
        let len = view["byteLength"].as_u64().unwrap() as usize;
        let (w, h, rgba) = reze_ktx::decode_png_to_rgba(&d.bin[start..start + len]).unwrap();
        assert_eq!((w, h), (4, 4));
        rgba
    };
    let color = pixels("/pbrMetallicRoughness/baseColorTexture");
    assert_eq!(&color[..4], [140, 145, 171, 255]);
    assert_eq!(pixels("/pbrMetallicRoughness/metallicRoughnessTexture"), color);
    assert_eq!(pixels("/occlusionTexture"), color);
    let normal = pixels("/normalTexture");
    let norm = normal[..3].iter().map(|v| (*v as f32 / 127.5 - 1.).powi(2)).sum::<f32>();
    assert!((norm - 1.).abs() < 0.02);
}

#[test]
fn shared_maps_get_distinct_srgb_normal_and_data_kit_encodings() {
    let profile = changed(A, &KIT);
    let done = ship(&shared_maps(false), &profile, &options()).unwrap();
    for (name, want) in [("base.ktx2", 146), ("normal.ktx2", 141), ("orm.ktx2", 145)] {
        let bytes = &done.files.iter().find(|(file, _)| file == name).unwrap().1;
        let header = reze_ktx::parse_ktx2_header(bytes).unwrap();
        assert_eq!(header.vk_format, want, "{name}");
    }
}

#[test]
fn ship_output_names_stay_inside_the_output_folder() {
    let source = model();
    for name in ["../{name}.col.glb", "meshes/../../{name}.col.glb", "/{name}.col.glb", "C:/{name}.col.glb"] {
        if !cfg!(windows) && name.starts_with("C:") {
            continue;
        }
        let mut p = profile::load("engine-a").unwrap();
        p.naming.collision_file = name.into();
        let error = ship(&source, &p, &options()).err().unwrap_or_else(|| panic!("{name} was accepted"));
        assert!(error.contains("ball.col.glb"), "{error}");
    }
}
