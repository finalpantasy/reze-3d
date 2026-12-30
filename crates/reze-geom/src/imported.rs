//! `GeomOp::File`, and keeping the normals a file brought through cuts and bevels.

use std::collections::HashMap;

use reze_ops::GeomOp;
use reze_types::{MeshData, RezeError, RezeResult};

pub(crate) fn load(path: &str, material: Option<usize>, unit: Option<f64>, up: Option<&str>) -> RezeResult<MeshData> {
    let up = up.map(|u| if u.eq_ignore_ascii_case("z") { reze_io::Up::Z } else { reze_io::Up::Y });
    reze_io::load_part(std::path::Path::new(path), material, reze_io::Options { unit, up }).map_err(RezeError::geom)
}

/// True when the recipe holds geometry from a file that still has that file's normals.
pub(crate) fn from_file(op: &GeomOp) -> bool {
    match op {
        GeomOp::File { .. } => true,
        GeomOp::Transform { inner, .. }
        | GeomOp::Mirror { inner, .. }
        | GeomOp::ProjectUv { inner, .. }
        | GeomOp::Modify { inner, with: reze_ops::Modifier::TileUv { .. } }
        | GeomOp::Bevel { inner, .. }
        | GeomOp::LinearArray { inner, .. }
        | GeomOp::PolarArray { inner, .. } => from_file(inner),
        GeomOp::Merge { ops } => ops.iter().any(from_file),
        GeomOp::Boolean { lhs, rhs, .. } => from_file(lhs) || from_file(rhs),
        _ => false,
    }
}

type Key = [u32; 3];

fn key(p: [f32; 3]) -> Key {
    // A bevel copies untouched points exactly. Rounding here can give a
    // new face the UV and normal of a nearby corner, or collapse an entire
    // small chart to one UV. Keep +0 and -0 at the same place.
    p.map(|v| (v + 0.0).to_bits())
}

fn face(k: [Key; 3]) -> [Key; 3] {
    let mut s = k;
    s.sort_unstable();
    s
}

/// A cut or bevel rebuilds all normals. Every triangle it left where it was gets back the corner
/// normals of the input (turned over when the cut turned the face over).
pub(crate) fn keep_normals(mut out: MeshData, inputs: &[(&GeomOp, &MeshData)]) -> MeshData {
    let mut old: HashMap<[Key; 3], [(Key, [f32; 3], [f32; 2]); 3]> = HashMap::new();
    for (_, m) in inputs.iter().filter(|i| from_file(i.0)) {
        for t in &m.indices {
            let corners = t.map(|i| (key(m.positions[i as usize]), m.normals[i as usize], m.uvs.get(i as usize).copied().unwrap_or_default()));
            old.insert(face(corners.map(|c| c.0)), corners);
        }
    }
    if old.is_empty() || out.normals.len() != out.positions.len() {
        return out;
    }
    let mut kept = vec![None::<([f32; 3], [f32; 2])>; out.indices.len() * 3];
    for (ti, t) in out.indices.iter().enumerate() {
        let keys = t.map(|i| key(out.positions[i as usize]));
        let Some(corners) = old.get(&face(keys)) else { continue };
        // the same winding, or a face the cut turned over
        let start = corners.iter().position(|c| c.0 == keys[0]).unwrap_or(0);
        let flipped = corners[(start + 1) % 3].0 != keys[1];
        for (c, k) in keys.iter().enumerate() {
            if let Some(found) = corners.iter().find(|o| o.0 == *k) {
                kept[ti * 3 + c] = Some((if flipped { found.1.map(|v| -v) } else { found.1 }, found.2));
            }
        }
    }
    // vertices a rebuilt triangle still uses must not be overwritten
    let mut taken = vec![false; out.positions.len()];
    for (ti, t) in out.indices.iter().enumerate() {
        for c in 0..3 {
            if kept[ti * 3 + c].is_none() {
                taken[t[c] as usize] = true;
            }
        }
    }
    let mut made: HashMap<(u32, [u32; 5]), u32> = HashMap::new();
    for ti in 0..out.indices.len() {
        for c in 0..3 {
            let Some((n, uv)) = kept[ti * 3 + c] else { continue };
            let v = out.indices[ti][c];
            let bits = [n[0], n[1], n[2], uv[0], uv[1]].map(f32::to_bits);
            let id = *made.entry((v, bits)).or_insert_with(|| {
                let i = v as usize;
                if !taken[i] {
                    taken[i] = true;
                    out.normals[i] = n;
                    out.uvs[i] = uv;
                    return v;
                }
                if out.normals[i] == n && out.uvs[i] == uv {
                    return v;
                }
                out.positions.push(out.positions[i]);
                out.uvs.push(uv);
                out.normals.push(n);
                if !out.tangents.is_empty() {
                    out.tangents.push(out.tangents[i]);
                }
                if !out.colors.is_empty() {
                    out.colors.push(out.colors[i]);
                }
                if !out.joints.is_empty() {
                    out.joints.push(out.joints[i]);
                    out.weights.push(out.weights[i]);
                }
                out.positions.len() as u32 - 1
            });
            out.indices[ti][c] = id;
        }
    }
    out
}
