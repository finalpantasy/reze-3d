use crate::stream::Seg;
use crate::{norm_f32, BinBuilder};
use rayon::prelude::*;
use reze_ktx::{EncodeOptions, MapRole, Supercompression};
use reze_types::{
    ExportSceneView, MaterialDef, MeshData, RezeError, RezeResult, TextureFormat,
};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub(crate) struct TextureExportResult {
    pub images: Vec<Value>,
    pub textures: Vec<Value>,
    pub samplers: Vec<Value>,
    pub bindings_by_id: HashMap<String, TextureMaterialBindings>,
    pub imported: HashMap<String, Vec<FileTexture>>,
    pub uses_khr_basisu: bool,
}

/// File materials can share an image while using different map strengths and UV transforms.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FileTexture {
    pub slot: &'static str,
    pub index: usize,
    pub parameter: Option<(&'static str, f32)>,
    pub tex_coord: u32,
    pub transform: Option<reze_types::ImportedTextureTransform>,
}

#[derive(Debug, Clone)]
pub(crate) struct TextureMaterialBindings {
    pub extensions: String,
    pub base_color_tex: Option<usize>,
    pub normal_tex: usize,
    pub orm_tex: usize,
    /// A set without any variation is written as numbers, no pictures.
    pub flat: Option<Flat>,
}

/// What every pixel of a flat set says: linear color, roughness, metalness.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Flat {
    color: [f32; 3],
    rough: f32,
    metal: f32,
}

/// The one value of every pixel of a picture, if it has only one.
fn one_value(png: &[u8], pixels: usize) -> Option<[u8; 3]> {
    // a flat picture packs far below this; anything bigger is not worth opening
    if png.len() > pixels / 40 + 1024 {
        return None;
    }
    let (_, _, rgba) = reze_ktx::decode_png_to_rgba(png).ok()?;
    let first = [*rgba.first()?, rgba[1], rgba[2]];
    rgba.chunks_exact(4).all(|p| p[3] >= 254 && (0..3).all(|k| p[k].abs_diff(first[k]) <= 1)).then_some(first)
}

fn flat(maps: &reze_types::GeneratedTextureMaps) -> Option<Flat> {
    let linear = |c: f32| if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    // a lamp glows one color: its faint paint mottle is not worth three pictures
    if maps.content_hash.contains(";lamp=1") {
        let mean = |png: &[u8]| {
            let (_, _, rgba) = reze_ktx::decode_png_to_rgba(png).ok()?;
            let sum = rgba.chunks_exact(4).fold([0u64; 3], |s, p| [0, 1, 2].map(|k| s[k] + u64::from(p[k])));
            Some(sum.map(|s| s as f32 / (rgba.len() / 4).max(1) as f32 / 255.0))
        };
        let (color, orm) = (mean(&maps.albedo_png)?, mean(&maps.orm_png)?);
        return Some(Flat { color: color.map(linear), rough: orm[1], metal: orm[2] });
    }
    let pixels = maps.size as usize * maps.size as usize;
    let normal = one_value(&maps.normal_png, pixels)?;
    let orm = one_value(&maps.orm_png, pixels)?;
    // only an untouched normal and no occlusion can be left out
    if normal[0].abs_diff(128) > 1 || normal[1].abs_diff(128) > 1 || normal[2] < 254 || orm[0] < 254 {
        return None;
    }
    let color = if maps.content_hash.contains(";flat=1") {
        [1.0; 3]
    } else {
        one_value(&maps.albedo_png, pixels)?.map(|c| linear(f32::from(c) / 255.0))
    };
    Some(Flat { color, rough: f32::from(orm[1]) / 255.0, metal: f32::from(orm[2]) / 255.0 })
}

/// A role-specific texture record; identical encoded bytes share one bufferView in BIN.
fn push_picture<'a>(
    res: &mut TextureExportResult,
    bin: &mut BinBuilder<'a>,
    stored: &mut HashMap<&'a [u8], usize>,
    views: &mut HashMap<&'a [u8], usize>,
    bytes: &'a [u8],
    name: String,
) -> usize {
    *stored.entry(bytes).or_insert_with(|| {
        let view = *views.entry(bytes).or_insert_with(|| bin.push_borrowed_bytes(bytes, None));
        let mime = if bytes.starts_with(&[0xff, 0xd8]) { "image/jpeg" } else { "image/png" };
        let image = res.images.len();
        res.images.push(json!({"name": name, "bufferView": view, "mimeType": mime}));
        res.textures.push(json!({"sampler": 0, "source": image}));
        res.textures.len() - 1
    })
}

#[allow(dead_code)]
pub(crate) fn export_textures_and_tangents<'a>(
    scene: &ExportSceneView<'a>,
    bin: &mut BinBuilder<'a>,
    deterministic: bool,
) -> RezeResult<TextureExportResult> {
    export_textures_and_tangents_with_format(scene, bin, deterministic, TextureFormat::Png, None)
}

pub(crate) fn export_textures_and_tangents_with_format<'a>(
    scene: &ExportSceneView<'a>,
    bin: &mut BinBuilder<'a>,
    deterministic: bool,
    texture_format: TextureFormat,
    supercompression: Option<Supercompression>,
) -> RezeResult<TextureExportResult> {
    if scene.textures.iter().all(|(id, _)| id.starts_with('~')) {
        return Ok(TextureExportResult::default());
    }

    // "~" textures only carry a recipe for a bake.
    let mut entries: Vec<_> = scene.textures.iter().copied().filter(|(id, _)| !id.starts_with('~')).collect();
    if deterministic {
        entries.sort_by(|(a, _), (b, _)| a.cmp(b));
    }

    let mut res = TextureExportResult::default();
    // Shared mip-enabled REPEAT sampler (LINEAR_MIPMAP_LINEAR = 9987, LINEAR = 9729, REPEAT = 10497)
    res.samplers.push(json!({
        "magFilter": 9729,
        "minFilter": 9987,
        "wrapS": 10497,
        "wrapT": 10497,
    }));

    entries.retain(|(id, maps)| {
        let Some(flat) = flat(maps) else { return true };
        let binding = TextureMaterialBindings { extensions: maps.content_hash.clone(), base_color_tex: None, normal_tex: 0, orm_tex: 0, flat: Some(flat) };
        res.bindings_by_id.insert(id.to_string(), binding);
        false
    });
    if entries.is_empty() {
        res.samplers.clear();
        return Ok(res);
    }

    if texture_format == TextureFormat::Png {
        // Identical raw bytes share a single bufferView, while distinct semantic roles keep
        // separate image/texture records so downstream viewers and KTX2 packers never alias Color and Linear.
        let mut views: HashMap<&[u8], usize> = HashMap::new();
        let mut stored: [HashMap<&[u8], usize>; 3] = std::array::from_fn(|_| HashMap::new());
        for (id, maps) in &entries {
            let tex_albedo = (!maps.content_hash.contains(";flat=1")).then(|| {
                push_picture(
                    &mut res,
                    bin,
                    &mut stored[0],
                    &mut views,
                    &maps.albedo_png,
                    format!("{id}__albedo"),
                )
            });
            let tex_normal = push_picture(
                &mut res,
                bin,
                &mut stored[1],
                &mut views,
                &maps.normal_png,
                format!("{id}__normal"),
            );
            let tex_orm = push_picture(
                &mut res,
                bin,
                &mut stored[2],
                &mut views,
                &maps.orm_png,
                format!("{id}__orm"),
            );

            res.bindings_by_id.insert(
                id.to_string(),
                TextureMaterialBindings {
                    extensions: maps.content_hash.clone(),
                    base_color_tex: tex_albedo,
                    normal_tex: tex_normal,
                    orm_tex: tex_orm,
                    flat: None,
                },
            );
        }
        return Ok(res);
    }

    res.uses_khr_basisu = true;
    let mut jobs = Vec::with_capacity(entries.len() * 3);
    for (_, maps) in &entries {
        jobs.push((
            maps.albedo_png.as_slice(),
            EncodeOptions {
                supercompression,
                ..EncodeOptions::for_role(MapRole::Color)
            },
        ));
        jobs.push((
            maps.normal_png.as_slice(),
            EncodeOptions {
                supercompression,
                ..EncodeOptions::for_role(MapRole::Normal)
            },
        ));
        jobs.push((
            maps.orm_png.as_slice(),
            EncodeOptions {
                supercompression,
                ..EncodeOptions::for_role(MapRole::Data)
            },
        ));
    }

    let mut encoded = crate::encode_pictures(&jobs, texture_format)?;

    for (idx, (id, maps)) in entries.iter().enumerate() {
        let base = idx * 3;
        let bv_albedo = bin.push_owned_bytes(std::mem::take(&mut encoded[base]), None);
        let img_albedo = res.images.len();
        res.images.push(json!({
            "name": format!("{id}__albedo"),
            "bufferView": bv_albedo,
            "mimeType": "image/ktx2",
        }));
        let tex_albedo = res.textures.len();
        res.textures.push(json!({
            "sampler": 0,
            "source": img_albedo,
            "extensions": {
                "KHR_texture_basisu": {
                    "source": img_albedo,
                }
            },
        }));

        let bv_normal = bin.push_owned_bytes(std::mem::take(&mut encoded[base + 1]), None);
        let img_normal = res.images.len();
        res.images.push(json!({
            "name": format!("{id}__normal"),
            "bufferView": bv_normal,
            "mimeType": "image/ktx2",
        }));
        let tex_normal = res.textures.len();
        res.textures.push(json!({
            "sampler": 0,
            "source": img_normal,
            "extensions": {
                "KHR_texture_basisu": {
                    "source": img_normal,
                }
            },
        }));

        let bv_orm = bin.push_owned_bytes(std::mem::take(&mut encoded[base + 2]), None);
        let img_orm = res.images.len();
        res.images.push(json!({
            "name": format!("{id}__orm"),
            "bufferView": bv_orm,
            "mimeType": "image/ktx2",
        }));
        let tex_orm = res.textures.len();
        res.textures.push(json!({
            "sampler": 0,
            "source": img_orm,
            "extensions": {
                "KHR_texture_basisu": {
                    "source": img_orm,
                }
            },
        }));

        res.bindings_by_id.insert(
            (*id).to_string(),
            TextureMaterialBindings {
                extensions: maps.content_hash.clone(),
                base_color_tex: Some(tex_albedo),
                normal_tex: tex_normal,
                orm_tex: tex_orm,
                flat: None,
            },
        );
    }

    Ok(res)
}

pub(crate) fn apply_material_textures(
    mat: &MaterialDef,
    mat_obj: &mut Map<String, Value>,
    tex_res: &TextureExportResult,
    used: &mut std::collections::BTreeSet<&'static str>,
) -> RezeResult<()> {
    let Some(ref tid) = mat.texture_id else {
        return Ok(());
    };
    if let Some(slots) = tex_res.imported.get(tid) {
        for &FileTexture { slot, index, parameter, tex_coord, transform } in slots {
            let mut texture = json!({ "index": index });
            if tex_coord != 0 {
                texture["texCoord"] = json!(tex_coord);
            }
            if let Some((key, value)) = parameter {
                texture[key] = json!(value);
            }
            if let Some(t) = transform {
                texture["extensions"] = json!({"KHR_texture_transform": reze_io::texture_transform_json(&t)});
                used.insert("KHR_texture_transform");
            }
            match slot {
                "baseColorTexture" | "metallicRoughnessTexture" => {
                    if let Some(Value::Object(pbr)) = mat_obj.get_mut("pbrMetallicRoughness") {
                        pbr.insert(slot.into(), texture);
                    }
                }
                _ => {
                    mat_obj.insert(slot.into(), texture);
                }
            }
        }
        return Ok(());
    }
    let bindings = tex_res.bindings_by_id.get(tid).ok_or_else(|| {
        RezeError::not_found(format!(
            "material '{}' references unknown texture '{}'",
            mat.id, tid
        ))
    })?;

    if let Some(Value::Object(pbr)) = mat_obj.get_mut("pbrMetallicRoughness") {
        pbr.insert(
            "baseColorFactor".into(),
            json!(mat.base_color.map(norm_f32)),
        );
        // a grey tint set is scaled by the material; other sets carry the values themselves
        let tint = bindings.extensions.contains(";tint=1");
        pbr.insert("metallicFactor".into(), json!(if tint { norm_f32(mat.metallic) } else { 1.0 }));
        pbr.insert("roughnessFactor".into(), json!(if tint { norm_f32(mat.roughness) } else { 1.0 }));
        if let Some(f) = bindings.flat {
            let base = [0, 1, 2, 3].map(|k| norm_f32(mat.base_color[k] * f.color.get(k).copied().unwrap_or(1.0)));
            pbr.insert("baseColorFactor".into(), json!(base));
            pbr.insert("metallicFactor".into(), json!(norm_f32(if tint { mat.metallic } else { 1.0 } * f.metal)));
            pbr.insert("roughnessFactor".into(), json!(norm_f32(if tint { mat.roughness } else { 1.0 } * f.rough)));
            return Ok(());
        }
        if let Some(t) = bindings.base_color_tex {
            pbr.insert("baseColorTexture".into(), json!({ "index": t }));
        }
        pbr.insert(
            "metallicRoughnessTexture".into(),
            json!({ "index": bindings.orm_tex }),
        );
    }
    mat_obj.insert(
        "normalTexture".into(),
        json!({ "index": bindings.normal_tex }),
    );
    mat_obj.insert(
        "occlusionTexture".into(),
        json!({ "index": bindings.orm_tex }),
    );
    Ok(())
}

/// One tangent per vertex. Each core adds up the faces of its own range of vertices, in file order,
/// so the result never depends on the number of cores.
pub(crate) fn tangents(data: &MeshData) -> Vec<[f32; 4]> {
    const BLOCK: usize = 1 << 14;
    let n = data.positions.len();
    let blocks: Vec<(usize, usize)> = data
        .indices
        .par_chunks(BLOCK)
        .map(|b| {
            b.iter().flatten().fold((usize::MAX, 0), |(lo, hi), v| {
                (lo.min(*v as usize), hi.max(*v as usize))
            })
        })
        .collect();
    let step = n.div_ceil(rayon::current_num_threads() * 4).max(BLOCK);
    let mut out = vec![[0.0f32; 4]; n];
    out.par_chunks_mut(step).enumerate().for_each(|(i, out)| {
        let lo = i * step;
        let mut tan = vec![[0.0f64; 6]; out.len()];
        for (b, _) in blocks.iter().enumerate().filter(|(_, r)| r.0 < lo + out.len() && r.1 >= lo) {
            for tri in &data.indices[b * BLOCK..((b + 1) * BLOCK).min(data.indices.len())] {
                let mine = tri.map(|v| (v as usize).wrapping_sub(lo));
                if mine.iter().all(|v| *v >= out.len()) {
                    continue;
                }
                let Some(add) = face_tangent(data, tri) else { continue };
                for v in mine.into_iter().filter(|v| *v < out.len()) {
                    for (a, x) in tan[v].iter_mut().zip(add) {
                        *a += x;
                    }
                }
            }
        }
        for (v, (to, acc)) in out.iter_mut().zip(tan).enumerate() {
            *to = vertex_tangent(data, lo + v, acc);
        }
    });
    out
}

fn face_tangent(data: &MeshData, tri: &[u32; 3]) -> Option<[f64; 6]> {
    let n = data.positions.len();
    let has_full_uvs = data.uvs.len() == n;
    let i0 = tri[0] as usize;
    let i1 = tri[1] as usize;
    let i2 = tri[2] as usize;
    if i0 >= n || i1 >= n || i2 >= n {
        return None;
    }
    let p0 = data.positions[i0];
    let p1 = data.positions[i1];
    let p2 = data.positions[i2];
    let (uv0, uv1, uv2) = if has_full_uvs {
        (data.uvs[i0], data.uvs[i1], data.uvs[i2])
    } else {
        (
            data.uvs.get(i0).copied().unwrap_or([0.0, 0.0]),
            data.uvs.get(i1).copied().unwrap_or([0.0, 0.0]),
            data.uvs.get(i2).copied().unwrap_or([0.0, 0.0]),
        )
    };

    let x1 = (p1[0] - p0[0]) as f64;
    let y1 = (p1[1] - p0[1]) as f64;
    let z1 = (p1[2] - p0[2]) as f64;
    let x2 = (p2[0] - p0[0]) as f64;
    let y2 = (p2[1] - p0[1]) as f64;
    let z2 = (p2[2] - p0[2]) as f64;

    let s1 = (uv1[0] - uv0[0]) as f64;
    let t1 = (uv1[1] - uv0[1]) as f64;
    let s2 = (uv2[0] - uv0[0]) as f64;
    let t2 = (uv2[1] - uv0[1]) as f64;

    let det = s1 * t2 - s2 * t1;
    if !det.is_finite() || det.abs() < 1e-12 {
        return None;
    }
    let r = 1.0 / det;
    let sx = (t2 * x1 - t1 * x2) * r;
    let sy = (t2 * y1 - t1 * y2) * r;
    let sz = (t2 * z1 - t1 * z2) * r;
    let tx = (s1 * x2 - s2 * x1) * r;
    let ty = (s1 * y2 - s2 * y1) * r;
    let tz = (s1 * z2 - s2 * z1) * r;

    Some([sx, sy, sz, tx, ty, tz])
}

fn vertex_tangent(data: &MeshData, i: usize, acc: [f64; 6]) -> [f32; 4] {
    let nr = data.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
    let nr0 = nr[0] as f64;
    let nr1 = nr[1] as f64;
    let nr2 = nr[2] as f64;
    let n_len = (nr0 * nr0 + nr1 * nr1 + nr2 * nr2).sqrt();
    let (nx, ny, nz) = if n_len > 1e-8 && n_len.is_finite() {
        (nr0 / n_len, nr1 / n_len, nr2 / n_len)
    } else {
        (0.0, 1.0, 0.0)
    };

    let dot = nx * acc[0] + ny * acc[1] + nz * acc[2];
    let mut tx = acc[0] - nx * dot;
    let mut ty = acc[1] - ny * dot;
    let mut tz = acc[2] - nz * dot;
    let t_len = (tx * tx + ty * ty + tz * tz).sqrt();

    if !t_len.is_finite() || t_len < 1e-8 {
        // Degenerate UV fallback: pick deterministic orthonormal vector perpendicular to N
        let (ax, ay, az) = if nx.abs() < 0.9 {
            (1.0, 0.0, 0.0)
        } else {
            (0.0, 1.0, 0.0)
        };
        // cross(N, A)
        tx = ny * az - nz * ay;
        ty = nz * ax - nx * az;
        tz = nx * ay - ny * ax;
        let f_len = (tx * tx + ty * ty + tz * tz).sqrt().max(1e-12);
        tx /= f_len;
        ty /= f_len;
        tz /= f_len;
    } else {
        tx /= t_len;
        ty /= t_len;
        tz /= t_len;
    }

    // glTF normal maps are green-up while V runs down the image, so the bitangent
    // `cross(N, T) * w` has to point against +V (the MikkTSpace result for the same UVs).
    let cx = ny * tz - nz * ty;
    let cy = nz * tx - nx * tz;
    let cz = nx * ty - ny * tx;
    let w = if cx * acc[3] + cy * acc[4] + cz * acc[5] > 0.0 {
        -1.0f32
    } else {
        1.0f32
    };

    [norm_f32(tx as f32), norm_f32(ty as f32), norm_f32(tz as f32), w]
}

pub(crate) fn push_tangent_accessor<'a>(
    bin: &mut BinBuilder<'a>,
    data: &'a MeshData,
    needs_tangents: bool,
    shared: &mut crate::texture_attributes::Shared<'a>,
) -> Option<usize> {
    if !data.tangents.is_empty() {
        Some(shared.push(bin, crate::texture_attributes::Kind::Tangent, &data.tangents))
    } else if needs_tangents && !data.positions.is_empty() {
        Some(bin.push_late(Seg::Tangents(data), 5126, "VEC4", 16))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use crate::{export_glb_bytes, export_glb_bytes_with_format, pack_glb_ktx2};
    use reze_types::{
        ExportMeshEntry, ExportSceneView, GeneratedTextureMaps, MatId, MaterialDef, MeshData,
        MeshId, NodeDef, PartId, TextureFormat, TextureStats,
    };
    use serde_json::Value;

    fn make_valid_png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                data.push(rgb[0].wrapping_add((x as u8).wrapping_mul(3)));
                data.push(rgb[1].wrapping_add((y as u8).wrapping_mul(5)));
                data.push(rgb[2]);
                data.push(255);
            }
        }
        reze_ktx::encode_rgba_to_png(&data, w, h).unwrap()
    }

    #[test]
    fn exports_embedded_textures_samplers_and_orthogonal_tangents() {
        let mesh = MeshData {
            positions: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            mat_slots: vec![0, 0],
            closed: false,
            ..Default::default()
        };
        let maps = GeneratedTextureMaps {
            size: 64,
            albedo_png: vec![1, 2, 3, 4],
            normal_png: vec![5, 6, 7, 8],
            orm_png: vec![9, 10, 11, 12],
            content_hash: "deadbeef".into(),
            stats: TextureStats::default(),
        };
        let mat = MaterialDef {
            id: "mat_tex".into(),
            texture_id: Some("tex0".into()),
            ..Default::default()
        };
        let node = NodeDef {
            id: "quad".into(),
            handle: PartId(1),
            parent: None,
            pivot: [0.0, 0.0, 0.0],
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("quad_mesh".into()),
            material_override: None,
            skin_id: None,
        };
        let view = ExportSceneView {
            materials: vec![(MatId(1), &mat)],
            textures: vec![("tex0", &maps)],
            meshes: vec![ExportMeshEntry {
                id: "quad_mesh",
                handle: MeshId(1),
                material_id: Some("mat_tex"),
                data: &mesh,
            }],
            nodes: vec![&node],
            skeletons: vec![],
            clips: vec![],
            attached: None,
        };

        let glb1 = export_glb_bytes(&view, true).expect("export1");
        let glb2 = export_glb_bytes(&view, true).expect("export2");
        assert_eq!(glb1, glb2, "GLB with textures must be deterministic");

        let json_len = u32::from_le_bytes(glb1[12..16].try_into().unwrap()) as usize;
        let root: Value = serde_json::from_slice(&glb1[20..20 + json_len]).unwrap();
        assert_eq!(root["images"].as_array().unwrap().len(), 3);
        assert_eq!(root["textures"].as_array().unwrap().len(), 3);
        assert_eq!(root["samplers"][0]["minFilter"], 9987);
        assert_eq!(root["samplers"][0]["magFilter"], 9729);
        assert!(root["materials"][0]["normalTexture"]["index"].is_u64());
        assert!(root["materials"][0]["occlusionTexture"]["index"].is_u64());
        assert!(root["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"].is_u64());
        assert!(root["materials"][0]["pbrMetallicRoughness"]["metallicRoughnessTexture"]["index"].is_u64());

        let t_acc = root["meshes"][0]["primitives"][0]["attributes"]["TANGENT"]
            .as_u64()
            .expect("TANGENT accessor present") as usize;
        assert_eq!(root["accessors"][t_acc]["type"], "VEC4");
        let bv_idx = root["accessors"][t_acc]["bufferView"].as_u64().unwrap() as usize;
        let bin_off = 20 + json_len + 8;
        let bv_off = root["bufferViews"][bv_idx]["byteOffset"].as_u64().unwrap() as usize;
        for vi in 0..4 {
            let o = bin_off + bv_off + vi * 16;
            let tx = f32::from_le_bytes(glb1[o..o + 4].try_into().unwrap());
            let ty = f32::from_le_bytes(glb1[o + 4..o + 8].try_into().unwrap());
            let tz = f32::from_le_bytes(glb1[o + 8..o + 12].try_into().unwrap());
            let tw = f32::from_le_bytes(glb1[o + 12..o + 16].try_into().unwrap());
            let norm = (tx * tx + ty * ty + tz * tz).sqrt();
            assert!((norm - 1.0).abs() < 1e-4, "tangent len {norm}");
            assert!((tw.abs() - 1.0).abs() < 1e-4, "tangent w {tw}");
            assert!(tz.abs() < 1e-4, "tangent not orthogonal to Z normal: {tz}");
        }
    }

    #[test]
    fn exports_ktx2_formats_and_packs_png_glb_with_khr_texture_basisu() {
        let mesh = MeshData {
            positions: vec![
                [0.0, 0.0, 0.0],
                [1.0, 0.0, 0.0],
                [1.0, 1.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            indices: vec![[0, 1, 2], [0, 2, 3]],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]],
            mat_slots: vec![0, 0],
            closed: false,
            ..Default::default()
        };
        let maps = GeneratedTextureMaps {
            size: 16,
            albedo_png: make_valid_png(16, 16, [180, 90, 40]),
            normal_png: make_valid_png(16, 16, [128, 128, 255]),
            orm_png: make_valid_png(16, 16, [255, 140, 0]),
            content_hash: "ktx2test".into(),
            stats: TextureStats::default(),
        };
        let mat = MaterialDef {
            id: "mat_tex".into(),
            texture_id: Some("tex0".into()),
            ..Default::default()
        };
        let node = NodeDef {
            id: "quad".into(),
            handle: PartId(1),
            parent: None,
            pivot: [0.0, 0.0, 0.0],
            translation: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
            mesh_id: Some("quad_mesh".into()),
            material_override: None,
            skin_id: None,
        };
        let view = ExportSceneView {
            materials: vec![(MatId(1), &mat)],
            textures: vec![("tex0", &maps)],
            meshes: vec![ExportMeshEntry {
                id: "quad_mesh",
                handle: MeshId(1),
                material_id: Some("mat_tex"),
                data: &mesh,
            }],
            nodes: vec![&node],
            skeletons: vec![],
            clips: vec![],
            attached: None,
        };

        // Octahedral normals always produce a compressed view, even for this quad.
        let opts = crate::Options { compress: true, quantize: true, ..Default::default() };
        let input = crate::layout_glb(&view, true, TextureFormat::Png, None, &opts).unwrap().to_vec();
        let output = pack_glb_ktx2(&input, TextureFormat::Ktx2Uastc, true).unwrap();
        let streams = |b: &[u8]| -> Vec<Vec<u8>> {
            let n = u32::from_le_bytes(b[12..16].try_into().unwrap()) as usize;
            let j: Value = serde_json::from_slice(&b[20..20 + n]).unwrap();
            j["bufferViews"].as_array().unwrap().iter()
                .filter_map(|v| v.pointer("/extensions/EXT_meshopt_compression"))
                .map(|e| {
                    let at = 28 + n + e["byteOffset"].as_u64().unwrap_or(0) as usize;
                    b[at..at + e["byteLength"].as_u64().unwrap() as usize].to_vec()
                }).collect()
        };
        assert!(!streams(&input).is_empty());
        assert_eq!(streams(&input), streams(&output));

        let png_glb = export_glb_bytes(&view, true).unwrap();
        let png_glb2 = export_glb_bytes_with_format(&view, true, TextureFormat::Png).unwrap();
        assert_eq!(png_glb, png_glb2, "Png format must remain 100% byte-identical");

        for fmt in [
            TextureFormat::Ktx2Bc7,
            TextureFormat::Ktx2Uastc,
            TextureFormat::Ktx2Etc1s,
            TextureFormat::Ktx2Rgba8,
        ] {
            let g1 = export_glb_bytes_with_format(&view, true, fmt).unwrap();
            let g2 = export_glb_bytes_with_format(&view, true, fmt).unwrap();
            assert_eq!(g1, g2, "KTX2 GLB export must be deterministic for {fmt:?}");

            let jlen = u32::from_le_bytes(g1[12..16].try_into().unwrap()) as usize;
            let root: Value = serde_json::from_slice(&g1[20..20 + jlen]).unwrap();
            assert_eq!(root["images"].as_array().unwrap().len(), 3);
            for img in root["images"].as_array().unwrap() {
                assert_eq!(img["mimeType"], "image/ktx2");
            }
            for tex in root["textures"].as_array().unwrap() {
                assert!(tex["source"].is_u64());
                assert_eq!(
                    tex["extensions"]["KHR_texture_basisu"]["source"],
                    tex["source"]
                );
            }
            assert!(root["extensionsUsed"]
                .as_array()
                .unwrap()
                .iter()
                .any(|v| v == "KHR_texture_basisu"));
        }

        let packed_bc7 = pack_glb_ktx2(&png_glb, TextureFormat::Ktx2Bc7, true).unwrap();
        let jlen = u32::from_le_bytes(packed_bc7[12..16].try_into().unwrap()) as usize;
        let root: Value = serde_json::from_slice(&packed_bc7[20..20 + jlen]).unwrap();
        assert_eq!(root["images"].as_array().unwrap().len(), 3);
        for img in root["images"].as_array().unwrap() {
            assert_eq!(img["mimeType"], "image/ktx2");
        }
    }
}
