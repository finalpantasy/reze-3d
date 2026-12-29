use reze_render::{render_preview, render_preview_with_stats, RenderMode};
use reze_types::{
    ExportMeshEntry, ExportSceneView, MatId, MaterialDef, MeshData, MeshId, NodeDef, PartId,
};

fn sha256_bytes(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        use std::fmt::Write;
        let _ = write!(&mut out, "{word:08x}");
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

fn ccw_box_mesh() -> MeshData {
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

#[test]
fn wave4_empty_scene_and_degenerate_camera_preserve_backdrop() {
    let tmp = std::env::temp_dir().join(format!("reze_w4_render_empty_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1. Empty scene across all RenderModes
    let empty_view = ExportSceneView::default();
    for (idx, mode) in [
        RenderMode::Pbr,
        RenderMode::Normal,
        RenderMode::Wireframe,
        RenderMode::Depth,
        RenderMode::Clash,
        RenderMode::Sheet2x2,
    ]
    .into_iter()
    .enumerate()
    {
        let out = tmp.join(format!("empty_{idx}.png"));
        let (rep, stats) = render_preview_with_stats(&empty_view, &out, 160, 120, None, None, mode)
            .expect("empty scene render");
        assert_eq!((rep.width, rep.height), (160, 120));
        assert_eq!(stats.input_tris, 0);
        let (_, _, rgba) = decode_rgba(&out);
        if matches!(mode, RenderMode::Pbr | RenderMode::Normal | RenderMode::Wireframe) {
            for px in rgba.chunks_exact(4) {
                assert!(
                    (212..=236).contains(&px[0])
                        && (212..=236).contains(&px[1])
                        && (212..=236).contains(&px[2]),
                    "studio backdrop pixel {:?} out of 212..=236 for {mode:?}",
                    px
                );
            }
        } else if matches!(mode, RenderMode::Depth | RenderMode::Clash) {
            for px in rgba.chunks_exact(4) {
                assert!(
                    (44..=66).contains(&px[0])
                        && (47..=69).contains(&px[1])
                        && (52..=74).contains(&px[2]),
                    "dark backdrop pixel {:?} out of range for {mode:?}",
                    px
                );
            }
        }
    }

    // 2. Degenerate camera / coincident zero-extent geometry (all points at origin)
    let mat = MaterialDef::default();
    let zero_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0]; 3],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 1.0, 0.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let node = NodeDef {
        id: "zero".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("zero_m".into()),
        material_override: None,
        skin_id: None,
    };
    let degen_view = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "zero_m",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &zero_mesh,
        }],
        nodes: vec![&node],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    let degen_out = tmp.join("degen_cam.png");
    let rep_d = render_preview(&degen_view, &degen_out, 160, 120, None, None, RenderMode::Pbr)
        .expect("degenerate zero-extent camera renders safely");
    assert_eq!(rep_d.clash_triangles, 0);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn wave4_backface_culling_orientation_ssao_seams_clash_and_determinism() {
    let tmp = std::env::temp_dir().join(format!("reze_w4_render_cull_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Build a single quad facing +Z (towards default camera at +0.65, +0.42, +0.85)
    // vs reversed winding (facing -Z, away from camera)
    let front_mesh = MeshData {
        positions: vec![
            [-0.5, -0.5, 0.0],
            [0.5, -0.5, 0.0],
            [0.5, 0.5, 0.0],
            [-0.5, 0.5, 0.0],
        ],
        indices: vec![[0, 1, 2], [0, 2, 3]],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
        mat_slots: vec![0, 0],
        closed: false,
        ..Default::default()
    };
    let back_mesh = MeshData {
        indices: vec![[0, 2, 1], [0, 3, 2]],
        normals: vec![[0.0, 0.0, -1.0]; 4],
        ..front_mesh.clone()
    };

    let mat_single = MaterialDef::default();
    let mat_double = MaterialDef {
        double_sided: true,
        ..Default::default()
    };
    let node = NodeDef {
        id: "quad".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("q".into()),
        material_override: None,
        skin_id: None,
    };

    // 1. Front-facing CCW quad is NOT backface culled and draws visible pixels
    let view_front = ExportSceneView {
        materials: vec![(MatId(1), &mat_single)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "q",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &front_mesh,
        }],
        nodes: vec![&node],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    let p_front = tmp.join("front.png");
    let (_, st_front) =
        render_preview_with_stats(&view_front, &p_front, 192, 192, None, None, RenderMode::Pbr)
            .unwrap();
    assert_eq!(st_front.backface_culled, 0);
    assert_eq!(st_front.projected_tris, 2);

    // 2. Back-facing quad is culled in Pbr, bypassed in Wireframe and double_sided=true
    let view_back = ExportSceneView {
        meshes: vec![ExportMeshEntry {
            id: "q",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &back_mesh,
        }],
        ..view_front
    };
    let (_, st_back_pbr) = render_preview_with_stats(
        &view_back,
        &tmp.join("back_pbr.png"),
        192,
        192,
        None,
        None,
        RenderMode::Pbr,
    )
    .unwrap();
    assert_eq!(st_back_pbr.backface_culled, 2);
    assert_eq!(st_back_pbr.projected_tris, 0);

    let (_, st_back_wf) = render_preview_with_stats(
        &view_back,
        &tmp.join("back_wf.png"),
        192,
        192,
        None,
        None,
        RenderMode::Wireframe,
    )
    .unwrap();
    assert_eq!(st_back_wf.backface_culled, 0);

    let view_back_ds = ExportSceneView {
        materials: vec![(MatId(1), &mat_double)],
        ..view_back
    };
    let (_, st_back_ds) = render_preview_with_stats(
        &view_back_ds,
        &tmp.join("back_ds.png"),
        192,
        192,
        None,
        None,
        RenderMode::Pbr,
    )
    .unwrap();
    assert_eq!(st_back_ds.backface_culled, 0);

    // 3. SSAO zero-seam, backdrop 212..236 preservation, clash [255,32,32] preservation, deterministic SHA-256
    let box_m = ccw_box_mesh();
    let n1 = NodeDef {
        id: "b1".into(),
        handle: PartId(1),
        translation: [0.0, 0.0, 0.0],
        ..node.clone()
    };
    let n2 = NodeDef {
        id: "b2".into(),
        handle: PartId(2),
        translation: [0.35, 0.25, 0.2],
        ..node
    };
    let clash_view = ExportSceneView {
        materials: vec![(MatId(1), &mat_single)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "q",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &box_m,
        }],
        nodes: vec![&n1, &n2],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    let c1 = tmp.join("clash_ssao_1.png");
    let c2 = tmp.join("clash_ssao_2.png");
    let rep1 = render_preview(&clash_view, &c1, 256, 256, None, None, RenderMode::Clash).unwrap();
    let rep2 = render_preview(&clash_view, &c2, 256, 256, None, None, RenderMode::Clash).unwrap();
    assert!(rep1.clash_triangles > 0);
    assert_eq!(rep1.clash_triangles, rep2.clash_triangles);
    assert_eq!(
        sha256_bytes(&std::fs::read(&c1).unwrap()),
        sha256_bytes(&std::fs::read(&c2).unwrap()),
        "Clash+SSAO PNG SHA-256 must be bit-identical across runs"
    );

    let (_, _, rgba_c) = decode_rgba(&c1);
    let exact_clash_px = rgba_c
        .chunks_exact(4)
        .filter(|px| px[0] == 255 && px[1] == 32 && px[2] == 32)
        .count();
    assert!(
        exact_clash_px > 50,
        "SSAO must preserve exact [255, 32, 32] clash pixels (found {exact_clash_px})"
    );

    // PBR with SSAO: top-row background pixels must remain strictly in studio_backdrop_rgb (212..=236),
    // and repeated PBR+SSAO renders must have bit-identical PNG SHA-256
    let pbr1 = tmp.join("pbr_ssao_1.png");
    let pbr2 = tmp.join("pbr_ssao_2.png");
    render_preview(&clash_view, &pbr1, 256, 256, None, None, RenderMode::Pbr).unwrap();
    render_preview(&clash_view, &pbr2, 256, 256, None, None, RenderMode::Pbr).unwrap();
    assert_eq!(
        sha256_bytes(&std::fs::read(&pbr1).unwrap()),
        sha256_bytes(&std::fs::read(&pbr2).unwrap()),
        "PBR+SSAO PNG SHA-256 must be deterministic"
    );
    let (_, _, rgba_pbr) = decode_rgba(&pbr1);
    for x in 0..256 {
        let off = x * 4;
        for ch in 0..3 {
            assert!(
                (212..=236).contains(&rgba_pbr[off + ch]),
                "top PBR backdrop pixel x={x} ch={ch} got {} outside 212..=236",
                rgba_pbr[off + ch]
            );
        }
    }

    // Sheet2x2 determinism with SSAO enabled
    let s1 = tmp.join("sheet_ssao_1.png");
    let s2 = tmp.join("sheet_ssao_2.png");
    render_preview(&clash_view, &s1, 320, 240, None, None, RenderMode::Sheet2x2).unwrap();
    render_preview(&clash_view, &s2, 320, 240, None, None, RenderMode::Sheet2x2).unwrap();
    assert_eq!(
        sha256_bytes(&std::fs::read(&s1).unwrap()),
        sha256_bytes(&std::fs::read(&s2).unwrap()),
        "Sheet2x2+SSAO PNG SHA-256 must be deterministic"
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn bug_repro_render_oob_indices_zero_quat_nan_transform_and_screen_overflow() {
    let tmp = std::env::temp_dir().join(format!("reze_w4_render_repro_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let mat = MaterialDef::default();
    // 1. Out-of-bounds triangle index must return Err instead of panicking
    let oob_mesh = MeshData {
        positions: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]],
        indices: vec![[0, 1, 99]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let node_ok = NodeDef {
        id: "n".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some("m".into()),
        material_override: None,
        skin_id: None,
    };
    let oob_view = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "m",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &oob_mesh,
        }],
        nodes: vec![&node_ok],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    assert!(
        render_preview(&oob_view, &tmp.join("oob.png"), 64, 64, None, None, RenderMode::Pbr)
            .is_err(),
        "OOB vertex index must return Err cleanly, not panic"
    );

    // 2. Zero quaternion, zero scale, and NaN/Inf translation must not panic
    let good_mesh = ccw_box_mesh();
    let bad_node = NodeDef {
        id: "bad".into(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [f64::NAN, 0.0, 0.0],
        rotation: [0.0, 0.0, 0.0, 0.0],
        scale: [0.0, 0.0, 0.0],
        mesh_id: Some("good".into()),
        material_override: None,
        skin_id: None,
    };
    let bad_xf_view = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "good",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &good_mesh,
        }],
        nodes: vec![&bad_node],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    let res_bad = render_preview(
        &bad_xf_view,
        &tmp.join("bad_xf.png"),
        64,
        64,
        None,
        None,
        RenderMode::Pbr,
    );
    assert!(res_bad.is_ok() || res_bad.is_err());

    // 3. Large triangle crossing near w=1e-4 plane causes sx/sy > i32::MAX -> integer overflow panic
    let near_plane_mesh = MeshData {
        positions: vec![
            [-1e18, 0.0, 0.0],
            [1e18, 0.0, 0.0],
            [0.0, 1e18, 0.0],
        ],
        indices: vec![[0, 1, 2]],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: vec![[0.0, 0.0]; 3],
        mat_slots: vec![0],
        closed: false,
        ..Default::default()
    };
    let huge_view = ExportSceneView {
        materials: vec![(MatId(1), &mat)],
        textures: vec![],
        meshes: vec![ExportMeshEntry {
            id: "good",
            handle: MeshId(1),
            material_id: Some("default"),
            data: &near_plane_mesh,
        }],
        nodes: vec![&node_ok],
        skeletons: vec![],
        clips: vec![],
        attached: None,
    };
    let _ = render_preview(
        &huge_view,
        &tmp.join("huge.png"),
        128,
        128,
        None,
        None,
        RenderMode::Pbr,
    );

    let _ = std::fs::remove_dir_all(&tmp);
}
