//! Triangle order for the graphics card, and lighter versions of a mesh for when it is far away.

use crate::lod::generate_lod_chain;
use rayon::prelude::*;
use reze_ops::LodConfig;
use reze_types::{MeshData, RezeResult};

/// Larger meshes are worked on in slices of this many triangles, all cores at once.
const SLICE: usize = 1 << 18;

/// How far a detail level may stray, as a part of the mesh size: the first step and the most.
const STRAY: f32 = 0.01;

/// The triangles `at..to` as a mesh of their own.
fn slice(m: &MeshData, at: usize, to: usize) -> MeshData {
    let tris = &m.indices[at..to];
    let mut used: Vec<u32> = tris.as_flattened().to_vec();
    used.sort_unstable();
    used.dedup();
    let spot = |v: u32| used.binary_search(&v).unwrap_or(0) as u32;
    fn take<T: Copy>(from: &[T], used: &[u32], all: usize) -> Vec<T> {
        if from.len() == all {
            used.iter().map(|v| from[*v as usize]).collect()
        } else {
            Vec::new()
        }
    }
    let n = m.positions.len();
    MeshData {
        uvs1: take(&m.uvs1,&used,n),
        positions: take(&m.positions, &used, n),
        normals: take(&m.normals, &used, n),
        uvs: take(&m.uvs, &used, n),
        tangents: take(&m.tangents, &used, n),
        joints: take(&m.joints, &used, n),
        weights: take(&m.weights, &used, n),
        colors: take(&m.colors, &used, n),
        indices: tris.iter().map(|t| t.map(spot)).collect(),
        mat_slots: m.mat_slots.get(at..to).map_or(vec![0; to - at], <[u16]>::to_vec),
        closed: false,
    }
}

fn glue(parts: Vec<MeshData>, closed: bool) -> MeshData {
    let mut out = MeshData { closed, ..Default::default() };
    for p in parts {
        let base = out.positions.len() as u32;
        out.positions.extend(p.positions);
        out.normals.extend(p.normals);
        out.uvs.extend(p.uvs);
        out.uvs1.extend(p.uvs1);
        out.tangents.extend(p.tangents);
        out.joints.extend(p.joints);
        out.weights.extend(p.weights);
        out.colors.extend(p.colors);
        out.indices.extend(p.indices.iter().map(|t| t.map(|v| v + base)));
        out.mat_slots.extend(p.mat_slots);
    }
    out
}

fn at_ratio(m: &MeshData, ratio: f32, stray: f32) -> RezeResult<MeshData> {
    let config = |lock_borders| LodConfig { ratios: vec![ratio], target_error: stray, lock_borders };
    let one = |m: &MeshData, lock| generate_lod_chain(m, &config(lock)).map(|mut v| v.remove(0));
    let tris = m.indices.len();
    if tris <= SLICE * 2 {
        return one(m, false);
    }
    // Slicing indexes the original vertices and can hide incomplete channels
    // or invalid unused vertices. Validate before any worker gathers them.
    m.validate()?;

    // Slices keep their edges, so they still meet without gaps.
    let parts = (0..tris.div_ceil(SLICE))
        .into_par_iter()
        .with_max_len(1)
        .map(|k| one(&slice(m, k * SLICE, ((k + 1) * SLICE).min(tris)), true))
        .collect::<RezeResult<Vec<_>>>()?;
    Ok(glue(parts, m.closed))
}

/// The same mesh with triangles and vertices in the order a graphics card reads fastest.
pub fn optimize(m: &MeshData) -> RezeResult<MeshData> {
    if m.indices.is_empty() {
        return Ok(m.clone());
    }
    at_ratio(m, 1.0, 0.0)
}

/// Up to `count` lighter versions, each about half the one before. Stops early when a mesh cannot
/// get lighter without losing its shape.
pub fn levels(m: &MeshData, count: usize) -> RezeResult<Vec<MeshData>> {
    let mut out: Vec<MeshData> = Vec::new();
    if !m.joints.is_empty() {
        return Ok(out);
    }
    for k in 1..=count {
        let from = out.last().unwrap_or(m);
        if from.indices.len() < 64 {
            break;
        }
        let next = at_ratio(from, 0.5, STRAY * k as f32)?;
        if next.indices.is_empty() || next.indices.len() * 10 > from.indices.len() * 9 {
            break;
        }
        out.push(next);
    }
    Ok(out)
}
