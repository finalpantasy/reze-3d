use crate::ids::{ClipId, PartId, SkelId};
use crate::units::{axis_angle_to_quat, ScalarInput};
use serde::{Deserialize, Serialize};

pub const SCENE_SCHEMA_V1: &str = "reze-scene/v1";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeDef {
    pub id: String,
    pub handle: PartId,
    pub parent: Option<String>,
    pub pivot: [f64; 3],
    pub translation: [f64; 3],
    /// Unit quaternion [x, y, z, w].
    pub rotation: [f64; 4],
    pub scale: [f64; 3],
    pub mesh_id: Option<String>,
    pub material_override: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skin_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JointDef {
    pub name: String,
    pub parent_index: Option<usize>,
    pub translation: [f64; 3],
    pub rotation: [f64; 4],
    pub scale: [f64; 3],
    pub inverse_bind_matrix: [f32; 16],
    /// A first joint that hangs on this node and goes where it goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_node: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkeletonDef {
    pub id: String,
    pub handle: SkelId,
    pub joints: Vec<JointDef>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipPath {
    Translation,
    Rotation,
    Scale,
    AxisAngle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ClipInterpolation {
    Linear,
    Step,
}

impl Default for ClipInterpolation {
    fn default() -> Self {
        ClipInterpolation::Linear
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "ClipKeyframeWire")]
pub struct ClipKeyframe {
    pub time_s: f64,
    /// 3 elements for translation/scale, 4 elements [x, y, z, w] for rotation or [ax, ay, az, angle_rad] for axis_angle.
    pub value: Vec<f64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum ClipKeyframeWire {
    Values {
        time_s: f64,
        value: Vec<f64>,
    },
    AxisAngle {
        time_s: f64,
        axis: [f64; 3],
        angle: ScalarInput,
    },
}

impl From<ClipKeyframeWire> for ClipKeyframe {
    fn from(w: ClipKeyframeWire) -> Self {
        match w {
            ClipKeyframeWire::Values { time_s, value } => ClipKeyframe { time_s, value },
            ClipKeyframeWire::AxisAngle {
                time_s,
                axis,
                angle,
            } => {
                let rad = angle.as_angle_rad().unwrap_or(f64::NAN);
                ClipKeyframe {
                    time_s,
                    value: vec![axis[0], axis[1], axis[2], rad],
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "ClipTrackWire")]
pub struct ClipTrack {
    pub node_id: String,
    pub path: ClipPath,
    #[serde(default)]
    pub interpolation: ClipInterpolation,
    pub keyframes: Vec<ClipKeyframe>,
}

#[derive(Deserialize)]
struct ClipTrackWire {
    node_id: String,
    path: ClipPath,
    #[serde(default)]
    interpolation: ClipInterpolation,
    keyframes: Vec<ClipKeyframeWire>,
}

impl TryFrom<ClipTrackWire> for ClipTrack {
    type Error = String;

    /// On a rotation track a key written as axis and angle becomes the quaternion it means.
    fn try_from(w: ClipTrackWire) -> Result<Self, String> {
        let turning = w.path == ClipPath::Rotation;
        let key = |k: ClipKeyframeWire| {
            let spun = matches!(k, ClipKeyframeWire::AxisAngle { .. });
            let mut k = ClipKeyframe::from(k);
            if turning && spun {
                let q = axis_angle_to_quat([k.value[0], k.value[1], k.value[2]], k.value[3]);
                let q = q.map_err(|e| {
                    format!("rotation key at {} s needs an axis and an angle: {}", k.time_s, e.message)
                })?;
                k.value = q.to_vec();
            }
            Ok(k)
        };
        Ok(ClipTrack {
            keyframes: w.keyframes.into_iter().map(key).collect::<Result<_, String>>()?,
            node_id: w.node_id,
            path: w.path,
            interpolation: w.interpolation,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClipDef {
    pub id: String,
    pub handle: ClipId,
    pub duration_s: f64,
    pub tracks: Vec<ClipTrack>,
}
