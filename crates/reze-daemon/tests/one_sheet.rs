//! Integration test for `reze one-sheet`: packs a 12-material textured GLB into 1 material & 1 draw call.

use std::process::Command;

fn encode_rgb_png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut rgb = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            rgb.extend_from_slice(&f(x, y));
        }
    }
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().expect("png header");
        wr.write_image_data(&rgb).expect("png data");
    }
    buf
}

fn build_twelve_material_glb(path: &std::path::Path) {
    let mut m = reze_io::Model::default();
    let palette: [[u8; 3]; 12] = [
        [200, 60, 50],
        [50, 180, 70],
        [45, 95, 210],
        [220, 185, 50],
        [185, 65, 195],
        [55, 190, 195],
        [215, 120, 45],
        [140, 95, 65],
        [185, 185, 175],
        [70, 75, 85],
        [135, 170, 65],
        [170, 90, 120],
    ];
    for (i, rgb) in palette.iter().enumerate() {
        let img_base = m.images.len();
        m.images.push(reze_io::Image {
            name: format!("base_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(32, 32, |x, y| {
                let d = if ((x / 8) + (y / 8)) % 2 == 0 { 0i16 } else { -20i16 };
                [
                    (rgb[0] as i16 + d).clamp(0, 255) as u8,
                    (rgb[1] as i16 + d).clamp(0, 255) as u8,
                    (rgb[2] as i16 + d).clamp(0, 255) as u8,
                ]
            }),
        });
        let img_mr = m.images.len();
        let rough = (40 + i * 18).min(245) as u8;
        let metal = if i % 3 == 0 { 220u8 } else { 20u8 };
        m.images.push(reze_io::Image {
            name: format!("mr_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(16, 16, |_, _| [255, rough, metal]),
        });
        let img_n = m.images.len();
        let nx = (110 + (i % 4) * 12) as u8;
        m.images.push(reze_io::Image {
            name: format!("nrm_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(16, 16, |x, _| [if x < 8 { nx } else { 255 - nx }, 128, 250]),
        });
        m.materials.push(reze_io::Material {
            name: format!("mat_{i}"),
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 1.0,
            roughness: 1.0,
            emissive: [0.0; 3],
            alpha: "OPAQUE",
            double_sided: false,
            base_texture: Some(img_base),
            normal_texture: Some(img_n),
            metal_rough_texture: Some(img_mr),
            emissive_texture: None,
            occlusion_texture: None,
            ..Default::default()
        });
        let col = (i % 4) as f32 * 0.45;
        let row = (i / 4) as f32 * 0.45;
        let s = 0.35f32;
        m.meshes.push(reze_io::Mesh {
            name: format!("quad_{i}"),
            prims: vec![reze_io::Prim {
                positions: vec![
                    [col, row, 0.0],
                    [col + s, row, 0.0],
                    [col + s, row + s, 0.0],
                    [col, row + s, 0.0],
                ],
                normals: vec![[0.0, 0.0, 1.0]; 4],
                uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
                indices: vec![0, 1, 2, 0, 2, 3],
                material: Some(i),
                ..Default::default()
            }],
        });
        m.nodes.push(reze_io::Node {
            name: format!("node_{i}"),
            mesh: Some(i),
            ..Default::default()
        });
    }
    reze_io::write_glb(&m, path).expect("write fixture glb");
}

#[test]
fn packs_twelve_materials_into_one_sheet_and_draw_call() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let inp = dir.join("twelve_in.glb");
    let out = dir.join("one_out.glb");
    build_twelve_material_glb(&inp);

    let reze = env!("CARGO_BIN_EXE_reze");
    let run = Command::new(reze)
        .args(["one-sheet", inp.to_str().unwrap(), out.to_str().unwrap(), "--size", "1024", "--density", "256"])
        .output()
        .expect("run reze one-sheet");
    assert!(
        run.status.success(),
        "reze one-sheet failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&run.stdout),
        String::from_utf8_lossy(&run.stderr),
    );
    let report: serde_json::Value = serde_json::from_slice(&run.stdout).expect("json report");
    assert_eq!(report["in_materials"], 12, "report={report}");
    assert_eq!(report["out_materials"], 1, "report={report}");
    assert_eq!(report["out_meshes"], 1, "report={report}");

    let packed = reze_io::load(&out, reze_io::Options::default()).expect("reload output glb");
    assert_eq!(packed.materials.len(), 1, "expected 1 material");
    let draw_calls: usize = packed
        .nodes
        .iter()
        .filter_map(|n| n.mesh)
        .map(|mi| packed.meshes[mi].prims.len())
        .sum();
    assert_eq!(draw_calls, 1, "expected 1 draw call, got {draw_calls}");
    let mat = &packed.materials[0];
    assert!(mat.base_texture.is_some(), "missing base texture");
    assert!(mat.metal_rough_texture.is_some(), "missing metal/rough texture");
    assert!(mat.normal_texture.is_some(), "missing normal texture");
    let _ = std::fs::remove_dir_all(&dir);
}

fn encode_rgba_png(w: u32, h: u32, f: impl Fn(u32, u32) -> [u8; 4]) -> Vec<u8> {
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            rgba.extend_from_slice(&f(x, y));
        }
    }
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().expect("png header");
        wr.write_image_data(&rgba).expect("png data");
    }
    buf
}

fn quad_mesh(x0: f32, mat: usize) -> reze_io::Mesh {
    let s = 0.4f32;
    reze_io::Mesh {
        name: format!("quad_{mat}"),
        prims: vec![reze_io::Prim {
            positions: vec![[x0, 0.0, 0.0], [x0 + s, 0.0, 0.0], [x0 + s, s, 0.0], [x0, s, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            indices: vec![0, 1, 2, 0, 2, 3],
            material: Some(mat),
            ..Default::default()
        }],
    }
}

#[test]
fn missing_occlusion_texture_never_leaks_mr_red_into_ao() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_ao_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let inp = dir.join("ao_leak_in.glb");
    let out = dir.join("ao_leak_out.glb");

    let mut m = reze_io::Model::default();
    for i in 0..2 {
        let base = m.images.len();
        m.images.push(reze_io::Image {
            name: format!("base_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(16, 16, |_, _| [230, 230, 230]),
        });
        let mr = m.images.len();
        // Red channel = 20 (unused per glTF 2.0 when occlusionTexture is absent).
        m.images.push(reze_io::Image {
            name: format!("mr_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(16, 16, |_, _| [20, 160, 30]),
        });
        m.materials.push(reze_io::Material {
            name: format!("mat_{i}"),
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 1.0,
            roughness: 1.0,
            emissive: [0.0; 3],
            alpha: "OPAQUE",
            double_sided: false,
            base_texture: Some(base),
            normal_texture: None,
            metal_rough_texture: Some(mr),
            emissive_texture: None,
            occlusion_texture: None,
            ..Default::default()
        });
        m.meshes.push(quad_mesh(i as f32 * 0.6, i));
        m.nodes.push(reze_io::Node { name: format!("n_{i}"), mesh: Some(i), ..Default::default() });
    }
    reze_io::write_glb(&m, &inp).expect("write fixture");

    let run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", inp.to_str().unwrap(), out.to_str().unwrap(), "--size", "512", "--density", "128"])
        .output()
        .expect("run reze one-sheet");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));

    let packed = reze_io::load(&out, reze_io::Options::default()).expect("reload output");
    let prim = &packed.meshes[0].prims[0];
    let centroids: Vec<[f32; 2]> = prim
        .indices
        .chunks_exact(3)
        .map(|tri| {
            let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
            [
                (prim.uvs[a][0] + prim.uvs[b][0] + prim.uvs[c][0]) / 3.0,
                (prim.uvs[a][1] + prim.uvs[b][1] + prim.uvs[c][1]) / 3.0,
            ]
        })
        .collect();
    let sample_at = |pic: &reze_tex::picture::Picture, uv: [f32; 2]| -> [u8; 4] {
        let x = ((uv[0].rem_euclid(1.0) * pic.w as f32).floor() as usize).min(pic.w - 1);
        let y = ((uv[1].rem_euclid(1.0) * pic.h as f32).floor() as usize).min(pic.h - 1);
        pic.rgba[y * pic.w + x]
    };
    let mat = &packed.materials[0];
    if let Some(occ_idx) = mat.occlusion_texture {
        let img = &packed.images[occ_idx];
        let pic = reze_tex::picture::Picture::decode(&img.data, &img.name).expect("decode occ");
        for &uv in &centroids {
            let px = sample_at(&pic, uv);
            assert!(px[0] >= 250, "MR.R leaked into AO occlusion channel at {uv:?}: {px:?}");
        }
    }
    if let Some(mr_idx) = mat.metal_rough_texture {
        let img = &packed.images[mr_idx];
        let pic = reze_tex::picture::Picture::decode(&img.data, &img.name).expect("decode mr");
        for &uv in &centroids {
            let px = sample_at(&pic, uv);
            assert!(
                px[1].abs_diff(160) <= 2 && px[2].abs_diff(30) <= 2,
                "expected preserved G~160, B~30 at {uv:?}, got {px:?}"
            );
        }
    } else {
        assert!((mat.roughness - 160.0 / 255.0).abs() < 0.02, "roughness={}", mat.roughness);
        assert!((mat.metallic - 30.0 / 255.0).abs() < 0.02, "metallic={}", mat.metallic);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn explicit_occlusion_texture_preserves_ao_and_mr_channels() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_explicit_ao_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let inp = dir.join("explicit_ao_in.glb");
    let out = dir.join("explicit_ao_out.glb");

    let mut m = reze_io::Model::default();
    for i in 0..2 {
        let base = m.images.len();
        m.images.push(reze_io::Image {
            name: format!("base_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(16, 16, |_, _| [230, 230, 230]),
        });
        let mr = m.images.len();
        m.images.push(reze_io::Image {
            name: format!("mr_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(16, 16, |_, _| [255, 160, 30]),
        });
        let ao = m.images.len();
        m.images.push(reze_io::Image {
            name: format!("ao_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(16, 16, |_, _| [20, 20, 20]),
        });
        m.materials.push(reze_io::Material {
            name: format!("mat_{i}"),
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 1.0,
            roughness: 1.0,
            emissive: [0.0; 3],
            alpha: "OPAQUE",
            double_sided: false,
            base_texture: Some(base),
            normal_texture: None,
            metal_rough_texture: Some(mr),
            emissive_texture: None,
            occlusion_texture: Some(ao),
            ..Default::default()
        });
        m.meshes.push(quad_mesh(i as f32 * 0.6, i));
        m.nodes.push(reze_io::Node { name: format!("n_{i}"), mesh: Some(i), ..Default::default() });
    }
    reze_io::write_glb(&m, &inp).expect("write fixture");

    let run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", inp.to_str().unwrap(), out.to_str().unwrap(), "--size", "512", "--density", "128"])
        .output()
        .expect("run reze one-sheet");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));

    let packed = reze_io::load(&out, reze_io::Options::default()).expect("reload output");
    let prim = &packed.meshes[0].prims[0];
    let centroids: Vec<[f32; 2]> = prim
        .indices
        .chunks_exact(3)
        .map(|tri| {
            let [a, b, c] = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
            [
                (prim.uvs[a][0] + prim.uvs[b][0] + prim.uvs[c][0]) / 3.0,
                (prim.uvs[a][1] + prim.uvs[b][1] + prim.uvs[c][1]) / 3.0,
            ]
        })
        .collect();
    let sample_at = |pic: &reze_tex::picture::Picture, uv: [f32; 2]| -> [u8; 4] {
        let x = ((uv[0].rem_euclid(1.0) * pic.w as f32).floor() as usize).min(pic.w - 1);
        let y = ((uv[1].rem_euclid(1.0) * pic.h as f32).floor() as usize).min(pic.h - 1);
        pic.rgba[y * pic.w + x]
    };
    let mat = &packed.materials[0];
    let occ_idx = mat.occlusion_texture.expect("explicit occlusionTexture must remain bound");
    let occ_pic = reze_tex::picture::Picture::decode(&packed.images[occ_idx].data, "occ").expect("decode occ");
    for &uv in &centroids {
        let px = sample_at(&occ_pic, uv);
        assert!(px[0].abs_diff(20) <= 2, "explicit AO=20 must be preserved at {uv:?}, got {px:?}");
    }
    let mr_idx = mat.metal_rough_texture.expect("metal_rough_texture must remain bound");
    let mr_pic = reze_tex::picture::Picture::decode(&packed.images[mr_idx].data, "mr").expect("decode mr");
    for &uv in &centroids {
        let px = sample_at(&mr_pic, uv);
        assert!(
            px[1].abs_diff(160) <= 2 && px[2].abs_diff(30) <= 2,
            "expected preserved G~160, B~30 at {uv:?}, got {px:?}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mask_material_preserves_transparent_cutout_alpha() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_mask_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let inp = dir.join("mask_in.glb");
    let out = dir.join("mask_out.glb");

    let mut m = reze_io::Model::default();
    for i in 0..2 {
        let base = m.images.len();
        m.images.push(reze_io::Image {
            name: format!("opaque_{i}.png"),
            mime: "image/png",
            data: encode_rgb_png(16, 16, |_, _| if i == 0 { [190, 80, 60] } else { [60, 120, 190] }),
        });
        m.materials.push(reze_io::Material {
            name: format!("opaque_{i}"),
            base_color: [1.0, 1.0, 1.0, 1.0],
            metallic: 0.0,
            roughness: 0.7,
            emissive: [0.0; 3],
            alpha: "OPAQUE",
            double_sided: false,
            base_texture: Some(base),
            normal_texture: None,
            metal_rough_texture: None,
            emissive_texture: None,
            occlusion_texture: None,
            ..Default::default()
        });
        m.meshes.push(quad_mesh(i as f32 * 0.6, i));
        m.nodes.push(reze_io::Node { name: format!("o_{i}"), mesh: Some(i), ..Default::default() });
    }
    let mask_img = m.images.len();
    m.images.push(reze_io::Image {
        name: "cutout.png".into(),
        mime: "image/png",
        data: encode_rgba_png(16, 16, |x, _| if x < 8 { [220, 220, 60, 0] } else { [220, 220, 60, 255] }),
    });
    m.materials.push(reze_io::Material {
        name: "mask_mat".into(),
        base_color: [1.0, 1.0, 1.0, 1.0],
        metallic: 0.0,
        roughness: 0.5,
        emissive: [0.0; 3],
        alpha: "MASK",
        double_sided: true,
        base_texture: Some(mask_img),
        normal_texture: None,
        metal_rough_texture: None,
        emissive_texture: None,
        occlusion_texture: None,
        ..Default::default()
    });
    m.meshes.push(quad_mesh(1.2, 2));
    m.nodes.push(reze_io::Node { name: "mask_node".into(), mesh: Some(2), ..Default::default() });
    reze_io::write_glb(&m, &inp).expect("write fixture");

    let run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", inp.to_str().unwrap(), out.to_str().unwrap(), "--size", "512", "--density", "128"])
        .output()
        .expect("run reze one-sheet");
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));

    let packed = reze_io::load(&out, reze_io::Options::default()).expect("reload output");
    let mask_mat = packed
        .materials
        .iter()
        .find(|mt| mt.alpha == "MASK")
        .expect("MASK material must be preserved");
    let img_idx = mask_mat.base_texture.expect("MASK base texture missing");
    let img = &packed.images[img_idx];
    let pic = reze_tex::picture::Picture::decode(&img.data, &img.name).expect("decode mask base");
    assert!(pic.rgba.iter().any(|p| p[3] == 0), "cutout A=0 pixels were lost");
    assert!(pic.rgba.iter().any(|p| p[3] == 255), "opaque A=255 pixels were lost");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_external_image_fails_and_preserves_previous_output() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_missing_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let img_path = dir.join("panel.png");
    std::fs::write(&img_path, encode_rgb_png(16, 16, |x, _| if x < 8 { [200, 40, 40] } else { [40, 40, 200] })).unwrap();

    // Minimal external-image glTF
    let mut bin = Vec::new();
    for p in [[0.0f32, 0.0, 0.0], [0.5, 0.0, 0.0], [0.5, 0.5, 0.0], [0.0, 0.5, 0.0]] {
        for f in p { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let n_off = bin.len();
    for _ in 0..4 {
        for f in [0.0f32, 0.0, 1.0] { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let uv_off = bin.len();
    for uv in [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
        for f in uv { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let i_off = bin.len();
    for i in [0u16, 1, 2, 0, 2, 3] { bin.extend_from_slice(&i.to_le_bytes()); }
    std::fs::write(dir.join("mesh.bin"), &bin).unwrap();
    let gltf = serde_json::json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "textures": [{"source": 0}],
        "images": [{"uri": "panel.png"}],
        "buffers": [{"uri": "mesh.bin", "byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 48},
            {"buffer": 0, "byteOffset": n_off, "byteLength": 48},
            {"buffer": 0, "byteOffset": uv_off, "byteLength": 32},
            {"buffer": 0, "byteOffset": i_off, "byteLength": 12}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0,0,0], "max": [0.5,0.5,0]},
            {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ]
    });
    let gltf_path = dir.join("model.gltf");
    let out = dir.join("pack.glb");
    std::fs::write(&gltf_path, serde_json::to_vec(&gltf).unwrap()).unwrap();

    let first = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", gltf_path.to_str().unwrap(), out.to_str().unwrap(), "--size", "128", "--density", "64"])
        .output()
        .unwrap();
    assert!(first.status.success(), "{}", String::from_utf8_lossy(&first.stderr));
    let good = std::fs::read(&out).unwrap();

    std::fs::rename(&img_path, dir.join("absent.png")).unwrap();
    let second = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", gltf_path.to_str().unwrap(), out.to_str().unwrap(), "--size", "128", "--density", "64"])
        .output()
        .unwrap();
    assert!(!second.status.success(), "missing image must fail");
    assert_eq!(std::fs::read(&out).unwrap(), good, "previous good output must remain untouched");

    // Reject .rz output path without touching it.
    let rz = dir.join("working.rz");
    std::fs::write(&rz, b"show box(1m, 1m, 1m)\n").unwrap();
    std::fs::rename(dir.join("absent.png"), &img_path).unwrap();
    let bad_out = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", gltf_path.to_str().unwrap(), rz.to_str().unwrap(), "--size", "128"])
        .output()
        .unwrap();
    assert!(!bad_out.status.success(), "non-.glb output must fail");
    assert_eq!(std::fs::read(&rz).unwrap(), b"show box(1m, 1m, 1m)\n");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn missing_normals_and_blend_opacity_are_preserved() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_nrm_blend_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let inp = dir.join("in.glb");
    let out = dir.join("out.glb");

    let mut m = reze_io::Model::default();
    let b0 = m.images.len();
    m.images.push(reze_io::Image {
        name: "b0.png".into(),
        mime: "image/png",
        data: encode_rgb_png(16, 16, |x, _| if x < 8 { [180, 90, 60] } else { [90, 180, 60] }),
    });
    m.materials.push(reze_io::Material {
        name: "blend_mat".into(),
        base_color: [1.0, 1.0, 1.0, 0.25],
        metallic: 0.0,
        roughness: 0.5,
        emissive: [0.0; 3],
        alpha: "BLEND",
        double_sided: false,
        base_texture: Some(b0),
        normal_texture: None,
        metal_rough_texture: None,
        emissive_texture: None,
        occlusion_texture: None,
        ..Default::default()
    });
    // +Z quad with NO vertex normals supplied.
    m.meshes.push(reze_io::Mesh {
        name: "no_nrm".into(),
        prims: vec![reze_io::Prim {
            positions: vec![[0.0, 0.0, 0.0], [0.5, 0.0, 0.0], [0.5, 0.5, 0.0], [0.0, 0.5, 0.0]],
            normals: Vec::new(),
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            indices: vec![0, 1, 2, 0, 2, 3],
            material: Some(0),
            ..Default::default()
        }],
    });
    m.nodes.push(reze_io::Node { name: "n0".into(), mesh: Some(0), ..Default::default() });
    reze_io::write_glb(&m, &inp).unwrap();

    let run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", inp.to_str().unwrap(), out.to_str().unwrap(), "--size", "256", "--density", "64"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let packed = reze_io::load(&out, reze_io::Options::default()).unwrap();
    let prim = &packed.meshes[0].prims[0];
    assert!(prim.normals.iter().all(|n| n[2] > 0.99), "expected +Z normals, got {:?}", prim.normals);
    let mat = &packed.materials[0];
    assert_eq!(mat.alpha, "BLEND");
    let img = &packed.images[mat.base_texture.expect("BLEND base_texture")];
    let pic = reze_tex::picture::Picture::decode(&img.data, &img.name).unwrap();
    assert!(pic.rgba.iter().all(|p| p[3] >= 60 && p[3] <= 68), "expected ~0.25 alpha, got {}", pic.rgba[0][3]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn animated_input_is_rejected_without_writing_output() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_anim_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let inp = dir.join("anim.glb");
    let out = dir.join("out.glb");
    let mut m = reze_io::Model::default();
    m.materials.push(reze_io::Material::default());
    m.meshes.push(quad_mesh(0.0, 0));
    m.nodes.push(reze_io::Node { name: "n0".into(), mesh: Some(0), ..Default::default() });
    m.clips.push(reze_io::Clip {
        name: "slide".into(),
        channels: vec![reze_io::Channel {
            node: 0,
            path: "translation",
            interpolation: "LINEAR",
            times: vec![0.0, 1.0],
            values: vec![0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
        }],
    });
    reze_io::write_glb(&m, &inp).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", inp.to_str().unwrap(), out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!run.status.success(), "animated input must be rejected");
    assert!(!out.exists(), "output must not be created on rejected input");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unreadable_png_and_percent_uri_preserve_previous_output() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_corrupt_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut bin = Vec::new();
    for p in [[0.0f32, 0.0, 0.0], [0.5, 0.0, 0.0], [0.5, 0.5, 0.0], [0.0, 0.5, 0.0]] {
        for f in p { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let n_off = bin.len();
    for _ in 0..4 {
        for f in [0.0f32, 0.0, 1.0] { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let uv_off = bin.len();
    for uv in [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
        for f in uv { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let i_off = bin.len();
    for i in [0u16, 1, 2, 0, 2, 3] { bin.extend_from_slice(&i.to_le_bytes()); }
    std::fs::write(dir.join("mesh.bin"), &bin).unwrap();

    let img_real = dir.join("cut out.png");
    let png_bytes = encode_rgb_png(16, 16, |x, _| if x < 8 { [200, 40, 40] } else { [40, 40, 200] });
    std::fs::write(&img_real, &png_bytes).unwrap();

    let gltf = serde_json::json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "textures": [{"source": 0}],
        "images": [{"uri": "cut%20out.png"}],
        "buffers": [{"uri": "mesh.bin", "byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 48},
            {"buffer": 0, "byteOffset": n_off, "byteLength": 48},
            {"buffer": 0, "byteOffset": uv_off, "byteLength": 32},
            {"buffer": 0, "byteOffset": i_off, "byteLength": 12}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0,0,0], "max": [0.5,0.5,0]},
            {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ]
    });
    let gltf_path = dir.join("model.gltf");
    let out = dir.join("pack.glb");
    std::fs::write(&gltf_path, serde_json::to_vec(&gltf).unwrap()).unwrap();

    let ok = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", gltf_path.to_str().unwrap(), out.to_str().unwrap(), "--size", "128", "--density", "64"])
        .output()
        .unwrap();
    assert!(ok.status.success(), "percent-escaped URI must succeed: {}", String::from_utf8_lossy(&ok.stderr));
    let good = std::fs::read(&out).unwrap();

    // Empty PNG must fail without overwriting previous output.
    std::fs::write(&img_real, b"").unwrap();
    let empty_fail = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", gltf_path.to_str().unwrap(), out.to_str().unwrap(), "--size", "128", "--density", "64"])
        .output()
        .unwrap();
    assert!(!empty_fail.status.success(), "empty PNG must fail");
    assert_eq!(std::fs::read(&out).unwrap(), good, "empty PNG must preserve prior output");

    // 3-byte corrupt file must fail without overwriting previous output.
    std::fs::write(&img_real, b"bad").unwrap();
    let short_fail = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", gltf_path.to_str().unwrap(), out.to_str().unwrap(), "--size", "128", "--density", "64"])
        .output()
        .unwrap();
    assert!(!short_fail.status.success(), "corrupt 3-byte PNG must fail");
    assert_eq!(std::fs::read(&out).unwrap(), good, "corrupt PNG must preserve prior output");

    // Literal percent-named sibling while target decoded path is missing must fail.
    std::fs::remove_file(&img_real).unwrap();
    std::fs::write(dir.join("cut%20out.png"), &png_bytes).unwrap();
    let lit_fail = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", gltf_path.to_str().unwrap(), out.to_str().unwrap(), "--size", "128", "--density", "64"])
        .output()
        .unwrap();
    assert!(!lit_fail.status.success(), "literal percent filename must not satisfy %20 URI");
    assert_eq!(std::fs::read(&out).unwrap(), good);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn multi_scene_instancing_keeps_active_instances_and_drops_inactive_scene() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_inst_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut bin = Vec::new();
    // Mesh 0: quad (2 triangles)
    for p in [[0.0f32, 0.0, 0.0], [0.5, 0.0, 0.0], [0.5, 0.5, 0.0], [0.0, 0.5, 0.0]] {
        for f in p { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let n_off = bin.len();
    for _ in 0..4 {
        for f in [0.0f32, 0.0, 1.0] { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let uv_off = bin.len();
    for uv in [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
        for f in uv { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let i_off = bin.len();
    for i in [0u16, 1, 2, 0, 2, 3] { bin.extend_from_slice(&i.to_le_bytes()); }
    let inst_off = bin.len();
    for f in [0.0f32, 0.0, 0.0, 2.0, 0.0, 0.0] {
        bin.extend_from_slice(&f.to_le_bytes());
    }
    std::fs::write(dir.join("mesh.bin"), &bin).unwrap();
    let tex_bytes = encode_rgb_png(16, 16, |x, _| if x < 8 { [200, 80, 40] } else { [40, 120, 200] });
    std::fs::write(dir.join("tex.png"), &tex_bytes).unwrap();

    // Scene 0 (inactive): node 2 at X=12. Scene 1 (active): instanced node 0 (2 copies -> 4 tris) + node 1 (2 tris) = 6 tris total.
    let gltf = serde_json::json!({
        "asset": {"version": "2.0"},
        "extensionsUsed": ["EXT_mesh_gpu_instancing"],
        "scene": 1,
        "scenes": [{"nodes": [2]}, {"nodes": [0, 1]}],
        "nodes": [
            {"mesh": 0, "extensions": {"EXT_mesh_gpu_instancing": {"attributes": {"TRANSLATION": 4}}}},
            {"mesh": 0, "translation": [4.0, 0.0, 0.0]},
            {"mesh": 0, "translation": [12.0, 0.0, 0.0]}
        ],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0}]}],
        "materials": [{"pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "textures": [{"source": 0}],
        "images": [{"uri": "tex.png"}],
        "buffers": [{"uri": "mesh.bin", "byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 48},
            {"buffer": 0, "byteOffset": n_off, "byteLength": 48},
            {"buffer": 0, "byteOffset": uv_off, "byteLength": 32},
            {"buffer": 0, "byteOffset": i_off, "byteLength": 12},
            {"buffer": 0, "byteOffset": inst_off, "byteLength": 24}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0,0,0], "max": [0.5,0.5,0]},
            {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"},
            {"bufferView": 4, "componentType": 5126, "count": 2, "type": "VEC3"}
        ]
    });
    let gltf_path = dir.join("scene.gltf");
    let out = dir.join("packed.glb");
    std::fs::write(&gltf_path, serde_json::to_vec(&gltf).unwrap()).unwrap();

    let run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", gltf_path.to_str().unwrap(), out.to_str().unwrap(), "--size", "256", "--density", "32"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let packed = reze_io::load(&out, reze_io::Options::default()).unwrap();
    let tris: usize = packed
        .nodes
        .iter()
        .filter_map(|n| n.mesh)
        .map(|mi| packed.meshes[mi].prims.iter().map(|p| p.indices.len() / 3).sum::<usize>())
        .sum();
    assert_eq!(tris, 6, "expected 6 triangles from 2 active instances + 1 active node");
    let max_x = packed.meshes.iter().flat_map(|m| m.prims.iter()).flat_map(|p| p.positions.iter()).map(|p| p[0]).fold(f32::NEG_INFINITY, f32::max);
    assert!(max_x < 5.0, "inactive scene mesh at X=12 leaked into output (max_x={max_x})");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mask_cutoff_and_unsupported_emissive_or_morph_inputs() {
    let dir = std::env::temp_dir().join(format!("reze_one_sheet_cutoff_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let mut bin = Vec::new();
    for p in [[0.0f32, 0.0, 0.0], [0.5, 0.0, 0.0], [0.5, 0.5, 0.0], [0.0, 0.5, 0.0]] {
        for f in p { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let n_off = bin.len();
    for _ in 0..4 {
        for f in [0.0f32, 0.0, 1.0] { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let uv_off = bin.len();
    for uv in [[0.0f32, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]] {
        for f in uv { bin.extend_from_slice(&f.to_le_bytes()); }
    }
    let i_off = bin.len();
    for i in [0u16, 1, 2, 0, 2, 3] { bin.extend_from_slice(&i.to_le_bytes()); }
    std::fs::write(dir.join("mesh.bin"), &bin).unwrap();
    let img_bytes = encode_rgba_png(16, 16, |x, _| if x < 8 { [200, 200, 60, 153] } else { [200, 200, 60, 255] });
    std::fs::write(dir.join("tex.png"), &img_bytes).unwrap();

    let base_gltf = serde_json::json!({
        "asset": {"version": "2.0"},
        "scene": 0,
        "scenes": [{"nodes": [0]}],
        "nodes": [{"mesh": 0}],
        "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0}]}],
        "materials": [{"alphaMode": "MASK", "alphaCutoff": 0.25, "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}}}],
        "textures": [{"source": 0}],
        "images": [{"uri": "tex.png"}],
        "buffers": [{"uri": "mesh.bin", "byteLength": bin.len()}],
        "bufferViews": [
            {"buffer": 0, "byteOffset": 0, "byteLength": 48},
            {"buffer": 0, "byteOffset": n_off, "byteLength": 48},
            {"buffer": 0, "byteOffset": uv_off, "byteLength": 32},
            {"buffer": 0, "byteOffset": i_off, "byteLength": 12}
        ],
        "accessors": [
            {"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [0,0,0], "max": [0.5,0.5,0]},
            {"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"},
            {"bufferView": 2, "componentType": 5126, "count": 4, "type": "VEC2"},
            {"bufferView": 3, "componentType": 5123, "count": 6, "type": "SCALAR"}
        ]
    });

    let cutoff_gltf = dir.join("cutoff.gltf");
    let cutoff_out = dir.join("cutoff.glb");
    std::fs::write(&cutoff_gltf, serde_json::to_vec(&base_gltf).unwrap()).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", cutoff_gltf.to_str().unwrap(), cutoff_out.to_str().unwrap(), "--size", "128", "--density", "64"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let glb_bytes = std::fs::read(&cutoff_out).unwrap();
    let jlen = u32::from_le_bytes(glb_bytes[12..16].try_into().unwrap()) as usize;
    let doc: serde_json::Value = serde_json::from_slice(&glb_bytes[20..20 + jlen]).unwrap();
    assert_eq!(doc["materials"][0]["alphaCutoff"].as_f64(), Some(0.25), "alphaCutoff 0.25 must be preserved");

    // Reject emissiveTexture without writing output.
    let mut emissive_gltf = base_gltf.clone();
    emissive_gltf["materials"][0]["emissiveTexture"] = serde_json::json!({"index": 0});
    let em_in = dir.join("emissive.gltf");
    let em_out = dir.join("emissive.glb");
    std::fs::write(&em_in, serde_json::to_vec(&emissive_gltf).unwrap()).unwrap();
    let em_run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", em_in.to_str().unwrap(), em_out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!em_run.status.success(), "emissiveTexture must be rejected");
    assert!(!em_out.exists(), "emissiveTexture rejection must not write output");

    // Reject morph targets without writing output.
    let mut morph_gltf = base_gltf;
    morph_gltf["meshes"][0]["primitives"][0]["targets"] = serde_json::json!([{"POSITION": 0}]);
    let mp_in = dir.join("morph.gltf");
    let mp_out = dir.join("morph.glb");
    std::fs::write(&mp_in, serde_json::to_vec(&morph_gltf).unwrap()).unwrap();
    let mp_run = Command::new(env!("CARGO_BIN_EXE_reze"))
        .args(["one-sheet", mp_in.to_str().unwrap(), mp_out.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!mp_run.status.success(), "morph targets must be rejected");
    assert!(!mp_out.exists(), "morph target rejection must not write output");
    let _ = std::fs::remove_dir_all(&dir);
}
