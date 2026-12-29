//! Smaller files and many copies: what comes out must decode to what went in.

use reze_export::{layout_glb, Options};
use reze_types::{ExportMeshEntry, ExportSceneView, MeshData, MeshId, NodeDef, PartId};
use serde_json::Value;
use std::collections::BTreeMap;

fn wave() -> MeshData {
    let n = 40u32;
    let mut m = MeshData::default();
    for y in 0..=n {
        for x in 0..=n {
            let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
            m.positions.push([u * 3.0 + 5.0, (u * 9.0).sin() * 0.2, v * 2.0]);
            let slope = -(u * 9.0).cos() * 0.6;
            let len = (slope * slope + 1.0).sqrt();
            m.normals.push([slope / len, 1.0 / len, 0.0]);
            m.uvs.push([u, v]);
        }
    }
    for y in 0..n {
        for x in 0..n {
            let a = y * (n + 1) + x;
            m.indices.extend([[a, a + n + 1, a + 1], [a + 1, a + n + 1, a + n + 2]]);
        }
    }
    m.mat_slots = vec![0; m.indices.len()];
    m
}

fn node(i: u32, x_scale: f64) -> NodeDef {
    NodeDef {
        id: format!("n{i}"),
        handle: PartId(i as u64 + 1),
        parent: None,
        pivot: [0.0; 3],
        translation: [i as f64, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [x_scale, 1.0, 1.0],
        mesh_id: Some("m".into()),
        material_override: None,
        skin_id: None,
    }
}

fn export_bytes(m: &MeshData, nodes: &[NodeDef], o: &Options) -> Vec<u8> {
    let view = ExportSceneView {
        materials: vec![],
        textures: vec![],
        meshes: vec![ExportMeshEntry { id: "m", handle: MeshId(1), data: m, material_id: None }],
        nodes: nodes.iter().collect(),
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    let glb = layout_glb(&view, true, Default::default(), None, o).unwrap();
    let bytes = glb.to_vec();
    assert_eq!(bytes.len(), glb.size());
    bytes
}

fn file(m: &MeshData, nodes: &[NodeDef], o: &Options) -> (Value, Vec<u8>) {
    let bytes = export_bytes(m, nodes, o);
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize, bytes.len());
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    (serde_json::from_slice(&bytes[20..20 + len]).unwrap(), bytes[28 + len..].to_vec())
}

fn stream(j: &Value, bin: &[u8], accessor: &Value) -> Vec<u8> {
    let v = &j["bufferViews"][j["accessors"][accessor.as_u64().unwrap() as usize]["bufferView"].as_u64().unwrap() as usize];
    let n = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0) as usize;
    let e = &v["extensions"]["EXT_meshopt_compression"];
    if e.is_null() {
        return bin[n(v, "byteOffset")..][..n(v, "byteLength")].to_vec();
    }
    let (count, stride) = (n(e, "count"), n(e, "byteStride"));
    let from = &bin[n(e, "byteOffset")..][..n(e, "byteLength")];
    let mut out = vec![0u8; count * stride];
    if e["mode"] == "TRIANGLES" {
        let mut i = vec![0u32; count];
        meshoptimizer::decode_index_buffer(&mut i, count, from, from.len()).unwrap();
        out = i.iter().flat_map(|v| v.to_le_bytes()).collect();
    } else {
        meshoptimizer::decode_vertex_buffer(&mut out, count, stride, from, from.len()).unwrap();
        if e["filter"] == "OCTAHEDRAL" {
            meshoptimizer::decode_filter_oct(&mut out, count, stride).unwrap();
        }
    }
    assert_eq!(out.len(), n(v, "byteLength"));
    out
}

#[test]
fn packed_and_quantized_files_decode_to_the_same_shape() {
    let m = wave();
    let plain = file(&m, &[node(0, 1.0)], &Options::default());
    let o = Options { quantize: true, compress: true, ..Default::default() };
    let (j, bin) = file(&m, &[node(0, 1.0)], &o);
    assert!(bin.len() * 3 < plain.1.len(), "{} of {}", bin.len(), plain.1.len());
    let a = &j["meshes"][0]["primitives"][0];
    let (mv, scale) = (&j["nodes"][0]["translation"], &j["nodes"][0]["scale"]);
    let points = stream(&j, &bin, &a["attributes"]["POSITION"]);
    for (b, p) in points.chunks(8).zip(&m.positions) {
        for k in 0..3 {
            let q = u16::from_le_bytes([b[k * 2], b[k * 2 + 1]]) as f64;
            let x = q * scale[k].as_f64().unwrap() + mv[k].as_f64().unwrap();
            assert!((x - p[k] as f64).abs() < 1e-4, "{x} {}", p[k]);
        }
    }
    let normals = stream(&j, &bin, &a["attributes"]["NORMAL"]);
    for (b, n) in normals.chunks(4).zip(&m.normals) {
        let dot: f32 = (0..3).map(|k| b[k] as i8 as f32 / 127.0 * n[k]).sum();
        assert!(dot > 0.98, "{dot}");
    }
    // whole triangles may start at another corner, which looks the same
    let turn = |t: [u32; 3]| {
        let k = (0..3).min_by_key(|k| t[*k]).unwrap();
        [t[k], t[(k + 1) % 3], t[(k + 2) % 3]]
    };
    let tris = stream(&j, &bin, &a["indices"]);
    let tris: Vec<u32> = tris.chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
    let tris: Vec<_> = tris.chunks(3).map(|t| turn([t[0], t[1], t[2]])).collect();
    assert_eq!(tris, m.indices.iter().map(|t| turn(*t)).collect::<Vec<_>>());
}

#[test]
fn copies_become_one_node_and_mirrored_ones_stay_right() {
    let m = wave();
    let nodes: Vec<_> = (0..10).map(|i| node(i, if i < 6 { 1.0 } else { -1.0 })).collect();
    let o = Options { instancing: true, ..Default::default() };
    let (j, bin) = file(&m, &nodes, &o);
    let out = j["nodes"].as_array().unwrap();
    assert_eq!(out.len(), 2);
    assert_eq!(j["scenes"][0]["nodes"].as_array().unwrap().len(), 2);
    let mut seen = Vec::new();
    for n in out {
        let flip = n["scale"][0].as_f64().unwrap_or(1.0);
        let a = &n["extensions"]["EXT_mesh_gpu_instancing"]["attributes"];
        let x = |name: &str| -> Vec<f64> {
            stream(&j, &bin, &a[name]).chunks(12).map(|b| f32::from_le_bytes(b[..4].try_into().unwrap()) as f64).collect()
        };
        for (t, s) in x("TRANSLATION").into_iter().zip(x("SCALE")) {
            assert!(s > 0.0);
            seen.push((flip * t, flip * s));
        }
    }
    assert_eq!(seen, nodes.iter().map(|n| (n.translation[0], n.scale[0])).collect::<Vec<_>>());
}

#[test]
fn detail_levels_hang_on_the_node() {
    let m = wave();
    let small = MeshData { indices: m.indices[..200].to_vec(), mat_slots: vec![0; 200], ..m.clone() };
    let lods = BTreeMap::from([("m".to_string(), vec![small])]);
    let o = Options { lods: Some(&lods), ..Default::default() };
    let (j, _) = file(&m, &[node(0, 1.0)], &o);
    let n = &j["nodes"][0];
    let far = n["extensions"]["MSFT_lod"]["ids"][0].as_u64().unwrap() as usize;
    let mesh = &j["meshes"][j["nodes"][far]["mesh"].as_u64().unwrap() as usize];
    let i = mesh["primitives"][0]["indices"].as_u64().unwrap() as usize;
    assert_eq!(j["accessors"][i]["count"], 600);
    assert_eq!(n["extras"]["MSFT_screencoverage"].as_array().unwrap().len(), 2);
    assert_eq!(j["scenes"][0]["nodes"], serde_json::json!([0]));
    assert!(n.get("children").is_none());

    // Some importers display every parentless node, including detached LODs.
    // A default export must physically omit the alternatives.
    let (plain, _) = file(&m, &[node(0, 1.0)], &Options::default());
    assert_eq!(plain["nodes"].as_array().unwrap().len(), 1);
    assert_eq!(plain["meshes"].as_array().unwrap().len(), 1);
    assert_eq!(plain["nodes"][0]["mesh"], 0);
    assert!(plain["nodes"][0]["extensions"]["MSFT_lod"].is_null());
    let full = plain["meshes"][0]["primitives"][0]["indices"].as_u64().unwrap() as usize;
    assert_eq!(plain["accessors"][full]["count"].as_u64(), Some((m.indices.len() * 3) as u64));
}

#[test]
fn printing_packed_copies_preserves_size_placement_and_winding() {
    let mesh = MeshData {
        positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
        indices: vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]],
        normals: vec![[0., 1., 0.]; 4],
        uvs: vec![[0., 0.]; 4],
        mat_slots: vec![0; 4],
        ..Default::default()
    };
    let nodes: Vec<_> = (0..4)
        .map(|i| {
            let mut n = node(i, if i < 2 { 1. } else { -1. });
            n.translation = [3. * i as f64, 0.5, -2.];
            n
        })
        .collect();
    let dir = std::env::temp_dir().join(format!("reze-print-copies-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let input = dir.join("model.glb");
    let output = dir.join("model.stl");
    let mut control = None;
    for instancing in [false, true] {
        for quantize in [false, true] {
            let opts = Options {
                instancing,
                quantize,
                ..Default::default()
            };
            let bytes = export_bytes(&mesh, &nodes, &opts);
            std::fs::write(&input, &bytes).unwrap();
            let m = reze_io::convert(&input, &output, Default::default()).unwrap();
            assert_eq!(m.triangles(), 16, "instancing={instancing}, quantize={quantize}");
            let (lo, hi) = m.bounds().unwrap();
            for i in 0..3 {
                assert!((lo[i] - [0., 0.5, -2.][i]).abs() < 1e-6);
                assert!((hi[i] - [9., 1.5, -1.][i]).abs() < 1e-6);
            }
            let stl = std::fs::read(&output).unwrap();
            assert_eq!(stl.len(), 84 + 50 * 16);
            let mut faces: Vec<_> = stl[84..].chunks_exact(50).map(|face| face[12..48].to_vec()).collect();
            faces.sort();
            assert_eq!(control.get_or_insert_with(|| faces.clone()), &faces);
            let copy = dir.join("copy.glb");
            reze_io::convert(&input, &copy, Default::default()).unwrap();
            assert_eq!(std::fs::read(copy).unwrap(), bytes);
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}
