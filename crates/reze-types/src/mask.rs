//! Where paint goes: a mask gives every point of a surface a share from 0 to 1.
//!
//! Masks are formulas in space, not pictures, so they know nothing of the pattern layout: no
//! seams, no stretching, and as sharp as the texture they are baked into.

use crate::TextureRecipe;
use serde::{Deserialize, Serialize};
use std::fmt;

type V = [f32; 3];

/// Triangles of another part.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Tris {
    pub p: Vec<V>,
    pub t: Vec<[u32; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// One point, or a line through several.
    Points(Vec<V>),
    Part(Tris),
    /// The sharp outer edges of the painted shape itself.
    Edges,
    /// Its sharp inner corners.
    Hollows,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Path {
    /// Drawn over the surface from point to point.
    Points(Vec<V>),
    /// Where the plane `at` metres along `dir` meets the surface.
    Level { dir: V, at: f32 },
}

/// Lengths in metres, angles in degrees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mask {
    All,
    /// 0 up to `from` along `dir`, 1 from `to` on.
    Ramp { dir: V, from: f32, to: f32 },
    Facing { dir: V, angle: f32 },
    InBox { min: V, max: V },
    InBall { at: V, r: f32 },
    /// 1 at the target and inside a part, 0 at the reach.
    Near { to: Target, reach: f32 },
    /// Bent tighter than this radius; negative for hollows.
    Curved { radius: f32 },
    Noise { size: f32, share: f32, soft: f32, seed: u32 },
    Stripe { width: f32, path: Path, soft: f32, taper: f32, rough: f32 },
    Streaks { from: Vec<V>, length: f32, width: f32, seed: u32 },
    /// Hard flakes about `size` across, covering the share of the surface that `of` gives at each place.
    Chips { size: f32, of: Box<Mask>, seed: u32 },
    Spots { size: f32, gap: f32, of: Box<Mask>, least: f32, seed: u32 },
    /// Lettering centred on `at`, read against `dir`, with `up` upward.
    Letters { text: String, height: f32, at: V, dir: V, up: V, stencil: bool },
    /// A gray picture of a scan in the library, `map` of it, laid flat on the side that faces most
    /// that way: `size` metres wide, `turn` degrees round, shifted by `seed`. White is 1.
    Picture { scan: String, map: String, size: f32, turn: f32, seed: u32 },
    Any(Vec<Mask>),
    Both(Vec<Mask>),
    Not(Box<Mask>),
    Times(f32, Box<Mask>),
}

/// Holds a layer to a mask.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Coat {
    pub mask: Mask,
    /// From the mesh to the place where the mask was written: 3 rows of 4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<[f32; 12]>,
    /// The look laid on, for a layer of kind `coat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<Box<TextureRecipe>>,
    /// How far the coat stands proud; negative cuts in.
    #[serde(default)]
    pub depth_m: f32,
    /// How many marks were there before this coat and so lie under it.
    #[serde(default)]
    pub marks: usize,
}

/// Layer hashes include the debug text of nested looks. Keep it byte-for-byte
/// compatible for coats written before finishes could carry their own repeat.
struct CoatLook<'a>(&'a TextureRecipe);

impl fmt::Debug for CoatLook<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            TextureRecipe::Finish { base, repeat_m, layers, marks } => {
                let mut s = f.debug_struct("Finish");
                s.field("base", &CoatLook(base));
                if repeat_m.is_some() {
                    s.field("repeat_m", repeat_m);
                }
                s.field("layers", layers).field("marks", marks).finish()
            }
            TextureRecipe::Composite { base, decals, weathering } => f.debug_struct("Composite")
                .field("base", &CoatLook(base))
                .field("decals", decals)
                .field("weathering", weathering)
                .finish(),
            other => other.fmt(f),
        }
    }
}

impl fmt::Debug for Coat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { mask, frame, look, depth_m, marks } = self;
        f.debug_struct("Coat")
            .field("mask", mask)
            .field("frame", frame)
            .field("look", &look.as_deref().map(CoatLook))
            .field("depth_m", depth_m)
            .field("marks", marks)
            .finish()
    }
}
