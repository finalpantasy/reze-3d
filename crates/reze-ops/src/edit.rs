//! Local mesh editing: `{"op":"edit","of":[..],"steps":[..]}`. Lengths are meters, angles degrees.
//!
//! Steps run in order. `faces`, `edges` and `points` choose by rule, the others change what is
//! chosen. Every face carries a 16-bit tag in `mat_slots`: the low 6 bits say which look it has,
//! the high 10 bits are names given with `mark`.

use crate::geom_op::GeomOp;
use serde::{Deserialize, Serialize};

pub const PAINT_BITS: u16 = 0x3F;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditSource {
    pub shape: GeomOp,
    /// Look number for every face; leave out to keep what the shape carries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paint: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EditStep {
    /// Script line, for messages.
    #[serde(default)]
    pub line: u32,
    /// The file that line is in, when it is not the script itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(rename = "do")]
    pub act: Act,
}

/// Keep the faces with this look, or, for the base look, all faces not in `others`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OnlyLook {
    #[serde(default)]
    pub paint: Option<u16>,
    #[serde(default)]
    pub others: Vec<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Taper {
    Scale(f64),
    Draft(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CutAt {
    Count(u32),
    Share(f64),
    Distance(f64),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pick {
    Facing { dir: [f64; 3], angle: f64 },
    InBox { min: [f64; 3], max: [f64; 3] },
    InBall { at: [f64; 3], r: f64 },
    Within(Box<GeomOp>),
    Sharp { min: f64, max: f64 },
    Ridge,
    Groove,
    Open,
    All,
    Picked,
    Made,
    Longer(f64),
    Bigger(f64),
    Marked { name: String, bit: u8 },
    Painted { name: String, paints: Vec<u16> },
    Most { dir: [f64; 3], of: Box<Pick> },
    Largest { of: Box<Pick>, count: u32 },
    Flat { of: Box<Pick>, angle: f64 },
    Connected(Box<Pick>),
    Border(Box<Pick>),
    Between(Box<Pick>, Box<Pick>),
    Loop(Box<Pick>),
    EdgeRing(Box<Pick>),
    /// Faces with this many sides.
    Sided(u32),
    Every { of: Box<Pick>, n: u32 },
    Share { of: Box<Pick>, share: f64, seed: u32 },
    #[serde(rename = "edge_path")]
    Route(Box<Pick>, Box<Pick>),
    Grow { of: Box<Pick>, times: u32 },
    Shrink { of: Box<Pick>, times: u32 },
    And(Box<Pick>, Box<Pick>),
    Or(Box<Pick>, Box<Pick>),
    Not(Box<Pick>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    Faces(Pick),
    Edges(Pick),
    Points(Pick),
    Mark { name: String, bit: u8 },
    Push(f64),
    Inset { width: f64, each: bool },
    Extrude { by: f64, taper: Option<Taper>, each: bool },
    ExtrudeTo { by: [f64; 3], taper: Option<Taper> },
    Bevel { width: f64, steps: u32 },
    Bridge,
    CutPlane { at: [f64; 3], normal: [f64; 3] },
    Stamp { outline: Vec<[f64; 3]> },
    StampRect { at: [f64; 3], size: [f64; 2], corner: f64, count: [u32; 2], step: [f64; 2] },
    StampCircle { at: [f64; 3], r: f64, sides: u32 },
    LoopCut(CutAt),
    Divide(f64),
    Dissolve,
    Delete,
    Only { thickness: f64 },
    Fill,
    Move { by: [f64; 3], soft: f64 },
    Scale { by: [f64; 3], soft: f64 },
    Turn { axis: [f64; 3], angle: f64, soft: f64 },
    Flatten { dir: Option<[f64; 3]>, at: Option<f64> },
    Paint(u16),
    /// Look plus a fresh box projection with this many repeats per meter.
    Texture { paint: u16, per_meter: f64 },
    Weld(f64),
    CloseHoles { longest: Option<f64> },
    RemoveInner,
    FixFacing,
    DropSlivers,
    /// A line drawn on the chosen faces, from side to side.
    KnifePath { points: Vec<[f64; 3]> },
    /// How sharp chosen edges stay when subdivided: 0 round, 1 sharp.
    Crease(f64),
    /// Catmull-Clark on the whole shape, this many times.
    Subdivide(u32),
    Symmetrize { dir: [f64; 3], at: f64 },
    Spin { at: [f64; 3], axis: [f64; 3], angle: f64, steps: u32, rise: f64 },
    ExtrudeAlong { points: Vec<[f64; 3]>, end: f64 },
    Round { radius: Option<f64> },
    Poke(f64),
    Collapse,
    Smooth { strength: f64, times: u32 },
}

impl Pick {
    fn shapes<'a>(&'a self, out: &mut Vec<&'a GeomOp>) {
        match self {
            Pick::Within(s) => out.push(s),
            Pick::Most { of, .. }
            | Pick::Largest { of, .. }
            | Pick::Flat { of, .. }
            | Pick::Grow { of, .. }
            | Pick::Shrink { of, .. }
            | Pick::Connected(of)
            | Pick::Border(of)
            | Pick::Loop(of)
            | Pick::EdgeRing(of)
            | Pick::Every { of, .. }
            | Pick::Share { of, .. }
            | Pick::Not(of) => of.shapes(out),
            Pick::Route(a, b) | Pick::Between(a, b) | Pick::And(a, b) | Pick::Or(a, b) => {
                a.shapes(out);
                b.shapes(out);
            }
            _ => {}
        }
    }
}

/// Every shape an edit reads, for checks that walk the recipe.
pub fn edit_shapes<'a>(of: &'a [EditSource], steps: &'a [EditStep]) -> Vec<&'a GeomOp> {
    let mut out: Vec<&GeomOp> = of.iter().map(|s| &s.shape).collect();
    for s in steps {
        if let Act::Faces(p) | Act::Edges(p) | Act::Points(p) = &s.act {
            p.shapes(&mut out);
        }
    }
    out
}
