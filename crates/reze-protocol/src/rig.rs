//! The `rig` command: skin weights, shape keys and clip extras for creatures.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RigCmd {
    /// Bind every mesh of `nodes`, and of the nodes below them, to a skeleton.
    Skin {
        skeleton_id: String,
        nodes: Vec<String>,
        /// Where the bones run, in meters. Left out: from each joint to its children.
        #[serde(default)]
        bones: Vec<RigBone>,
        /// `[middle, parent, child]` joints that share a bend.
        #[serde(default)]
        bends: Vec<[String; 3]>,
        /// Cubes along the longest side of the body.
        #[serde(default = "detail")]
        detail: u32,
    },
    /// Captured glTF deltas and node-local samplers in source target order.
    ImportedMorphs {
        mesh_id: String,
        targets: Vec<reze_types::morph::Delta>,
        binding: reze_types::morph::Binding,
    },
    /// A shape key: where formulas of x, y, z move every point.
    Morph {
        name: String,
        nodes: Vec<String>,
        x: String,
        y: String,
        z: String,
    },
    /// Deterministic bone weight edits (`weight_paint`, `weight_smooth`, `weight_limit`, `weight_mirror`).
    WeightEdits {
        skeleton_id: String,
        nodes: Vec<String>,
        edits: Vec<serde_json::Value>,
    },
    /// Built-in procedural facial expression morph target (`smile`, `frown`, `blink`, `jaw_open`, `puff`).
    FaceShape {
        name: String,
        nodes: Vec<String>,
        preset: String,
        #[serde(default = "default_strength")]
        strength: f64,
    },
    /// Morph target built from a deformed mesh with identical vertex topology.
    Blendshape {
        name: String,
        nodes: Vec<String>,
        deformed_mesh: String,
    },
    /// Where the joints of a skeleton stood when its skin was drawn, for a file whose bones rest in
    /// another pose: one inverse bind matrix (column by column) for each joint, in their order.
    Binds {
        skeleton_id: String,
        inverse: Vec<[f64; 16]>,
    },
    /// A cable, hose or spring: its two ends stay on two parts, and what lies between gives.
    Flex {
        /// The name of the skeleton this makes.
        id: String,
        /// The part that bends, drawn in place.
        node: String,
        from: FlexEnd,
        to: FlexEnd,
        /// Give evenly along the straight line between the ends, as a spring does. Otherwise the
        /// ends keep their direction and the middle bends.
        #[serde(default)]
        even: bool,
    },
    /// How strong shape keys are over a clip, and how fast the ground goes by.
    Clip {
        clip_id: String,
        #[serde(default)]
        times: Vec<f64>,
        #[serde(default)]
        keys: Vec<RigKey>,
        #[serde(default)]
        ground_speed: Option<f64>,
        /// The clip plays once: how far the creature has moved at its end (x, y, z in meters) and
        /// turned left (degrees).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end: Option<[f64; 4]>,
        /// Hands and feet that hold on to something, for the checks of the finished file.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        contacts: Vec<RigContact>,
    },
}

/// One end of a `flex`: the part it stays on, and where, in meters as drawn.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FlexEnd {
    pub node: String,
    pub at: [f64; 3],
}

/// A place a joint has to stay at: the point `grip` of the creature as drawn, in meters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RigContact {
    pub joint: String,
    pub grip: [f64; 3],
    pub times: Vec<f64>,
    /// x, y, z and the turn x, y, z, w at each time; one entry when it does not move.
    pub path: Vec<[f64; 7]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RigBone {
    pub joint: String,
    pub from: [f64; 3],
    pub to: [f64; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RigKey {
    pub name: String,
    pub values: Vec<f64>,
}

fn detail() -> u32 {
    160
}

fn default_strength() -> f64 {
    1.0
}
