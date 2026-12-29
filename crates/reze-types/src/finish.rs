//! Data for the newer materials (`{"kind":"mat"}`) and for layers baked onto a mesh
//! (`{"kind":"finish"}`).

use serde::{Deserialize, Serialize};

fn one() -> f32 {
    1.0
}
fn front() -> String {
    "front".into()
}

/// wear, dirt, rust, wet, or a coat of another look, with a strength 0..1.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Layer {
    pub kind: String,
    #[serde(default = "one")]
    pub amount: f32,
    #[serde(default)]
    pub color: Option<[f32; 3]>,
    /// Where the layer goes; everywhere without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub coat: Option<Box<crate::mask::Coat>>,
}

/// Recipe hashes are made from this text, so a layer without a mask prints as it always has.
impl std::fmt::Debug for Layer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut s = f.debug_struct("Layer");
        s.field("kind", &self.kind).field("amount", &self.amount).field("color", &self.color);
        if let Some(coat) = &self.coat {
            s.field("coat", coat);
        }
        s.finish()
    }
}

/// Lettering (`text`) or a picture (`image`, a file path) projected onto one side of a mesh.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Mark {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub image: Option<String>,
    /// Text: capital height in metres. Picture: width in metres.
    pub size_m: f32,
    #[serde(default)]
    pub color: Option<[f32; 3]>,
    /// front, back, left, right, top or bottom.
    #[serde(default = "front")]
    pub side: String,
    /// Offset from the middle of that side, metres right and up.
    #[serde(default)]
    pub x_m: f32,
    #[serde(default)]
    pub y_m: f32,
}
