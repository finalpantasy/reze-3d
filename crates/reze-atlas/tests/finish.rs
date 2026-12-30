//! A detailed box baked onto a plain one: no holes, and the groove shows in the normal map.

use reze_atlas::{finish, AtlasOptions, Bake, Mesh, Model, Plan};
use reze_types::{MatId, MaterialDef, MeshData, MeshId, NodeDef, PartId};

#[path = "finish/projection.rs"]
mod projection;

#[path = "finish/weathering.rs"]
mod weathering;

#[path = "finish/shapes.rs"]
mod shapes;

#[test]
fn masters_increase_sheet_density_while_draft_sizes_only_cap_it() {
    for (edge, expected, density) in [(512, 512, 256.), (4096, 4096, 1024.), (8192, 8192, 2048.)] {
        let mut atlas = AtlasOptions::default();
        atlas.cap(edge);
        assert_eq!((atlas.size, atlas.density), (expected, density));
        assert_eq!((atlas.pad, atlas.count), (4, 4));
    }
}

/// A box of side `2h` with its top face pushed to `top`.
fn cube(h: f32, top: f32) -> MeshData {
    let mut m = MeshData { closed: false, ..Default::default() };
    for axis in 0..3 {
        for side in [-1.0f32, 1.0] {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let base = m.positions.len() as u32;
            for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let mut p = [0.0; 3];
                p[axis] = side * h;
                p[u] = a * h;
                p[v] = b * h;
                p[1] = p[1].min(top);
                let mut n = [0.0; 3];
                n[axis] = side;
                m.positions.push(p);
                m.normals.push(n);
                m.uvs.push([0.0, 0.0]);
            }
            let q = if side > 0.0 { [[0, 1, 2], [0, 2, 3]] } else { [[0, 2, 1], [0, 3, 2]] };
            m.indices.extend(q.map(|t| t.map(|i| base + i)));
        }
    }
    m
}

#[test]
fn baking_covers_corners_and_keeps_the_color() {
    let paint = |id: &str, c: [f32; 4]| MaterialDef { id: id.into(), base_color: c, ..Default::default() };
    let mesh = |id: &str, h: u64, m: &str, data| Mesh { id: id.into(), handle: MeshId(h), material: Some(m.into()), data };
    let mut model = Model {
        materials: vec![(MatId(1), paint("grey", [0.2, 0.2, 0.2, 1.0])), (MatId(2), paint("red", [1.0, 0.0, 0.0, 1.0]))],
        textures: Default::default(),
        meshes: vec![mesh("low", 1, "grey", cube(0.5, 0.5)), mesh("high", 2, "red", cube(0.52, 0.4))],
        nodes: vec![NodeDef { id: "n".into(), handle: PartId(1), mesh_id: Some("low".into()), parent: None, pivot: [0.0; 3], translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], material_override: None, skin_id: None }],
        skeletons: Vec::new(),
        clips: Vec::new(),
        attached: Default::default(),
    };
    let plan = Plan {
        atlas: Some(AtlasOptions { size: 256, count: 1, density: 64.0, ..Default::default() }),
        bakes: vec![Bake { low: vec!["low".into()], high: vec!["high".into()], cage: 0.0 }],
        ..Default::default()
    };
    finish(&mut model, &plan).unwrap();
    model.meshes[0].data.validate().unwrap();
    let sheet = &model.textures["atlas0"];
    let decode = |bytes: &[u8]| {
        let mut r = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
        let mut buf = vec![0; r.output_buffer_size().unwrap()];
        r.next_frame(&mut buf).unwrap();
        buf
    };
    let (color, normal) = (decode(&sheet.albedo_png), decode(&sheet.normal_png));
    let data = &model.meshes[0].data;
    let size = sheet.size as f32;
    // every corner, edge and inside point of every triangle got the detailed color
    for t in &data.indices {
        for w in [[0.98, 0.01, 0.01], [0.01, 0.98, 0.01], [0.01, 0.01, 0.98], [0.34, 0.33, 0.33], [0.5, 0.49, 0.01]] {
            let at = [0, 1].map(|k| (0..3).map(|i| data.uvs[t[i] as usize][k] * w[i]).sum::<f32>() * size);
            let i = (at[1] as usize * sheet.size as usize + at[0] as usize) * 3;
            assert!(color[i] > 240 && color[i + 1] < 16, "{:?} at {at:?}", &color[i..i + 3]);
            // away from the edges the two surfaces face the same way
            if w[0] == 0.34 {
                assert!(normal[i + 2] > 230, "{:?} at {at:?}", &normal[i..i + 3]);
            }
        }
    }
}

#[test]
fn second_uvs_follow_their_vertices_and_imported_looks_are_left_alone() {
    // UV1 tied to the position, so a vertex that moved or was copied shows
    let mark = |p: [f32; 3]| [p[0] + 2.0 * p[2], p[1]];
    let second = |mut m: MeshData| {
        m.uvs1 = m.positions.iter().map(|p| mark(*p)).collect();
        m
    };
    let paint = |id: &str| MaterialDef { id: id.into(), base_color: [0.2, 0.3, 0.4, 1.0], ..Default::default() };
    let kept = MaterialDef { imported: Some(Default::default()), ..paint("kept") };
    let mesh = |id: &str, h: u64, m: &str, data| Mesh { id: id.into(), handle: MeshId(h), material: Some(m.into()), data };
    let node = |id: &str, h: u64, m: &str| NodeDef { id: id.into(), handle: PartId(h), mesh_id: Some(m.into()), parent: None, pivot: [0.0; 3], translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], material_override: None, skin_id: None };
    let mut model = Model {
        materials: vec![(MatId(1), paint("grey")), (MatId(2), kept), (MatId(3), paint("red"))],
        textures: Default::default(),
        meshes: vec![
            mesh("low", 1, "grey", second(cube(0.5, 0.5))),
            mesh("high", 2, "red", cube(0.52, 0.4)),
            mesh("a", 3, "grey", second(cube(0.2, 0.2))),
            mesh("b", 4, "kept", second(cube(0.3, 0.3))),
        ],
        nodes: vec![node("n", 1, "low"), node("na", 2, "a"), node("nb", 3, "b")],
        skeletons: Vec::new(),
        clips: Vec::new(),
        attached: Default::default(),
    };
    let plan = Plan {
        atlas: Some(AtlasOptions { size: 256, count: 1, density: 64.0, ..Default::default() }),
        bakes: vec![Bake { low: vec!["low".into()], high: vec!["high".into()], cage: 0.0 }],
        ..Default::default()
    };
    let report = finish(&mut model, &plan).unwrap();
    assert_eq!(report["left_out_imported"], 1);
    let untouched = model.meshes.iter().find(|m| m.id == "b").unwrap();
    assert_eq!((untouched.material.as_deref(), untouched.data.positions.len()), (Some("kept"), 24));
    for m in &model.meshes {
        m.data.validate().unwrap();
        assert_eq!(m.data.uvs1.len(), m.data.positions.len(), "{}", m.id);
        assert!(m.data.positions.iter().zip(&m.data.uvs1).all(|(p, uv)| *uv == mark(*p)), "{}", m.id);
    }
}

/// One picture of a single color, with the settings a made texture carries after its hash.
fn picture(color: [u8; 3], orm: [u8; 3], says: &str) -> reze_types::GeneratedTextureMaps {
    let png = |c: [u8; 3]| {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, 4, 4);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&c.repeat(16)).unwrap();
        out
    };
    let stats = reze_types::TextureStats { roughness_mean: 0.0, roughness_std: 0.0, metallic_mid_share: 0.0, metal_linear_luminance: 0.0, ao_mean: 1.0, ao_std: 0.0, normal_b_mean: 1.0 };
    reze_types::GeneratedTextureMaps { size: 4, albedo_png: png(color), normal_png: png([128, 128, 255]), orm_png: png(orm), content_hash: format!("x{says}"), stats }
}

/// The color and the roughness-metal picture under the middle of a mesh's first triangle, and what its material multiplies them by.
fn shown(model: &Model, mesh: &str) -> ([u8; 3], [u8; 3]) {
    let m = model.meshes.iter().find(|m| m.id == mesh).unwrap();
    let look = model.materials.iter().map(|m| &m.1).find(|l| Some(&l.id) == m.material.as_ref()).unwrap();
    assert_eq!((look.base_color, look.roughness, look.metallic), ([1.0; 4], 1.0, 1.0));
    let sheet = &model.textures[look.texture_id.as_ref().unwrap()];
    let at = [0, 1].map(|k| m.data.indices[0].iter().map(|&i| m.data.uvs[i as usize][k] / 3.0).sum::<f32>() * sheet.size as f32);
    [&sheet.albedo_png, &sheet.orm_png]
        .map(|bytes| {
            let mut r = png::Decoder::new(std::io::Cursor::new(&bytes[..])).read_info().unwrap();
            let mut buf = vec![0; r.output_buffer_size().unwrap()];
            r.next_frame(&mut buf).unwrap();
            let i = (at[1] as usize * sheet.size as usize + at[0] as usize) * 3;
            [buf[i], buf[i + 1], buf[i + 2]]
        })
        .into()
}

#[test]
fn pictures_are_colored_as_their_look_shows_them() {
    let look = |id: &str, c: [f32; 3], rough: f32, metal: f32| MaterialDef {
        id: id.into(),
        base_color: [c[0], c[1], c[2], 1.0],
        roughness: rough,
        metallic: metal,
        texture_id: Some(format!("t_{id}")),
        ..Default::default()
    };
    let ids = ["dyed", "scaled", "plain", "glass", "brushed"];
    let mut data = cube(0.5, 0.5);
    for (k, uv) in data.uvs.iter_mut().enumerate() {
        *uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]][k % 4];
    }
    let mut model = Model {
        materials: vec![
            (MatId(1), look("dyed", [0.5, 0.0, 1.0], 0.3, 0.9)),
            (MatId(2), look("scaled", [1.0; 3], 0.5, 0.5)),
            (MatId(3), look("plain", [0.0, 1.0, 0.0], 0.3, 0.9)),
            (MatId(4), look("glass", [1.0; 3], 0.1, 0.0)),
            (MatId(5), look("brushed", [1.0; 3], 0.1, 1.0)),
        ],
        textures: [
            ("t_dyed", picture([255, 255, 188], [255, 200, 100], "")),
            ("t_scaled", picture([200, 100, 50], [255, 200, 100], ";tint=1")),
            ("t_plain", picture([90, 90, 90], [255, 200, 100], ";flat=1")),
            ("t_glass", picture([255; 3], [255, 20, 0], ";transmission=0.95;ior=1.5")),
            ("t_brushed", picture([200; 3], [255, 60, 255], ";aniso=0.7")),
        ]
        .map(|(id, t)| (id.to_string(), t))
        .into_iter()
        .collect(),
        meshes: ids.iter().zip(1..).map(|(id, h)| Mesh { id: id.to_string(), handle: MeshId(h), material: Some(id.to_string()), data: data.clone() }).collect(),
        nodes: ids
            .iter()
            .zip(1..)
            .map(|(id, h)| NodeDef { id: format!("n_{id}"), handle: PartId(h), mesh_id: Some(id.to_string()), parent: None, pivot: [0.0; 3], translation: [h as f64 * 2.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], material_override: None, skin_id: None })
            .collect(),
        skeletons: Vec::new(),
        clips: Vec::new(),
        attached: Default::default(),
    };
    // every mesh stands somewhere else, so none are joined
    let plan = Plan { atlas: Some(AtlasOptions { size: 512, count: 1, density: 32.0, ..Default::default() }), ..Default::default() };
    finish(&mut model, &plan).unwrap();
    let left: Vec<&str> = model.meshes.iter().filter_map(|m| m.material.as_deref()).filter(|m| !m.starts_with("atlas")).collect();
    assert_eq!(left, ["glass", "brushed"]);
    let joined: Vec<&str> = model.meshes.iter().filter(|m| m.material.as_deref().is_some_and(|m| m.starts_with("atlas"))).map(|m| m.id.as_str()).collect();
    assert!(!joined.is_empty());
    let near = |a: [u8; 3], b: [i32; 3]| a.iter().zip(b).all(|(a, b)| (*a as i32 - b).abs() <= 2);
    // half of full light is 188 as stored; blue 188 is half light already
    let want = [("dyed", [188, 0, 188], [255, 200, 100]), ("scaled", [200, 100, 50], [255, 100, 50]), ("plain", [0, 255, 0], [255, 200, 100])];
    for (id, color, orm) in want.into_iter().filter(|w| joined.contains(&w.0)) {
        let got = shown(&model, id);
        assert!(near(got.0, color) && near(got.1, orm), "{id}: {got:?}");
    }
    assert_eq!(joined.len(), 3, "{joined:?}");
}

#[test]
fn m24_reg_bake_and_atlas_handle_missing_or_nan_uvs_nonsquare_png_and_odd_pad_without_seam_bleed() {
    let png_rect = |w: u32, h: u32, c: [u8; 3]| {
        let mut out = Vec::new();
        let mut e = png::Encoder::new(&mut out, w, h);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.write_header().unwrap().write_image_data(&c.repeat((w * h) as usize)).unwrap();
        out
    };
    let stats = reze_types::TextureStats {
        roughness_mean: 0.0, roughness_std: 0.0, metallic_mid_share: 0.0,
        metal_linear_luminance: 0.0, ao_mean: 1.0, ao_std: 0.0, normal_b_mean: 1.0,
    };
    let nonsquare = reze_types::GeneratedTextureMaps {
        size: 8,
        albedo_png: png_rect(8, 2, [240, 20, 20]),
        normal_png: png_rect(8, 2, [128, 128, 255]),
        orm_png: png_rect(8, 2, [255, 140, 0]),
        content_hash: "rect".into(),
        stats,
    };

    let mut low = cube(0.5, 0.5);
    low.uvs.clear();
    let mut high = cube(0.51, 0.45);
    high.uvs.clear();
    let mut nan_cube = cube(0.4, 0.4);
    nan_cube.uvs[0] = [f32::NAN, f32::INFINITY];

    let make_model = || Model {
        materials: vec![
            (MatId(1), MaterialDef { id: "grey".into(), base_color: [0.9, 0.1, 0.1, 1.0], ..Default::default() }),
            (MatId(2), MaterialDef { id: "red".into(), base_color: [0.95, 0.1, 0.1, 1.0], ..Default::default() }),
            (MatId(3), MaterialDef {
                id: "rect_look".into(),
                base_color: [1.0; 4],
                roughness: 1.0,
                metallic: 1.0,
                texture_id: Some("t_rect".into()),
                ..Default::default()
            }),
        ],
        textures: [("t_rect".to_string(), nonsquare.clone())].into_iter().collect(),
        meshes: vec![
            Mesh { id: "low".into(), handle: MeshId(1), material: Some("grey".into()), data: low.clone() },
            Mesh { id: "high".into(), handle: MeshId(2), material: Some("red".into()), data: high.clone() },
            Mesh { id: "textured".into(), handle: MeshId(3), material: Some("rect_look".into()), data: nan_cube.clone() },
        ],
        nodes: vec![
            NodeDef { id: "n1".into(), handle: PartId(1), mesh_id: Some("low".into()), parent: None, pivot: [0.0; 3], translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], material_override: None, skin_id: None },
            NodeDef { id: "n2".into(), handle: PartId(2), mesh_id: Some("textured".into()), parent: None, pivot: [0.0; 3], translation: [2.0, 0.0, 0.0], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], material_override: None, skin_id: None },
        ],
        skeletons: Vec::new(),
        clips: Vec::new(),
        attached: Default::default(),
    };
    let plan = Plan {
        atlas: Some(AtlasOptions { size: 128, count: 1, density: 48.0, pad: 1, ..Default::default() }),
        bakes: vec![Bake { low: vec!["low".into()], high: vec!["high".into()], cage: 0.0 }],
        ..Default::default()
    };

    let (mut m1, mut m2) = (make_model(), make_model());
    finish(&mut m1, &plan).unwrap();
    finish(&mut m2, &plan).unwrap();
    assert_eq!(m1.textures["atlas0"].albedo_png, m2.textures["atlas0"].albedo_png, "non-deterministic atlas bytes");

    // Verify odd pad = 1 dilates the 1-px gutter so bilinear filtering at chart borders never hits raw [128,128,128] grey.
    let sheet = &m1.textures["atlas0"];
    let mut r = png::Decoder::new(std::io::Cursor::new(&sheet.albedo_png)).read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    r.next_frame(&mut buf).unwrap();
    let s = sheet.size as usize;
    for mesh in &m1.meshes {
        for tri in &mesh.data.indices {
            for &vi in tri {
                let uv = mesh.data.uvs[vi as usize];
                assert!(uv[0].is_finite() && uv[1].is_finite());
                let (x, y) = (uv[0] as f64 * s as f64 - 0.5, uv[1] as f64 * s as f64 - 0.5);
                let (x0, y0) = (x.floor() as isize, y.floor() as isize);
                for dy in 0..=1 {
                    for dx in 0..=1 {
                        let px = (x0 + dx).rem_euclid(s as isize) as usize;
                        let py = (y0 + dy).rem_euclid(s as isize) as usize;
                        let k = (py * s + px) * 3;
                        assert_ne!(&buf[k..k + 3], &[128, 128, 128], "unpainted background bled into bilinear tap at ({px}, {py})");
                    }
                }
            }
        }
    }
}

#[test]
fn a_part_with_a_light_keeps_its_node_when_meshes_are_joined() {
    let ids = ["a", "lamp", "c"];
    let node = |i: usize| NodeDef { id: ids[i].into(), handle: PartId(i as u64 + 1), mesh_id: Some(ids[i].into()), parent: None, pivot: [0.0; 3], translation: [0.0; 3], rotation: [0.0, 0.0, 0.0, 1.0], scale: [1.0; 3], material_override: None, skin_id: None };
    let lamp = serde_json::from_str(r#"{"light":{"kind":"point","color":[1,1,1],"intensity":1}}"#).unwrap();
    let mut model = Model {
        materials: vec![(MatId(1), MaterialDef { id: "grey".into(), ..Default::default() })],
        textures: Default::default(),
        meshes: (0..3).map(|i| Mesh { id: ids[i].into(), handle: MeshId(i as u64 + 1), material: Some("grey".into()), data: cube(0.5, 0.5) }).collect(),
        nodes: (0..3).map(node).collect(),
        skeletons: Vec::new(),
        clips: Vec::new(),
        attached: [("lamp".to_string(), lamp)].into(),
    };
    let plan = Plan { atlas: Some(AtlasOptions { size: 256, count: 1, density: 16.0, ..Default::default() }), ..Default::default() };
    finish(&mut model, &plan).unwrap();
    let left: Vec<&str> = model.nodes.iter().map(|n| n.id.as_str()).collect();
    assert_eq!(left, ["a", "lamp"]);
    assert!(model.view().attached.is_some_and(|a| a.contains_key("lamp")));
}
