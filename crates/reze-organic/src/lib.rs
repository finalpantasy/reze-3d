//! Shapes that grow instead of being machined: bodies that melt together, strokes pressed into
//! them, rocks, trees, grass and ferns. One JSON recipe in, one mesh out, the same every time.

mod atlas;
mod body;
mod field;
mod grid;
mod net;
mod plants;
mod tidy;
mod tree;

pub use body::{BlendRecipe, Item, Mode, ShapeSpec, StrokeKind};
pub use plants::{FernRecipe, GrassRecipe};
pub use tree::{TreeKind, TreePart, TreeRecipe};

use reze_types::{MeshData, RezeError, RezeResult};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Recipe {
    Blend(BlendRecipe),
    Tree(TreeRecipe),
    Grass(GrassRecipe),
    Fern(FernRecipe),
}

/// Builds the recipe under `"op": "organic"`.
pub fn build(recipe: &serde_json::Value) -> RezeResult<MeshData> {
    let recipe: Recipe = Recipe::deserialize(recipe)
        .map_err(|e| RezeError::invalid(format!("organic recipe: {e}")))?;
    match recipe {
        Recipe::Blend(r) => body::build(&r),
        Recipe::Tree(r) => tree::build(&r),
        Recipe::Grass(r) => plants::grass(&r),
        Recipe::Fern(r) => plants::fern(&r),
    }
}

/// Small repeatable random numbers.
pub(crate) struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5851_F42D_4C95_7F2D)
    }
    /// 0 to 1.
    pub fn unit(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut h = self.0;
        h = (h ^ (h >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h = (h ^ (h >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((h ^ (h >> 31)) >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}
