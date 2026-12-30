//! FBX skin weights belong to control points. A split UV or normal can
//! duplicate a point, so charge and fill each material's final vertex rows.
use crate::{Prim, SkinBudget, SkinSet};

pub(super) fn read(
    p: &mut Prim,
    skin: &ufbx::SkinDeformer,
    keys: &[[u32; 3]],
    budget: &mut SkinBudget,
) -> Result<(), String> {
    let row = |key: &[u32; 3]| {
        let v = skin.vertices[key[0] as usize];
        let from = v.weight_begin as usize;
        &skin.weights.as_ref()[from..from + v.num_weights as usize]
    };
    // One heavily weighted point need not widen every material in a mesh.
    // Zeroes in sparse clusters do not require more output sets either.
    let sets = if skin.max_weights_per_vertex <= 4 {
        1
    } else {
        keys.iter()
            .map(|key| row(key).iter().filter(|w| w.weight > 0.).count())
            .max()
            .unwrap_or(0)
            .div_ceil(4)
            .max(1)
    };
    budget.charge(keys.len(), sets)?;
    p.joints.resize(keys.len(), [0; 4]);
    p.weights.resize(keys.len(), [0.; 4]);
    p.extra_skin = (1..sets)
        .map(|_| SkinSet {
            joints: vec![[0; 4]; keys.len()],
            weights: vec![[0.; 4]; keys.len()],
        })
        .collect();
    for (i, key) in keys.iter().enumerate() {
        let values = row(key);
        let mut total = 0.;
        for w in values {
            if !w.weight.is_finite() || w.weight < 0. {
                return Err("invalid FBX skin weight".into());
            }
            total += w.weight;
        }
        if total == 0. {
            // Keep the existing fallback for an unweighted control point.
            p.weights[i][0] = 1.;
            continue;
        }
        // Normalize the complete row exactly once, not each group of four.
        for (k, w) in values.iter().filter(|w| w.weight > 0.).enumerate() {
            let joint =
                u16::try_from(w.cluster_index).map_err(|_| "FBX joint index exceeds 65535")?;
            let weight = (w.weight / total) as f32;
            if weight == 0. {
                return Err("FBX skin weight too small to represent after normalization".into());
            }
            let (joints, weights) = if k < 4 {
                (&mut p.joints[i], &mut p.weights[i])
            } else {
                let set = &mut p.extra_skin[k / 4 - 1];
                (&mut set.joints[i], &mut set.weights[i])
            };
            joints[k % 4] = joint;
            weights[k % 4] = weight;
        }
    }
    Ok(())
}
