//! Times every cut in a command file: `cutbench FILE.jsonl` (from `reze make X.rz --emit FILE.jsonl`).
use reze_geom::{csg::boolean_csg, eval_geom_op};
use reze_ops::GeomOp;
use serde_json::Value;
use std::time::Instant;

fn cuts(v: &Value, out: &mut Vec<Value>) {
    match v {
        Value::Object(m) => {
            m.values().for_each(|x| cuts(x, out));
            if m.get("op").and_then(Value::as_str) == Some("boolean") {
                out.push(v.clone());
            }
        }
        Value::Array(a) => a.iter().for_each(|x| cuts(x, out)),
        _ => {}
    }
}

fn main() {
    let file = std::env::args().nth(1).expect("cutbench FILE.jsonl");
    let mut all = Vec::new();
    for line in std::fs::read_to_string(file).expect("the file can be read").lines() {
        if let Ok(v) = serde_json::from_str(line) {
            cuts(&v, &mut all);
        }
    }
    let (mut count, mut refused, mut triangles, mut total, mut worst) = (0, 0, 0, 0.0, 0.0f64);
    for v in all {
        let Ok(GeomOp::Boolean { kind, lhs, rhs }) = serde_json::from_value(v) else { continue };
        let (Ok((a, _)), Ok((b, _))) = (eval_geom_op(&lhs, true), eval_geom_op(&rhs, true)) else { continue };
        let mut best = f64::MAX;
        for turn in 0..7 {
            let start = Instant::now();
            let made = boolean_csg(kind, &a, &b);
            best = best.min(start.elapsed().as_secs_f64() * 1e3);
            if turn == 0 {
                match made {
                    Ok(m) => triangles += m.indices.len(),
                    Err(_) => refused += 1,
                }
            }
        }
        count += 1;
        total += best;
        worst = worst.max(best);
    }
    println!("{count} cuts, {refused} refused, {triangles} triangles out, {total:.1} ms (best of 7 each), slowest {worst:.1} ms");
}
