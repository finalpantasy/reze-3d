//! Repeated solids: one mesh shown many times, or one recipe joined at many places.

use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Value};

use crate::eval::{neat, Piece};

/// When equal solids become one mesh with many nodes.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Share {
    /// Never: one mesh for each part and material.
    #[default]
    Off,
    /// When the geometry saved pays for the additional draw calls.
    Auto,
    /// Whenever two solids are equal.
    All,
}

/// Without instancing, avoid making a mesh for a small total saving.
const SAVED: f64 = 10_000.0;
/// An extra draw should save at least 16 KiB of uncompressed geometry.
const BYTES_PER_DRAW: u64 = 16 * 1024;
/// Copies that weigh this much more when joined are shared however many draws that takes.
const HEAVY: u64 = 8 << 20;
/// Fewer equal solids than this are written out one by one.
const JOINED: usize = 8;

/// Move (m), turn (degrees), scale.
pub(crate) type Place = [f64; 9];

/// Pre-build estimate for static part/material groups. Textures are unchanged by
/// splitting a group, so compare just the geometry and its placement records.
#[derive(Default)]
pub struct Sharing {
    pub joined_draws: u64,
    pub joined_geometry_bytes: u64,
    pub draws: u64,
    pub geometry_bytes: u64,
    pub shared_groups: usize,
    pub joined_groups: usize,
}

impl Sharing {
    pub fn worthwhile(&self) -> bool {
        self.geometry_bytes.saturating_add(self.draws.saturating_sub(self.joined_draws) * BYTES_PER_DRAW)
            <= self.joined_geometry_bytes
            || self.geometry_bytes.saturating_add(HEAVY) <= self.joined_geometry_bytes
    }

    pub fn report(&self) -> Value {
        json!({
            "joined_draws": self.joined_draws, "joined_geometry_bytes": self.joined_geometry_bytes,
            "draws": self.draws, "geometry_bytes": self.geometry_bytes,
            "shared_groups": self.shared_groups, "joined_groups": self.joined_groups,
            "worthwhile": self.worthwhile()
        })
    }
}

pub(crate) struct Plan {
    /// Recipes to merge into one mesh.
    pub joined: Vec<Value>,
    /// Recipes that get a mesh of their own, and where its copies stand.
    pub shared: Vec<(Value, Vec<Place>)>,
}

pub(crate) fn plan(pieces: &[&Piece], share: Share, crowds: bool, estimate: &mut Sharing) -> Plan {
    let mut groups: Vec<Vec<(usize, &Piece)>> = Vec::new();
    if let [piece] = pieces {
        // No need to hash millions of coordinates just to make one group.
        groups.push(vec![(0, *piece)]);
    } else {
        let mut by_place_in_memory: HashMap<*const Value, usize> = HashMap::new();
        let mut by_geometry: HashMap<crate::places::Geometry, usize> = HashMap::new();
        for (i, p) in pieces.iter().enumerate() {
            let g = *by_place_in_memory.entry(Rc::as_ptr(p.core())).or_insert_with(|| {
                *by_geometry.entry(crate::places::Geometry(p.core().clone())).or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                })
            });
            groups[g].push((i, p));
        }
    }
    let mut joined: Vec<(usize, Value)> = Vec::new();
    let mut shared = Vec::new();
    let single = groups.len() == 1;
    estimate.joined_draws += 1;
    for g in groups {
        let core = g[0].1.core();
        let places = || g.iter().map(|(_, p)| p.spot()).collect::<Vec<Place>>();
        let copies = g.len();
        let each = triangles(core);
        let bytes = geometry_bytes(core, each);
        let together = bytes.saturating_mul(copies as u64);
        // pack::crowds splits a mirrored set by handedness, even under one parent.
        let draws = if crowds {
            let first = g[0].1.spot()[6].is_sign_negative();
            1 + u64::from(g.iter().skip(1).any(|(_, p)| p.spot()[6].is_sign_negative() != first))
        } else {
            copies as u64
        };
        // A separate mesh needs accessors and buffer views. The only group
        // replaces the joined draw, otherwise keep room for the joined mesh.
        let extra = draws - u64::from(single);
        let records = copies as u64 * if crowds { 40 } else { 120 };
        let apart = bytes.saturating_add(records + if single { 0 } else { 1024 });
        let one_mesh = copies > 1 && match share {
            Share::Off => false,
            Share::All => true,
            Share::Auto => (crowds || each * (copies - 1) as f64 >= SAVED)
                && apart.saturating_add((extra * BYTES_PER_DRAW).min(HEAVY)) <= together,
        };
        estimate.joined_geometry_bytes = estimate.joined_geometry_bytes.saturating_add(together);
        estimate.geometry_bytes = estimate.geometry_bytes.saturating_add(if one_mesh { apart } else { together });
        estimate.shared_groups += usize::from(one_mesh);
        estimate.joined_groups += usize::from(copies > 1 && !one_mesh);
        if one_mesh {
            estimate.draws += draws;
            shared.push(((**core).clone(), places()));
        } else if copies >= JOINED && share != Share::Off {
            joined.push((g[0].0, json!({"op": "placed", "inner": **core, "places": places()})));
        } else {
            joined.extend(g.iter().map(|(i, p)| (*i, p.recipe())));
        }
    }
    estimate.draws += u64::from(!joined.is_empty());
    // in the order of the script
    joined.sort_by_key(|(i, _)| *i);
    Plan { joined: joined.into_iter().map(|(_, r)| r).collect(), shared }
}

/// 32 bytes per vertex (position, normal, UV), three u32 indices per triangle.
/// Boxes split corners per face, cylinders split their caps, smooth surfaces
/// need roughly one vertex per two triangles. Booleans and bevels are estimates.
fn geometry_bytes(mut v: &Value, triangles: f64) -> u64 {
    while v["op"] == "transform" {
        v = &v["inner"];
    }
    let vertices = match v["op"].as_str() {
        // Imports and generated assets already carry the final indexed mesh.
        Some("file") => v[crate::places::MESH_COUNTS][0].as_f64().unwrap_or(0.0),
        Some("raw_mesh") => v["mesh"]["positions"].as_array().map_or(0, Vec::len) as f64,
        Some("box") => 2.0 * triangles,
        Some("cylinder") => triangles + 4.0,
        Some("sphere") => (v["segs"].as_f64().unwrap_or(32.0) + 1.0)
            * ((v["segs"].as_f64().unwrap_or(32.0) / 2.0).floor().max(4.0) - 1.0) + 2.0,
        _ => triangles * 0.5,
    };
    (vertices * 32.0 + triangles * 12.0) as u64
}

/// The nodes that show mesh `id` at every place, in one command.
pub(crate) fn nodes(id: &str, parent: &str, pivot: [f64; 3], places: &[Place]) -> Value {
    let ops: Vec<Value> = places
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let mut n = json!({"op": "create_node", "id": format!("{id}_{i}"), "parent": parent, "mesh_id": id,
                "translation": [neat(p[0] - pivot[0]), neat(p[1] - pivot[1]), neat(p[2] - pivot[2])]});
            if p[3..6].iter().any(|a| *a != 0.0) {
                n["rotation"] = [p[3], p[4], p[5]].map(|a| format!("{a} deg")).to_vec().into();
            }
            if p[6..].iter().any(|s| *s != 1.0) {
                n["scale"] = json!(p[6..]);
            }
            n
        })
        .collect();
    json!({"op": "batch", "ops": ops})
}

/// About how many triangles a recipe makes.
fn triangles(v: &Value) -> f64 {
    let n = |k: &str, or: f64| v[k].as_f64().unwrap_or(or);
    let list = |k: &str| v[k].as_array().map_or(0, Vec::len) as f64;
    let inner = || {
        ["inner", "lhs", "rhs"].iter().map(|k| &v[*k]).chain(v["ops"].as_array().into_iter().flatten())
            .filter(|v| v.is_object())
            .map(triangles)
            .sum::<f64>()
    };
    match v["op"].as_str().unwrap_or_default() {
        "file" => v[crate::places::MESH_COUNTS][1].as_f64().unwrap_or(0.0),
        "raw_mesh" => v["mesh"]["indices"].as_array().map_or(0, Vec::len) as f64,
        "box" => {
            let s = v["segs"][0].as_f64().unwrap_or(1.0);
            12.0 * s * s
        }
        "cylinder" | "cone" => 4.0 * n("segs", 32.0),
        "sphere" => {
            let sides = n("segs", 32.0);
            2.0 * sides.max(6.0) * ((sides / 2.0).floor().max(4.0) - 1.0)
        }
        "torus" => 2.0 * n("maj_segs", 48.0) * n("min_segs", 12.0),
        "lathe" => 2.0 * n("segs", 32.0) * list("profile"),
        "tube" => 2.0 * n("radial_segs", 12.0) * list("path"),
        // about four rings for every point of the line
        "sweep_profile" => 8.0 * list("profile") * list("path"),
        "outline_solid" if n("edge", 0.0) > 0.0 => 160.0 * list("corners"),
        "outline_solid" => 12.0 * list("corners"),
        "bevel" => {
            let s = n("segments", 1.0);
            inner() * (1.0 + 2.0 * s) + 8.0 * s * s
        }
        "edit" => {
            let of = v["of"].as_array().into_iter().flatten();
            let start = of.map(|s| triangles(&s["shape"])).sum::<f64>() + 12.0 * list("steps");
            // four times the faces for every level
            let times = v["steps"].as_array().into_iter().flatten().filter_map(|s| s["do"]["subdivide"].as_f64()).sum::<f64>();
            start * 4f64.powf(times)
        }
        _ => inner(),
    }
}
