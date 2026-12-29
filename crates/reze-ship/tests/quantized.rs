//! KHR_mesh_quantization stores raw positions beside normalized directions and UVs.
use reze_ship::glb::{list, Doc};
use reze_ship::{profile, scene, ship, Options};
use serde_json::json;

#[test]
fn quantized_positions_keep_world_scale_and_stored_bounds() {
    // The same 16-bit position frame as reze-export's quantized writer.
    let step = 1.0f32 / 65535.0;
    let mut d = Doc {
        json: json!({
            "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}],
            "nodes":[{"mesh":0,"scale":[step,step,step]}],
            "extensionsUsed":["KHR_mesh_quantization"], "extensionsRequired":["KHR_mesh_quantization"]
        }),
        bin: Vec::new(),
    };
    // Only the first four vertices are indexed. The unused fifth vertex
    // changes the UV and normal bounds.
    let pos: [u16; 15] = [0,0,0, 65535,0,0, 0,65535,0, 0,0,65535, 500,500,0];
    let uv: [u16; 10] = [0,100, 50000,100, 0,65535, 50000,65535, 65535,0];
    let normal: [i8; 15] = [-128,0,0, -127,0,0, -127,0,0, -127,0,0, 0,127,0];
    let p = d.add_accessor(&pos.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(), 5123, "VEC3", 5);
    let u = d.add_accessor(&uv.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(), 5123, "VEC2", 5);
    let n = d.add_accessor(&normal.map(|v| v as u8), 5120, "VEC3", 5);
    let t = d.add_accessor(&[0,0,127,129].repeat(5), 5120, "VEC4", 5);
    for i in [u, n, t] {
        d.json["accessors"][i]["normalized"] = json!(true);
    }
    d.json["accessors"][p]["min"] = json!([0,0,0]);
    d.json["accessors"][p]["max"] = json!([65535,65535,65535]);
    // UVs may carry just an upper bound.
    d.json["accessors"][u]["max"] = json!([65535,65535]);
    d.json["accessors"][n]["min"] = json!([-128,0,0]);
    d.json["accessors"][n]["max"] = json!([0,127,0]);
    let indices = d.add_indices(&[0,2,1, 0,1,3, 0,3,2, 1,2,3]);
    let attrs = json!({"POSITION":p,"NORMAL":n,"TANGENT":t,"TEXCOORD_0":u});
    d.push("meshes", json!({"primitives":[{"attributes":attrs,"indices":indices}]}));
    let input = d.write().unwrap();
    let options = Options { name: "quant".into(), kind: "prop".into(), preview: false };
    for engine in ["engine-a", "engine-b"] {
        let mut profile = profile::load(engine).unwrap();
        profile.extensions.push("KHR_mesh_quantization".into());
        profile.kind.get_mut("prop").unwrap().lods = vec![1.0];
        let done = ship(&input, &profile, &options).unwrap();
        for axis in 0..3 {
            let size = done.manifest["size_m"][axis].as_f64().unwrap();
            assert!((size - 1.).abs() < 1e-5, "{engine} size {size}");
        }
        let out = Doc::read(&done.files[0].1).unwrap();
        let attrs = list(&out.json, "meshes").iter().map(|m| &m["primitives"][0]["attributes"])
            .find(|a| a["TEXCOORD_0"].is_number()).unwrap();
        let index = |key: &str| attrs[key].as_u64().unwrap() as usize;
        let [p, u, n, t] = ["POSITION", "TEXCOORD_0", "NORMAL", "TANGENT"].map(index);
        let a = &out.json["accessors"];
        assert_eq!(a[p]["count"], 4);
        assert_eq!(a[u]["min"], json!([0,100]));
        assert_eq!(a[u]["max"], json!([50000,65535]));
        assert_eq!(a[u]["normalized"], true);
        assert!(out.floats(u).unwrap().0.contains(&(50000.0 / 65535.0)));
        let sign: f32 = if engine == "engine-a" { 1.0 } else { -1.0 };
        assert_eq!(out.floats(n).unwrap().0, [-sign, 0., 0.].repeat(4));
        assert_eq!(out.floats(t).unwrap().0, [0., 0., sign, -1.].repeat(4));
        if engine == "engine-a" {
            assert_eq!(a[p]["min"], json!([0,0,0]));
            assert_eq!(a[p]["max"], json!([65535,65535,65535]));
            assert_eq!(a[n]["min"], json!([-128,0,0]));
            assert_eq!(a[n]["max"], json!([-127,0,0]));
            assert_eq!(a[n]["normalized"], true);
        } else {
            assert_eq!(a[p]["min"], json!([-65535.,0.,-65535.]));
            assert_eq!(a[p]["max"], json!([0.,65535.,0.]));
            assert!(out.floats(p).unwrap().0.contains(&-65535.0));
        }
    }
}

#[test]
fn conversion_scales_raw_positions_and_normalized_morphs_but_keeps_weights() {
    let mut d = Doc { json: json!({}), bin: Vec::new() };
    let pos: [i16; 9] = [-500,0,0, 500,0,0, 0,500,0];
    let delta: [i16; 9] = [-32768,0,0, 32767,0,0, 0,0,0];
    let p = d.add_accessor(&pos.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(), 5122, "VEC3", 3);
    let t = d.add_accessor(&delta.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(), 5122, "VEC3", 3);
    let j = d.add_accessor(&[1,0,0,0].repeat(3), 5121, "VEC4", 3);
    let w = d.add_accessor(&[170,85,0,0].repeat(3), 5121, "VEC4", 3);
    d.json["accessors"][p]["normalized"] = json!(false);
    for i in [t, w] {
        d.json["accessors"][i]["normalized"] = json!(true);
    }
    let attrs = json!({"POSITION":p,"JOINTS_0":j,"WEIGHTS_0":w});
    d.push("meshes", json!({"primitives":[{"attributes":attrs,"targets":[{"POSITION":t}]}]}));
    scene::convert(&mut d, true, 2.0).unwrap();
    let sc = scene::read(&d).unwrap();
    let prim = &sc.meshes[0][0];
    assert_eq!(prim.positions[0].x, 1000.);
    assert_eq!(prim.skin[0], ([1,0,0,0], [170./255.,85./255.,0.,0.]));
    let target = d.json["meshes"][0]["primitives"][0]["targets"][0]["POSITION"].as_u64().unwrap() as usize;
    assert_eq!(d.floats(target).unwrap().0, [2.,0.,0., -2.,0.,0., 0.,0.,0.]);
}

/// Whole-number UVs mean nothing without the texture's own scale.
#[test]
fn whole_number_uvs_are_read_at_the_size_their_texture_gives_them() {
    let uv: [u16; 6] = [0,0, 4095,0, 0,4095];
    for (scale, normalized, want) in [
        (Some(2.0 / 4095.0), false, 2.0f32),
        (None, false, 4095.0 / 65535.0),
        (Some(2.0), true, 4095.0 / 65535.0),
    ] {
        let mut d = Doc { json: json!({}), bin: Vec::new() };
        let p = d.add_floats(&[0.,0.,0., 1.,0.,0., 0.,1.,0.], "VEC3");
        let u = d.add_accessor(&uv.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>(), 5123, "VEC2", 3);
        d.json["accessors"][u]["normalized"] = json!(normalized);
        let mut slot = json!({"index":0});
        if let Some(s) = scale {
            slot["extensions"] = json!({"KHR_texture_transform":{"scale":[s,s]}});
        }
        d.push("materials", json!({"normalTexture":slot}));
        d.push("meshes", json!({"primitives":[{"attributes":{"POSITION":p,"TEXCOORD_0":u},"material":0}]}));
        d.push("nodes", json!({"mesh":0}));
        let got = scene::read(&d).unwrap().meshes[0][0].uvs[1][0];
        assert!((got - want).abs() < 1e-5, "{got} is not {want}");
    }
}
