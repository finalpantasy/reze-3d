//! Paint baked on a private mesh is stored as a node override. Identically
//! shaped islands on that mesh may sample entirely different paint.
use super::{finish, picture, AtlasOptions, MatId, MaterialDef, Mesh, MeshData, MeshId, Model, NodeDef, PartId, Plan};
use reze_types::{AlphaMode, ClearcoatDef};

fn stripes(a: [u8; 3], b: [u8; 3]) -> Vec<u8> {
    let bytes: Vec<_> = (0..32 * 32).flat_map(|i| if i % 32 < 16 { a } else { b }).collect();
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, 32, 32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&bytes).unwrap();
    out
}

fn case() -> (Model, Plan) {
    let mut maps = picture([0; 3], [0; 3], "");
    maps.size = 32;
    maps.albedo_png = stripes([224, 40, 36], [25, 66, 210]);
    maps.normal_png = stripes([128, 128, 255], [128, 128, 255]);
    maps.orm_png = stripes([200, 96, 2], [250, 74, 188]);
    let mut data = MeshData::default();
    for side in 0..2 {
        for [x, y] in [[0., 0.], [1., 0.], [1., 1.], [0., 1.]] {
            data.positions.push([x + 2.0 * side as f32, y, 0.]);
            data.uvs.push([0.125 + 0.5 * side as f32 + x * 0.25, 0.25 + y * 0.5]);
            data.normals.push([0., 0., 1.]);
        }
        data.indices.extend([[0, 1, 2], [0, 2, 3]].map(|t| t.map(|i| i + side * 4)));
    }
    let paint = MaterialDef {
        id: "wear".into(), base_color: [1.; 4], texture_id: Some("worn".into()),
        double_sided: true, clearcoat: Some(ClearcoatDef { factor: 0.8, roughness: 0.3 }),
        ..Default::default()
    };
    let node = NodeDef {
        id: "front".into(), handle: PartId(1), mesh_id: Some("face".into()), parent: None,
        pivot: [0.; 3], translation: [0.; 3], rotation: [0., 0., 0., 1.], scale: [1.; 3],
        material_override: Some("wear".into()), skin_id: None,
    };
    let model = Model {
        materials: vec![(MatId(1), paint)], textures: [("worn".into(), maps)].into(),
        meshes: vec![Mesh { id: "face".into(), handle: MeshId(1), material: None, data }],
        nodes: vec![node], skeletons: vec![], clips: vec![], attached: Default::default(),
    };
    let plan = Plan {
        atlas: Some(AtlasOptions { size: 128, count: 1, density: 16.0, share: true, ..Default::default() }),
        ..Default::default()
    };
    (model, plan)
}

#[test]
fn identically_shaped_islands_keep_both_paints_and_packed_channels() {
    let (mut m, plan) = case();
    let report = finish(&mut m, &plan).unwrap();
    assert_eq!(report["left_out_finished"], 0);
    assert_eq!(report["shared_charts"], 0);
    assert!(report.get("resampled_paint").is_none());
    assert_eq!(m.textures.len(), 1);
    let sheet = &m.textures["atlas0"];
    let material = m.material(m.meshes[0].material.as_deref()).unwrap();
    assert!(material.double_sided);
    assert_eq!(material.clearcoat.unwrap().roughness, 0.3);
    assert!(m.nodes[0].material_override.is_none());
    let d = &m.meshes[0].data;
    d.validate().unwrap();
    for (bytes, expected) in [
        (&sheet.albedo_png, [[224, 40, 36], [25, 66, 210]]),
        (&sheet.orm_png, [[200, 96, 2], [250, 74, 188]]),
    ] {
        let mut r = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
        let mut rgb = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut rgb).unwrap();
        for t in &d.indices {
            let right = d.positions[t[0] as usize][0] >= 2.0;
            let [x, y] = [0, 1].map(|k| {
                let mean: f32 = t.iter().map(|&i| d.uvs[i as usize][k] / 3.).sum();
                (mean * sheet.size as f32) as usize
            });
            let offset = 3 * (x + sheet.size as usize * y);
            assert_eq!(&rgb[offset..offset + 3], &expected[right as usize]);
        }
    }
}

#[test]
fn lower_paint_density_is_visible_in_the_report() {
    let (mut m, mut plan) = case();
    plan.atlas.as_mut().unwrap().density = 4.;
    let report = finish(&mut m, &plan).unwrap();
    assert_eq!(report["paint_density_percent"], 35);
    assert!(report["resampled_paint"].as_str().unwrap().contains("35%"));
    assert!(report.get("resampled").is_none());
}

#[test]
fn placements_must_agree_before_changing_a_mesh() {
    let (mut m, plan) = case();
    m.nodes.push(NodeDef { id: "back".into(), handle: PartId(2), ..m.nodes[0].clone() });
    m.nodes[1].material_override = None;
    assert_eq!(m.prepare_paint(&plan), 0);
    m.nodes[1].material_override = Some("other".into());
    assert_eq!(m.prepare_paint(&plan), 0);
    m.nodes[1].material_override = Some("wear".into());
    assert_eq!(m.prepare_paint(&Plan::default()), 0);
    assert_eq!(m.prepare_paint(&plan), 1);
    assert_eq!(m.prepare_paint(&plan), 0);
    assert!(m.nodes.iter().all(|n| n.material_override.is_none()));
    assert_eq!(m.meshes[0].material.as_deref(), Some("wear"));
}

#[test]
fn unsupported_overrides_keep_their_original_maps() {
    for why in ["moving", "import", "glow", "blend", "coat=1", "lamp=1", "specular=0", "normal_scale=0.125"] {
        let (mut m, mut plan) = case();
        let mat = &mut m.materials[0].1;
        match why {
            "moving" => { plan.moving.insert("face".into()); }
            "import" => mat.imported = Some(Default::default()),
            "glow" => mat.emissive[1] = 1.0,
            "blend" => mat.alpha_mode = AlphaMode::Blend,
            flag => m.textures.get_mut("worn").unwrap().content_hash = format!("hash;{flag}"),
        }
        let before = m.textures["worn"].clone();
        let uv = m.meshes[0].data.uvs.clone();
        finish(&mut m, &plan).unwrap();
        assert_eq!(m.nodes[0].material_override.as_deref(), Some("wear"), "{why}");
        assert_eq!(m.meshes[0].data.uvs, uv, "{why}");
        assert_eq!(m.textures["worn"], before, "{why}");
    }
}
