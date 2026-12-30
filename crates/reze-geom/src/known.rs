//! Geometry worked out early, for example to answer a script's question, and used again later.
//!
//! A finished shape is filed under a hash of its recipe. [`Known::recipe`] then swaps every part
//! of a larger recipe that is on file for the finished mesh, so nothing is built twice and the
//! result stays the same to the bit.

use crate::eval_inner;
use rayon::prelude::*;
use reze_ops::GeomOp;
use reze_types::{MeshData, RezeError, RezeResult};
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

type Key = (u64, u64);

#[derive(Default, Clone)]
pub struct Known(HashMap<Key, Entry>);

/// The mesh, and whether it was built without remarks. One with remarks is built again, so the
/// real build repeats them.
type Entry = (Arc<MeshData>, bool);

impl Known {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Meshes of these recipes, in order. New ones are built on all cores and filed.
    pub fn meshes(&mut self, recipes: &[&Value]) -> RezeResult<Vec<Arc<MeshData>>> {
        let keys: Vec<Key> = recipes.iter().map(|r| key(r)).collect();
        let mut todo: Vec<(Key, &Value)> = Vec::new();
        for (k, r) in keys.iter().zip(recipes) {
            if !self.0.contains_key(k) && !todo.iter().any(|t| t.0 == *k) {
                todo.push((*k, r));
            }
        }
        let ready = &*self;
        let made: Vec<RezeResult<(Key, Entry)>> = todo
            .into_par_iter()
            .with_max_len(1)
            .map(|(k, r)| {
                let mut notes = Vec::new();
                let mesh = eval_inner(&ready.recipe(r)?, &mut notes)?;
                Ok((k, (mesh.into(), notes.is_empty())))
            })
            .collect();
        for m in made {
            let (k, m) = m?;
            self.0.insert(k, m);
        }
        Ok(keys.iter().map(|k| self.0[k].0.clone()).collect())
    }

    /// The recipe with everything on file already filled in.
    pub fn recipe(&self, recipe: &Value) -> RezeResult<GeomOp> {
        let mut op = serde_json::from_value(recipe.clone())
            .map_err(|e| RezeError::parse(e.to_string()))?;
        self.fill(&mut op, recipe);
        Ok(op)
    }

    /// Swaps parts of `op`, which was read from `recipe`, for meshes on file.
    pub fn fill(&self, op: &mut GeomOp, recipe: &Value) {
        if self.0.is_empty() {
            return;
        }
        // a mesh the engine would refuse to take in is built again instead
        if let Some((mesh, _)) = self.0.get(&key(recipe)).filter(|m| m.1 && m.0.validate().is_ok()) {
            *op = GeomOp::RawMesh { mesh: (**mesh).clone() };
            return;
        }
        match op {
            GeomOp::Merge { ops } => {
                if let Some(list) = recipe["ops"].as_array() {
                    ops.iter_mut().zip(list).for_each(|(o, r)| self.fill(o, r));
                }
            }
            GeomOp::Boolean { lhs, rhs, .. } => {
                self.fill(lhs, &recipe["lhs"]);
                self.fill(rhs, &recipe["rhs"]);
            }
            GeomOp::SurfaceCards { inner, .. }
            | GeomOp::Transform { inner, .. }
            | GeomOp::Mirror { inner, .. }
            | GeomOp::ProjectUv { inner, .. }
            | GeomOp::Modify { inner, with: reze_ops::Modifier::TileUv { .. } }
            | GeomOp::Bevel { inner, .. }
            | GeomOp::FormulaWarp { inner, .. } => self.fill(inner, &recipe["inner"]),
            _ => {}
        }
    }
}

/// The mesh of a recipe; None if it builds with remarks or the engine would not take it in.
pub fn mesh_now(recipe: &Value) -> RezeResult<Option<MeshData>> {
    let op: GeomOp = serde_json::from_value(recipe.clone()).map_err(|e| RezeError::parse(e.to_string()))?;
    let mut notes = Vec::new();
    let mesh = eval_inner(&op, &mut notes)?;
    Ok((notes.is_empty() && mesh.validate().is_ok()).then_some(mesh))
}

fn key(v: &Value) -> Key {
    let mut a = DefaultHasher::new();
    let mut b = DefaultHasher::new();
    b.write_u8(1);
    let text = v.to_string();
    text.hash(&mut a);
    text.hash(&mut b);
    (a.finish(), b.finish())
}
