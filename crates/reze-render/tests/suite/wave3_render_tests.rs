use reze_render::{render_preview, RenderMode};
use reze_types::{
    ExportMeshEntry, ExportSceneView, GeneratedTextureMaps, MatId, MaterialDef, MeshData, MeshId,
    NodeDef, PartId, TextureStats,
};

fn unit_box_mesh() -> MeshData {
    let faces = [
        ([-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]),
        ([0.5, -0.5, -0.5], [-0.5, -0.5, -0.5], [-0.5, 0.5, -0.5], [0.5, 0.5, -0.5], [0.0, 0.0, -1.0], [-1.0, 0.0, 0.0, 1.0]),
        ([0.5, -0.5, 0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [0.5, 0.5, 0.5], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0, 1.0]),
        ([-0.5, -0.5, -0.5], [-0.5, -0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, 0.5, -0.5], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 1.0]),
        ([-0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0, 1.0]),
        ([-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, -0.5, 0.5], [-0.5, -0.5, 0.5], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0, 1.0]),
    ];
    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    let mut tangents = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(12);
    for (fi, &(a, b, c, d, n, t)) in faces.iter().enumerate() {
        let base = (fi * 4) as u32;
        positions.extend_from_slice(&[a, b, c, d]);
        normals.extend_from_slice(&[n, n, n, n]);
        uvs.extend_from_slice(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        tangents.extend_from_slice(&[t, t, t, t]);
        indices.push([base, base + 1, base + 2]);
        indices.push([base, base + 2, base + 3]);
    }
    MeshData {
        uvs1: Vec::new(),
        positions,
        indices,
        normals,
        uvs,
        mat_slots: vec![0; 12],
        closed: true,
        tangents,
        joints: Vec::new(),
        weights: Vec::new(),
        colors: Vec::new(),
    }
}

fn encode_rgb_png_fn(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                data.extend_from_slice(&f(x, y));
            }
        }
        writer.write_image_data(&data).unwrap();
    }
    out
}

fn decode_rgba(path: &std::path::Path) -> (u32, u32, Vec<u8>) {
    let bytes = std::fs::read(path).unwrap();
    let dec = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = dec.read_info().unwrap();
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut buf).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

#[test]
fn upgraded_render_preview_empty_degenerate_textured_and_clashing() {
    let tmp = std::env::temp_dir().join(format!("reze_render_w3_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. Empty scene
    let empty_view = ExportSceneView::default();
    let empty_png = tmp.join("empty.png");
    let rep_empty =
        render_preview(&empty_view, &empty_png, 256, 144, None, None, RenderMode::Sheet2x2)
            .expect("empty Sheet2x2");
    assert_eq!(rep_empty.clash_triangles, 0);

    // 2. Degenerate + textured + clashing scene
    let tex_maps = GeneratedTextureMaps {
        size: 64,
        albedo_png: encode_rgb_png_fn(64, 64, |x, y| {
            let chk = ((x / 8 + y / 8) % 2) as u8;
            if chk == 0 { [210, 120, 60] } else { [80, 110, 160] }
        }),
        normal_png: encode_rgb_png_fn(64, 64, |_, _| [128, 128, 255]),
        orm_png: encode_rgb_png_fn(64, 64, |x, _| [220, 70 + ((x * 2) as u8 % 80), 0]),
        content_hash: "test".into(),
        stats: TextureStats::default(),
    };
    let mat = MaterialDef {
        id: "tex_mat".into(),
        base_color: [1.0, 1.0, 1.0, 1.0],
        metallic: 0.0,
        roughness: 1.0,
        texture_id: Some("t0".into()),
        ..Default::default()
    };

    let mut box_m = unit_box_mesh();
    // Inject one degenerate collinear triangle into box_m
    let base = box_m.positions.len() as u32;
    box_m.positions.extend_from_slice(&[[0.0, 0.0, 0.0], [0.5, 0.0, 0.0], [0.25, 0.0, 0.0]]);
    box_m.normals.extend_from_slice(&[[0.0, 1.0, 0.0]; 3]);
    box_m.uvs.extend_from_slice(&[[0.0, 0.0]; 3]);
    box_m.tangents.extend_from_slice(&[[1.0, 0.0, 0.0, 1.0]; 3]);
    box_m.indices.push([base, base + 1, base + 2]);
    box_m.mat_slots.push(0);

    let n1 = NodeDef {
        id: "a".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
        mesh_id: Some("m".into()),
        material_override: None,
        skin_id: None,
    };
    let n2 = NodeDef {
        id: "b".into(),
        handle: PartId(2),
        translation: [0.2, 0.2, 0.2],
        ..n1.clone()
    };

    let view = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![("t0", &tex_maps)],
        meshes: vec![ExportMeshEntry {
            id: "m",
            handle: MeshId(1),
            material_id: Some("tex_mat"),
            data: &box_m,
        }],
        nodes: vec![&n1, &n2],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };

    let clash_p1 = tmp.join("sheet_a.png");
    let clash_p2 = tmp.join("sheet_b.png");
    let rep1 = render_preview(&view, &clash_p1, 640, 360, None, None, RenderMode::Sheet2x2).unwrap();
    let rep2 = render_preview(&view, &clash_p2, 640, 360, None, None, RenderMode::Sheet2x2).unwrap();
    assert!(rep1.clash_triangles > 0);
    assert_eq!(rep1.clash_triangles, rep2.clash_triangles);
    assert_eq!(std::fs::read(&clash_p1).unwrap(), std::fs::read(&clash_p2).unwrap());

    let (_, _, rgba) = decode_rgba(&clash_p1);
    let clash_px = rgba
        .chunks_exact(4)
        .filter(|px| px[0] == 255 && px[1] == 32 && px[2] == 32)
        .count();
    assert!(clash_px > 50, "expected crimson clash overlay pixels");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn sheet2x2_1280x720_latency_check() {
    let mat = MaterialDef::default();
    let box_m = unit_box_mesh();
    let mut nodes = Vec::new();
    for i in 0..16 {
        nodes.push(NodeDef {
            id: format!("n_{i}"),
            handle: PartId(i as u64 + 1),
            parent: None,
            pivot: [0.0; 3],
            translation: [(i % 4) as f64 * 1.4, (i / 4) as f64 * 1.4, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("m".into()),
            material_override: None,
            skin_id: None,
        });
    }
    let node_refs: Vec<&NodeDef> = nodes.iter().collect();
    let view = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "m",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &box_m,
        }],
        nodes: node_refs,
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };

    let tmp = std::env::temp_dir().join(format!("reze_render_perf_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let out = tmp.join("hd.png");
    // Warmup + 3 measured passes
    let _ = render_preview(&view, &out, 1280, 720, None, None, RenderMode::Sheet2x2).unwrap();
    let mut times = Vec::new();
    for _ in 0..3 {
        let rep = render_preview(&view, &out, 1280, 720, None, None, RenderMode::Sheet2x2).unwrap();
        assert_eq!((rep.width, rep.height), (1280, 720));
        times.push(rep.render_ms);
    }
    times.sort_by(|a, b| a.total_cmp(b));
    let median_ms = times[1];

    // Strict < 35 ms latency gate is enforced in release builds; debug builds log timing cleanly.
    #[cfg(not(debug_assertions))]
    assert!(
        median_ms < 35.0,
        "1280x720 Sheet2x2 median {median_ms:.2} ms >= 35 ms"
    );
    let _ = median_ms;
    let _ = std::fs::remove_dir_all(&tmp);
}
