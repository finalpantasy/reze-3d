//! Keep the millimetre positions. The print grid is for closing seams only.
use super::{Solid, STEPS};
use glam::DVec3;
use std::collections::HashMap;

fn cell(p: [f64; 3]) -> [i64; 3] {
    p.map(|v| (v * STEPS).round() as i64)
}

#[derive(Default)]
pub(super) struct Points {
    pub(super) cells: HashMap<[i64; 3], u32>,
    // Most cells see only one point, even when the file repeats every corner.
    other: Option<Box<HashMap<[u64; 3], u32>>>,
}

impl Points {
    #[inline]
    pub(super) fn insert(&mut self, solid: &mut Solid, p: [f64; 3]) -> u32 {
        let index = solid.corners.len() as u32;
        let first = *self.cells.entry(cell(p)).or_insert(index);
        if first == index {
            solid.corners.push(p);
            return first;
        }
        if solid.corners[first as usize] == p {
            return first;
        }
        let key = p.map(f64::to_bits);
        *self
            .other
            .get_or_insert_with(Default::default)
            .entry(key)
            .or_insert_with(|| {
                solid.corners.push(p);
                index
            })
    }

    /// Only boundary vertices may need the grid. Rounding every point would
    /// flatten thin solids, even if the entire surface was already closed.
    pub(super) fn finish(self, solid: &mut Solid) -> bool {
        if self.other.is_none() {
            return false;
        }
        drop(self);
        let mut boundary = vec![false; solid.corners.len()];
        solid.open_sides(|a, b| {
            boundary[a as usize] = true;
            boundary[b as usize] = true;
        });
        if !boundary.contains(&true) {
            return false;
        }
        let mut seen = HashMap::new();
        let mut remap = Vec::with_capacity(boundary.len());
        let mut count = 0;
        for (i, on_seam) in boundary.into_iter().enumerate() {
            let p = solid.corners[i];
            let next = count as u32;
            let id = if on_seam {
                *seen.entry(cell(p)).or_insert(next)
            } else {
                next
            };
            remap.push(id);
            if id == next {
                solid.corners[count] = p;
                count += 1;
            }
        }
        if count == solid.corners.len() {
            return false;
        }
        solid.corners.truncate(count);
        solid.faces.retain_mut(|(f, _)| {
            *f = f.map(|i| remap[i as usize]);
            f[0] != f[1] && f[1] != f[2] && f[2] != f[0]
        });
        true
    }
}

impl Solid {
    /// STL stores binary32 values, so derive the normal from exactly the
    /// vertices a reader gets. Far from the origin even a whole edge can vanish.
    #[inline]
    pub(super) fn stl_face(&self, f: [u32; 3]) -> Result<[u8; 50], String> {
        let original = f.map(|i| DVec3::from(self.corners[i as usize]));
        let [a, b, c] = original;
        let before = (b - a).cross(c - a);
        let written = original.map(|p| p.as_vec3());
        let [a, b, c] = written.map(|p| p.as_dvec3());
        let normal = (b - a).cross(c - a);
        if before != DVec3::ZERO && before.dot(normal) <= 0. {
            return Err(format!(
                "STL precision would flatten or flip a face of '{}'. Move the part closer to the origin or use 3MF",
                self.name
            ));
        }
        let [a, b, c] = written.map(|p| p.to_array());
        // One fixed-size binary STL record with an empty attribute field.
        let values = [normal.normalize_or_zero().as_vec3().to_array(), a, b, c]
            .map(|v| v.map(|x| x.to_bits().to_le()));
        let mut bytes = [0; 50];
        bytes[..48].copy_from_slice(bytemuck::bytes_of(&values));
        Ok(bytes)
    }
}
