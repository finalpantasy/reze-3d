//! Imported shape keys are ordered by target index. Skin weights are unrelated.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Delta {
    pub name: String,
    pub positions: Vec<[f32; 3]>,
    pub normals: Vec<[f32; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Binding {
    pub node_id: String,
    pub weights: Vec<f32>,
    pub node_weights: Option<Vec<f32>>,
    pub tracks: Vec<WeightTrack>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeightTrack {
    pub clip: String,
    pub interpolation: String,
    pub times: Vec<f32>,
    /// Key-major, then target order. Cubic keys include incoming and outgoing slopes.
    pub values: Vec<f32>,
}
