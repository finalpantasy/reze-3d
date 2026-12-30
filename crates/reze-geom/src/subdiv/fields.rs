use super::{CageMesh, EdgeTable};
use reze_types::{MeshData, RezeError, RezeResult};
use smallvec::SmallVec;

/// Keep one value per vertex unless welding joined different attributes.
pub(super) enum Field<T> {
    None,
    Vertices(Vec<T>),
    Corners(Vec<T>),
}

pub(super) trait Sample: Copy + Default + PartialEq + Send + Sync {
    fn center(face: impl ExactSizeIterator<Item = Self>) -> Self;

    fn mid(a: Self, b: Self) -> Self {
        Self::center([a, b].into_iter())
    }
}

impl Sample for [f32; 4] {
    fn mid(a: Self, b: Self) -> Self {
        std::array::from_fn(|i| (a[i] + b[i]) * 0.5)
    }

    // Accumulate in f64 to keep a constant channel exact on triangles.
    fn center(face: impl ExactSizeIterator<Item = Self>) -> Self {
        let n = face.len() as f64;
        let mut sum = [0.; 4];
        for c in face {
            for i in 0..4 {
                sum[i] += c[i] as f64;
            }
        }
        sum.map(|s| (s / n) as f32)
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct Skin {
    pub(super) joints: [u16; 4],
    pub(super) weights: [f32; 4],
}

impl Skin {
    pub(super) fn read(base: &MeshData) -> RezeResult<Vec<Self>> {
        if base.joints.is_empty() && base.weights.is_empty() {
            return Ok(Vec::new());
        }
        if base.joints.len() != base.positions.len() || base.weights.len() != base.positions.len() {
            return Err(RezeError::geom(
                "subdiv needs one set of joints and weights per vertex",
            ));
        }
        base.joints
            .iter()
            .zip(&base.weights)
            .enumerate()
            .map(|(i, (&joints, &weights))| {
                if weights.iter().any(|&w| !w.is_finite() || w < 0.) {
                    return Err(RezeError::geom(format!(
                        "subdiv vertex {i} has an invalid skin weight"
                    )));
                }
                // Collapse repeated joints and order them consistently so that
                // identical influences in different lanes can still be welded.
                Ok(Self::center(std::iter::once(Self { joints, weights })))
            })
            .collect()
    }

    pub(super) fn key(self) -> ([u16; 4], [u32; 4]) {
        (self.joints, self.weights.map(f32::to_bits))
    }
}

impl Sample for Skin {
    fn center(face: impl ExactSizeIterator<Item = Self>) -> Self {
        // A quad can reference sixteen joints. A joint that is weak at each
        // corner may dominate the center, so combine before choosing four.
        let mut lanes = SmallVec::<[(u16, f64); 16]>::new();
        for v in face {
            for (joint, weight) in v.joints.into_iter().zip(v.weights) {
                if weight == 0. {
                    continue;
                }
                if let Some((_, sum)) = lanes.iter_mut().find(|p| p.0 == joint) {
                    *sum += weight as f64;
                } else {
                    lanes.push((joint, weight as f64));
                }
            }
        }
        if lanes.len() > 4 {
            lanes.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            lanes.truncate(4);
        }
        lanes.sort_unstable_by_key(|p| p.0);
        let total: f64 = lanes.iter().map(|p| p.1).sum();
        let mut out = Self::default();
        // Empty rows stay unbound. Every retained weight is strictly positive.
        for (i, &(joint, weight)) in lanes.iter().enumerate() {
            out.joints[i] = joint;
            out.weights[i] = (weight / total) as f32;
        }
        out
    }
}

impl<T: Sample> Field<T> {
    pub(super) fn from_weld(values: &[T], welded: &[u32], n: usize) -> Self {
        if values.is_empty() {
            return Self::None;
        }
        let mut vertices = vec![T::default(); n];
        for (&v, &c) in welded.iter().zip(values) {
            vertices[v as usize] = c;
        }
        if welded
            .iter()
            .zip(values)
            .any(|(&v, &c)| vertices[v as usize] != c)
        {
            Self::Corners(Vec::new())
        } else {
            Self::Vertices(vertices)
        }
    }

    pub(super) fn corners(&self) -> &[T] {
        match self {
            Self::Corners(data) => data,
            _ => &[],
        }
    }

    pub(super) fn refine(&self, cage: &CageMesh, et: &EdgeTable) -> Self {
        use rayon::prelude::*;
        match self {
            Self::None => Self::None,
            Self::Vertices(values) => {
                // Match the new vertex order: originals, face points, edge points.
                let mut out = Vec::with_capacity(values.len() + cage.num_faces() + et.edges.len());
                out.extend_from_slice(values);
                out.resize(
                    values.len() + cage.num_faces() + et.edges.len(),
                    T::default(),
                );
                let (faces, edges) = out[values.len()..].split_at_mut(cage.num_faces());
                faces.par_iter_mut().enumerate().for_each(|(i, dst)| {
                    *dst = T::center(cage.face_slice(i).iter().map(|&v| values[v as usize]));
                });
                edges.par_iter_mut().zip(&et.edges).for_each(|(dst, e)| {
                    *dst = T::mid(values[e.u as usize], values[e.v as usize]);
                });
                Self::Vertices(out)
            }
            Self::Corners(values) => {
                let mut out = Vec::with_capacity(values.len() * 4);
                for ends in cage.face_offsets.windows(2) {
                    let face = &values[ends[0] as usize..ends[1] as usize];
                    let n = face.len();
                    let avg = T::center(face.iter().copied());
                    let mut prev = T::mid(face[n - 1], face[0]);
                    for (i, &v) in face.iter().enumerate() {
                        let next = T::mid(v, face[(i + 1) % n]);
                        out.extend([v, next, avg, prev]);
                        prev = next;
                    }
                }
                Self::Corners(out)
            }
        }
    }
}
