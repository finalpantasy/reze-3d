use reze_export::export_glb_bytes;
use reze_types::{
    ExportMeshEntry, ExportSceneView, MatId, MaterialDef, MeshData, MeshId, NodeDef, PartId,
};
use serde_json::Value;

// Duplicate positions along the join between adjacent triangles have independent UVs.
fn strip() -> MeshData {
    let mut mesh = MeshData::default();
    for i in 0..6 {
        let x = i as f32;
        mesh.positions
            .extend([[x, 0., 0.], [x + 1., 0., 0.], [x, 1., 0.]]);
        mesh.uvs.extend([[0.25, 0.], [1., 0.], [0.25, 1.]]);
        mesh.indices.push([i * 3, i * 3 + 1, i * 3 + 2]);
    }
    mesh.uvs1 = mesh.uvs.clone();
    mesh.normals = vec![[0., 0., 1.]; 18];
    mesh.tangents = vec![[1., 0., 0., 1.]; 18];
    mesh
}

fn export(a: &MeshData, b: &MeshData) -> Vec<u8> {
    let paints = ["paint", "brass"].map(|name| MaterialDef {
        id: name.into(),
        ..Default::default()
    });
    let nodes = [(1, "left"), (2, "right")].map(|(handle, name)| NodeDef {
        id: name.into(),
        handle: PartId(handle),
        parent: None,
        pivot: [0.; 3],
        translation: [0.; 3],
        rotation: [0., 0., 0., 1.],
        scale: [1.; 3],
        mesh_id: Some(name.into()),
        material_override: (handle == 2).then(|| "brass".into()),
        skin_id: None,
    });
    let scene = ExportSceneView {
        materials: vec![(MatId(1), &paints[0]), (MatId(2), &paints[1])],
        nodes: nodes.iter().collect(),
        meshes: [(1, "left", a), (2, "right", b)]
            .map(|(handle, id, data)| ExportMeshEntry {
                id,
                handle: MeshId(handle),
                material_id: Some("paint"),
                data,
            })
            .into(),
        ..Default::default()
    };
    export_glb_bytes(&scene, true).unwrap()
}

fn read(glb: &[u8]) -> (Value, &[u8]) {
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    (
        serde_json::from_slice(&glb[20..20 + len]).unwrap(),
        &glb[28 + len..],
    )
}

#[test]
fn matching_texture_attributes_share_bytes_across_independent_materials() {
    let a = strip();
    let mut b = a.clone();
    b.positions.iter_mut().for_each(|p| p[1] += 2.);
    b.uvs[0][1] = -0.;
    b.tangents[0][1] = -0.;
    let glb = export(&a, &b);
    assert_eq!(glb, export(&a, &b));
    let (doc, _) = read(&glb);
    let left = &doc["meshes"][0]["primitives"][0];
    let right = &doc["meshes"][1]["primitives"][0];
    assert_eq!(left["material"], 0);
    assert_eq!(right["material"], 1);
    assert_ne!(left["indices"], right["indices"]);
    let (l, r) = (&left["attributes"], &right["attributes"]);
    assert_ne!(l["POSITION"], r["POSITION"]);
    assert_ne!(l["NORMAL"], r["NORMAL"]);
    assert_ne!(l["TEXCOORD_0"], l["TEXCOORD_1"]);
    for name in ["TEXCOORD_0", "TEXCOORD_1", "TANGENT"] {
        assert!(l[name].is_number());
        assert_eq!(l[name], r[name]);
    }
    assert_eq!(doc["accessors"].as_array().unwrap().len(), 9);
    assert_eq!(doc["bufferViews"].as_array().unwrap().len(), 9);
}

#[test]
fn unsampled_seam_edits_and_mirrored_tangents_remain_distinct() {
    let a = strip();
    let mut b = a.clone();
    // Vertex 3 is absent from all eight sampled rows for this strip.
    assert_eq!(a.positions[1], a.positions[3]);
    b.tangents[3][3] = -1.;
    let (mirrored, _) = read(&export(&a, &b));
    let l = &mirrored["meshes"][0]["primitives"][0]["attributes"];
    let r = &mirrored["meshes"][1]["primitives"][0]["attributes"];
    assert_eq!(l["TEXCOORD_0"], r["TEXCOORD_0"]);
    assert_ne!(l["TANGENT"], r["TANGENT"]);

    b.uvs[3][0] = f32::from_bits(0.25_f32.to_bits() + 1);
    b.uvs1[3][0] = f32::from_bits(0.25_f32.to_bits() - 1);
    let glb = export(&a, &b);
    let (doc, bytes) = read(&glb);
    for (name, values) in [
        ("TEXCOORD_0", b.uvs.as_flattened()),
        ("TEXCOORD_1", b.uvs1.as_flattened()),
        ("TANGENT", b.tangents.as_flattened()),
    ] {
        let first = &doc["meshes"][0]["primitives"][0]["attributes"][name];
        let second = &doc["meshes"][1]["primitives"][0]["attributes"][name];
        assert_ne!(first, second);
        let accessor = &doc["accessors"][second.as_u64().unwrap() as usize];
        let view = &doc["bufferViews"][accessor["bufferView"].as_u64().unwrap() as usize];
        let start = view["byteOffset"].as_u64().unwrap() as usize;
        let expected: Vec<u8> = values.iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(&bytes[start..start + expected.len()], expected);
    }
}

#[test]
fn an_untextured_neighbor_cannot_supply_missing_coordinates_or_tangents() {
    let a = strip();
    let mut b = a.clone();
    b.uvs1.clear();
    b.tangents.clear();
    let (doc, _) = read(&export(&a, &b));
    let attributes = &doc["meshes"][1]["primitives"][0]["attributes"];
    assert!(attributes.get("TEXCOORD_1").is_none());
    assert!(attributes.get("TANGENT").is_none());
    assert_eq!(
        attributes["TEXCOORD_0"],
        doc["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_0"]
    );
}
