//! Plain GLB texture attributes already present on the mesh. Per-material
//! primitives may share an accessor without sharing their geometry or paint.

use crate::{norm_f32, stream::Seg, BinBuilder, FastExportHasher, FastMap};
use std::hash::Hasher;

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(crate) enum Kind {
    Uv0,
    Uv1,
    Tangent,
}

type Candidates<'a> = FastMap<(Kind, u64), (&'a [f32], usize)>;

pub(crate) struct Shared<'a>(Option<Candidates<'a>>);

impl<'a> Shared<'a> {
    pub(crate) fn new(meshes: usize) -> Self {
        Self((meshes > 1).then(Candidates::default))
    }

    pub(crate) fn push<const N: usize>(
        &mut self,
        bin: &mut BinBuilder<'a>,
        kind: Kind,
        rows: &'a [[f32; N]],
    ) -> usize {
        let values = rows.as_flattened();
        let mut append = || {
            let shape = match kind {
                Kind::Uv0 | Kind::Uv1 => "VEC2",
                Kind::Tangent => "VEC4",
            };
            bin.push_late(Seg::Floats(values), 5126, shape, N * 4)
        };
        let Some(cache) = self.0.as_mut().filter(|_| !rows.is_empty()) else {
            return append();
        };

        // Probe eight vertices so unique meshes don't require a full pass.
        // Keep just one candidate per key to bound work even on collisions.
        let mut probe = FastExportHasher::default();
        probe.write_usize(rows.len());
        for i in 0..8 {
            for &v in &rows[i * (rows.len() - 1) / 7] {
                probe.write_usize(norm_f32(v).to_bits() as usize);
            }
        }
        let key = (kind, probe.finish());
        if let Some(&(previous, index)) = cache.get(&key) {
            // The writer collapses signed zero. Every component must match,
            // including the handedness of every tangent along a UV seam.
            if previous.len() == values.len()
                && previous
                    .iter()
                    .zip(values)
                    .all(|(a, b)| a.is_finite() && a == b)
            {
                return index;
            }
        }
        let index = append();
        cache.insert(key, (values, index));
        index
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_nonfinite_streams_are_never_shared() {
        let streams: &[&[[f32; 2]]] = &[&[], &[[0., f32::INFINITY]], &[[f32::NAN, 0.]]];
        let mut bin = BinBuilder::new();
        let mut shared = Shared::new(2);
        for stream in streams {
            let first = shared.push(&mut bin, Kind::Uv0, stream);
            assert_ne!(first, shared.push(&mut bin, Kind::Uv0, stream));
        }
    }

    #[test]
    fn generated_tangents_stay_deferred_even_when_uvs_match() {
        let a = crate::MeshData {
            positions: vec![[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
            normals: vec![[0., 0., 1.]; 3],
            indices: vec![[0, 1, 2]],
            uvs: vec![[0., 0.], [1., 0.], [0., 1.]],
            ..Default::default()
        };
        let mut b = a.clone();
        b.positions[1][0] = -1.;
        let mut bin = BinBuilder::new();
        let mut shared = Shared::new(2);
        let left = crate::push_mesh_data(&mut bin, &a, true, &mut shared);
        let right = crate::push_mesh_data(&mut bin, &b, true, &mut shared);
        assert_eq!(left.uv_acc, right.uv_acc);
        assert_ne!(left.tangent_acc, right.tangent_acc);
        assert_eq!(
            bin.segs
                .iter()
                .filter(|s| matches!(s, Seg::Tangents(_)))
                .count(),
            2
        );
    }
}
