//! Lights and cameras keep their part, their place and its motion in every kind of file.
use glam::{DMat4, DQuat, DVec3};
use reze_export::{layout_glb, Options};
use reze_scene::SceneStore;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const LIGHTS: &str = "KHR_lights_punctual";

fn ok(s: &mut SceneStore, op: Value) {
    let r = s.apply_wire(reze_protocol::parse_wire_request(&op.to_string()).unwrap());
    assert!(r.ok, "{op} failed: {:?}", r.message);
}

/// A door on a hinge with a lamp and a camera that has its own pivot, and four cubes, one of them lit.
fn scene() -> SceneStore {
    let mut s = SceneStore::new();
    let lamp = json!({"kind":"point","color":[1,1,1],"intensity":100});
    let half = 0.5f64.sqrt();
    for op in [
        json!({"op":"create_mesh","id":"leaf","recipe":{"op":"box","w":1,"h":0.7,"d":0.1}}),
        json!({"op":"create_mesh","id":"cube","recipe":{"op":"box","w":0.3,"h":0.4,"d":0.5}}),
        json!({"op":"create_node","id":"body","mesh_id":"cube","translation":[1,0,0]}),
        json!({"op":"create_node","id":"door","mesh_id":"leaf","parent":"body","translation":[0,1,0],"pivot":[-0.5,0,0]}),
        json!({"op":"create_node","id":"eye","mesh_id":"leaf","parent":"door","translation":[0,0,1],"pivot":[0,0.2,0]}),
        json!({"op":"create_node","id":"lit","mesh_id":"cube","translation":[3,0,0]}),
        json!({"op":"create_node","id":"dark1","mesh_id":"cube","translation":[4,0,0]}),
        json!({"op":"create_node","id":"dark2","mesh_id":"cube","translation":[5,0,0]}),
        json!({"op":"create_clip","id":"open","duration_s":1,"tracks":[{"node_id":"door","path":"rotation","keyframes":[
            {"time_s":0,"value":[0,0,0,1]},{"time_s":1,"value":[0,half,0,half]}]}]}),
        json!({"op":"attach_light","node":"door","light":lamp}),
        json!({"op":"attach_light","node":"lit","light":lamp}),
        json!({"op":"attach_camera","node":"eye","camera":{"yfov":0.8}}),
    ] {
        ok(&mut s, op);
    }
    s
}

fn json_of(glb: &[u8]) -> Value {
    let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&glb[20..20 + n]).unwrap()
}

fn list<const N: usize>(v: &Value, or: [f64; N]) -> [f64; N] {
    if v.is_null() { or } else { std::array::from_fn(|k| v[k].as_f64().unwrap()) }
}

/// Where each light and camera stands, by its own name.
fn places(doc: &Value) -> BTreeMap<String, DMat4> {
    fn walk(doc: &Value, i: usize, above: DMat4, out: &mut BTreeMap<String, DMat4>) {
        let n = &doc["nodes"][i];
        let world = above * DMat4::from_scale_rotation_translation(
            DVec3::from_array(list(&n["scale"], [1.0; 3])),
            DQuat::from_array(list(&n["rotation"], [0.0, 0.0, 0.0, 1.0])),
            DVec3::from_array(list(&n["translation"], [0.0; 3])),
        );
        let light = n["extensions"][LIGHTS]["light"].as_u64().map(|k| &doc["extensions"][LIGHTS]["lights"][k as usize]);
        for what in light.into_iter().chain(n["camera"].as_u64().map(|k| &doc["cameras"][k as usize])) {
            assert!(n["extensions"]["MSFT_lod"].is_null(), "a lighter version would switch it off: {n}");
            assert!(out.insert(what["name"].as_str().unwrap().into(), world).is_none(), "{what} is there twice");
        }
        for c in n["children"].as_array().into_iter().flatten() {
            walk(doc, c.as_u64().unwrap() as usize, world, out);
        }
    }
    let mut out = BTreeMap::new();
    for r in doc["scenes"][0]["nodes"].as_array().unwrap() {
        walk(doc, r.as_u64().unwrap() as usize, DMat4::IDENTITY, &mut out);
    }
    out
}

fn check(doc: &Value, how: &str) {
    let used = doc["extensionsUsed"].as_array().unwrap();
    assert_eq!(used.iter().filter(|e| **e == LIGHTS).count(), 1, "{how}: {used:?}");
    let expect = |doc: &Value, door: [f64; 3], eye: [f64; 3]| {
        let at = places(doc);
        assert_eq!(at.keys().collect::<Vec<_>>(), ["door", "eye", "lit"], "{how}");
        for (name, want) in [("door", door), ("eye", eye), ("lit", [3.0, 0.0, 0.0])] {
            let (size, _, place) = at[name].to_scale_rotation_translation();
            assert!((place - DVec3::from_array(want)).length() < 1e-5, "{how}: {name} at {place}, not {want:?}");
            assert!((size - DVec3::ONE).length() < 1e-5, "{how}: {name} has size {size}");
        }
    };
    expect(doc, [1.0, 1.0, 0.0], [1.0, 1.0, 1.0]);
    // the hinge a quarter turn on
    let mut open = doc.clone();
    let target = doc["animations"][0]["channels"][0]["target"]["node"].as_u64().unwrap() as usize;
    open["nodes"][target]["rotation"] = json!([0.0, 0.5f64.sqrt(), 0.0, 0.5f64.sqrt()]);
    expect(&open, [0.5, 1.0, -0.5], [1.5, 1.0, -0.5]);
}

#[test]
fn a_lamp_on_a_moving_hinge_is_in_every_kind_of_file() {
    let s = scene();
    let levels: BTreeMap<_, _> = s.state.meshes.values().map(|m| (m.id.clone(), vec![(*m.data).clone()])).collect();
    let path = std::env::temp_dir().join(format!("reze-attached-{}.glb", std::process::id()));
    for (how, options) in [
        ("plain", Options::default()),
        ("instancing", Options { instancing: true, ..Default::default() }),
        ("quantize", Options { quantize: true, ..Default::default() }),
        ("compress", Options { compress: true, ..Default::default() }),
        ("lods", Options { lods: Some(&levels), ..Default::default() }),
        ("all", Options { instancing: true, quantize: true, compress: true, lods: Some(&levels) }),
    ] {
        let glb = layout_glb(&s.state.as_export_view(), true, Default::default(), None, &options).unwrap();
        s.state.save_glb(glb, &path).unwrap();
        let doc = json_of(&std::fs::read(&path).unwrap());
        std::fs::remove_file(&path).unwrap();
        check(&doc, how);
        // the unlit cubes still share one node
        let shared = doc["nodes"].as_array().unwrap().iter().filter(|n| {
            !n["extensions"]["EXT_mesh_gpu_instancing"].is_null() && !n["name"].as_str().unwrap().contains("_lod")
        });
        assert_eq!(shared.count(), options.instancing as usize, "{how}");
    }
}

#[test]
fn a_lamp_is_in_detail_files_and_in_the_bytes_pictures_are_made_from() {
    let mut s = scene();
    check(&json_of(&reze_export::export_glb_bytes(&s.state.as_export_view(), true).unwrap()), "bytes");
    let dir = std::env::temp_dir().join(format!("reze-attached-lods-{}", std::process::id()));
    ok(&mut s, json!({"op":"export_lod_chain","out_dir":dir,"stem":"a","ratios":[1.0,0.5]}));
    for k in 0..2 {
        check(&json_of(&std::fs::read(dir.join(format!("a_lod{k}.glb"))).unwrap()), "detail file");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_deleted_part_takes_its_lamp_along() {
    let mut s = scene();
    ok(&mut s, json!({"op":"delete_node","id":"door"}));
    assert_eq!(s.state.attached.keys().collect::<Vec<_>>(), ["lit"]);
    ok(&mut s, json!({"op":"create_node","id":"door","mesh_id":"leaf"}));
    let doc = json_of(&reze_export::export_glb_bytes(&s.state.as_export_view(), true).unwrap());
    assert_eq!(doc["extensions"][LIGHTS]["lights"].as_array().unwrap().len(), 1);
    ok(&mut s, json!({"op":"undo"}));
    ok(&mut s, json!({"op":"undo"}));
    assert_eq!(s.state.attached.len(), 3);

    // scenes saved before this may still name a deleted part
    let mut old = s.state.to_snapshot();
    let lamp = old.attached["lit"].clone();
    old.attached.insert("gone".into(), lamp);
    assert_eq!(reze_scene::SceneData::from_snapshot(old).unwrap().attached.len(), 3);
}
