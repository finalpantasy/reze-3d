//! STL, binary and text. STL has no units; millimeters and Z up are the usual meaning.

use std::path::Path;

use rayon::prelude::*;

use crate::{convert_point, map, mesh::face_normal, unit_name, Mesh, Model, Options, Prim, Up};

pub fn load(path: &Path, options: Options) -> Result<Model, String> {
    let file = map(path)?;
    let (scale, z_up) = options.basis(0.001, Up::Z);
    let count = file.get(80..84).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let binary = count.is_some_and(|n| file.len() == 84 + n * 50);
    let positions: Vec<[f32; 3]> = if binary {
        let data = &file[84..];
        (0..data.len() / 50 * 3)
            .into_par_iter()
            .with_min_len(1 << 15)
            .map(|k| {
                let at = k / 3 * 50 + (k % 3 + 1) * 12;
                convert_point(bytemuck::pod_read_unaligned(&data[at..at + 12]), scale, z_up)
            })
            .collect()
    } else {
        if !file.trim_ascii_start().starts_with(b"solid") {
            return Err("not an STL file: neither the binary length nor the word 'solid' fits (is it cut short?)".into());
        }
        // lines are independent: every "vertex x y z" in file order
        let size = (file.len() / (rayon::current_num_threads() * 4)).max(1 << 16);
        let mut cuts = vec![0];
        while *cuts.last().unwrap() < file.len() {
            let from = (cuts.last().unwrap() + size).min(file.len());
            cuts.push(file[from..].iter().position(|&c| c == b'\n').map_or(file.len(), |i| from + i + 1));
        }
        let found: Vec<Option<Vec<[f32; 3]>>> = cuts
            .par_windows(2)
            .map(|w| {
                let mut out = Vec::new();
                for line in String::from_utf8_lossy(&file[w[0]..w[1]]).lines() {
                    let mut words = line.split_ascii_whitespace();
                    if words.next() != Some("vertex") {
                        continue;
                    }
                    let mut p = [0.0f32; 3];
                    for v in &mut p {
                        *v = words.next()?.parse().ok()?;
                    }
                    out.push(convert_point(p, scale, z_up));
                }
                Some(out)
            })
            .collect();
        let mut out = Vec::new();
        for f in found {
            out.append(&mut f.ok_or("a 'vertex' line does not hold three numbers")?);
        }
        if out.len() % 3 != 0 {
            return Err("the number of 'vertex' lines is not a multiple of 3".into());
        }
        out
    };
    if positions.len() >= u32::MAX as usize {
        return Err("too many triangles".into());
    }
    let mut normals = vec![[0.0f32; 3]; positions.len()];
    normals
        .par_chunks_exact_mut(3)
        .with_min_len(1 << 13)
        .zip(positions.par_chunks_exact(3))
        .for_each(|(n, t)| n.fill(face_normal(t[0], t[1], t[2])));
    let indices = (0..positions.len() as u32).into_par_iter().with_min_len(1 << 14).collect();
    let assumed = options.unit.is_none() && options.up.is_none();
    let name = path.file_stem().map_or("mesh".into(), |s| s.to_string_lossy().into_owned());
    Ok(Model {
        format: "stl",
        units: unit_name(scale, z_up, assumed),
        meshes: vec![Mesh { name, prims: vec![Prim { positions, normals, indices, ..Default::default() }] }],
        ..Default::default()
    })
}
