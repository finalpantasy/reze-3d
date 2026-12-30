//! `reze make --sheet`: one round of work on a model. The short answer says what changed since the
//! last round, what the check found that is new or gone, and where the picture sheet is.

use std::collections::BTreeMap;

use reze_check::{Finding, Report};
use reze_mcp::changes::{self, Shapes};
use reze_scene::SceneStore;
use serde_json::{json, Value};

/// Where to look from when `--views` does not say it: two corners, the sides and the top.
const VIEWS: &str = "35:20,215:20,0:5,90:5,180:5,35:70";
const SHOWN: usize = 6;

/// The picture that `--sheet` asks for.
pub struct Sheet {
    pub file: String,
    pub views: Option<String>,
    pub zoom: Option<String>,
    pub card: Option<String>,
}

impl Sheet {
    /// Draws the written model: how many views it shows.
    pub fn draw(&self, model: &str) -> Result<usize, String> {
        let views = self.views.as_deref().unwrap_or(if self.zoom.is_some() { "35:20,215:20" } else { VIEWS });
        let mut args: Vec<String> = [model, "-o", &self.file, "--sheet", "--size", "640x480", "--views", views].map(String::from).into();
        if let Some(part) = &self.zoom {
            args.extend(["--zoom".into(), part.clone()]);
        }
        if let Some(card) = &self.card {
            args.extend(["--card".into(), card.clone()]);
        }
        reze_view::shot::shot(&args, crate::picture::compile)?;
        Ok(views.split(',').count())
    }
}

/// What stays the same about a finding while its place and depth move a little.
fn same(f: &Finding) -> String {
    let mut s = format!("{} of {}", f.kind, f.a);
    if let Some(b) = &f.b {
        s += &format!(" and {b}");
    }
    if let Some(c) = &f.clip {
        s += &format!(" in clip {c}");
    }
    s
}

fn counted(r: &Report) -> BTreeMap<String, u64> {
    let mut n = BTreeMap::new();
    r.findings.iter().for_each(|f| *n.entry(same(f)).or_default() += 1);
    n
}

/// What the last round left beside the model.
struct Last {
    shapes: Shapes,
    found: BTreeMap<String, u64>,
}

pub(super) fn file(out: &str) -> String {
    format!("{out}.round.json")
}

/// None without an earlier round, or when its file is not readable.
fn last(out: &str) -> Option<Last> {
    let v: Value = serde_json::from_slice(&std::fs::read(file(out)).ok()?).ok()?;
    let found = v["found"].as_object()?.iter().map(|(k, n)| Some((k.clone(), n.as_u64()?))).collect::<Option<_>>()?;
    Some(Last { shapes: changes::kept(&v["shapes"])?, found })
}

/// Keep the previous shapes and findings until the new sheet is drawn.
pub fn told(out: &str, store: &SceneStore, r: &Report) -> Result<(String, reze_files::Out), String> {
    let (shapes, found, last) = (changes::shapes(store), counted(r), last(out));
    let now = json!({"shapes": changes::keep(&shapes), "found": found});
    let fail = |e| format!("cannot write '{}': {e}", file(out));
    let history = reze_files::Out::new(file(out)).map_err(fail)?;
    reze_files::write(history.path(), now.to_string()).map_err(fail)?;
    let mut text = match &last {
        Some(l) => changes::between(&l.shapes, &shapes) + "\n",
        None => String::from("first round: nothing to compare with yet\n"),
    };
    text += &checked(r, &found, last.as_ref().map(|l| &l.found));
    Ok((text, history))
}

fn checked(r: &Report, found: &BTreeMap<String, u64>, before: Option<&BTreeMap<String, u64>>) -> String {
    let (errors, all) = (r.errors(), r.findings.len());
    let mut text = format!("check: {errors} errors, {} warnings", all - errors);
    if r.not_proven() > 0 {
        text += &format!(", {} NOT PROVEN", r.not_proven());
    }
    let old = |k: &str| before.and_then(|b| b.get(k)).copied().unwrap_or(0);
    let gone: Vec<String> = before
        .into_iter()
        .flatten()
        .filter_map(|(k, n)| Some((k, n.checked_sub(found.get(k).copied().unwrap_or(0)).filter(|n| *n > 0)?)))
        .map(|(k, n)| if n > 1 { format!("{n} x {k}") } else { k.clone() })
        .collect();
    // of several alike, as many are new as there are more than before
    let mut seen: BTreeMap<String, u64> = BTreeMap::new();
    let mut news: Vec<(bool, &Finding)> = r
        .findings
        .iter()
        .map(|f| {
            let n = seen.entry(same(f)).or_default();
            *n += 1;
            (*n > old(&same(f)), f)
        })
        .collect();
    let new = news.iter().filter(|n| n.0).count();
    if before.is_some() {
        text += &format!("; {new} new, {} cleared, {} as before", gone.len(), all - new);
    }
    text.push('\n');
    news.retain(|(new, f)| *new || !f.warning);
    news.sort_by_key(|(new, f)| (f.warning, !new));
    for (new, f) in news.iter().take(SHOWN) {
        let word = if before.is_none() { "" } else if *new { "new " } else { "still " };
        text += &format!("  {word}{}\n", f.text());
    }
    if news.len() > SHOWN {
        text += &format!("  .. and {} more, see reze check\n", news.len() - SHOWN);
    }
    if !gone.is_empty() {
        let more = if gone.len() > SHOWN { format!("; and {} more", gone.len() - SHOWN) } else { String::new() };
        text += &format!("  cleared: {}{more}\n", gone[..gone.len().min(SHOWN)].join("; "));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(kind: &'static str, warning: bool, a: &str, b: Option<&str>) -> Finding {
        Finding { kind, warning, a: a.into(), b: b.map(Into::into), what: format!("{a} is wrong"), fix: "move it".into(), ..Default::default() }
    }
    fn report(findings: Vec<Finding>) -> Report {
        Report { findings, ..Default::default() }
    }

    #[test]
    fn a_round_tells_new_and_cleared_findings() {
        let old = report(vec![finding("overlap", true, "door", Some("frame")), finding("floating", true, "knob", None), finding("overlap", false, "lid", Some("box"))]);
        let first = checked(&old, &counted(&old), None);
        assert!(first.starts_with("check: 1 errors, 2 warnings\n  ERROR overlap: lid") && !first.contains("new"), "{first}");

        let now = report(vec![
            finding("overlap", true, "door", Some("frame")),
            finding("overlap", true, "door", Some("frame")),
            finding("overlap", false, "lid", Some("box")),
        ]);
        let text = checked(&now, &counted(&now), Some(&counted(&old)));
        assert!(text.starts_with("check: 1 errors, 2 warnings; 1 new, 1 cleared, 2 as before\n"), "{text}");
        assert!(text.contains("still ERROR overlap: lid") && text.contains("new warning overlap: door"), "{text}");
        assert!(text.contains("cleared: floating of knob"), "{text}");
        assert_eq!(text.matches("door is wrong").count(), 1, "the one from before is only counted: {text}");
    }
}
