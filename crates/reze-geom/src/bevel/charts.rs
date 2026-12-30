//! Carry the source file's UVs in face-corner order until shading has split
//! the geometry. An edge can have a different chart on either side.
use super::{csg::FastMap, SharpEdge};
use glam::{DVec2, DVec3};
use reze_types::MeshData;
use std::borrow::Cow;

type Uv = [f32; 2];
type Tri = [u32; 3];
type Anchor = (u32, [u32; 2]);

fn pos(p: [f32; 3]) -> DVec3 {
    DVec3::from_array(p.map(f64::from))
}

fn anchor(index: u32, uv: Uv) -> Anchor {
    (index, uv.map(|x| (x + 0.).to_bits()))
}

fn mix(a: Uv, b: Uv, f: f64) -> Uv {
    [0, 1].map(|k| (f64::from(a[k]) * (1. - f) + f64::from(b[k]) * f) as f32)
}

/// Barycentric coordinates of a point projected onto an original triangle.
struct Plane {
    origin: DVec3,
    s: DVec3,
    t: DVec3,
    uv: [DVec2; 3],
}

impl Plane {
    fn new(m: &MeshData, face: Tri) -> Self {
        let [a, b, c] = face.map(|i| pos(m.positions[i as usize]));
        let n = (b - a).cross(c - a);
        let reciprocal = if n == DVec3::ZERO {
            n
        } else {
            n / n.length_squared()
        };
        Self {
            origin: a,
            s: (c - a).cross(reciprocal),
            t: reciprocal.cross(b - a),
            uv: face.map(|i| DVec2::from_array(m.uvs[i as usize].map(f64::from))),
        }
    }

    fn at(&self, point: [f32; 3]) -> Uv {
        let d = pos(point) - self.origin;
        let [a, b, c] = self.uv;
        (a + (b - a) * d.dot(self.s) + (c - a) * d.dot(self.t))
            .as_vec2()
            .to_array()
    }
}

pub(super) struct Charts<'a> {
    mesh: &'a MeshData,
    kept: Cow<'a, [Tri]>,
    planes: FastMap<u32, usize>,
    refilled: Vec<usize>,
    // A point and its old UV distinguish a stitched rim from a UV seam.
    moved: FastMap<Anchor, Uv>,
    faces: Vec<[Uv; 3]>,
    // For each directed cap edge, its two UVs and the original corner UV.
    rim: FastMap<(u32, u32), [Uv; 3]>,
}

impl<'a> Charts<'a> {
    pub(super) fn new(mesh: &'a MeshData, kept: Cow<'a, [Tri]>) -> Self {
        Self {
            mesh,
            kept,
            planes: FastMap::default(),
            refilled: Vec::new(),
            moved: FastMap::default(),
            faces: Vec::new(),
            rim: FastMap::default(),
        }
    }

    /// Retriangulating across a seam or a change in texture scale would lose
    /// detail. Only fill the patch again if one affine map describes it all.
    pub(super) fn can_refill(&mut self, patch: u32, faces: &[u32]) -> bool {
        let area = |i: u32| {
            let [a, b, c] = self.kept[i as usize].map(|v| pos(self.mesh.positions[v as usize]));
            (b - a).cross(c - a).length_squared()
        };
        let Some(&f) = faces.iter().max_by(|&&a, &&b| area(a).total_cmp(&area(b))) else {
            return false;
        };
        if area(f) == 0. {
            return false;
        }
        let plane = Plane::new(self.mesh, self.kept[f as usize]);
        for &i in faces {
            for v in self.kept[i as usize] {
                let have = self.mesh.uvs[v as usize];
                let want = plane.at(self.mesh.positions[v as usize]);
                if (0..2)
                    .any(|k| (have[k] - want[k]).abs() > 2. * f32::EPSILON * have[k].abs().max(1.))
                {
                    return false;
                }
            }
        }
        self.planes.insert(patch, f as usize);
        true
    }

    pub(super) fn refilled(&mut self, old: &[usize], fresh: &[u32]) {
        self.refilled.extend_from_slice(old);
        self.refilled.extend(fresh.iter().map(|p| self.planes[p]));
    }

    pub(super) fn panels(&mut self, faces: &[Tri], points: &[[f32; 3]]) {
        self.faces.reserve(faces.len());
        for (i, &new) in faces.iter().enumerate() {
            let source = self.kept[self.refilled.get(i).copied().unwrap_or(i)];
            let mut map = None;
            let uv = [0, 1, 2].map(|k| {
                let v = source[k] as usize;
                let p = points[new[k] as usize];
                let uv = self.mesh.uvs[v];
                if self.mesh.positions[v] == p {
                    return uv;
                }
                *self.moved.entry(anchor(new[k], uv)).or_insert_with(|| {
                    let chart = map.get_or_insert_with(|| Plane::new(self.mesh, source));
                    let coord = chart.at(p);
                    if coord.iter().all(|x| x.is_finite()) {
                        coord
                    } else {
                        uv
                    }
                })
            });
            self.faces.push(uv);
        }
    }

    /// Each half reaches the original texture edge. A stitched edge has the
    /// same UV there on both sides; a seam keeps two independent values.
    pub(super) fn strip(
        &mut self,
        tris: &[Tri],
        edge: &SharpEdge,
        [u, v]: [&[u32]; 2],
        points: &[[f32; 3]],
        first: bool,
        through: [bool; 2],
    ) {
        let n = u.len() - 1;
        let rows = [u, v];
        let [a, b] = [edge.f_uv, edge.f_vu].map(|f| {
            let face = self.kept[f as usize];
            [edge.u, edge.v].map(|p| {
                let k = tris[f as usize].iter().position(|&i| i == p).unwrap();
                face[k] as usize
            })
        });
        let ends = [a, b].map(|t| t.map(|i| self.mesh.uvs[i]));
        let [p, q] = a.map(|i| pos(self.mesh.positions[i]));
        let along = (q - p) / (q - p).length_squared();
        let tip = rows.map(|r| {
            let middle =
                (pos(points[r[n / 2] as usize]) + pos(points[r[n.div_ceil(2)] as usize])) * 0.5;
            (middle - p).dot(along).clamp(0., 1.)
        });
        let rim = [0, 1].map(|side| {
            let f = [edge.f_uv, edge.f_vu][side] as usize;
            [0, 1].map(|k| {
                let vertex = rows[k][side * n];
                let key = anchor(vertex, ends[side][k]);
                self.moved.get(&key).copied().unwrap_or_else(|| {
                    Plane::new(self.mesh, self.kept[f]).at(points[vertex as usize])
                })
            })
        });
        let middle = ends.map(|[x, y]| tip.map(|t| mix(x, y, t)));
        let split = if first { n.div_ceil(2) } else { n / 2 };
        // A mirrored chart can meet its neighbour on the very same UVs.
        // Crossing that fold in one step would flatten the centre strip.
        let connected = ends[0] == ends[1] && {
            let uv = |p: Uv| DVec2::from_array(p.map(f64::from));
            let [x, y] = ends[0].map(uv);
            let sides = rim.map(|[a, b]| (y - x).perp_dot((uv(a) + uv(b)) * 0.5 - x));
            sides[0] * sides[1] < 0.
        };
        for j in 0..n {
            let side = usize::from(j >= split);
            let at = |i: usize| {
                let (s, t) = if connected {
                    let s = usize::from(2 * i > n);
                    (s, (2 * i.min(n - i)) as f64 / n as f64)
                } else if side == 0 {
                    (0, i as f64 / split as f64)
                } else {
                    (1, (n - i) as f64 / (n - split) as f64)
                };
                [0, 1].map(|k| mix(rim[s][k], middle[s][k], t))
            };
            let [a0, b0] = at(j);
            let [a1, b1] = at(j + 1);
            if u[j] != u[j + 1] {
                self.faces.push([a0, a1, b1]);
                if !through[0] {
                    self.rim.insert((u[j + 1], u[j]), [a1, a0, ends[side][0]]);
                }
            }
            if v[j] != v[j + 1] {
                self.faces.push([a0, b1, b0]);
                if !through[1] {
                    self.rim.insert((v[j], v[j + 1]), [b0, b1, ends[side][1]]);
                }
            }
        }
    }

    pub(super) fn cap(&mut self, ring: &[u32], rings: usize) {
        let n = ring.len();
        let rim: Vec<_> = (0..n)
            .map(|i| self.rim[&(ring[i], ring[(i + 1) % n])])
            .collect();
        if n == 3 {
            self.faces.push(rim[0]);
            return;
        }
        let mut outer = rim.clone();
        for j in 1..rings {
            let t = j as f64 / rings as f64;
            for (edge, &[a, b, c]) in outer.iter_mut().zip(&rim) {
                let x = mix(a, c, t);
                let y = mix(b, c, t);
                self.faces.push([edge[0], edge[1], y]);
                self.faces.push([edge[0], y, x]);
                *edge = [x, y, c];
            }
        }
        for [a, b, c] in outer {
            self.faces.push([c, a, b]);
        }
    }

    /// This runs after shading and before color or skin attachment. Split only
    /// where the same shaded vertex has multiple UVs.
    pub(super) fn attach(self, mesh: &mut MeshData) {
        debug_assert_eq!(mesh.indices.len(), self.faces.len());
        let mut assigned = vec![false; mesh.positions.len()];
        let mut seams = FastMap::default();
        for (face, uvs) in mesh.indices.iter_mut().zip(self.faces) {
            for (v, uv) in face.iter_mut().zip(uvs) {
                let i = *v as usize;
                if !assigned[i] {
                    mesh.uvs[i] = uv;
                    assigned[i] = true;
                } else if mesh.uvs[i] != uv {
                    *v = *seams.entry(anchor(*v, uv)).or_insert_with(|| {
                        mesh.positions.push(mesh.positions[i]);
                        mesh.normals.push(mesh.normals[i]);
                        mesh.uvs.push(uv);
                        mesh.positions.len() as u32 - 1
                    });
                }
            }
        }
    }
}
