//! OBJ + MTL, parsed in parallel by line blocks.

use std::{collections::HashMap, path::Path};

use rayon::prelude::*;

use crate::{convert_point, map, mesh::fill_normals, unit_name, Material, Mesh, Model, Options, Prim, TextureFiles, Up};

/// Marks a corner index that counts back from the line it is on.
const RELATIVE: i64 = 1 << 40;

#[derive(Default)]
struct Block {
    v: Vec<[f32; 3]>,
    colors: Vec<[f32; 4]>,
    vt: Vec<[f32; 2]>,
    vn: Vec<[f32; 3]>,
    /// v, vt, vn of each triangle corner; 0 = none
    corners: Vec<[i64; 3]>,
    /// (first corner, 'o' or 'u', name)
    events: Vec<(usize, u8, String)>,
    libraries: Vec<String>,
    bad: Option<String>,
}

fn floats<const N: usize>(mut words: std::str::SplitAsciiWhitespace) -> Option<([f32; N], Option<f32>, Option<f32>, Option<f32>)> {
    let mut out = [0.0; N];
    for o in &mut out {
        *o = words.next()?.parse().ok()?;
    }
    let mut more = || words.next().and_then(|w| w.parse().ok());
    Some((out, more(), more(), more()))
}

fn block(text: &str) -> Block {
    let mut b = Block::default();
    let mut face: Vec<[i64; 3]> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        let mut words = line.split_ascii_whitespace();
        let Some(key) = words.next() else { continue };
        let ok = match key {
            "v" => floats::<3>(words).map(|(p, r, g, bl)| {
                if let (Some(r), Some(g), Some(bl)) = (r, g, bl) {
                    b.colors.resize(b.v.len(), [1.0; 4]);
                    b.colors.push([r, g, bl, 1.0]);
                }
                b.v.push(p);
            }),
            "vn" => floats::<3>(words).map(|n| b.vn.push(n.0)),
            "vt" => floats::<1>(words).map(|t| b.vt.push([t.0[0], t.1.unwrap_or(0.0)])),
            "f" => {
                face.clear();
                let counts = [b.v.len(), b.vt.len(), b.vn.len()];
                let mut good = true;
                for w in words {
                    let mut corner = [0i64; 3];
                    for (k, part) in w.split('/').take(3).enumerate() {
                        if part.is_empty() {
                            continue;
                        }
                        match part.parse::<i64>() {
                            Ok(i) if i > 0 && i < RELATIVE => corner[k] = i,
                            Ok(i) if i < 0 => corner[k] = 2 * RELATIVE + counts[k] as i64 + i + 1,
                            _ => good = false,
                        }
                    }
                    face.push(corner);
                }
                for i in 2..face.len() {
                    b.corners.extend([face[0], face[i - 1], face[i]]);
                }
                good.then_some(())
            }
            "o" | "g" | "usemtl" => {
                let name = line[key.len()..].trim().to_string();
                b.events.push((b.corners.len(), if key == "usemtl" { b'u' } else { b'o' }, name));
                Some(())
            }
            "mtllib" => {
                b.libraries.push(line[key.len()..].trim().to_string());
                Some(())
            }
            _ => Some(()),
        };
        if ok.is_none() && b.bad.is_none() {
            b.bad = Some(line.chars().take(60).collect());
        }
    }
    b
}

fn materials(model: &mut Model, path: &Path, textures: &mut TextureFiles) -> HashMap<String, usize> {
    let mut names = HashMap::new();
    reze_files::used(path);
    let Ok(bytes) = std::fs::read(path) else {
        model.warnings.push(format!("material file '{}' was not found", path.file_name().unwrap_or_default().to_string_lossy()));
        return names;
    };
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut current: Option<usize> = None;
    for line in String::from_utf8_lossy(&bytes).lines() {
        let line = line.trim();
        let mut words = line.split_ascii_whitespace();
        let Some(key) = words.next() else { continue };
        let rest = line[key.len()..].trim();
        if key == "newmtl" {
            current = Some(model.materials.len());
            names.insert(rest.to_string(), model.materials.len());
            model.materials.push(Material { name: rest.to_string(), ..Default::default() });
            continue;
        }
        let Some(at) = current else { continue };
        let values: Vec<f32> = rest.split_ascii_whitespace().filter_map(|w| w.parse().ok()).collect();
        let first = values.first().copied();
        // map lines may carry options before the file name
        let mut texture = |model: &mut Model| {
            let file = if rest.starts_with('-') { rest.rsplit(' ').next().unwrap_or(rest) } else { rest };
            textures.load(model, &dir.join(file.replace('\\', "/")))
        };
        match key {
            "Kd" if values.len() >= 3 => model.materials[at].base_color[..3].copy_from_slice(&values[..3]),
            "Ke" if values.len() >= 3 => model.materials[at].emissive.copy_from_slice(&values[..3]),
            "Ns" => model.materials[at].roughness = first.map_or(0.5, |n| 1.0 - (n.clamp(0.0, 1000.0) / 1000.0).sqrt()),
            "Pr" => model.materials[at].roughness = first.unwrap_or(0.5),
            "Pm" => model.materials[at].metallic = first.unwrap_or(0.0),
            "d" | "Tr" => {
                let v = first.unwrap_or(1.0);
                let alpha = if key == "d" { v } else { 1.0 - v };
                model.materials[at].base_color[3] = alpha;
                if alpha < 1.0 {
                    model.materials[at].alpha = "BLEND";
                }
            }
            "map_Kd" => {
                model.materials[at].base_texture = texture(model);
                model.materials[at].base_color[..3].copy_from_slice(&[1.0; 3]);
            }
            "map_Bump" | "map_bump" | "bump" | "norm" => model.materials[at].normal_texture = texture(model),
            "map_Ke" => model.materials[at].emissive_texture = texture(model),
            _ => {}
        }
    }
    names
}

fn append_prim_by_object(model: &mut Model, meshes_by_name: &mut HashMap<String, usize>, object: String, prim: Prim) {
    if let Some(&mesh) = meshes_by_name.get(&object) {
        model.meshes[mesh].prims.push(prim);
    } else {
        let mesh = model.meshes.len();
        meshes_by_name.insert(object.clone(), mesh);
        model.meshes.push(Mesh { name: object, prims: vec![prim] });
    }
}

pub fn load(path: &Path, options: Options) -> Result<Model, String> {
    let file = map(path)?;
    let (scale, z_up) = options.basis(1.0, Up::Y);
    let assumed = options.unit.is_none() && options.up.is_none();
    let mut model = Model { format: "obj", units: unit_name(scale, z_up, assumed), ..Default::default() };

    let size = (file.len() / (rayon::current_num_threads() * 4)).max(1 << 16);
    let mut cuts = vec![0];
    while *cuts.last().unwrap() < file.len() {
        let from = (cuts.last().unwrap() + size).min(file.len());
        let to = file[from..].iter().position(|&c| c == b'\n').map_or(file.len(), |i| from + i + 1);
        cuts.push(to);
    }
    let blocks: Vec<Block> = cuts.par_windows(2).map(|w| block(&String::from_utf8_lossy(&file[w[0]..w[1]]))).collect();
    if let Some(bad) = blocks.iter().find_map(|b| b.bad.as_ref()) {
        return Err(format!("cannot read the line '{bad}'"));
    }

    // join the blocks, turning every index into a 1-based index over the whole file
    let (mut v, mut vt, mut vn, mut colors) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut corners, mut events, mut libraries) = (Vec::new(), Vec::new(), Vec::new());
    for mut b in blocks {
        let base = [v.len() as i64, vt.len() as i64, vn.len() as i64];
        b.corners.par_iter_mut().for_each(|c| {
            for k in 0..3 {
                if c[k] >= RELATIVE {
                    c[k] = c[k] - 2 * RELATIVE + base[k];
                    // 0 means "none", so an index that runs off the start becomes an impossible one
                    if c[k] <= 0 {
                        c[k] = -1;
                    }
                }
            }
        });
        events.extend(b.events.into_iter().map(|(at, k, n)| (at + corners.len(), k, n)));
        if !b.colors.is_empty() {
            colors.resize(v.len(), [1.0f32; 4]);
            colors.append(&mut b.colors);
        }
        v.append(&mut b.v);
        vt.append(&mut b.vt);
        vn.append(&mut b.vn);
        corners.append(&mut b.corners);
        libraries.append(&mut b.libraries);
    }
    if !colors.is_empty() {
        colors.resize(v.len(), [1.0; 4]);
        // OBJ has no standard vertex color space. Only decode the marked
        // sRGB extension. Unmarked files retain their prior interpretation.
        if file.starts_with(super::obj_out::HEADER.as_bytes()) {
            colors.par_iter_mut().for_each(|rgba| {
                for x in &mut rgba[..3] {
                    *x = if *x <= 0.04045 { *x / 12.92 } else { ((*x + 0.055) / 1.055).powf(2.4) };
                }
            });
        }
    }
    let limits = [v.len() as i64, vt.len() as i64, vn.len() as i64];
    if corners.par_iter().any(|c| c[0] == 0 || (0..3).any(|k| c[k] < 0 || c[k] > limits[k])) {
        return Err("a face uses a vertex, uv or normal that the file does not have".into());
    }
    v.par_iter_mut().for_each(|p| *p = convert_point(*p, scale, z_up));
    vn.par_iter_mut().for_each(|n| {
        let t = convert_point(*n, 1.0, z_up);
        let len = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt();
        // leave normals that are already unit length exactly as written
        *n = if len < 1e-12 { [0.0, 1.0, 0.0] } else if (len - 1.0).abs() < 1e-6 { t } else { t.map(|x| x / len) };
    });

    let mut names = HashMap::new();
    let mut textures = TextureFiles::default();
    for lib in &libraries {
        let file = path.parent().unwrap_or(Path::new(".")).join(lib);
        names.extend(materials(&mut model, &file, &mut textures));
    }

    // corner ranges by (object, material), in order of first use
    let mut groups: Vec<(String, Option<usize>, Vec<(usize, usize)>)> = Vec::new();
    let mut seen: HashMap<(String, Option<usize>), usize> = HashMap::new();
    let stem = path.file_stem().map_or("mesh".into(), |s| s.to_string_lossy().into_owned());
    let (mut object, mut material, mut from) = (stem, None, 0);
    events.push((corners.len(), b'.', String::new()));
    for (at, kind, name) in events {
        if at > from {
            let g = *seen.entry((object.clone(), material)).or_insert_with(|| {
                groups.push((object.clone(), material, Vec::new()));
                groups.len() - 1
            });
            groups[g].2.push((from, at));
            from = at;
        }
        match kind {
            b'o' if !name.is_empty() => object = name,
            b'u' => {
                material = Some(*names.entry(name.clone()).or_insert_with(|| {
                    model.materials.push(Material { name, ..Default::default() });
                    model.materials.len() - 1
                }))
            }
            _ => {}
        }
    }

    // one vertex for each different v/vt/vn, found through a list per position
    let prims: Vec<(String, Prim)> = groups
        .into_par_iter()
        .map(|(object, material, ranges)| {
            let used = || ranges.iter().flat_map(|r| corners[r.0..r.1].iter());
            let (lo, hi) = used().fold((i64::MAX, 0), |a, c| (a.0.min(c[0]), a.1.max(c[0])));
            let mut head = vec![u32::MAX; (hi - lo + 1).max(0) as usize];
            let mut next: Vec<u32> = Vec::new();
            let mut keys: Vec<[i64; 3]> = Vec::new();
            let mut p = Prim { material, ..Default::default() };
            let (has_uv, has_n) = (used().all(|c| c[1] > 0), used().all(|c| c[2] > 0));
            for c in used() {
                let slot = (c[0] - lo) as usize;
                let mut at = head[slot];
                while at != u32::MAX && keys[at as usize] != *c {
                    at = next[at as usize];
                }
                if at == u32::MAX {
                    at = keys.len() as u32;
                    keys.push(*c);
                    next.push(head[slot]);
                    head[slot] = at;
                }
                p.indices.push(at);
            }
            p.positions = keys.iter().map(|k| v[k[0] as usize - 1]).collect();
            if has_uv {
                // OBJ counts v from the bottom of the image, glTF from the top
                p.uvs = keys.iter().map(|k| vt[k[1] as usize - 1]).map(|t| [t[0], 1.0 - t[1]]).collect();
            }
            if has_n {
                p.normals = keys.iter().map(|k| vn[k[2] as usize - 1]).collect();
            }
            if !colors.is_empty() {
                p.colors = keys.iter().map(|k| colors[k[0] as usize - 1]).collect();
            }
            fill_normals(&mut p);
            (object, p)
        })
        .collect();
    let mut meshes_by_name = HashMap::new();
    for (object, p) in prims {
        append_prim_by_object(&mut model, &mut meshes_by_name, object, p);
    }
    Ok(model)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prim(material: usize) -> Prim {
        Prim { material: Some(material), ..Default::default() }
    }

    #[test]
    fn flow_obj_mesh_name_index_preserves_first_use_and_material_order() {
        let mut model = Model::default();
        let mut meshes_by_name = HashMap::new();

        // Different material groups for one object must append to its first mesh.
        append_prim_by_object(&mut model, &mut meshes_by_name, "wheel".into(), prim(4));
        append_prim_by_object(&mut model, &mut meshes_by_name, "body".into(), prim(2));
        append_prim_by_object(&mut model, &mut meshes_by_name, "wheel".into(), prim(9));
        append_prim_by_object(&mut model, &mut meshes_by_name, "body".into(), prim(3));
        append_prim_by_object(&mut model, &mut meshes_by_name, "glass".into(), prim(2));

        assert_eq!(model.meshes.iter().map(|mesh| mesh.name.as_str()).collect::<Vec<_>>(), vec!["wheel", "body", "glass"]);
        assert_eq!(
            model.meshes.iter().map(|mesh| mesh.prims.iter().map(|prim| prim.material).collect::<Vec<_>>()).collect::<Vec<_>>(),
            vec![vec![Some(4), Some(9)], vec![Some(2), Some(3)], vec![Some(2)]]
        );
    }

    #[test]
    #[ignore = "manual paired lookup-cost probe"]
    fn flow_obj_mesh_lookup_cost_probe() {
        use std::time::Instant;

        const OBJECTS: usize = 4_000;
        let groups: Vec<(String, Prim)> = (0..OBJECTS)
            .flat_map(|index| {
                let object = format!("object-{index:05}");
                [(object.clone(), prim(index * 2)), (object, prim(index * 2 + 1))]
            })
            .collect();

        let linear_groups = groups.clone();
        let mut linear = Model::default();
        let linear_start = Instant::now();
        for (object, prim) in linear_groups {
            match linear.meshes.iter_mut().find(|mesh| mesh.name == object) {
                Some(mesh) => mesh.prims.push(prim),
                None => linear.meshes.push(Mesh { name: object, prims: vec![prim] }),
            }
        }
        let linear_elapsed = linear_start.elapsed();

        let mut indexed = Model::default();
        let mut meshes_by_name = HashMap::new();
        let indexed_start = Instant::now();
        for (object, prim) in groups {
            append_prim_by_object(&mut indexed, &mut meshes_by_name, object, prim);
        }
        let indexed_elapsed = indexed_start.elapsed();

        let summary = |model: &Model| {
            model
                .meshes
                .iter()
                .map(|mesh| (mesh.name.clone(), mesh.prims.iter().map(|prim| prim.material).collect::<Vec<_>>()))
                .collect::<Vec<_>>()
        };
        assert_eq!(summary(&linear), summary(&indexed));
        eprintln!(
            "flow OBJ lookup probe: objects={OBJECTS}; groups={}; linear_name_checks={}; indexed_gets={}; indexed_inserts={OBJECTS}; linear={linear_elapsed:?}; indexed={indexed_elapsed:?}",
            OBJECTS * 2,
            OBJECTS * OBJECTS,
            OBJECTS * 2
        );
    }
}
