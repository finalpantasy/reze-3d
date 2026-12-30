//! A strip rounds one edge, but each row still belongs to one of its
//! endpoints. The cap and all the rows meeting it share a deformation.
use reze_types::{MeshData, RezeError, RezeResult};

pub(super) struct Skin<'a> {
    base: &'a MeshData,
    // Original mesh index at each welded vertex, then at each generated point.
    source: Vec<u32>,
    made: Vec<u32>,
}

fn same(base: &MeshData, a: usize, b: usize) -> bool {
    if base.joints[a] == base.joints[b] && base.weights[a] == base.weights[b] {
        return true;
    }
    // Attribute splits can reorder the influence slots or leave unused
    // joint indices in slots of weight zero.
    let weight = |i: usize, joint: u16| {
        (0..4)
            .filter(|&k| base.joints[i][k] == joint)
            .map(|k| f64::from(base.weights[i][k]))
            .sum::<f64>()
    };
    base.joints[a]
        .into_iter()
        .chain(base.joints[b])
        .all(|j| weight(a, j) == weight(b, j))
}

impl<'a> Skin<'a> {
    pub(super) fn bind(base: &'a MeshData, weld: &[u32], count: usize) -> RezeResult<Option<Self>> {
        if base.joints.is_empty() && base.weights.is_empty() {
            return Ok(None);
        }
        let mut source = vec![u32::MAX; count];
        for &i in base.indices.iter().flatten() {
            let first = &mut source[weld[i as usize] as usize];
            if *first == u32::MAX {
                *first = i;
            } else if !same(base, *first as usize, i as usize) {
                return Err(RezeError::geom(format!(
                    "bevel: vertices {first} and {i} meet at one corner but have different skin weights"
                )));
            }
        }
        Ok(Some(Self {
            base,
            source,
            made: Vec::new(),
        }))
    }

    /// A new diagonal or a removed interior point could change the way the face bends.
    pub(super) fn uniform(&self, faces: &[u32], tris: &[[u32; 3]]) -> bool {
        let mut points = faces
            .iter()
            .flat_map(|&i| tris[i as usize])
            .map(|v| self.source[v as usize] as usize);
        let Some(a) = points.next() else { return true };
        points.all(|b| same(self.base, a, b))
    }

    pub(super) fn faces(&mut self, count: usize, old: &[[u32; 3]], new: &[[u32; 3]]) {
        self.made.resize(count, 0);
        for (tri, face) in old.iter().zip(new) {
            for k in 0..3 {
                self.made[face[k] as usize] = self.source[tri[k] as usize];
            }
        }
    }

    pub(super) fn push(&mut self, v: u32) {
        self.made.push(self.source[v as usize]);
    }

    /// Follow each triangle corner through UV, normal and color splits.
    pub(super) fn attach(self, mesh: &mut MeshData, made: &[[u32; 3]]) {
        mesh.joints.resize(mesh.positions.len(), [0; 4]);
        mesh.weights.resize(mesh.positions.len(), [0.; 4]);
        for (tri, face) in mesh.indices.iter().zip(made) {
            for k in 0..3 {
                let i = self.made[face[k] as usize] as usize;
                mesh.joints[tri[k] as usize] = self.base.joints[i];
                mesh.weights[tri[k] as usize] = self.base.weights[i];
            }
        }
    }
}
