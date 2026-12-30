use reze_render::{render_preview, RenderMode};
use reze_types::{
    ExportMeshEntry, ExportSceneView, MatId, MaterialDef, MeshData, MeshId, NodeDef, PartId,
};

fn unit_box_mesh() -> MeshData {
    let faces = [
        ([-0.5, -0.5, 0.5], [0.5, -0.5, 0.5], [0.5, 0.5, 0.5], [-0.5, 0.5, 0.5], [0.0, 0.0, 1.0]),
        ([0.5, -0.5, -0.5], [-0.5, -0.5, -0.5], [-0.5, 0.5, -0.5], [0.5, 0.5, -0.5], [0.0, 0.0, -1.0]),
        ([0.5, -0.5, 0.5], [0.5, -0.5, -0.5], [0.5, 0.5, -0.5], [0.5, 0.5, 0.5], [1.0, 0.0, 0.0]),
        ([-0.5, -0.5, -0.5], [-0.5, -0.5, 0.5], [-0.5, 0.5, 0.5], [-0.5, 0.5, -0.5], [-1.0, 0.0, 0.0]),
        ([-0.5, 0.5, 0.5], [0.5, 0.5, 0.5], [0.5, 0.5, -0.5], [-0.5, 0.5, -0.5], [0.0, 1.0, 0.0]),
        ([-0.5, -0.5, -0.5], [0.5, -0.5, -0.5], [0.5, -0.5, 0.5], [-0.5, -0.5, 0.5], [0.0, -1.0, 0.0]),
    ];
    let mut positions = Vec::with_capacity(24);
    let mut normals = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    let mut indices = Vec::with_capacity(12);
    for (fi, &(a, b, c, d, n)) in faces.iter().enumerate() {
        let base = (fi * 4) as u32;
        positions.extend_from_slice(&[a, b, c, d]);
        normals.extend_from_slice(&[n, n, n, n]);
        uvs.extend_from_slice(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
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
        tangents: Vec::new(),
        joints: Vec::new(),
        weights: Vec::new(),
        colors: Vec::new(),
    }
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

fn count_clash_pixels(rgba: &[u8]) -> usize {
    rgba.chunks_exact(4)
        .filter(|px| px[0] == 255 && px[1] == 32 && px[2] == 32)
        .count()
}

#[test]
fn empty_scene_and_invalid_dimensions_handled_safely() {
    let empty_view = ExportSceneView::default();
    let tmp = std::env::temp_dir().join(format!("reze_render_empty_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();

    let bad_path = tmp.join("zero.png");
    assert!(render_preview(&empty_view, &bad_path, 0, 128, None, None, RenderMode::Pbr).is_err());
    assert!(render_preview(&empty_view, &bad_path, 128, 0, None, None, RenderMode::Pbr).is_err());
    assert!(
        render_preview(&empty_view, &bad_path, 128, 128, Some("missing_clip"), None, RenderMode::Pbr)
            .is_err()
    );

    let ok_path = tmp.join("empty_sheet.png");
    let rep = render_preview(&empty_view, &ok_path, 128, 96, None, None, RenderMode::Sheet2x2)
        .expect("empty scene renders cleanly");
    assert_eq!((rep.width, rep.height), (128, 96));
    assert_eq!(rep.clash_triangles, 0);
    let (w, h, rgba) = decode_rgba(&ok_path);
    assert_eq!((w, h), (128, 96));
    assert_eq!(rgba.len(), 128 * 96 * 4);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn degenerate_triangles_and_far_out_of_bounds_scene_do_not_panic() {
    let mat = MaterialDef::default();
    let degen_mesh = MeshData {
        uvs1: Vec::new(),
        positions: vec![
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.5, 0.0, 0.0], // zero-area collinear
            [1e5, 1e5, 1e5], // far outlier vertex
            [1e5 + 1.0, 1e5, 1e5],
            [1e5, 1e5 + 1.0, 1e5],
        ],
        indices: vec![[0, 1, 2], [3, 4, 5]],
        normals: vec![[0.0, 0.0, 1.0]; 6],
        uvs: vec![[0.0, 0.0]; 6],
        mat_slots: vec![0, 0],
        closed: false,
        tangents: Vec::new(),
        joints: Vec::new(),
        weights: Vec::new(),
        colors: Vec::new(),
    };
    let node = NodeDef {
        id: "degen".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [1e4, -1e4, 1e4],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
        mesh_id: Some("degen_m".into()),
        material_override: None,
        skin_id: None,
    };
    let view = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "degen_m",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &degen_mesh,
        }],
        nodes: vec![&node],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };

    let tmp = std::env::temp_dir().join(format!("reze_render_degen_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let out = tmp.join("degen.png");
    let rep = render_preview(&view, &out, 256, 192, None, None, RenderMode::Sheet2x2)
        .expect("degenerate/far scene renders without panic");
    let (w, h, _) = decode_rgba(&out);
    assert_eq!((w, h), (256, 192));
    assert_eq!(rep.width, 256);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn clash_overlay_detects_overlap_and_renders_deterministic_png() {
    let mat = MaterialDef::default();
    let box_mesh = unit_box_mesh();

    let n_a = NodeDef {
        id: "a".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
        mesh_id: Some("box".into()),
        material_override: None,
        skin_id: None,
    };
    let n_b_overlap = NodeDef {
        id: "b".into(),
        handle: PartId(2),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.25, 0.15, 0.15], // overlaps [-0.5..0.5]^3 across interior faces
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0],
        mesh_id: Some("box".into()),
        material_override: None,
        skin_id: None,
    };
    let n_b_clear = NodeDef {
        translation: [2.5, 0.0, 0.0],
        ..n_b_overlap.clone()
    };

    let tmp = std::env::temp_dir().join(format!("reze_render_clash_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. Overlapping scene -> crimson [255, 32, 32] clash pixels + deterministic PNG
    let view_hit = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "box",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &box_mesh,
        }],
        nodes: vec![&n_a, &n_b_overlap],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    let p1 = tmp.join("clash1.png");
    let p2 = tmp.join("clash2.png");
    let rep1 = render_preview(&view_hit, &p1, 320, 240, None, None, RenderMode::Clash).unwrap();
    let rep2 = render_preview(&view_hit, &p2, 320, 240, None, None, RenderMode::Clash).unwrap();
    assert!(rep1.clash_triangles > 0);
    assert_eq!(rep1.clash_triangles, rep2.clash_triangles);

    let b1 = std::fs::read(&p1).unwrap();
    let b2 = std::fs::read(&p2).unwrap();
    assert_eq!(b1, b2, "render_preview PNG output must be deterministic");

    let (_, _, rgba_hit) = decode_rgba(&p1);
    assert!(
        count_clash_pixels(&rgba_hit) > 50,
        "expected crimson [255, 32, 32] clash overlay pixels"
    );

    // 2. Clear scene -> 0 clash triangles and 0 clash pixels
    let view_clear = ExportSceneView {
        nodes: vec![&n_a, &n_b_clear],
        ..view_hit
    };
    let p_clear = tmp.join("clear.png");
    let rep_c = render_preview(&view_clear, &p_clear, 320, 240, None, None, RenderMode::Clash).unwrap();
    assert_eq!(rep_c.clash_triangles, 0);
    let (_, _, rgba_clear) = decode_rgba(&p_clear);
    assert_eq!(count_clash_pixels(&rgba_clear), 0);

    // 3. Sheet2x2 determinism check
    let s1 = tmp.join("sheet1.png");
    let s2 = tmp.join("sheet2.png");
    render_preview(&view_clear, &s1, 320, 240, None, None, RenderMode::Sheet2x2).unwrap();
    render_preview(&view_clear, &s2, 320, 240, None, None, RenderMode::Sheet2x2).unwrap();
    assert_eq!(std::fs::read(&s1).unwrap(), std::fs::read(&s2).unwrap());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn oversized_preview_keeps_the_previous_image() {
    let view = ExportSceneView::default();
    let path = std::env::temp_dir().join(format!("reze-render-limits-{}.png", std::process::id()));
    std::fs::write(&path, b"previous image").unwrap();
    for (mode, height) in [(RenderMode::Pbr, 16_384), (RenderMode::Sheet2x2, 65_536)] {
        let error = render_preview(&view, &path, 65_536, height, None, None, mode).unwrap_err();
        assert!(error.to_string().contains("too large"), "{error}");
    }
    assert_eq!(std::fs::read(&path).unwrap(), b"previous image");
    std::fs::remove_file(path).unwrap();
}

#[test]
fn oversized_shot_returns_a_size_error() {
    use reze_render::{render_shots, Shot};
    let view = ExportSceneView::default();
    let shots = [Shot { yaw_deg: 35.0, pitch_deg: 20.0, focus: None }];
    let error = render_shots(&view, None, 0.0, &shots, 65_536, 16_384).unwrap_err();
    assert!(error.to_string().contains("too large"), "{error}");
    let ok = render_shots(&view, None, 0.0, &shots, 127, 95).unwrap();
    assert_eq!(ok[0].len(), 127 * 95 * 4);
}
