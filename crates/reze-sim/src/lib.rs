//! Baked physics: cloth, ropes, chains, rigid settling and follow-through.
//!
//! Everything runs with a fixed step and gives the same result every time. Meters, y up, the
//! ground is y = 0. Cloth and ropes are position based (XPBD); rigid bodies use rapier.

pub mod cloth;
pub mod ik;
pub mod rigid;
pub mod rope;
pub mod solid;
pub mod spring;

pub use rapier3d::math::{Matrix, Rotation, Vector};

/// A triangle mesh in world space.
#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub v: Vec<Vector>,
    pub t: Vec<[u32; 3]>,
}

impl Mesh {
    /// Joins corners closer than 0.01 mm and drops triangles that collapse.
    pub fn welded(&self) -> Mesh {
        let mut map = std::collections::HashMap::new();
        let mut v = Vec::new();
        let new: Vec<u32> = self
            .v
            .iter()
            .map(|p| {
                let key = [p.x, p.y, p.z].map(|c| (c as f64 * 1e5).round() as i64);
                *map.entry(key).or_insert_with(|| {
                    v.push(*p);
                    v.len() as u32 - 1
                })
            })
            .collect();
        let t = self
            .t
            .iter()
            .map(|t| t.map(|i| new[i as usize]))
            .filter(|t| t[0] != t[1] && t[1] != t[2] && t[2] != t[0])
            .collect();
        Mesh { v, t }
    }

    pub fn bounds(&self) -> (Vector, Vector) {
        self.v.iter().fold(
            (Vector::splat(f32::MAX), Vector::splat(f32::MIN)),
            |(lo, hi), p| (lo.min(*p), hi.max(*p)),
        )
    }

    /// One vertex normal per corner, weighted by area.
    pub fn normals(&self) -> Vec<Vector> {
        let mut n = vec![Vector::ZERO; self.v.len()];
        for t in &self.t {
            let [a, b, c] = t.map(|i| self.v[i as usize]);
            let f = (b - a).cross(c - a);
            for i in t {
                n[*i as usize] += f;
            }
        }
        n.iter().map(|n| n.try_normalize().unwrap_or(Vector::Y)).collect()
    }
}

/// Where one bone or node is at one time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub at: Vector,
    pub turn: Rotation,
}
