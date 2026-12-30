//! Static Wavefront output in meters, Y up. OBJ numbers positions, UVs and
//! normals separately across all objects in the file.
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, BufWriter, Write},
    path::Path,
};

use crate::{gltf, Material, Model, Options, Prim};
use glam::{DMat3, DMat4, DVec3};

pub(super) const HEADER: &str = "# Reze OBJ, meters, Y up, vertex RGB in sRGB";

pub(super) fn convert(input: &Path, output: &Path, options: Options) -> Result<Model, String> {
    if reze_files::file_identity(input)
        .is_some_and(|f| Some(f) == reze_files::file_identity(output))
    {
        return Err("give the OBJ a name different from the input".into());
    }
    // Resolve the OBJ and its relative companion names in one directory.
    if output.symlink_metadata().is_ok_and(|m| !m.is_file()) {
        return Err("give the OBJ a regular file name, not a directory or symbolic link".into());
    }
    let (mut model, coats) = if matches!(crate::extension(input).as_str(), "glb" | "gltf") {
        // Use the same document for material extensions and geometry. Drop
        // the JSON (including any inline images) before writing the OBJ.
        let (mut m, root) = gltf::load_document(input, options, gltf::Use::Rebuild)
            .map_err(|e| format!("{}: {e}", input.display()))?;
        m.check().map_err(|e| format!("{}: {e}", input.display()))?;
        let list = |key: &str| root[key].as_array().into_iter().flatten();
        if list("meshes")
            .flat_map(|m| m["primitives"].as_array().into_iter().flatten())
            .any(|p| p.get("targets").is_some())
        {
            m.warnings
                .push("OBJ uses the base positions and leaves out morph targets".into());
        }
        if list("cameras").next().is_some() {
            m.warnings.push("OBJ leaves out cameras".into());
        }
        for ext in list("extensionsUsed").filter_map(|v| v.as_str()) {
            if !matches!(
                ext,
                "EXT_mesh_gpu_instancing"
                    | "KHR_mesh_quantization"
                    | "KHR_materials_clearcoat"
                    | "KHR_materials_emissive_strength"
                    | "EXT_meshopt_compression"
                    | "KHR_meshopt_compression"
            ) {
                m.warnings
                    .push(format!("OBJ leaves out glTF extension {ext}"));
            }
        }
        if list("materials").any(|mat| {
            let c = &mat["extensions"]["KHR_materials_clearcoat"];
            [
                "clearcoatTexture",
                "clearcoatRoughnessTexture",
                "clearcoatNormalTexture",
            ]
            .iter()
            .any(|k| c.get(*k).is_some())
        }) {
            m.warnings
                .push("OBJ keeps clearcoat factors but leaves out coat textures".into());
        }
        let coats = list("materials")
            .map(|mat| {
                let coat = &mat["extensions"]["KHR_materials_clearcoat"];
                [
                    coat["clearcoatFactor"].as_f64().unwrap_or(0.) as f32,
                    coat["clearcoatRoughnessFactor"].as_f64().unwrap_or(0.) as f32,
                ]
            })
            .collect::<Vec<_>>();
        (m, coats)
    } else {
        (crate::load(input, options)?, Vec::new())
    };
    let warnings = write(&model, output, &coats)
        .map_err(|e| format!("cannot write '{}': {e}", output.display()))?;
    model.warnings.extend(warnings);
    Ok(model)
}

fn name(text: &str, fallback: &str) -> String {
    let text = text.trim();
    if text.is_empty() {
        return fallback.into();
    }
    text.chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '-' | '.' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn unique(used: &mut HashSet<String>, text: &str, fallback: &str, index: usize) -> String {
    let mut id = name(text, fallback);
    while !used.insert(id.clone()) {
        id = format!("{index}_{id}");
    }
    id
}

// Only the named OBJ was requested for replacement. Reuse an identical
// companion file or reserve a fresh name, even if an earlier export was edited.
fn companion(out: &Path, stem: &str, ext: &str, data: &[u8]) -> io::Result<String> {
    let mut digest = None;
    for n in 0..1000 {
        let file = if n == 0 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem}_{n}.{ext}")
        };
        let path = out.with_file_name(&file);
        match File::create_new(&path) {
            Ok(mut f) => {
                if let Err(e) = f.write_all(data).and_then(|_| f.sync_all()) {
                    drop(f);
                    let _ = fs::remove_file(path);
                    return Err(e);
                }
                return Ok(file);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if path
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == data.len() as u64)
                    && reze_files::fresh_digest(&path).is_ok_and(|d| {
                        d == *digest.get_or_insert_with(|| reze_files::digest_bytes(data))
                    })
                {
                    return Ok(file);
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "choose a different name for the OBJ and its companion files",
    ))
}

fn library(
    model: &Model,
    out: &Path,
    used: &[bool],
    coats: &[[f32; 2]],
    warnings: &mut Vec<String>,
) -> io::Result<(String, Vec<String>)> {
    let stem = name(
        out.file_stem().and_then(|s| s.to_str()).unwrap_or(""),
        "model",
    );
    let stem: String = stem.chars().take(40).collect();
    let mut text = Vec::new();
    let mut names = vec![String::new(); used.len()];
    let mut seen = HashSet::new();
    let mut files = HashMap::new();
    let plain = Material {
        name: "unpainted".into(),
        base_color: [1.; 4],
        ..Material::default()
    };
    let mut packed = false;
    let mut tinted = false;
    for (i, &active) in used.iter().enumerate() {
        if !active {
            continue;
        }
        let m = model.materials.get(i).unwrap_or(&plain);
        names[i] = unique(&mut seen, &m.name, "material", i);
        writeln!(text, "newmtl {}", names[i])?;
        let [r, g, b, alpha] = m.base_color;
        let [er, eg, eb] = m.emissive;
        writeln!(text, "Kd {r} {g} {b}\nKe {er} {eg} {eb}")?;
        // glTF defaults to an IOR of 1.5 and a specular level of 0.5.
        writeln!(text, "Ks 0.5 0.5 0.5\nNi 1.5")?;
        if let Some(&[weight, rough]) = coats.get(i).filter(|c| c[0] > 0.) {
            // Blender's Wavefront extension maps Pc to one quarter of the
            // Principled coat weight when it reads the material.
            writeln!(text, "Pc {}\nPcr {rough}", 4. * weight)?;
        }
        writeln!(
            text,
            "Pr {}\nPm {}\nd {}\nillum 2",
            m.roughness,
            m.metallic,
            if m.alpha == "OPAQUE" { 1. } else { alpha }
        )?;
        packed |= m.metal_rough_texture.is_some() || m.occlusion_texture.is_some();
        tinted |= m.base_texture.is_some() && [r, g, b] != [1.; 3];
        for (tag, image) in [
            ("map_Kd", m.base_texture),
            ("map_Ke", m.emissive_texture),
            ("norm", m.normal_texture),
        ] {
            let Some(id) = image else { continue };
            if let std::collections::hash_map::Entry::Vacant(slot) = files.entry(id) {
                let img = model
                    .images
                    .get(id)
                    .ok_or_else(|| io::Error::other("missing OBJ texture"))?;
                let ext = match crate::image_mime(&img.data) {
                    Some("image/png") => "png",
                    Some("image/jpeg") => "jpg",
                    _ => {
                        warnings.push(format!(
                            "texture {id} is not a PNG or JPEG and was left out"
                        ));
                        continue;
                    }
                };
                slot.insert(companion(out, &format!("{stem}_tex{id}"), ext, &img.data)?);
            }
            writeln!(text, "{tag} {}", files[&id])?;
        }
        writeln!(text)?;
    }
    if packed {
        warnings.push("OBJ leaves out packed metal, roughness and occlusion maps".into());
    }
    if tinted {
        warnings.push("some OBJ readers ignore the material tint on a color texture".into());
    }
    Ok((companion(out, &stem, "mtl", &text)?, names))
}

fn srgb(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    if x <= 0.0031308 {
        12.92 * x
    } else {
        1.055 * x.powf(1. / 2.4) - 0.055
    }
}

#[derive(Default)]
struct Counts {
    v: usize,
    vt: usize,
    vn: usize,
}

fn primitive(w: &mut impl Write, p: &Prim, world: DMat4, first: &mut Counts) -> io::Result<()> {
    let linear = DMat3::from_mat4(world);
    let det = linear.determinant();
    let has_normals = !p.normals.is_empty() && det != 0.;
    let has_uvs = !p.uvs.is_empty();
    let identity = world == DMat4::IDENTITY;
    for (i, &v) in p.positions.iter().enumerate() {
        // Match the source float precision, but keep the transformed
        // coordinates at full precision when an instance moved the point.
        if identity {
            write!(w, "v {} {} {}", v[0], v[1], v[2])?;
        } else {
            let pos = world.transform_point3(DVec3::from(v.map(f64::from)));
            write!(w, "v {} {} {}", pos.x, pos.y, pos.z)?;
        }
        if let Some(&[r, g, b, _]) = p.colors.get(i) {
            write!(w, " {} {} {}", srgb(r), srgb(g), srgb(b))?;
        }
        writeln!(w)?;
    }
    for &[u, v] in &p.uvs {
        writeln!(w, "vt {u} {}", 1. - v)?;
    }
    if has_normals {
        let normal = linear.inverse().transpose();
        for n in &p.normals {
            let v = (normal * DVec3::from(n.map(f64::from)))
                .normalize_or_zero()
                .as_vec3();
            writeln!(w, "vn {} {} {}", v.x, v.y, v.z)?;
        }
    }
    let order = if det < 0. { [0, 2, 1] } else { [0, 1, 2] };
    for tri in p.indices.chunks_exact(3) {
        write!(w, "f")?;
        for k in order {
            let i = tri[k] as usize + 1;
            write!(w, " {}", first.v + i)?;
            if has_uvs {
                write!(w, "/{}", first.vt + i)?;
            }
            if has_normals {
                if !has_uvs {
                    write!(w, "/")?;
                }
                write!(w, "/{}", first.vn + i)?;
            }
        }
        writeln!(w)?;
    }
    first.v += p.positions.len();
    first.vt += p.uvs.len();
    if has_normals {
        first.vn += p.normals.len();
    }
    Ok(())
}

fn write(model: &Model, output: &Path, coats: &[[f32; 2]]) -> io::Result<Vec<String>> {
    let placed = model.placed();
    let unpainted = model.materials.len();
    let mut used = vec![false; unpainted + 1];
    let (mut colors, mut uv1) = (false, false);
    // Reject invalid streams before creating any companion files. The
    // reader checks indices and the length of each attribute stream.
    let mut checked = vec![false; model.meshes.len()];
    let mut singular = false;
    for &(mesh, world) in &placed {
        let det = DMat3::from_mat4(world).determinant();
        if !world.is_finite() || !det.is_finite() {
            return Err(io::Error::other("invalid OBJ transform"));
        }
        for p in &model.meshes[mesh].prims {
            if !p.indices.is_empty() {
                if !checked[mesh]
                    && !p
                        .uvs
                        .iter()
                        .flatten()
                        .chain(p.normals.iter().flatten())
                        .chain(p.colors.iter().flatten())
                        .all(|c| c.is_finite())
                {
                    return Err(io::Error::other("non-finite OBJ normal, UV or color"));
                }
                if world != DMat4::IDENTITY
                    && p.positions.iter().any(|v| {
                        !world
                            .transform_point3(DVec3::from(v.map(f64::from)))
                            .as_vec3()
                            .is_finite()
                    })
                {
                    return Err(io::Error::other(
                        "transformed vertex is outside the OBJ coordinate range",
                    ));
                }
                singular |= det == 0. && !p.normals.is_empty();
                used[p.material.unwrap_or(unpainted)] = true;
                colors |= !p.colors.is_empty();
                uv1 |= !p.uvs1.is_empty();
            }
        }
        checked[mesh] = true;
    }
    for (i, m) in model.materials.iter().enumerate().filter(|(i, _)| used[*i]) {
        if m.base_color
            .iter()
            .chain(&m.emissive)
            .chain([&m.roughness, &m.metallic])
            .chain(coats.get(i).into_iter().flatten())
            .any(|x| !x.is_finite())
        {
            return Err(io::Error::other("non-finite OBJ material"));
        }
        if [m.base_texture, m.emissive_texture, m.normal_texture]
            .into_iter()
            .flatten()
            .any(|j| j >= model.images.len())
        {
            return Err(io::Error::other("missing OBJ texture"));
        }
    }
    if !used.contains(&true) {
        return Err(io::Error::other("there are no triangles to write"));
    }
    let mut warnings = Vec::new();
    if !model.skins.is_empty() || !model.clips.is_empty() {
        warnings.push(
            "OBJ stores a static mesh in the bind pose. Skinning and animation are left out".into(),
        );
    }
    if singular {
        warnings.push("OBJ leaves out normals on a mesh with zero scale".into());
    }
    if model.materials.iter().enumerate().any(|(i, m)| {
        used[i] && (m.alpha == "MASK" || m.alpha != "OPAQUE" && m.base_texture.is_some())
    }) {
        warnings.push(
            "OBJ keeps scalar opacity. Alpha masks and texture alpha may need adjustment".into(),
        );
    }
    if uv1 {
        warnings.push("OBJ keeps only the first UV set".into());
    }
    if colors {
        warnings.push("OBJ vertex RGB uses the sRGB extension. Vertex alpha is left out and some viewers need a color attribute shader".into());
    }
    if model
        .materials
        .iter()
        .any(|m| m.normal_texture.is_some() || m.emissive != [0.; 3])
    {
        warnings.push("OBJ writes norm and Ke. Some viewers require connecting normal maps and enabling emission".into());
    }
    let out = reze_files::Out::new(output)?;
    let mut w = BufWriter::with_capacity(128 * 1024, File::create(out.path())?);
    let (mtl, materials) = library(model, output, &used, coats, &mut warnings)?;
    writeln!(w, "{HEADER}\nmtllib {mtl}")?;
    let mut names = HashSet::new();
    let mut first = Counts::default();
    let mut nodes =
        model.nodes.iter().enumerate().filter(|(i, n)| model.in_scene(*i) && n.mesh.is_some()).map(|(_, n)| n);
    for (i, (id, world)) in placed.into_iter().enumerate() {
        let mesh = &model.meshes[id];
        let label = nodes
            .next()
            .map(|n| &n.name)
            .filter(|s| !s.is_empty())
            .unwrap_or(&mesh.name);
        writeln!(w, "o {}", unique(&mut names, label, "part", i))?;
        for p in mesh.prims.iter().filter(|p| !p.indices.is_empty()) {
            writeln!(w, "usemtl {}", materials[p.material.unwrap_or(unpainted)])?;
            primitive(&mut w, p, world, &mut first)?;
        }
    }
    w.flush()?;
    w.get_ref().sync_all()?;
    drop(w);
    out.done()?;
    Ok(warnings)
}
