//! Signed distance to the things a soft body rests on.

use rapier3d::math::Vector;
use rapier3d::parry::bounding_volume::Aabb;
use rapier3d::parry::query::PointQueryWithLocation;
use rapier3d::parry::shape::{TriMesh, TriMeshFlags, TrianglePointLocation};

use crate::Mesh;

pub struct Solid {
    mesh: TriMesh,
    lo: Vector,
    hi: Vector,
}

impl Solid {
    /// The way out at a place on triangle `tri`: its own direction on its face, and the mean of
    /// the faces that meet there on an edge or a corner.
    fn outward(&self, tri: u32, place: TrianglePointLocation) -> Vector {
        let faces = self.mesh.pseudo_normals();
        let mean = match place {
            TrianglePointLocation::OnFace(..) | TrianglePointLocation::OnSolid => None,
            TrianglePointLocation::OnEdge(i, _) => {
                faces.and_then(|f| f.edges_pseudo_normal.get(tri as usize)?.get(i as usize).copied())
            }
            TrianglePointLocation::OnVertex(i) => {
                let corner = self.mesh.indices().get(tri as usize).and_then(|t| t.get(i as usize));
                corner.and_then(|c| faces?.vertices_pseudo_normal.get(*c as usize).copied())
            }
        };
        mean.and_then(Vector::try_normalize)
            .or_else(|| self.mesh.triangle(tri).normal())
            .unwrap_or(Vector::Y)
    }
}

/// Closed meshes plus the ground at y = 0.
#[derive(Default)]
pub struct World {
    solids: Vec<Solid>,
}

impl World {
    pub fn new(meshes: &[Mesh]) -> Result<World, String> {
        let mut solids = Vec::new();
        for m in meshes {
            let m = m.welded();
            if m.t.is_empty() {
                continue;
            }
            let (lo, hi) = m.bounds();
            let mesh = TriMesh::with_flags(m.v, m.t, TriMeshFlags::ORIENTED)
                .map_err(|e| format!("a shape to rest on is not usable: {e}"))?;
            solids.push(Solid { mesh, lo, hi });
        }
        Ok(World { solids })
    }

    /// Distance from `p` to the nearest surface (negative inside) and the way out, looking no
    /// further than `reach`; farther than that it just says `reach`.
    pub fn distance(&self, p: Vector, reach: f32) -> (f32, Vector) {
        let mut best = (p.y.min(reach), Vector::Y);
        for s in &self.solids {
            let gap = (s.lo - p).max(p - s.hi).max(Vector::ZERO).length();
            if gap >= best.0.max(0.0) && gap > 0.0 {
                continue;
            }
            let (hit, (tri, place)) = s.mesh.project_local_point_and_get_location(p, false);
            let out = p - hit.point;
            let len = out.length();
            let d = if hit.is_inside { -len } else { len };
            if d < best.0 {
                // this close, rounding decides where `out` points, so the surface says it
                let rounding = 1e-6 * (1.0 + p.abs().max_element());
                let n = if len > rounding { out / d } else { s.outward(tri, place) };
                best = (d, n);
            }
        }
        best
    }

    /// Whether a solid passes through `m`. The solver looks at a sheet point by point, so something
    /// thinner than the gaps between the points can slip through. Faces held at `ties` may touch.
    pub fn pierces_sheet(&self, m: &Mesh, ties: &[Vector]) -> bool {
        let edges = |t: [Vector; 3]| [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])];
        m.t.iter().any(|t| {
            let t = t.map(|i| m.v[i as usize]);
            !held(&t, ties)
                && self.near(&t, |s| edges(t).iter().any(|e| pierce(e.0, e.1, s)) || edges(s).iter().any(|e| pierce(e.0, e.1, t)))
        })
    }

    /// The same for the middle line of a rope.
    pub fn pierces_line(&self, p: &[Vector], ties: &[Vector]) -> bool {
        p.windows(2).any(|w| !held(w, ties) && self.near(w, |s| pierce(w[0], w[1], s)))
    }

    /// Whether `hit` holds for any face of a solid that is close to `p`.
    fn near(&self, p: &[Vector], hit: impl Fn([Vector; 3]) -> bool) -> bool {
        let lo = p.iter().fold(Vector::splat(f32::MAX), |a, b| a.min(*b));
        let hi = p.iter().fold(Vector::splat(f32::MIN), |a, b| a.max(*b));
        let area = Aabb::new(lo, hi);
        self.solids.iter().any(|s| {
            lo.cmple(s.hi).all()
                && hi.cmpge(s.lo).all()
                && s.mesh.bvh().intersect_aabb(&area).any(|k| {
                    let t = s.mesh.triangle(k);
                    hit([t.a, t.b, t.c])
                })
        })
    }
}

fn held(corners: &[Vector], ties: &[Vector]) -> bool {
    corners.iter().any(|c| ties.iter().any(|t| t.distance(*c) < 0.001))
}

/// Whether the line from `p` to `q` goes through the inside of a triangle.
pub(crate) fn pierce(p: Vector, q: Vector, t: [Vector; 3]) -> bool {
    let n = (t[1] - t[0]).cross(t[2] - t[0]);
    let (dp, dq) = ((p - t[0]).dot(n), (q - t[0]).dot(n));
    if dp * dq >= 0.0 {
        return false;
    }
    let h = p + (q - p) * (dp / (dp - dq));
    (0..3).all(|k| (t[(k + 1) % 3] - t[k]).cross(h - t[k]).dot(n) > 0.0)
}
