//! Lights and cameras: things a node can carry besides a mesh.

use serde::{Deserialize, Serialize};

fn far() -> f64 {
    1000.0
}
fn near() -> f64 {
    0.05
}

/// A light as glTF (`KHR_lights_punctual`) keeps it. It shines along the node's -z.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LightDef {
    /// `point`, `spot` or `directional`.
    pub kind: String,
    /// Linear 0..1.
    pub color: [f64; 3],
    /// Candela for point and spot, lux for directional.
    pub intensity: f64,
    /// Meters; none means it never ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<f64>,
    /// Half angles of a spot, in radians.
    #[serde(default)]
    pub inner: f64,
    #[serde(default)]
    pub outer: f64,
}

/// A perspective camera. It looks along the node's -z with +y up.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CameraDef {
    /// Vertical field of view in radians.
    pub yfov: f64,
    #[serde(default = "near")]
    pub near: f64,
    #[serde(default = "far")]
    pub far: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Attachment {
    Light(LightDef),
    Camera(CameraDef),
}

impl Attachment {
    /// What is wrong with the numbers, if anything.
    pub fn problem(&self) -> Option<String> {
        match self {
            Attachment::Light(l) => {
                let half = std::f64::consts::FRAC_PI_2;
                if !["point", "spot", "directional"].contains(&l.kind.as_str()) {
                    Some(format!("light kind '{}' should be point, spot or directional", l.kind))
                } else if l.color.iter().any(|c| !(0.0..=1.0).contains(c)) {
                    Some("a light color has three numbers from 0 to 1".into())
                } else if !l.intensity.is_finite() || l.intensity < 0.0 {
                    Some("a light intensity can't be negative".into())
                } else if l.range.is_some_and(|r| !r.is_finite() || r <= 0.0) {
                    Some("a light range must be more than zero, or left out".into())
                } else if l.kind == "spot" && !(l.inner >= 0.0 && l.inner < l.outer && l.outer <= half) {
                    Some("a spot needs 0 <= inner < outer <= pi/2 (half angles in radians)".into())
                } else {
                    None
                }
            }
            Attachment::Camera(c) => {
                if !(c.yfov > 0.0 && c.yfov < std::f64::consts::PI) {
                    Some("a camera's yfov must be between 0 and pi radians".into())
                } else if !(c.near > 0.0 && c.far > c.near && c.far.is_finite()) {
                    Some("a camera needs 0 < near < far".into())
                } else {
                    None
                }
            }
        }
    }
}
