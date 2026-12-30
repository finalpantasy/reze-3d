//! Multiple geometric questions over one set of world-space triangles.
//! A batch names the parts listed by make. Single measurements also accept aliases.

use super::{clearance, nearest, selected_parts, Aabb, GapTarget, Part, Relation};
use glam::DVec3;
use reze_scene::SceneStore;
use serde_json::{json, Value};
use std::collections::HashSet;

pub(crate) const LIMIT: usize = 16;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Query<'a> {
    Part(&'a str),
    Gap(&'a str, &'a str),
    At(DVec3),
}

fn parse(item: &Value) -> Result<Query<'_>, &'static str> {
    fn name(v: &Value) -> Result<&str, &'static str> {
        v.as_str().filter(|s| !s.trim().is_empty()).ok_or("expected a nonempty part name")
    }
    let form = "give exactly one of part, gap or at";
    let fields = item.as_object().filter(|obj| obj.len() == 1).ok_or(form)?;
    if let Some(part) = fields.get("part") {
        return Ok(Query::Part(name(part)?));
    }
    if let Some(gap) = fields.get("gap") {
        let pair = gap.as_array().filter(|p| p.len() == 2).ok_or("gap needs two part names")?;
        return Ok(Query::Gap(name(&pair[0])?, name(&pair[1])?));
    }
    if let Some(at) = fields.get("at") {
        let why = "at needs three finite numbers in meters";
        let xyz = at.as_array().filter(|p| p.len() == 3).ok_or(why)?;
        let v = |i: usize| xyz[i].as_f64().filter(|x| x.is_finite()).ok_or(why);
        return Ok(Query::At(DVec3::new(v(0)?, v(1)?, v(2)?)));
    }
    Err(form)
}

pub(crate) fn read(args: &Value) -> Result<Vec<Query<'_>>, String> {
    if args.as_object().is_some_and(|fields| fields.keys().any(|k| k != "queries" && k != "model")) {
        return Err("queries can only be combined with model. Put part, gap and at inside queries.".into());
    }
    let items = args["queries"].as_array().filter(|q| (1..=LIMIT).contains(&q.len()))
        .ok_or_else(|| format!("queries needs 1 to {LIMIT} measurements"))?;
    items.iter().enumerate().map(|(i, item)| parse(item).map_err(|why| format!("query {}: {why}", i + 1))).collect()
}

pub(crate) fn answer(
    store: &SceneStore, queries: &[Query<'_>], shapes: Option<&crate::changes::Shapes>,
) -> Result<Value, String> {
    let mut names = HashSet::new();
    let mut all = false;
    for q in queries {
        match *q {
            Query::Part(name) => {
                if shapes.is_none_or(|s| !s.contains_key(name)) {
                    names.insert(name);
                }
            }
            Query::Gap(a, b) => { names.extend([a, b]); }
            Query::At(_) => all = true,
        }
    }
    let parts = if all || !names.is_empty() {
        selected_parts(store, |name| all || names.contains(name))
    } else {
        Vec::new()
    };
    answers(queries, |q, target| {
        if let Query::Part(name) = *q {
            if let Some((bounds, count)) = super::built_bounds(shapes, name) {
                return part_row(name, bounds, super::part_pivot(store, name), count);
            }
        }
        row(&parts, q, target)
    })
}

fn answers(
    queries: &[Query<'_>],
    mut ask: impl FnMut(&Query<'_>, &mut Option<GapTarget>) -> Result<Value, String>,
) -> Result<Value, String> {
    // Finish one target at a time. Only small results are held for later
    // queries, never a second copy of every part's search structure.
    let mut pending = vec![None; queries.len()];
    let mut rows: Vec<Value> = Vec::with_capacity(queries.len());
    for (i, q) in queries.iter().enumerate() {
        if let Some(j) = queries[..i].iter().position(|old| old == q) {
            rows.push(rows[j].clone());
            continue;
        }
        let cached = pending[i].take();
        let result = cached.unwrap_or_else(|| {
            let mut target = None;
            let result = ask(q, &mut target);
            if let (Ok(_), Query::Gap(_, b)) = (&result, *q) {
                for j in i + 1..queries.len() {
                    if matches!(queries[j], Query::Gap(_, other) if other == b)
                        && !queries[..j].contains(&queries[j])
                    {
                        let next = ask(&queries[j], &mut target);
                        let failed = next.is_err();
                        pending[j] = Some(next);
                        if failed {
                            break;
                        }
                    }
                }
            }
            result
        });
        // Surface the first error in request order, even for a precomputed gap.
        rows.push(result.map_err(|why| format!("query {}: {why}", i + 1))?);
    }
    Ok(json!({"unit":"m", "results":rows}))
}

fn part_row(name: &str, b: Aabb, pivot: DVec3, count: usize) -> Result<Value, String> {
    if count == 0 {
        return Err(format!("no triangles for part '{name}'. Use a part name listed by make."));
    }
    let size = b.hi - b.lo;
    if !size.is_finite() || !pivot.is_finite() {
        return Err("no finite measurement for this geometry".into());
    }
    Ok(json!({"part":name, "size":size.to_array(), "min":b.lo.to_array(), "max":b.hi.to_array(),
        "pivot":pivot.to_array(), "triangles":count}))
}

fn row(parts: &[Part], query: &Query<'_>, target: &mut Option<GapTarget>) -> Result<Value, String> {
    let find = |name: &str| {
        parts.iter().find(|p| p.name == name && !p.tris.is_empty())
            .ok_or_else(|| format!("no triangles for part '{name}'. Use a part name listed by make."))
    };
    let invalid = "no finite measurement for this geometry";
    Ok(match *query {
        Query::Part(name) => {
            let p = find(name)?;
            return part_row(name, Aabb::of(&p.tris), p.pivot, p.tris.len());
        }
        Query::Gap(a, b) => {
            let (d, p, q, relation) = clearance(find(a)?, find(b)?, target);
            if !d.is_finite() || !p.is_finite() || !q.is_finite() {
                return Err(invalid.into());
            }
            let state = match relation {
                Relation::TouchOrCross => "touch_or_cross",
                Relation::FirstInside => "first_inside_second",
                Relation::SecondInside => "second_inside_first",
                Relation::Apart => "apart",
            };
            json!({"gap":[a,b], "distance":d, "from":p.to_array(), "to":q.to_array(), "relation":state})
        }
        Query::At(p) => {
            let hits = nearest(parts, p);
            if hits.is_empty() || hits.iter().any(|h| !h.distance.is_finite() || !h.near.is_finite()) {
                return Err(invalid.into());
            }
            let rows: Vec<_> = hits.iter().map(|h| json!({
                "part":h.name, "inside":h.inside, "distance":h.distance, "near":h.near.to_array()
            })).collect();
            json!({"at":p.to_array(), "hits":rows})
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_keeps_the_distance_before_text_rounding() {
        let face = |name: &str, z: f64| {
            let offset = DVec3::Z * z;
            Part { name: name.to_owned(), pivot: offset, tris: vec![[offset, offset + DVec3::X, offset + DVec3::Y]] }
        };
        let parts = [face("front", 0.0), face("back", 0.00002)];
        let result = row(&parts, &Query::Gap("front", "back"), &mut None).unwrap();
        assert!((result["distance"].as_f64().unwrap() - 0.00002).abs() < 1e-12);
        assert_ne!(result["relation"], "touch_or_cross");
    }

    fn strip(name: &str, z: f64, count: usize) -> Part {
        let tris = (0..count).rev().map(|i| {
            let p = DVec3::new(2.0 * i as f64, 0.0, z);
            [p, p + DVec3::X, p + DVec3::Y]
        }).collect();
        Part { name: name.to_owned(), tris, pivot: DVec3::ZERO }
    }

    #[test]
    fn interleaved_gaps_share_only_the_right_target_and_keep_every_witness() {
        let parts = [
            strip("base", 0., 257), strip("lid", 0.125, 65), strip("stop", 0., 33), strip("pin", 2., 1),
        ];
        let queries = [
            Query::Gap("lid", "base"), Query::Part("base"), Query::Gap("base", "lid"),
            Query::Gap("stop", "base"), Query::At(DVec3::new(0.25, 0.25, 0.5)),
            Query::Gap("pin", "base"), Query::Gap("pin", "lid"), Query::Gap("lid", "base"),
        ];
        let expected: Vec<_> = queries.iter().map(|q| row(&parts, q, &mut None).unwrap()).collect();
        let (mut builds, mut visits) = (0usize, 0usize);
        let answer = answers(&queries, |q, target| {
            if matches!(q, Query::Gap(_, _)) {
                builds += usize::from(target.is_none());
                visits += 1;
            }
            row(&parts, q, target)
        }).unwrap();
        assert_eq!(answer["results"], json!(expected));
        assert_eq!((builds, visits), (2, 5));
    }

    #[test]
    fn an_earlier_error_wins_over_a_later_gap_for_the_first_target() {
        let parts = [strip("base", 0., 33), strip("lid", 0.125, 1)];
        let queries = [Query::Gap("lid", "base"), Query::Part("missing"), Query::Gap("lost", "base")];
        let why = answers(&queries, |q, target| row(&parts, q, target)).unwrap_err();
        assert!(why.starts_with("query 2:") && why.contains("missing"), "{why}");
    }

    #[test]
    #[ignore = "paired CPU timings, run in release mode with --ignored --nocapture"]
    fn shared_target_paired_timings() {
        let mut parts = vec![strip("body", 0.0, 32_768)];
        for i in 0..LIMIT {
            parts.push(strip(&format!("pin{i}"), (i + 1) as f64 / 128.0, 1));
        }
        let queries: Vec<_> = parts[1..].iter().map(|p| Query::Gap(&p.name, "body")).collect();
        let run = |reuse: bool| answers(&queries, |q, target| {
            if !reuse {
                *target = None;
            }
            row(&parts, q, target)
        }).unwrap();
        assert_eq!(run(false), run(true));
        for i in 0..5 {
            for reuse in [i % 2 == 0, i % 2 != 0] {
                let start = std::time::Instant::now();
                std::hint::black_box(run(reuse));
                eprintln!("reuse {reuse}, {LIMIT} gaps, {:?}", start.elapsed());
            }
        }
    }
}
