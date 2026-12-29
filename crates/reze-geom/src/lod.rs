use crate::normals_uv::ensure_valid_normals_and_uvs;
use reze_ops::LodConfig;
use reze_types::{MeshData, RezeError, RezeResult};

fn seam_locks(mesh: &MeshData) -> RezeResult<Vec<u8>> {
    // UV, normal or paint splits can use different indices at exactly the same
    // point. Both sides of a material seam must retain the same edge segments,
    // even when the caller permits movement along other open borders.
    let n = mesh.positions.len();
    let mut canonical = vec![0; n];
    meshoptimizer::generate_position_remap(
        &mut canonical,
        mesh.positions.as_flattened(),
        n,
        std::mem::size_of::<[f32; 3]>(),
    )
    .map_err(|e| RezeError::geom(format!("meshoptimizer position remap failed: {e:?}")))?;
    let mut first = vec![None; n];
    let mut shared = vec![false; n];
    for (tri, &slot) in mesh.indices.iter().zip(&mesh.mat_slots) {
        for &v in tri {
            let p = canonical[v as usize] as usize;
            if *first[p].get_or_insert(slot) != slot {
                shared[p] = true;
            }
        }
    }
    // An unlocked triangle tip can collapse onto its fixed base and erase
    // that side of the seam. Keep those triangles, without growing the set
    // transitively as we walk the faces.
    let mut locks = vec![0; n];
    for tri in &mesh.indices {
        let ids = tri.map(|i| canonical[i as usize] as usize);
        let keep_face = ids.iter().filter(|&&p| shared[p]).count() >= 2;
        for p in ids {
            if keep_face || shared[p] {
                locks[p] = meshoptimizer::SIMPLIFY_VERTEX_LOCK;
            }
        }
    }
    for (i, &p) in canonical.iter().enumerate() {
        locks[i] = locks[p as usize];
    }
    Ok(locks)
}

#[derive(Default)]
struct Level {
    faces: Vec<[u32; 3]>,
    slots: Vec<u16>,
}

// meshoptimizer returns triangle indices but not their original face IDs.
// Work on one full slot (including saved selection bits) at a time so even
// coincident triangles can carry different assignments. Compact together.
struct Draw<'a> {
    slot: u16,
    faces: &'a [[u32; 3]],
    positions: &'a [[f32; 3]],
    normals: &'a [[f32; 3]],
    locks: &'a [u8],
    source: &'a [u32],
}

impl Draw<'_> {
    fn append(&self, levels: &mut [Level], config: &LodConfig) -> RezeResult<()> {
        let n = if self.source.is_empty() {
            self.positions.len()
        } else {
            self.source.len()
        };
        let fixed = !self.locks.is_empty() && self.locks.iter().all(|&v| v != 0);
        let mut simplified = Vec::new();
        for (level, &ratio) in levels.iter_mut().zip(&config.ratios) {
            let mut input = self.faces.as_flattened();
            if ratio < 0.9999 && !fixed && self.faces.len() > 1 {
                let target = (self.faces.len() as f64 * ratio as f64).round().max(1.0) as usize;
                simplified.resize(input.len(), 0u32);
                let count = meshoptimizer::simplify_with_attributes(
                    &mut simplified,
                    input,
                    input.len(),
                    self.positions.as_flattened(),
                    n,
                    std::mem::size_of::<[f32; 3]>(),
                    self.normals.as_flattened(),
                    std::mem::size_of::<[f32; 3]>(),
                    &[0.5; 3],
                    3,
                    (!self.locks.is_empty()).then_some(self.locks),
                    3 * target,
                    config.target_error,
                    if config.lock_borders {
                        meshoptimizer::SIMPLIFY_LOCK_BORDER
                    } else {
                        0
                    },
                    None,
                )
                .map_err(|e| RezeError::geom(format!("meshoptimizer simplify failed: {e:?}")))?;
                // A collapse may overshoot the budget. Never erase a whole material.
                if count >= 3 {
                    input = &simplified[..count];
                }
            }
            let base = level.faces.len();
            level.faces.resize(base + input.len() / 3, [0; 3]);
            level.slots.resize(level.faces.len(), self.slot);
            let dst = level.faces[base..].as_flattened_mut();
            meshoptimizer::optimize_vertex_cache(dst, input, input.len(), n).map_err(|e| {
                RezeError::geom(format!("meshoptimizer optimize_vertex_cache failed: {e:?}"))
            })?;
            if !self.source.is_empty() {
                for v in dst {
                    *v = self.source[*v as usize];
                }
            }
        }
        Ok(())
    }
}

fn build_levels(mesh: &MeshData, config: &LodConfig, reduce: bool) -> RezeResult<Vec<Level>> {
    let mut levels: Vec<_> = config.ratios.iter().map(|_| Level::default()).collect();
    let slot = mesh.mat_slots.first().copied().unwrap_or(0);
    if mesh.mat_slots.iter().all(|&s| s == slot) {
        Draw {
            slot,
            faces: &mesh.indices,
            positions: &mesh.positions,
            normals: &mesh.normals,
            locks: &[],
            source: &[],
        }
        .append(&mut levels, config)?;
        return Ok(levels);
    }

    let mut order: Vec<_> = (0..mesh.indices.len()).collect();
    order.sort_by_key(|&i| mesh.mat_slots[i]);
    let seams = if reduce {
        seam_locks(mesh)?
    } else {
        Vec::new()
    };
    // Reuse one dense index map and scratch buffers. Touch only the vertices
    // of the current group. Relative error then uses that group's extent.
    let mut local = vec![u32::MAX; mesh.positions.len()];
    let mut faces = Vec::new();
    let mut source = Vec::new();
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut locks = Vec::new();
    for group in order.chunk_by(|&a, &b| mesh.mat_slots[a] == mesh.mat_slots[b]) {
        let slot = mesh.mat_slots[group[0]];
        if group.len() == 1 {
            for level in &mut levels {
                level.faces.push(mesh.indices[group[0]]);
                level.slots.push(slot);
            }
            continue;
        }
        faces.clear();
        source.clear();
        positions.clear();
        normals.clear();
        locks.clear();
        for &i in group {
            faces.push(mesh.indices[i].map(|v| {
                let id = &mut local[v as usize];
                if *id == u32::MAX {
                    *id = source.len() as u32;
                    source.push(v);
                    if reduce {
                        positions.push(mesh.positions[v as usize]);
                        normals.push(mesh.normals[v as usize]);
                        locks.push(seams[v as usize]);
                    }
                }
                *id
            }));
        }
        for &v in &source {
            local[v as usize] = u32::MAX;
        }
        Draw {
            slot,
            faces: &faces,
            positions: &positions,
            normals: &normals,
            locks: &locks,
            source: &source,
        }
        .append(&mut levels, config)?;
    }
    Ok(levels)
}

pub fn generate_lod_chain(mesh: &MeshData, config: &LodConfig) -> RezeResult<Vec<MeshData>> {
    if config.ratios.is_empty() {
        return Err(RezeError::invalid("LOD ratios cannot be empty"));
    }
    if !config.target_error.is_finite() || config.target_error < 0.0 {
        return Err(RezeError::invalid(format!(
            "LOD target_error must be finite and >= 0, got {}",
            config.target_error
        )));
    }
    for &r in &config.ratios {
        if !r.is_finite() || r <= 0.0 || r > 1.0 {
            return Err(RezeError::invalid(format!(
                "LOD ratio must be in (0.0, 1.0], got {r}"
            )));
        }
    }
    if mesh.positions.is_empty() || mesh.indices.is_empty() {
        return Err(RezeError::geom("cannot generate LODs for empty mesh"));
    }
    mesh.validate()?;
    let reduce = config.ratios.iter().any(|r| *r < 0.9999);
    if reduce {
        mesh.refuse_uv1("LOD simplification")?;
    }
    let orig_vcount = mesh.positions.len();
    let mut out_lods = Vec::with_capacity(config.ratios.len());
    for Level {
        faces: mut new_indices,
        slots: mat_slots,
    } in build_levels(mesh, config, reduce)?
    {
        let lod_indices = new_indices.as_flattened_mut();
        let mut remap = vec![!0u32; orig_vcount];
        let unique_vcount = meshoptimizer::optimize_vertex_fetch_remap(
            &mut remap,
            lod_indices,
            lod_indices.len(),
            orig_vcount,
        )
        .map_err(|e| {
            RezeError::geom(format!(
                "meshoptimizer optimize_vertex_fetch_remap failed: {e:?}"
            ))
        })?;

        let mut new_positions = vec![[0.0f32; 3]; unique_vcount];
        let mut new_normals = vec![[0.0f32; 3]; unique_vcount];
        let mut new_uvs = vec![[0.0f32; 2]; unique_vcount];
        let mut new_uvs1 = if mesh.uvs1.is_empty() {
            Vec::new()
        } else {
            vec![[0.; 2]; unique_vcount]
        };
        let has_tangents = mesh.tangents.len() == orig_vcount;
        let has_skin = mesh.joints.len() == orig_vcount && mesh.weights.len() == orig_vcount;
        let mut new_tangents = if has_tangents {
            vec![[0.0f32; 4]; unique_vcount]
        } else {
            Vec::new()
        };
        let mut new_joints = if has_skin {
            vec![[0u16; 4]; unique_vcount]
        } else {
            Vec::new()
        };
        let mut new_weights = if has_skin {
            vec![[0.0f32; 4]; unique_vcount]
        } else {
            Vec::new()
        };

        let has_colors = mesh.colors.len() == orig_vcount;
        let mut new_colors = vec![[0.0f32; 4]; if has_colors { unique_vcount } else { 0 }];

        for (old_vi, &new_vi) in remap.iter().enumerate() {
            if new_vi == !0u32 {
                continue;
            }
            let dst = new_vi as usize;
            new_positions[dst] = mesh.positions[old_vi];
            new_normals[dst] = mesh.normals[old_vi];
            new_uvs[dst] = mesh.uvs[old_vi];
            if !new_uvs1.is_empty() {
                new_uvs1[dst] = mesh.uvs1[old_vi];
            }
            if has_tangents {
                new_tangents[dst] = mesh.tangents[old_vi];
            }
            if has_colors {
                new_colors[dst] = mesh.colors[old_vi];
            }
            if has_skin {
                new_joints[dst] = mesh.joints[old_vi];
                new_weights[dst] = mesh.weights[old_vi];
            }
        }

        for idx in lod_indices {
            *idx = remap[*idx as usize];
        }

        let mut lod_mesh = MeshData {
            uvs1: new_uvs1,
            positions: new_positions,
            indices: new_indices,
            normals: new_normals,
            uvs: new_uvs,
            mat_slots,
            closed: mesh.closed,
            tangents: new_tangents,
            joints: new_joints,
            weights: new_weights,
            colors: new_colors,
        };
        ensure_valid_normals_and_uvs(&mut lod_mesh);
        if lod_mesh.closed && lod_mesh.signed_volume() <= 0.0 {
            lod_mesh.closed = false;
        }
        lod_mesh.validate()?;
        out_lods.push(lod_mesh);
    }

    Ok(out_lods)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::eval_geom_op;
    use reze_ops::GeomOp;

    #[test]
    fn lod_chain_simplifies_compacts_and_remaps_attributes() {
        let (mut base, _) = eval_geom_op(
            &GeomOp::Sphere {
                r: 0.5.into(),
                segs: 32,
            },
            true,
        )
        .unwrap();
        // Attach synthetic tangents & skinning weights to verify compaction remap
        let vcount = base.positions.len();
        base.tangents = vec![[1.0, 0.0, 0.0, 1.0]; vcount];
        base.joints = vec![[0, 1, 0, 0]; vcount];
        base.weights = vec![[0.7, 0.3, 0.0, 0.0]; vcount];

        let cfg = LodConfig {
            ratios: vec![1.0, 0.5, 0.25],
            target_error: 0.05,
            lock_borders: true,
        };
        let lods = generate_lod_chain(&base, &cfg).expect("generate_lod_chain");
        assert_eq!(lods.len(), 3);
        assert_eq!(lods[0].indices.len(), base.indices.len());
        assert!(lods[1].indices.len() < lods[0].indices.len());
        assert!(lods[2].indices.len() < lods[1].indices.len());
        for lod in &lods {
            assert_eq!(lod.tangents.len(), lod.positions.len());
            assert_eq!(lod.joints.len(), lod.positions.len());
            assert_eq!(lod.weights.len(), lod.positions.len());
            // Every vertex must be referenced (compacted)
            let mut used = vec![false; lod.positions.len()];
            for tri in &lod.indices {
                for &i in tri {
                    used[i as usize] = true;
                }
            }
            assert!(used.into_iter().all(|u| u), "unused vertex not compacted");
        }
    }

    #[test]
    fn lod_fails_closed_on_bad_config() {
        let (base, _) = eval_geom_op(
            &GeomOp::Box {
                w: 1.0.into(),
                h: 1.0.into(),
                d: 1.0.into(),
                segs: [1, 1, 1],
            },
            true,
        )
        .unwrap();
        assert!(generate_lod_chain(
            &base,
            &LodConfig {
                ratios: vec![],
                target_error: 0.02,
                lock_borders: true
            }
        )
        .is_err());
        assert!(generate_lod_chain(
            &base,
            &LodConfig {
                ratios: vec![1.5],
                target_error: 0.02,
                lock_borders: true
            }
        )
        .is_err());
    }
}
