//! Modifiers and edit tools applied to a finished shape: `{"op":"modify","kind":..,"inner":..}`.

use crate::geom_op::GeomOp;
use reze_types::ScalarInput;
use serde::{Deserialize, Serialize};

fn one() -> u32 {
    1
}
fn ones() -> [f64; 2] {
    [1.0, 1.0]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Modifier {
    /// Copies along a curve through `points`; each copy's +z follows the curve.
    Along {
        points: Vec<[ScalarInput; 3]>,
        #[serde(default)]
        count: Option<u32>,
        #[serde(default)]
        spacing: Option<ScalarInput>,
        /// Pulls the curve onto this body; each copy's +y then faces away from it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<Box<GeomOp>>,
    },
    /// The shape's z = 0 lands on the first point and +z runs along the curve.
    BendAlong {
        points: Vec<[ScalarInput; 3]>,
        /// Lays the shape on this body from the first point to the last: y = 0 is the surface.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on: Option<Box<GeomOp>>,
        /// Degrees of lean at each point; the curve then is a `route`: smooth in curvature, up toward the sky.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        banks: Option<Vec<f64>>,
    },
    Ring { count: u32, radius: ScalarInput },
    Grid {
        count: [u32; 3],
        spacing: [ScalarInput; 3],
    },
    Scatter {
        on: Box<GeomOp>,
        count: u32,
        #[serde(default = "one")]
        seed: u32,
        #[serde(default = "ones")]
        scale: [f64; 2],
        #[serde(default)]
        tilt: ScalarInput,
    },
    Decimate {
        #[serde(default)]
        ratio: Option<f64>,
        #[serde(default)]
        triangles: Option<u32>,
    },
    Remesh { size: ScalarInput },
    Smooth {
        strength: f64,
        #[serde(default = "one")]
        times: u32,
    },
    Displace {
        amount: ScalarInput,
        size: ScalarInput,
        #[serde(default = "one")]
        seed: u32,
    },
    /// `divisions` control points per axis over `bounds` (default: the shape's box).
    Lattice {
        divisions: [u32; 3],
        moves: Vec<LatticeMove>,
        #[serde(default)]
        bounds: Option<[[f64; 3]; 2]>,
    },
    Shrinkwrap {
        onto: Box<GeomOp>,
        #[serde(default)]
        offset: ScalarInput,
    },
    /// Lays a flat detail on `onto`: its z is the height over the surface. `from` is the side
    /// (a unit axis), or zero to wrap it round the upright axis.
    WrapOn {
        onto: Box<GeomOp>,
        #[serde(default)]
        from: [f64; 3],
    },
    /// Keeps the side of the plane that `normal` points to, and caps the cut.
    Slice {
        point: [ScalarInput; 3],
        normal: [f64; 3],
    },
    Wireframe { thickness: ScalarInput },
    /// Repeat existing UV0 tiles. Integral counts keep wrapped seams periodic.
    TileUv {
        count: [u32; 2],
        #[serde(default)]
        offset: [f64; 2],
    },
    /// Picks triangles, then edits them in order.
    Faces {
        select: Select,
        #[serde(default)]
        edits: Vec<Edit>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LatticeMove {
    pub at: [u32; 3],
    pub by: [ScalarInput; 3],
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Select {
    Direction {
        toward: [f64; 3],
        #[serde(default)]
        angle: Option<ScalarInput>,
    },
    Inside {
        min: [ScalarInput; 3],
        max: [ScalarInput; 3],
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edit {
    Push(ScalarInput),
    Inset(ScalarInput),
    Extrude(ScalarInput),
}

impl Modifier {
    /// The second shape some modifiers read.
    pub fn other(&self) -> Option<&GeomOp> {
        match self {
            Modifier::Scatter { on, .. } => Some(on),
            Modifier::Along { on, .. } | Modifier::BendAlong { on, .. } => on.as_deref(),
            Modifier::Shrinkwrap { onto, .. } | Modifier::WrapOn { onto, .. } => Some(onto),
            _ => None,
        }
    }
}
