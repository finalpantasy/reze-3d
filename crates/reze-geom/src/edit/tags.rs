//! Keep skin and tangent samples on their original triangles while tagging true faces.
use super::{bad, keep_look, poly::Poly, OnlyLook};
use reze_types::{MeshData, RezeResult};
use std::collections::HashMap;

/// Associate each input triangle with the polygon that a selector sees.
/// A whole patch can become one polygon, or a grid of paired triangles.
pub(super) fn record(
    owners: &mut [usize],
    first: usize,
    source: &[Poly],
    group: &[usize],
    faces: &[Poly],
) -> RezeResult<()> {
    if faces.len() == 1 {
        for &i in group {
            owners[i] = first;
        }
        return Ok(());
    }
    if faces.len() == group.len()
        && faces
            .iter()
            .zip(group)
            .all(|(f, &i)| f.sides().eq(source[i].sides()))
    {
        for (j, &i) in group.iter().enumerate() {
            owners[i] = first + j;
        }
        return Ok(());
    }
    // Every paired triangle still has two directed edges on its quad.
    // Do this before dropping straight corners, while those edges remain.
    let mut edges = HashMap::new();
    for (j, f) in faces.iter().enumerate() {
        for side in f.sides() {
            if edges.insert(side, first + j).is_some() {
                return Err(bad("edit: ambiguous skin or tangent seam"));
            }
        }
    }
    for &i in group {
        let mut found = source[i].sides().filter_map(|side| edges.get(&side));
        let Some(&owner) = found.next() else {
            return Err(bad(
                "edit: could not trace a skin or tangent triangle to a face",
            ));
        };
        if found.any(|&j| j != owner) {
            return Err(bad(
                "edit: a skin or tangent triangle belongs to more than one face",
            ));
        }
        owners[i] = owner;
    }
    Ok(())
}

/// The same joint palette applies to all bound sources. Avoid inventing
/// weights for an unbound part or changing a diagonal across a skin seam.
pub(super) fn original(
    of: &[(MeshData, Option<u16>)],
    slots: Vec<u16>,
    only: Option<&OnlyLook>,
) -> RezeResult<MeshData> {
    let skin = of.iter().any(|(m, _)| !m.joints.is_empty());
    let tangents = of.iter().any(|(m, _)| !m.tangents.is_empty());
    let colors = of.iter().any(|(m, _)| !m.colors.is_empty());
    let mut out = MeshData {
        mat_slots: slots,
        closed: true,
        ..Default::default()
    };
    for (m, _) in of {
        m.validate()?;
        if skin && m.joints.is_empty() && !m.positions.is_empty() {
            return Err(bad("edit: cannot mix skinned and unbound sources"));
        }
        let base = out.positions.len();
        if m.positions.len() > u32::MAX as usize - base {
            return Err(bad("edit: too many vertices to combine the sources"));
        }
        out.closed &= m.closed;
        out.positions.extend_from_slice(&m.positions);
        out.normals.extend_from_slice(&m.normals);
        out.uvs.extend_from_slice(&m.uvs);
        out.uvs1.extend_from_slice(&m.uvs1);
        out.joints.extend_from_slice(&m.joints);
        out.weights.extend_from_slice(&m.weights);
        if colors {
            out.colors.extend_from_slice(&m.colors);
            out.colors.resize(out.positions.len(), [1.; 4]);
        }
        if tangents && m.tangents.is_empty() {
            out.tangents
                .extend(crate::uv_adapter::compute_lengyel_tangents(
                    &m.positions,
                    &m.normals,
                    &m.uvs,
                    &m.indices,
                ));
        } else {
            out.tangents.extend_from_slice(&m.tangents);
        }
        out.indices
            .extend(m.indices.iter().map(|t| t.map(|i| i + base as u32)));
    }
    match only {
        Some(o) => keep_look(&out, o, None),
        None => Ok(out),
    }
}
