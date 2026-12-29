//! `fuse(a, b, ...)`: solids that meet become one closed solid, with nothing left inside.

use std::rc::Rc;

use serde_json::{json, Value};

use super::{Bounds, Piece, Res, Run, Val, IDENTITY};

impl Run {
    pub(super) fn fuse_call(&mut self, v: Vec<Val>) -> Res<Val> {
        let mut solids: Vec<Piece> = Vec::new();
        // lights, cameras and mounting points are not solids: they stay as they are
        let mut out: Vec<Piece> = Vec::new();
        for x in v {
            let Val::Shape(s) = x else {
                return Err("fuse takes shapes, as in fuse(a, b) or (a + b) |> fuse()".into());
            };
            for p in s.iter() {
                if p.extra.is_some() {
                    out.push(p.clone());
                } else {
                    solids.push(p.clone());
                }
            }
        }
        if solids.is_empty() {
            return Err("fuse needs a solid, as in fuse(a, b) or (a + b) |> fuse()".into());
        }
        // only pieces whose boxes meet can be one; the others stay as they were
        let mut groups: Vec<(Vec<Bounds>, Vec<Piece>)> = Vec::new();
        for p in solids {
            let mine = p.bounds();
            let (near, far): (Vec<_>, Vec<_>) =
                groups.into_iter().partition(|g| g.0.iter().any(|b| b.meets(&mine)));
            groups = far;
            let (mut boxes, mut pieces) = (Vec::new(), Vec::new());
            for g in near {
                boxes.extend(g.0);
                pieces.extend(g.1);
            }
            boxes.push(mine);
            pieces.push(p);
            groups.push((boxes, pieces));
        }
        for (_, pieces) in groups {
            out.push(self.fuse_one(&pieces)?);
        }
        Ok(Val::Shape(out.into()))
    }

    /// One piece out of several. Faces keep their looks the way painted faces do: a number on
    /// each face, split into one mesh for each look at the end.
    fn fuse_one(&mut self, s: &[Piece]) -> Res<Piece> {
        let first = &s[0];
        if s.len() == 1 {
            return Ok(first.clone());
        }
        for p in s {
            let same_joint = match (&p.rig, &first.rig) {
                (Some(a), Some(b)) => a.same(b),
                (a, b) => a.is_none() && b.is_none(),
            };
            let why = if p.anim.is_some() {
                "a piece that moves; fuse first, then drop, drape or swing the result"
            } else if p.imported_rig.is_some() {
                "a rigged or animated import; use still() on it first"
            } else if p.open {
                "an open surface with holes; close it with close_holes() first, or keep it beside the rest with +"
            } else if p.thin {
                "thin sheets such as leaves or grass, which have no inside; keep them beside the rest with +"
            } else if !same_joint {
                "pieces on different joints of a file; drop the joints with still() first"
            } else if p.finish != first.finish {
                "pieces with different tints, baked detail or rig weights; give those to the result after fuse"
            } else {
                continue;
            };
            return Err(format!("fuse can't join {why}"));
        }
        let mixed = s.iter().any(|p| p.tags.is_some() || p.material != first.material);
        let mut tags: Vec<(u16, usize)> = Vec::new();
        let mut parts: Vec<Value> = Vec::with_capacity(s.len());
        for p in s {
            let mut recipe = p.recipe();
            if mixed {
                if let Some(t) = &p.tags {
                    for x in t.iter() {
                        if !tags.contains(x) {
                            tags.push(*x);
                        }
                    }
                } else {
                    let mut k = 0;
                    if let Some(m) = p.material {
                        k = self.look_number(m)?;
                        if !tags.contains(&(k, m)) {
                            tags.push((k, m));
                        }
                    }
                    recipe = json!({"op": "edit", "of": [{"shape": recipe, "paint": k}], "steps": []});
                }
            }
            parts.push(recipe);
        }
        // joined in pairs, so that many pieces do not nest too deep
        while parts.len() > 1 {
            let mut rest = parts.into_iter();
            let mut pairs = Vec::new();
            while let Some(a) = rest.next() {
                pairs.push(match rest.next() {
                    Some(b) => json!({"op": "boolean", "kind": "union", "lhs": a, "rhs": b}),
                    None => a,
                });
            }
            parts = pairs;
        }
        let mut size = first.bounds();
        for p in s {
            let b = p.bounds();
            for i in 0..3 {
                size.lo[i] = size.lo[i].min(b.lo[i]);
                size.hi[i] = size.hi[i].max(b.hi[i]);
            }
        }
        // an unpainted face must stay unpainted: then every look is split off by its number
        let material = if s.iter().any(|p| p.material.is_none()) { None } else { first.material };
        Ok(Piece {
            core: parts.remove(0).into(),
            place: IDENTITY,
            size,
            material,
            tags: (!tags.is_empty()).then(|| tags.into()),
            names: Rc::new(first.names.iter().filter(|n| s.iter().all(|p| p.names.contains(n))).cloned().collect()),
            frames: s.iter().map(|p| &p.frames).max_by_key(|f| f.len()).expect("has parts").clone(),
            ..first.clone()
        })
    }
}
