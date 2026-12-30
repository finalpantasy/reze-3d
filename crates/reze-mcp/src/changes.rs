//! What a rebuild did to each part, so an edit can be checked without measuring everything again.
//! After the change reports of Feta (github project "feta", MIT, commit 8df647a).

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use reze_scene::SceneStore;
use serde_json::{json, Value};

use crate::measure;

#[derive(Clone, PartialEq)]
pub struct Shape {
    lo: [f64; 3],
    hi: [f64; 3],
    triangles: usize,
    points: u64,
}

impl Shape {
    const EMPTY: Self = Self { lo: [f64::INFINITY; 3], hi: [f64::NEG_INFINITY; 3], triangles: 0, points: 0 };

    fn point(&mut self, vertex: glam::DVec3) -> u64 {
        let mut h = DefaultHasher::new();
        for (i, x) in vertex.to_array().into_iter().enumerate() {
            self.lo[i] = self.lo[i].min(x);
            self.hi[i] = self.hi[i].max(x);
            ((x * 1e4).round() as i64).hash(&mut h);
        }
        h.finish()
    }

    fn add(&mut self, triangles: impl Iterator<Item = [glam::DVec3; 3]>) {
        for triangle in triangles {
            self.triangles += 1;
            for vertex in triangle {
                self.points = self.points.wrapping_add(self.point(vertex));
            }
        }
    }

    fn mesh(&mut self, mesh: &reze_types::MeshData, world: glam::DMat4, seen: &mut Vec<u64>) {
        // On small shapes and triangle soups, buffering hashes costs more
        // than revisiting a few points.
        if mesh.indices.len() < 64 || mesh.positions.len() > 2 * mesh.indices.len() {
            self.add(measure::placed(mesh, world));
            return;
        }
        seen.clear();
        seen.resize(mesh.positions.len(), 0);
        self.triangles += mesh.indices.len();
        for &i in mesh.indices.iter().flatten() {
            let i = i as usize;
            if seen[i] == 0 {
                // A genuine zero hash is safe to recompute. Only indexed
                // points affect the box, even if extra positions are present.
                let v = glam::DVec3::from(mesh.positions[i].map(f64::from));
                seen[i] = self.point(world.transform_point3(v));
            }
            // Every occurrence still contributes, in any triangle order.
            self.points = self.points.wrapping_add(seen[i]);
        }
    }

    pub(crate) fn bounds(&self) -> ([f64; 3], [f64; 3], usize) {
        (self.lo, self.hi, self.triangles)
    }
}

pub type Shapes = BTreeMap<String, Shape>;

pub fn shapes(store: &SceneStore) -> Shapes {
    let mut out = Shapes::new();
    let mut seen = Vec::new();
    // A loaded mesh may have many placements. Do not keep a world-space
    // copy of every triangle just to calculate the change report.
    for (name, mesh, world) in measure::world_meshes(store) {
        out.entry(name.to_owned()).or_insert(Shape::EMPTY).mesh(mesh, world, &mut seen);
    }
    out
}

/// Reuse the triangles already gathered for measured expectations.
pub(crate) fn shapes_from_parts(parts: &[measure::Part]) -> Shapes {
    parts.iter().map(|p| {
        let mut shape = Shape::EMPTY;
        shape.add(p.tris.iter().copied());
        (p.name.clone(), shape)
    }).collect()
}

/// The shapes as JSON, for a later run to compare with. Numbers are kept bit by bit, so equal stays equal.
pub fn keep(shapes: &Shapes) -> Value {
    let bits = |v: [f64; 3]| v.map(f64::to_bits);
    shapes.iter().map(|(n, s)| (n.clone(), json!([bits(s.lo), bits(s.hi), s.triangles, s.points]))).collect::<serde_json::Map<_, _>>().into()
}

/// What [`keep`] wrote; None if it is something else.
pub fn kept(v: &Value) -> Option<Shapes> {
    let corner = |v: &Value| -> Option<[f64; 3]> { Some([0, 1, 2].map(|i| v[i].as_u64().map(f64::from_bits)).into_iter().collect::<Option<Vec<_>>>()?.try_into().ok()?) };
    v.as_object()?
        .iter()
        .map(|(n, s)| Some((n.clone(), Shape { lo: corner(&s[0])?, hi: corner(&s[1])?, triangles: s[2].as_u64()? as usize, points: s[3].as_u64()? })))
        .collect()
}

/// `size y +20, moved z -5` in millimeters, or what else differs.
fn one(a: &Shape, b: &Shape) -> String {
    use measure::mm;
    let mut said = Vec::new();
    for (what, size) in [("size", true), ("moved", false)] {
        let by: Vec<String> = (0..3)
            .filter_map(|i| {
                let d = if size { (b.hi[i] - b.lo[i]) - (a.hi[i] - a.lo[i]) } else { (b.hi[i] + b.lo[i] - a.hi[i] - a.lo[i]) / 2.0 };
                (mm(d) != 0.0).then(|| format!("{} {:+}", ["x", "y", "z"][i], mm(d)))
            })
            .collect();
        if !by.is_empty() {
            said.push(format!("{what} {} mm", by.join(" ")));
        }
    }
    if said.is_empty() {
        said.push("shape changed inside the same box".into());
    }
    if a.triangles != b.triangles {
        said.push(format!("triangles {} -> {}", a.triangles, b.triangles));
    }
    said.join(", ")
}

const SHOWN: usize = 12;

/// One line per part that differs, then how many stayed.
pub fn between(old: &Shapes, new: &Shapes) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut same = 0;
    for (name, b) in new {
        match old.get(name) {
            None => out.push(format!("{name}: new")),
            Some(a) if a == b => same += 1,
            Some(a) => out.push(format!("{name}: {}", one(a, b))),
        }
    }
    out.extend(old.keys().filter(|n| !new.contains_key(*n)).map(|n| format!("{n}: gone")));
    if out.is_empty() {
        return "changed: no part's geometry".into();
    }
    if out.len() > SHOWN {
        let more = out.len() - SHOWN;
        out.truncate(SHOWN);
        out.push(format!(".. and {more} more"));
    }
    format!("changed ({same} parts as before):\n  {}", out.join("\n  "))
}

#[cfg(test)]
mod keep_tests {
    use super::*;

    #[test]
    fn kept_shapes_read_back_the_same() {
        let a = Shape { lo: [0.1, -1.0 / 3.0, 1e-7], hi: [0.3, 2.0, f64::MAX], triangles: 12, points: u64::MAX - 5 };
        let all: Shapes = [("lid".to_string(), a)].into();
        let text = keep(&all).to_string();
        assert!(kept(&serde_json::from_str(&text).unwrap()).unwrap() == all);
        assert!(kept(&json!({"lid": [1]})).is_none() && kept(&json!(null)).is_none());
    }
}

#[cfg(test)]
mod flow_tests {
    use super::*;
    use reze_scene::SceneStore;

    #[test]
    fn flow_shapes_match_store_wrapper_for_shared_parts() {
        let mut store = SceneStore::new();
        for line in [
            r#"{"op":"create_mesh","id":"box_mesh","recipe":{"op":"box","w":1.0,"h":2.0,"d":3.0}}"#,
            r#"{"op":"create_node","id":"body","mesh_id":"box_mesh"}"#,
        ] {
            let request = reze_protocol::parse_wire_request(line).unwrap();
            assert!(store.apply_wire(request).ok);
        }

        let parts = measure::parts(&store);
        assert!(shapes_from_parts(&parts) == shapes(&store));
        assert!(shapes_from_parts(&parts).contains_key("body"));
    }
}
