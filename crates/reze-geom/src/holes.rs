//! Many cuts into one heavy body, one after the other, made as one.
//!
//! Every cut reads the whole body, so 24 holes one by one would read it 24 times. Cutters that
//! stay clear of each other cut the same shape together as in turns.

use crate::{csg, eval_inner, memo, ops::merge_meshes};
use rayon::prelude::*;
use reze_ops::{BooleanOp, GeomOp};
use reze_types::{MeshData, RezeResult};
use std::time::Instant;

/// Below this a body is cut one step at a time, as it always was.
const HEAVY: usize = 100_000;

type Made = RezeResult<MeshData>;

fn cut_from(op: &GeomOp) -> Option<(&GeomOp, &GeomOp)> {
    match op {
        GeomOp::Boolean { kind: BooleanOp::Difference, lhs, rhs } => Some((lhs, rhs)),
        _ => None,
    }
}

/// Is this a cut into the result of another one?
pub(crate) fn is_chain(op: &GeomOp) -> bool {
    cut_from(op).is_some_and(|(lhs, _)| cut_from(lhs).is_some())
}

/// Makes such a chain. `step` makes one cut out of its two finished sides.
pub(crate) fn chain(op: &GeomOp, warnings: &mut Vec<String>, step: fn(&GeomOp, Made, Made) -> Made) -> Made {
    let start = Instant::now();
    // from the last cut to the first that is not remembered
    let (mut cuts, mut body, mut found) = (vec![op], op, None);
    while let Some((lhs, _)) = cut_from(body) {
        body = lhs;
        if cut_from(body).is_none() {
            break;
        }
        found = memo::recall(body);
        if found.is_some() {
            break;
        }
        cuts.push(body);
    }
    cuts.reverse();
    let make = |op: &GeomOp| {
        let mut notes = Vec::new();
        (eval_inner(op, &mut notes), notes)
    };
    let (first, cutters): (_, Vec<_>) = rayon::join(
        || found.map_or_else(|| make(body), |(mesh, notes)| (Ok(mesh), notes)),
        || cuts.par_iter().map(|c| make(cut_from(c).unwrap().1)).collect(),
    );
    let (mut made, mut notes) = first;

    if made.as_ref().is_ok_and(|m| m.indices.len() >= HEAVY) {
        let all: Option<Vec<&MeshData>> = cutters.iter().map(|c| c.0.as_ref().ok()).collect();
        if let Some(done) = all.and_then(|all| together(made.as_ref().unwrap(), &all)) {
            cutters.into_iter().for_each(|c| notes.extend(c.1));
            warnings.append(&mut notes);
            return Ok(done);
        }
    }
    let last = cuts.len() - 1;
    for (i, (cut, (cutter, more))) in cuts.iter().zip(cutters).enumerate() {
        made = step(cut, made, cutter);
        notes.extend(more);
        if let (Ok(mesh), true) = (&made, i < last) {
            memo::keep(cut, mesh, &notes, start.elapsed());
        }
    }
    warnings.append(&mut notes);
    made
}

/// One cut for every run of cutters that stay clear of each other.
fn together(body: &MeshData, cutters: &[&MeshData]) -> Option<MeshData> {
    let boxes: Vec<_> = cutters.iter().map(|m| m.bounds()).collect();
    let far = [body.bounds()].iter().chain(&boxes).flat_map(|b| [b.0, b.1]).flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    let gap = far * 1e-5;
    let clear = |a: usize, b: usize| (0..3).any(|k| boxes[a].0[k] > boxes[b].1[k] + gap || boxes[b].0[k] > boxes[a].1[k] + gap);
    let mut runs: Vec<Vec<usize>> = Vec::new();
    for i in 0..cutters.len() {
        match runs.last_mut() {
            Some(run) if run.iter().all(|&j| clear(i, j)) => run.push(i),
            _ => runs.push(vec![i]),
        }
    }
    if runs.len() == cutters.len() {
        return None;
    }
    let mut made: Option<MeshData> = None;
    for run in runs {
        // each one must be fit to cut with on its own: two wrongs could make a right
        if run.iter().any(|&i| cutters[i].signed_volume() <= 0.0) {
            return None;
        }
        let parts: Vec<MeshData> = run.iter().map(|&i| cutters[i].clone()).collect();
        let tool = merge_meshes(&parts).ok()?;
        made = Some(csg::boolean_csg(BooleanOp::Difference, made.as_ref().unwrap_or(body), &tool).ok()?);
    }
    made
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{from_value, json, Value};

    fn made(op: &Value) -> MeshData {
        eval_inner(&from_value(op.clone()).unwrap(), &mut Vec::new()).unwrap()
    }

    fn rod(r: f64, x: f64, z: f64) -> Value {
        json!({"op": "transform", "translation": [x, -1.5, z], "inner": {"op": "cylinder", "r": r, "h": 3.0, "segs": 16}})
    }

    /// Cuts `rods` out of a ball one by one, both as a chain and step by step.
    fn same_as_in_turns(segs: u32, rods: &[Value]) -> [MeshData; 2] {
        let ball = json!({"op": "sphere", "r": 1.0, "segs": segs});
        let chain = rods.iter().fold(ball.clone(), |body, r| json!({"op": "boolean", "kind": "difference", "lhs": body, "rhs": r}));
        let steps = rods.iter().fold(made(&ball), |body, r| csg::boolean_csg(BooleanOp::Difference, &body, &made(r)).unwrap());
        let one = made(&chain);
        assert!(csg::is_closed(&one));
        let (v, w) = (one.signed_volume() as f64, steps.signed_volume() as f64);
        assert!((v - w).abs() < 2e-6 * w, "{v} is not {w}");
        let (a, b) = (one.indices.len() as f64, steps.indices.len() as f64);
        assert!((a - b).abs() < 2e-3 * b, "{a} triangles, {b} in turns");
        [one, steps]
    }

    #[test]
    fn holes_in_a_heavy_body_come_out_as_in_turns() {
        let round = |n: u32| (0..n).map(|i| (i as f64 * std::f64::consts::TAU / n as f64).sin_cos()).collect::<Vec<_>>();
        let apart: Vec<Value> = round(6).iter().map(|(s, c)| rod(0.05, 0.6 * c, 0.6 * s)).collect();
        same_as_in_turns(400, &apart);
        // every second one runs into its neighbor
        let mut mixed = apart.clone();
        mixed.insert(1, rod(0.06, 0.55, 0.05));
        same_as_in_turns(400, &mixed);
    }

    #[test]
    fn holes_in_a_light_body_are_made_as_ever() {
        let [chain, steps] = same_as_in_turns(40, &[rod(0.05, 0.5, 0.0), rod(0.05, -0.5, 0.0), rod(0.05, 0.0, 0.0)]);
        assert!(chain == steps);
    }
}
