//! Placement, rebuilding and editable rigs consume the same glTF skin.
use reze_io::{convert, load, write_glb, Options};
use serde_json::{json, Value};
use std::{fs, path::PathBuf};

struct Fixture(PathBuf, Value);
impl Fixture {
    fn new(name: &str, primary: [u8; 4], extra: u8) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("skin_sets_{name}_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let mut data: Vec<_> = [0f32, 0., 0., 1., 0., 0., 0., 1., 0.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect();
        data.extend([0u8, 1, 2, 3].repeat(3));
        data.extend(primary.repeat(3));
        data.extend(
            [4u16, 0, 0, 0]
                .repeat(3)
                .into_iter()
                .flat_map(u16::to_le_bytes),
        );
        data.extend([extra, 0, 0, 0].repeat(3));
        fs::write(dir.join("mesh.bin"), &data).unwrap();
        let doc = json!({
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1]}],
            "nodes":[{"mesh":0,"skin":0},{"children":[2,3,4,5]},{},{},{},{"name":"Lift"}],
            "skins":[{"joints":[1,2,3,4,5]}],
            "meshes":[{"name":"panel","primitives":[{"attributes":{"POSITION":0,"JOINTS_0":1,"WEIGHTS_0":2,"JOINTS_1":3,"WEIGHTS_1":4}}]}],
            "buffers":[{"uri":"mesh.bin","byteLength":data.len()}],
            "bufferViews":[
                {"buffer":0,"byteLength":36},
                {"buffer":0,"byteOffset":36,"byteLength":12},
                {"buffer":0,"byteOffset":48,"byteLength":12},
                {"buffer":0,"byteOffset":60,"byteLength":24},
                {"buffer":0,"byteOffset":84,"byteLength":12}
            ],
            "accessors":[
                {"bufferView":0,"componentType":5126,"type":"VEC3","count":3,"min":[0,0,0],"max":[1,1,0]},
                {"bufferView":1,"componentType":5121,"type":"VEC4","count":3},
                {"bufferView":2,"componentType":5121,"type":"VEC4","count":3,"normalized":true},
                {"bufferView":3,"componentType":5123,"type":"VEC4","count":3},
                {"bufferView":4,"componentType":5121,"type":"VEC4","count":3,"normalized":true}
            ]
        });
        Self(dir, doc)
    }
    fn write(&self) -> PathBuf {
        let src = self.0.join("source.gltf");
        fs::write(&src, self.1.to_string()).unwrap();
        src
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn rebuilt_glb_retains_the_fifth_influence() {
    let f = Fixture::new("glb", [32; 4], 127);
    let m = load(&f.write(), Options::default()).unwrap();
    let glb = f.0.join("rebuilt.glb");
    write_glb(&m, &glb).unwrap();
    let bytes = fs::read(&glb).unwrap();
    let end = 20 + u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    let root: Value = serde_json::from_slice(&bytes[20..end]).unwrap();
    let attrs = &root["meshes"][0]["primitives"][0]["attributes"];
    let stream = |key: &str| {
        let i = attrs[key].as_u64().unwrap_or_else(|| panic!("lost {key}"));
        let a = &root["accessors"][i as usize];
        assert_eq!(a["count"], 3);
        let v = &root["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
        let start = end + 8 + v["byteOffset"].as_u64().unwrap_or(0) as usize;
        &bytes[start..start + v["byteLength"].as_u64().unwrap() as usize]
    };
    assert_eq!(stream("JOINTS_1"), [4u8, 0, 0, 0, 0, 0, 0, 0].repeat(3));
    for row in stream("WEIGHTS_1").chunks_exact(16) {
        assert_eq!(
            f32::from_le_bytes(row[..4].try_into().unwrap()),
            127. / 255.
        );
    }
    let copy = f.0.join("copy.glb");
    convert(&glb, &copy, Options::default()).unwrap();
    assert_eq!(fs::read(copy).unwrap(), bytes);
}

#[test]
fn fbx_contains_all_joint_clusters() {
    let f = Fixture::new("fbx", [32; 4], 127);
    let out = f.0.join("rig.fbx");
    convert(&f.write(), &out, Options::default()).unwrap();
    let scene = ufbx::load_memory(&fs::read(out).unwrap(), Default::default()).unwrap();
    let skin = &scene.meshes[0].skin_deformers[0];
    assert_eq!(skin.max_weights_per_vertex, 5);
    for point in &*skin.vertices {
        assert_eq!(point.num_weights, 5);
        let i = point.weight_begin as usize;
        assert!((skin.weights[i].weight - 127. / 255.).abs() < 1e-6);
    }
}

#[test]
fn script_compacts_active_influences_across_sets() {
    for (name, w) in [("both", 64u8), ("second", 0)] {
        let f = Fixture::new(name, [w, 0, 0, 0], 255 - w);
        f.write();
        let made = reze_script::compile_in(r#"show import("source.gltf")"#, &[], &f.0).unwrap();
        let binding = &made
            .commands
            .iter()
            .find(|c| c["op"] == "bind_skin")
            .unwrap()["mode"];
        for i in 0..3 {
            let row = &binding["joints"][i];
            let k = row
                .as_array()
                .unwrap()
                .iter()
                .position(|j| *j == 4)
                .expect("missing Lift weight");
            let actual = binding["weights"][i][k].as_f64().unwrap();
            assert!((actual - f64::from(255 - w) / 255.).abs() < 1e-6);
        }
    }
}

#[test]
fn editable_rig_does_not_silently_drop_a_fifth_joint() {
    let f = Fixture::new("over", [32; 4], 127);
    f.write();
    let reason = reze_script::compile_in(r#"show import("source.gltf")"#, &[], &f.0)
        .err()
        .expect("lost an active influence");
    assert!(
        reason.contains("panel")
            && reason.contains("vertex 0")
            && reason.contains("four")
            && reason.contains("rig: false"),
        "{reason}"
    );
    let still =
        reze_script::compile_in(r#"show import("source.gltf", rig: false)"#, &[], &f.0).unwrap();
    assert!(still.commands.iter().all(|c| c["op"] != "bind_skin"));
    let out = f.0.join("shape.stl");
    let printed = convert(&f.write(), &out, Options::default()).unwrap();
    assert_eq!(printed.triangles(), 1);
}

#[test]
fn broken_secondary_sets_are_not_ignored() {
    let mut f = Fixture::new("invalid", [32; 4], 127);
    let valid = f.1.clone();
    let out = f.0.join("existing.fbx");
    fs::write(&out, b"existing").unwrap();
    for change in 0..12 {
        f.1 = valid.clone();
        let attr = &mut f.1["meshes"][0]["primitives"][0]["attributes"];
        match change {
            0 => {
                attr.as_object_mut().unwrap().remove("WEIGHTS_1");
            }
            1 => {
                attr.as_object_mut().unwrap().remove("JOINTS_1");
            }
            2 => f.1["accessors"][3]["normalized"] = json!(true),
            3 => f.1["accessors"][4]["count"] = json!(2),
            4 => f.1["accessors"][4]["type"] = json!("SCALAR"),
            5 => attr["JOINTS_1"] = Value::Null,
            6 => attr["WEIGHTS_1"] = json!("4"),
            7 => f.1["accessors"][4]["normalized"] = json!(false),
            8 => f.1["accessors"][3]["componentType"] = json!(5125),
            9 => attr["WEIGHTS_1"] = json!(999),
            10 => attr["JOINTS_999999999"] = json!(3),
            _ => {
                attr["JOINTS_3"] = json!(3);
                attr["WEIGHTS_3"] = json!(4);
            }
        }
        let reason = convert(&f.write(), &out, Options::default()).unwrap_err();
        assert!(
            reason.contains("JOINTS_") || reason.contains("WEIGHTS_"),
            "{reason}"
        );
        assert_eq!(fs::read(&out).unwrap(), b"existing");
    }
}

#[test]
fn oversized_extra_sets_fail_before_accessing_vertex_payloads() {
    let mut f = Fixture::new("large", [32; 4], 127);
    for n in [26_000_001, usize::MAX] {
        for acc in f.1["accessors"].as_array_mut().unwrap() {
            acc["count"] = json!(n);
        }
        let err = load(&f.write(), Options::default()).unwrap_err();
        assert!(err.contains("skin") && err.contains("budget"), "{err}");
    }
}

#[test]
fn fbx_weld_keeps_points_with_different_secondary_weights_separate() {
    let mut f = Fixture::new("seam", [32; 4], 127);
    let mut bytes = fs::read(f.0.join("mesh.bin")).unwrap();
    bytes.extend(
        [5u16, 0, 0, 0]
            .repeat(3)
            .into_iter()
            .flat_map(u16::to_le_bytes),
    );
    fs::write(f.0.join("mesh.bin"), &bytes).unwrap();
    f.1["buffers"][0]["byteLength"] = json!(bytes.len());
    f.1["bufferViews"]
        .as_array_mut()
        .unwrap()
        .push(json!({"buffer":0,"byteOffset":96,"byteLength":24}));
    f.1["accessors"]
        .as_array_mut()
        .unwrap()
        .push(json!({"bufferView":5,"componentType":5123,"type":"VEC4","count":3}));
    f.1["nodes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"Other"}));
    f.1["nodes"][1]["children"] = json!([2, 3, 4, 5, 6]);
    f.1["skins"][0]["joints"] = json!([1, 2, 3, 4, 5, 6]);
    let primitives = &mut f.1["meshes"][0]["primitives"];
    let mut other = primitives[0].clone();
    other["attributes"]["JOINTS_1"] = json!(5);
    primitives.as_array_mut().unwrap().push(other);
    let out = f.0.join("seam.fbx");
    convert(&f.write(), &out, Options::default()).unwrap();
    let scene = ufbx::load_memory(&fs::read(out).unwrap(), Default::default()).unwrap();
    assert_eq!(scene.meshes[0].num_vertices, 6);
}

#[test]
fn an_unbound_secondary_joint_cannot_disappear_from_fbx() {
    let mut f = Fixture::new("unbound", [32; 4], 127);
    f.1["skins"][0]["joints"] = json!([1, 2, 3, 4]);
    let out = f.0.join("rig.fbx");
    fs::write(&out, b"original").unwrap();
    let error = convert(&f.write(), &out, Options::default()).unwrap_err();
    assert!(error.contains("JOINTS_1") && error.contains('4'), "{error}");
    assert_eq!(fs::read(&out).unwrap(), b"original");
}

#[test]
fn a_third_set_can_supply_the_only_active_weight() {
    let mut f = Fixture::new("third", [0; 4], 0);
    let mut bytes = fs::read(f.0.join("mesh.bin")).unwrap();
    bytes.extend([255u8, 0, 0, 0].repeat(3));
    fs::write(f.0.join("mesh.bin"), &bytes).unwrap();
    f.1["buffers"][0]["byteLength"] = json!(bytes.len());
    f.1["bufferViews"]
        .as_array_mut()
        .unwrap()
        .push(json!({"buffer":0,"byteOffset":96,"byteLength":12}));
    f.1["accessors"].as_array_mut().unwrap().push(
        json!({"bufferView":5,"componentType":5121,"type":"VEC4","normalized":true,"count":3}),
    );
    let attrs = &mut f.1["meshes"][0]["primitives"][0]["attributes"];
    attrs["JOINTS_2"] = json!(3);
    attrs["WEIGHTS_2"] = json!(5);
    f.write();
    let made = reze_script::compile_in(r#"show import("source.gltf")"#, &[], &f.0).unwrap();
    let binding = &made
        .commands
        .iter()
        .find(|c| c["op"] == "bind_skin")
        .unwrap()["mode"];
    assert_eq!(binding["joints"][0][0], 4);
    assert_eq!(binding["weights"][0][0], 1.0);
}
