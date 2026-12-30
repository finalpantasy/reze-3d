//! `reze one-sheet`: packs an imported textured `.glb`/`.gltf` with many materials onto a single
//! shared texture sheet using `reze-atlas` strictly through its public API.

use reze_atlas::{finish, AtlasOptions, Mesh, Model, Plan};
use reze_io::Options as IoOptions;
use reze_tex::picture::Picture;
use reze_types::{
    AlphaMode, GeneratedTextureMaps, MatId, MaterialDef, MeshData, MeshId, NodeDef, PartId,
    TextureStats,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

pub fn cmd_one_sheet(args: &[String]) -> i32 {
    let mut size: u32 = 2048;
    let mut density: f64 = 256.0;
    let mut pos = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--size" => {
                i += 1;
                let Some(v) = args.get(i).and_then(|s| s.parse::<u32>().ok()) else {
                    eprintln!("one-sheet: --size needs a positive integer (e.g. 1024, 2048, 4096)");
                    return 2;
                };
                if !(64..=4096).contains(&v) {
                    eprintln!("one-sheet: --size must be in 64..=4096");
                    return 2;
                }
                size = v;
            }
            "--density" => {
                i += 1;
                let Some(v) = args.get(i).and_then(|s| s.parse::<f64>().ok()) else {
                    eprintln!("one-sheet: --density needs a positive number (pixels per meter)");
                    return 2;
                };
                if !v.is_finite() || v <= 0.0 {
                    eprintln!("one-sheet: --density must be finite and > 0");
                    return 2;
                }
                density = v;
            }
            "-h" | "--help" => {
                eprintln!("usage: reze one-sheet <in.glb> <out.glb> [--size 2048] [--density 256]");
                return 0;
            }
            s if s.starts_with('-') => {
                eprintln!("one-sheet: unknown flag '{s}'");
                return 2;
            }
            _ => pos.push(args[i].as_str()),
        }
        i += 1;
    }
    let [inp, out] = pos[..] else {
        eprintln!("usage: reze one-sheet <in.glb> <out.glb> [--size 2048] [--density 256]");
        return 2;
    };
    match pack_one_sheet(Path::new(inp), Path::new(out), size, density) {
        Ok(report) => {
            println!("{report}");
            0
        }
        Err(e) => {
            eprintln!("one-sheet: {e}");
            1
        }
    }
}

fn encode_rgb_png(w: u32, h: u32, rgb: &[u8]) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(rgb.len() / 2);
    {
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::Filter::Sub);
        let mut wr = enc.write_header().map_err(|e| format!("png header: {e}"))?;
        wr.write_image_data(rgb).map_err(|e| format!("png data: {e}"))?;
    }
    Ok(buf)
}

fn encode_rgba_png(w: u32, h: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let mut buf = Vec::with_capacity(rgba.len() / 2);
    {
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::Filter::Sub);
        let mut wr = enc.write_header().map_err(|e| format!("png header: {e}"))?;
        wr.write_image_data(rgba).map_err(|e| format!("png data: {e}"))?;
    }
    Ok(buf)
}

fn linear_to_srgb_u8(x: f32) -> u8 {
    let c = x.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

fn validate_output_path(out_path: &Path) -> Result<(), String> {
    let is_glb = |p: &Path| {
        p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("glb"))
    };
    if !is_glb(out_path) {
        return Err(format!("output path '{}' must end in .glb", out_path.display()));
    }
    if out_path.exists() {
        let resolved = std::fs::canonicalize(out_path)
            .map_err(|e| format!("cannot resolve output '{}': {e}", out_path.display()))?;
        if !is_glb(&resolved) {
            return Err(format!(
                "output path '{}' resolves to non-.glb file '{}'",
                out_path.display(),
                resolved.display()
            ));
        }
    }
    Ok(())
}

fn read_gltf_json(in_path: &Path) -> Result<Option<Value>, String> {
    let ext = in_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "gltf" {
        let data = std::fs::read(in_path)
            .map_err(|e| format!("cannot read '{}': {e}", in_path.display()))?;
        let doc: Value = serde_json::from_slice(&data)
            .map_err(|e| format!("invalid glTF JSON in '{}': {e}", in_path.display()))?;
        Ok(Some(doc))
    } else if ext == "glb" {
        let data = std::fs::read(in_path)
            .map_err(|e| format!("cannot read '{}': {e}", in_path.display()))?;
        if data.len() >= 20 && &data[0..4] == b"glTF" {
            let len = u32::from_le_bytes([data[12], data[13], data[14], data[15]]) as usize;
            if 20 + len <= data.len() && &data[16..20] == b"JSON" {
                let doc: Value = serde_json::from_slice(&data[20..20 + len])
                    .map_err(|e| format!("invalid GLB JSON in '{}': {e}", in_path.display()))?;
                return Ok(Some(doc));
            }
        }
        Ok(None)
    } else {
        Ok(None)
    }
}

fn decode_uri_path(uri: &str) -> String {
    let bytes = uri.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = (bytes[i] == b'%')
            .then(|| uri.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok()))
            .flatten();
        out.push(hex.unwrap_or(bytes[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn check_gltf_inputs(in_path: &Path, doc: &Value) -> Result<(), String> {
    let base_dir = in_path.parent().unwrap_or_else(|| Path::new("."));
    // Reject missing external image files before writing any output, matching glTF URI decoding.
    for (i, img) in doc["images"].as_array().into_iter().flatten().enumerate() {
        if let Some(uri) = img["uri"].as_str() {
            if !uri.starts_with("data:") {
                let rel = decode_uri_path(uri);
                let path = base_dir.join(&rel);
                if !path.is_file() {
                    return Err(format!("missing external image '{uri}' (image {i})"));
                }
            }
        }
    }
    // Reject morph targets since weights/targets would be dropped in static packing.
    for (mi, mesh) in doc["meshes"].as_array().into_iter().flatten().enumerate() {
        if mesh["weights"].as_array().is_some_and(|w| !w.is_empty())
            || mesh["primitives"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|p| p["targets"].as_array().is_some_and(|t| !t.is_empty()))
        {
            return Err(format!("mesh {mi} uses morph targets (not supported by one-sheet)"));
        }
    }
    // Reject unsupported texture slots, non-zero texCoord, or KHR_texture_transform so appearance is never silently altered.
    for (mi, mat) in doc["materials"].as_array().into_iter().flatten().enumerate() {
        if mat["emissiveTexture"].is_object() {
            return Err(format!(
                "material {mi} uses emissiveTexture (not supported by one-sheet)"
            ));
        }
        let pbr = &mat["pbrMetallicRoughness"];
        for (slot, info) in [
            ("baseColorTexture", &pbr["baseColorTexture"]),
            ("metallicRoughnessTexture", &pbr["metallicRoughnessTexture"]),
            ("normalTexture", &mat["normalTexture"]),
            ("occlusionTexture", &mat["occlusionTexture"]),
        ] {
            if !info.is_object() {
                continue;
            }
            if info["texCoord"].as_u64().unwrap_or(0) != 0 {
                return Err(format!(
                    "material {mi} {slot} uses texCoord != 0 (not supported by one-sheet)"
                ));
            }
            if info["extensions"]["KHR_texture_transform"].is_object() {
                return Err(format!(
                    "material {mi} {slot} uses KHR_texture_transform (not supported by one-sheet)"
                ));
            }
        }
    }
    Ok(())
}

fn decode_image_cached<'a>(
    io_model: &reze_io::Model,
    idx: usize,
    cache: &'a mut HashMap<usize, Picture>,
) -> Result<&'a Picture, String> {
    if !cache.contains_key(&idx) {
        let img = io_model
            .images
            .get(idx)
            .ok_or_else(|| format!("image index {idx} out of range"))?;
        let pic = Picture::decode(&img.data, &img.name)
            .map_err(|e| format!("image '{idx}': {e}"))?;
        cache.insert(idx, pic);
    }
    Ok(&cache[&idx])
}

fn build_material_maps(
    io_model: &reze_io::Model,
    mat: &reze_io::Material,
    mat_idx: usize,
    max_master: u32,
    alpha_cutoff: f32,
    cache: &mut HashMap<usize, Picture>,
) -> Result<(MaterialDef, GeneratedTextureMaps), String> {
    for opt in [mat.base_texture, mat.normal_texture, mat.metal_rough_texture, mat.occlusion_texture] {
        if let Some(i) = opt {
            decode_image_cached(io_model, i, cache)?;
        }
    }
    let base_pic = mat.base_texture.and_then(|i| cache.get(&i));
    let norm_pic = mat.normal_texture.and_then(|i| cache.get(&i));
    let mr_pic = mat.metal_rough_texture.and_then(|i| cache.get(&i));
    let ao_pic = mat.occlusion_texture.and_then(|i| cache.get(&i));

    let (w, h) = [base_pic, norm_pic, mr_pic, ao_pic]
        .into_iter()
        .flatten()
        .fold((16usize, 16usize), |(mw, mh), p| (mw.max(p.w), mh.max(p.h)));
    // Cap per-material decoded master to requested sheet size (1024..=4096) to keep detail at 2K/4K.
    let cap = max_master.clamp(1024, 4096) as f64;
    let scale = (cap / (w.max(h) as f64)).min(1.0);
    let tw = ((w as f64 * scale).round() as usize).max(4);
    let th = ((h as f64 * scale).round() as usize).max(4);

    let keep_alpha = mat.alpha != "OPAQUE";
    let mut albedo = vec![0u8; tw * th * if keep_alpha { 4 } else { 3 }];
    let mut normal = vec![0u8; tw * th * 3];
    let mut orm = vec![0u8; tw * th * 3];

    let bc = mat.base_color;
    let rough_f = mat.roughness.clamp(0.0, 1.0);
    let metal_f = mat.metallic.clamp(0.0, 1.0);

    for y in 0..th {
        let v = (y as f32 + 0.5) / th as f32;
        for x in 0..tw {
            let u = (x as f32 + 0.5) / tw as f32;
            let o = (y * tw + x) * 3;

            let (rgb, src_alpha) = if let Some(p) = &base_pic {
                let s = p.sample(u, v);
                // Decode sRGB texture -> linear -> multiply factor -> back to sRGB.
                let lin = |c: f32| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
                (
                    [
                        linear_to_srgb_u8(lin(s[0]) * bc[0]),
                        linear_to_srgb_u8(lin(s[1]) * bc[1]),
                        linear_to_srgb_u8(lin(s[2]) * bc[2]),
                    ],
                    s[3],
                )
            } else {
                (
                    [linear_to_srgb_u8(bc[0]), linear_to_srgb_u8(bc[1]), linear_to_srgb_u8(bc[2])],
                    1.0,
                )
            };
            if keep_alpha {
                let oa = (y * tw + x) * 4;
                let a_u8 = ((src_alpha * bc[3]).clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                albedo[oa..oa + 4].copy_from_slice(&[rgb[0], rgb[1], rgb[2], a_u8]);
            } else {
                albedo[o..o + 3].copy_from_slice(&rgb);
            }

            let n = if let Some(p) = &norm_pic {
                let s = p.sample(u, v);
                [
                    (s[0] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                    (s[1] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                    (s[2] * 255.0 + 0.5).clamp(0.0, 255.0) as u8,
                ]
            } else {
                [128, 128, 255]
            };
            normal[o..o + 3].copy_from_slice(&n);

            // Never fall back to metallicRoughness.R when no occlusionTexture exists:
            // per glTF 2.0, metallicRoughness.R is unused and may hold arbitrary data.
            let ao = if let Some(p) = &ao_pic {
                p.sample(u, v)[0]
            } else {
                1.0
            };
            let (rough, metal) = if let Some(p) = &mr_pic {
                let s = p.sample(u, v);
                (s[1] * rough_f, s[2] * metal_f)
            } else {
                (rough_f, metal_f)
            };
            orm[o] = (ao * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            orm[o + 1] = (rough * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            orm[o + 2] = (metal * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
    }

    let tex_id = format!("onesheet_src_{mat_idx}");
    let albedo_png = if keep_alpha {
        encode_rgba_png(tw as u32, th as u32, &albedo)?
    } else {
        encode_rgb_png(tw as u32, th as u32, &albedo)?
    };
    let maps = GeneratedTextureMaps {
        size: tw.max(th) as u32,
        albedo_png,
        normal_png: encode_rgb_png(tw as u32, th as u32, &normal)?,
        orm_png: encode_rgb_png(tw as u32, th as u32, &orm)?,
        content_hash: tex_id.clone(),
        stats: TextureStats::default(),
    };
    let alpha_mode = match mat.alpha {
        "MASK" => AlphaMode::Mask { cutoff: alpha_cutoff },
        "BLEND" => AlphaMode::Blend,
        _ => AlphaMode::Opaque,
    };
    let def = MaterialDef {
        id: format!("mat_{mat_idx}"),
        base_color: [1.0, 1.0, 1.0, 1.0],
        metallic: 1.0,
        roughness: 1.0,
        emissive: mat.emissive,
        alpha_mode,
        clearcoat: None,
        double_sided: mat.double_sided,
        texture_id: Some(tex_id),
        imported: None,
    };
    Ok((def, maps))
}

fn world_matrices(io_model: &reze_io::Model) -> Vec<glam::DMat4> {
    let n = io_model.nodes.len();
    let mut out = vec![glam::DMat4::IDENTITY; n];
    let mut done = vec![false; n];
    fn compute(i: usize, nodes: &[reze_io::Node], out: &mut [glam::DMat4], done: &mut [bool]) -> glam::DMat4 {
        if done[i] {
            return out[i];
        }
        let local = nodes[i].matrix();
        let m = match nodes[i].parent {
            Some(p) if p < nodes.len() && p != i => compute(p, nodes, out, done) * local,
            _ => local,
        };
        out[i] = m;
        done[i] = true;
        m
    }
    for i in 0..n {
        compute(i, &io_model.nodes, &mut out, &mut done);
    }
    out
}

pub fn pack_one_sheet(in_path: &Path, out_path: &Path, size: u32, density: f64) -> Result<Value, String> {
    validate_output_path(out_path)?;
    if !(64..=4096).contains(&size) {
        return Err("sheet size must be in 64..=4096".into());
    }
    let gltf_doc = read_gltf_json(in_path)?;
    if let Some(doc) = gltf_doc.as_ref() {
        check_gltf_inputs(in_path, doc)?;
    }
    let io_model = reze_io::load(in_path, IoOptions::default())?;
    for w in &io_model.warnings {
        let lw = w.to_ascii_lowercase();
        if lw.contains("image") || (lw.contains("texture") && (lw.contains("not found") || lw.contains("skip"))) {
            return Err(format!("input warning indicates missing/unreadable image: {w}"));
        }
    }
    if !io_model.clips.is_empty()
        || !io_model.skins.is_empty()
        || io_model.nodes.iter().any(|n| n.skin.is_some())
        || io_model.meshes.iter().any(|m| m.prims.iter().any(|p| !p.joints.is_empty()))
    {
        return Err("one-sheet only supports static unskinned models (clips/skins would be lost)".into());
    }
    for (mi, mat) in io_model.materials.iter().enumerate() {
        if mat.emissive_texture.is_some() {
            return Err(format!("material {mi} uses emissiveTexture (not supported by one-sheet)"));
        }
    }
    let in_materials = io_model.materials.len();
    if in_materials == 0 {
        return Err("input model has no materials".into());
    }
    let mut remaining_uses: HashMap<usize, usize> = HashMap::new();
    for mat in &io_model.materials {
        for idx in [mat.base_texture, mat.normal_texture, mat.metal_rough_texture, mat.occlusion_texture]
            .into_iter()
            .flatten()
        {
            *remaining_uses.entry(idx).or_default() += 1;
        }
    }
    let mut materials: Vec<(MatId, MaterialDef)> = Vec::with_capacity(in_materials);
    let mut textures: BTreeMap<String, GeneratedTextureMaps> = BTreeMap::new();
    let mut image_cache: HashMap<usize, Picture> = HashMap::new();
    for (mi, mat) in io_model.materials.iter().enumerate() {
        let alpha_cutoff = gltf_doc
            .as_ref()
            .and_then(|d| d["materials"].get(mi))
            .and_then(|m| m["alphaCutoff"].as_f64())
            .filter(|v| v.is_finite())
            .map(|v| (v as f32).clamp(0.0, 1.0))
            .unwrap_or(0.5);
        let (def, maps) = build_material_maps(&io_model, mat, mi, size, alpha_cutoff, &mut image_cache)?;
        for idx in [mat.base_texture, mat.normal_texture, mat.metal_rough_texture, mat.occlusion_texture]
            .into_iter()
            .flatten()
        {
            if let Some(left) = remaining_uses.get_mut(&idx) {
                *left = left.saturating_sub(1);
                if *left == 0 {
                    image_cache.remove(&idx);
                }
            }
        }
        if let Some(tid) = def.texture_id.clone() {
            textures.insert(tid, maps);
        }
        materials.push((MatId(mi as u64 + 1), def));
    }
    drop(image_cache);

    let worlds = world_matrices(&io_model);
    let mut meshes: Vec<Mesh> = Vec::new();
    let mut nodes: Vec<NodeDef> = Vec::new();
    let mut next_id = 1u64;

    let mut emit_prim = |name: String, prim: &reze_io::Prim, xf: glam::DMat4| {
        if prim.positions.is_empty() || prim.indices.is_empty() {
            return;
        }
        let nrm_mat = xf.inverse().transpose();
        let positions: Vec<[f32; 3]> = prim
            .positions
            .iter()
            .map(|p| xf.transform_point3(glam::DVec3::from_array(p.map(f64::from))).as_vec3().to_array())
            .collect();
        let tri_count = prim.indices.len() / 3;
        let flip = xf.determinant() < 0.0;
        let indices: Vec<[u32; 3]> = prim
            .indices
            .chunks_exact(3)
            .map(|c| if flip { [c[0], c[2], c[1]] } else { [c[0], c[1], c[2]] })
            .collect();
        let normals: Vec<[f32; 3]> = if prim.normals.len() == prim.positions.len() {
            prim.normals
                .iter()
                .map(|n| {
                    let v = nrm_mat.transform_vector3(glam::DVec3::from_array(n.map(f64::from))).normalize_or_zero();
                    v.as_vec3().to_array()
                })
                .collect()
        } else {
            let mut acc = vec![glam::DVec3::ZERO; positions.len()];
            for &[a, b, c] in &indices {
                let pa = glam::DVec3::from_array(positions[a as usize].map(f64::from));
                let pb = glam::DVec3::from_array(positions[b as usize].map(f64::from));
                let pc = glam::DVec3::from_array(positions[c as usize].map(f64::from));
                let fnrm = (pb - pa).cross(pc - pa);
                acc[a as usize] += fnrm;
                acc[b as usize] += fnrm;
                acc[c as usize] += fnrm;
            }
            acc.into_iter()
                .map(|v| {
                    if v.length_squared() > 1e-24 {
                        v.normalize().as_vec3().to_array()
                    } else {
                        [0.0, 1.0, 0.0]
                    }
                })
                .collect()
        };
        let uvs = if prim.uvs.len() == prim.positions.len() {
            prim.uvs.clone()
        } else {
            vec![[0.0, 0.0]; positions.len()]
        };
        let data = MeshData {
            positions,
            normals,
            uvs,
            uvs1: Vec::new(),
            colors: Vec::new(),
            tangents: Vec::new(),
            joints: Vec::new(),
            weights: Vec::new(),
            indices,
            mat_slots: vec![0; tri_count],
            closed: false,
        };
        let mat_name = prim
            .material
            .and_then(|mi| materials.get(mi))
            .map(|(_, m)| m.id.clone());
        let id = format!("{name}_{next_id}");
        meshes.push(Mesh {
            id: id.clone(),
            handle: MeshId(next_id),
            material: mat_name,
            data,
        });
        nodes.push(NodeDef {
            id: id.clone(),
            handle: PartId(next_id),
            parent: None,
            pivot: [0.0; 3],
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            mesh_id: Some(id),
            material_override: None,
            skin_id: None,
        });
        next_id += 1;
    };

    if io_model.nodes.is_empty() {
        for (mi, m) in io_model.meshes.iter().enumerate() {
            for (pi, p) in m.prims.iter().enumerate() {
                emit_prim(format!("m{mi}_p{pi}"), p, glam::DMat4::IDENTITY);
            }
        }
    } else {
        for (ni, node) in io_model.nodes.iter().enumerate() {
            // a node of another scene is kept in the file, but not shown
            if !io_model.in_scene(ni) {
                continue;
            }
            let Some(mi) = node.mesh else { continue };
            let Some(mesh) = io_model.meshes.get(mi) else { continue };
            let xf = worlds[ni];
            for (pi, p) in mesh.prims.iter().enumerate() {
                emit_prim(format!("n{ni}_p{pi}"), p, xf);
            }
        }
    }

    let mut model = Model {
        materials,
        textures,
        meshes,
        nodes,
        skeletons: Vec::new(),
        clips: Vec::new(),
        attached: BTreeMap::new(),
    };
    let plan = Plan {
        atlas: Some(AtlasOptions {
            size,
            count: 1,
            density,
            even: true,
            share: false,
            pad: 4,
        }),
        ..Plan::default()
    };
    let report = finish(&mut model, &plan)?;
    merge_single_material(&mut model);
    let stats = Model::stats(&model.view());
    let out_materials = model.materials.len();
    let out_meshes = model.meshes.len();
    let bytes = reze_export::export_glb_bytes(&model.view(), true)
        .map_err(|e| format!("export failed: {e}"))?;
    reze_files::write(out_path, bytes).map_err(|e| format!("write failed: {e}"))?;
    let actual_sheet_size = report
        .get("sheet_size")
        .and_then(Value::as_u64)
        .unwrap_or(u64::from(size));
    Ok(json!({
        "in_materials": in_materials,
        "out_materials": out_materials,
        "out_meshes": out_meshes,
        "sheet_size": actual_sheet_size,
        "requested_size": size,
        "stats": stats,
        "report": report,
    }))
}

fn merge_single_material(model: &mut Model) {
    if model.meshes.len() <= 1 || model.nodes.is_empty() {
        return;
    }
    let Some(mat_name) = model.meshes[0].material.clone() else { return };
    if model.meshes.iter().any(|m| m.material.as_deref() != Some(mat_name.as_str()) || !m.data.joints.is_empty()) {
        return;
    }
    if model.nodes.iter().any(|n| n.skin_id.is_some() || n.parent.is_some() || n.material_override.is_some()) {
        return;
    }
    if model.materials.iter().filter(|(_, m)| m.id == mat_name).count() != 1 {
        return;
    }
    let by_id: BTreeMap<&str, usize> = model
        .meshes
        .iter()
        .enumerate()
        .map(|(i, m)| (m.id.as_str(), i))
        .collect();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();
    let mut mat_slots = Vec::new();
    for node in &model.nodes {
        let Some(mid) = node.mesh_id.as_deref() else { continue };
        let Some(&idx) = by_id.get(mid) else { continue };
        let src = &model.meshes[idx].data;
        if src.positions.is_empty() || src.indices.is_empty() {
            continue;
        }
        let t = glam::DVec3::from_array(node.translation);
        let r = glam::DQuat::from_array(node.rotation);
        let s = glam::DVec3::from_array(node.scale);
        let xf = glam::DMat4::from_scale_rotation_translation(s, r, t);
        let nrm_mat = xf.inverse().transpose();
        let flip = xf.determinant() < 0.0;
        let base = positions.len() as u32;
        for p in &src.positions {
            positions.push(xf.transform_point3(glam::DVec3::from_array(p.map(f64::from))).as_vec3().to_array());
        }
        for n in &src.normals {
            normals.push(nrm_mat.transform_vector3(glam::DVec3::from_array(n.map(f64::from))).normalize_or_zero().as_vec3().to_array());
        }
        uvs.extend_from_slice(&src.uvs);
        for tri in &src.indices {
            if flip {
                indices.push([base + tri[0], base + tri[2], base + tri[1]]);
            } else {
                indices.push([base + tri[0], base + tri[1], base + tri[2]]);
            }
            mat_slots.push(0);
        }
    }
    if indices.is_empty() {
        return;
    }
    let id = "one_sheet_mesh".to_string();
    model.meshes = vec![Mesh {
        id: id.clone(),
        handle: MeshId(1),
        material: Some(mat_name),
        data: MeshData {
            positions,
            normals,
            uvs,
            uvs1: Vec::new(),
            colors: Vec::new(),
            tangents: Vec::new(),
            joints: Vec::new(),
            weights: Vec::new(),
            indices,
            mat_slots,
            closed: false,
        },
    }];
    model.nodes = vec![NodeDef {
        id: "one_sheet".to_string(),
        handle: PartId(1),
        parent: None,
        pivot: [0.0; 3],
        translation: [0.0; 3],
        rotation: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0; 3],
        mesh_id: Some(id),
        material_override: None,
        skin_id: None,
    }];
}
