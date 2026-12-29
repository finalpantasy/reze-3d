//! Smooth bodies: `skin`, `panel` and `shell`. All lengths are plain meters, angles are not used.

use serde::{Deserialize, Serialize};

use crate::GeomOp;

/// A closed outline drawn in its own x/y plane, facing its own +z.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Outline {
    /// Superellipse: `n` 2 is an ellipse, higher is squarer.
    Oval { w: f64, h: f64, n: f64 },
    /// `[x, y, radius]` per corner, anticlockwise. Radius 0 everywhere along a corner is a crease.
    /// `bow` crowns the sides outward by that share of their length. `half` lists x >= 0 only,
    /// bottom to top, and mirrors it.
    Corners {
        corners: Vec<[f64; 3]>,
        #[serde(default)]
        bow: f64,
        #[serde(default)]
        half: bool,
    },
    /// NACA 4-digit section, nose toward -x, quarter chord on the origin.
    Airfoil { code: String, chord: f64 },
    /// Part of the way from `a` to `b`.
    Between { a: Box<Outline>, b: Box<Outline>, share: f64 },
}

fn no_move() -> [f64; 12] {
    [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0.]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub shape: Outline,
    /// Row-major 3x4 placement.
    #[serde(default = "no_move")]
    pub place: [f64; 12],
    /// The surface may turn a hard corner along this section.
    #[serde(default)]
    pub crease: bool,
}

fn shut(open: &[bool; 2]) -> bool {
    *open == [false; 2]
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkinOp {
    pub sections: Vec<Section>,
    /// How far a rounded end bulges past the first and last section; 0 is a flat end.
    #[serde(default)]
    pub ends: [f64; 2],
    /// Ends that become a mouth when `shell` hollows the body; flat until then.
    #[serde(default, skip_serializing_if = "shut")]
    pub open: [bool; 2],
    /// Leaves the open ends without a cap; only `shell` asks for this.
    /// Written out all the same, so a stored copy of the capped body is never taken for it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bare: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelPart {
    /// The loose panel.
    Panel,
    /// The body with the matching hole.
    Opening,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PanelOp {
    pub inner: Box<GeomOp>,
    /// Pressed onto the side of the body it faces away from.
    pub outline: Section,
    pub gap: f64,
    pub depth: f64,
    pub part: PanelPart,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellOp {
    pub inner: Box<GeomOp>,
    pub thickness: f64,
}

/// The skin with open ends inside this shape, if nothing but moves and panels are in between.
/// `Err` when a cut or join already needed it to be solid.
pub fn open_skin(op: &mut GeomOp) -> Result<Option<&mut SkinOp>, ()> {
    match op {
        GeomOp::Skin(s) if s.open != [false; 2] => Ok(Some(s)),
        GeomOp::Transform { inner, .. } | GeomOp::ProjectUv { inner, .. } => open_skin(inner),
        GeomOp::Modify { inner, .. } | GeomOp::Placed { inner, .. } => open_skin(inner),
        GeomOp::Panel(p) => open_skin(&mut p.inner),
        GeomOp::Boolean { lhs, .. } => match open_skin(lhs) {
            Ok(None) => Ok(None),
            _ => Err(()),
        },
        _ => Ok(None),
    }
}
