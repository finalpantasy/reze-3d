//! Project UV0 on the original triangles. Keep a separate corner where
//! two projections meet, even if their UVs coincide at that single point.
use super::{bad, poly::Mesh};
use glam::DVec3;
use reze_types::{MeshData, RezeResult};
use std::collections::HashMap;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct BoxUv {
    axes: [u8; 2],
    scale: u64,
}

impl BoxUv {
    pub fn new(n: DVec3, k: f64) -> Self {
        let n = n.abs();
        let slack = 1e-6 * n.max_element();
        let axes = if n.x + slack >= n.y && n.x + slack >= n.z {
            [2, 1]
        } else if n.y + slack >= n.z {
            [0, 2]
        } else {
            [0, 1]
        };
        Self {
            axes,
            scale: k.to_bits(),
        }
    }

    pub fn at(self, p: DVec3) -> [f64; 2] {
        self.axes
            .map(|a| p[a as usize] * f64::from_bits(self.scale))
    }
}

#[derive(Default)]
pub(super) struct Charts {
    face: Vec<Option<BoxUv>>,
}

impl Charts {
    pub fn record(&mut self, mesh: &Mesh, k: f64) {
        self.face.resize(mesh.f.len(), None);
        for (projection, f) in self.face.iter_mut().zip(&mesh.f) {
            if f.sel {
                *projection = Some(BoxUv::new(f.n, k));
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.face.is_empty()
    }

    pub fn apply(&self, m: &mut MeshData, owners: &[usize]) -> RezeResult<()> {
        let original = m.uvs.clone();
        let mut ids = HashMap::new();
        let mut seams = HashMap::new();
        // The first chart at a point uses the original vertex. Chart zero
        // keeps the input UVs and its authored tangent, if present.
        let mut chart = vec![usize::MAX; original.len()];
        for (i, &owner) in owners.iter().enumerate() {
            let tri = m.indices[i];
            let old = tri.map(|v| original[v as usize]);
            let mut uv = old;
            let mut id = 0;
            if let Some(map) = self.face[owner] {
                uv = tri.map(|v| {
                    let p = DVec3::from_array(m.positions[v as usize].map(f64::from));
                    map.at(p).map(|x| x as f32)
                });
                if uv != old {
                    let next = ids.len() + 1;
                    id = *ids.entry(map).or_insert(next);
                }
            }
            for (k, &v) in tri.iter().enumerate() {
                let a = v as usize;
                if chart[a] == usize::MAX {
                    chart[a] = id;
                    m.uvs[a] = uv[k];
                } else if chart[a] != id {
                    let b = if let Some(&other) = seams.get(&(v, id)) {
                        other
                    } else {
                        let other = split(m, a, uv[k])?;
                        seams.insert((v, id), other);
                        chart.push(id);
                        other
                    };
                    m.indices[i][k] = b;
                }
            }
        }
        if !m.tangents.is_empty() && !ids.is_empty() {
            let frames = crate::uv_adapter::compute_lengyel_tangents(
                &m.positions,
                &m.normals,
                &m.uvs,
                &m.indices,
            );
            for (i, id) in chart.into_iter().enumerate() {
                if id != 0 && id != usize::MAX {
                    m.tangents[i] = frames[i];
                }
            }
        }
        m.validate()
    }
}

fn split(m: &mut MeshData, a: usize, uv: [f32; 2]) -> RezeResult<u32> {
    fn copy<T: Copy>(rows: &mut Vec<T>, i: usize) {
        if !rows.is_empty() {
            rows.push(rows[i]);
        }
    }
    let v = u32::try_from(m.positions.len()).map_err(|_| bad("edit: too many UV seam vertices"))?;
    copy(&mut m.positions, a);
    copy(&mut m.normals, a);
    m.uvs.push(uv);
    copy(&mut m.uvs1, a);
    copy(&mut m.tangents, a);
    copy(&mut m.joints, a);
    copy(&mut m.weights, a);
    copy(&mut m.colors, a);
    Ok(v)
}
