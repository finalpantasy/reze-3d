//! Measured acceptance checks written in the script, one comment each:
//! `# expect tire*: size z 2.18m +-9cm`. They are measured on the built parts.
//! The idea follows the audit plans of Feta (github project "feta", MIT, commit 8df647a):
//! a count, a span, a floor contact or a station that stays checked while the model changes.

use glam::DVec3;
use reze_scene::SceneStore;

use crate::measure::{self, Part};

/// What to look for in the script.
#[derive(Debug, PartialEq)]
enum Want {
    Count(usize),
    /// Loose pieces of each selected part.
    Pieces(usize),
    /// Holes that go through each selected part, or hollows sealed inside it.
    Holes(usize),
    Sealed(usize),
    /// Thinnest wall of each selected part, at least this.
    Wall(f64),
    /// Volume of everything selected, in m3, and the allowed error.
    Volume(f64, f64),
    /// Surface distance to the nearest part of the second selection.
    Gap(String, f64, f64),
    /// A metric along an axis: name, axis, value, tolerance.
    Along(&'static str, usize, f64, f64),
}

pub struct Report {
    pub total: usize,
    pub failed: usize,
    pub text: String,
}

const METRICS: [&str; 5] = ["size", "min", "max", "mid", "spread"];
const FORM: &str = "write `# expect PART: size|min|max|mid|spread x|y|z LENGTH [+-LENGTH]`, `top|bottom LENGTH`, `count N`, `pieces N`, `holes N`, `sealed N`, `wall >= LENGTH`, `volume 12cm3 [+-1cm3]` or `gap PART LENGTH`";

/// The `expect` comments of a script: line number and the text after `expect`.
fn lines(source: &str) -> impl Iterator<Item = (usize, &str)> {
    source.lines().enumerate().filter_map(|(i, line)| {
        let mut quoted = false;
        let at = line.bytes().position(|c| {
            quoted ^= c == b'"';
            c == b'#' && !quoted
        })?;
        let rest = line[at + 1..].trim().strip_prefix("expect ")?;
        rest.contains(':').then(|| (i + 1, rest.trim()))
    })
}

fn length(word: Option<&str>) -> Result<f64, String> {
    let w = word.ok_or_else(|| format!("a length is missing; {FORM}"))?;
    let (number, unit) = [("mm", 0.001), ("cm", 0.01), ("m", 1.0)]
        .iter()
        .find_map(|(u, k)| Some((w.strip_suffix(u)?, Some(*k))))
        .unwrap_or((w, None));
    let v: f64 = number.parse().ok().filter(|v: &f64| v.is_finite()).ok_or_else(|| format!("'{w}' is not a length such as 12cm; {FORM}"))?;
    match unit {
        Some(k) => Ok(v * k),
        None if v == 0.0 => Ok(0.0),
        None => Err(format!("'{w}' needs a unit: {w}mm, {w}cm or {w}m")),
    }
}

fn volume(word: Option<&str>) -> Result<f64, String> {
    let w = word.ok_or_else(|| format!("a volume is missing; {FORM}"))?;
    [("mm3", 1e-9), ("cm3", 1e-6), ("m3", 1.0)]
        .iter()
        .find_map(|(u, k)| w.strip_suffix(u)?.parse::<f64>().ok().filter(|v| *v >= 0.0 && v.is_finite()).map(|v| v * k))
        .ok_or_else(|| format!("'{w}' is not a volume such as 12cm3; {FORM}"))
}

fn parse(text: &str) -> Result<(String, Want), String> {
    let (subject, check) = text.split_once(':').ok_or(FORM)?;
    let subject = subject.trim();
    if subject.is_empty() {
        return Err(format!("a part selector is missing; {FORM}"));
    }
    let spaced = check.replace("+-", " ± ").replace('±', " ± ");
    let mut w = spaced.split_whitespace();
    let metric = w.next().ok_or(FORM)?;
    let axis = |a: Option<&str>| match a {
        Some("x") => Ok(0),
        Some("y") => Ok(1),
        Some("z") => Ok(2),
        _ => Err(format!("'{metric}' needs an axis x, y or z; {FORM}")),
    };
    let tolerance = |w: &mut std::str::SplitWhitespace| match w.next() {
        None => Ok(0.001),
        Some("±") => length(w.next()).map(f64::abs),
        Some(other) => Err(format!("didn't expect '{other}'; {FORM}")),
    };
    let want = match metric {
        "pieces" => {
            let n = w.next().and_then(|n| n.parse().ok()).ok_or_else(|| format!("pieces needs a whole number; {FORM}"))?;
            Want::Pieces(n)
        }
        "holes" | "sealed" => {
            let n = w.next().and_then(|n| n.parse().ok()).ok_or_else(|| format!("{metric} needs a whole number; {FORM}"))?;
            if metric == "holes" { Want::Holes(n) } else { Want::Sealed(n) }
        }
        "wall" => {
            let least = match w.next() {
                Some(">=") => w.next(),
                Some(v) => v.strip_prefix(">="),
                None => None,
            };
            Want::Wall(length(Some(least.ok_or_else(|| format!("write `wall >= 2mm`; {FORM}"))?))?)
        }
        "volume" => {
            let v = volume(w.next())?;
            let give = match w.next() {
                None => v * 0.01,
                Some("±") => volume(w.next())?,
                Some(other) => return Err(format!("didn't expect '{other}'; {FORM}")),
            };
            Want::Volume(v, give)
        }
        "count" => {
            let n = w.next().and_then(|n| n.parse().ok()).ok_or_else(|| format!("count needs a whole number; {FORM}"))?;
            Want::Count(n)
        }
        "gap" => {
            let other = w.next().ok_or(FORM)?.to_string();
            let v = length(w.next())?;
            Want::Gap(other, v, tolerance(&mut w)?)
        }
        "top" | "bottom" => {
            let v = length(w.next())?;
            Want::Along(if metric == "top" { "max" } else { "min" }, 1, v, tolerance(&mut w)?)
        }
        _ => {
            let name = METRICS.iter().find(|m| **m == metric).ok_or_else(|| format!("there is no check '{metric}'; {FORM}"))?;
            let a = axis(w.next())?;
            let v = length(w.next())?;
            Want::Along(name, a, v, tolerance(&mut w)?)
        }
    };
    if let Some(extra) = w.next() {
        return Err(format!("didn't expect '{extra}'; {FORM}"));
    }
    Ok((subject.to_string(), want))
}

/// Whether `name` fits `pattern`, where `*` stands for any run of characters and `all` for every part.
fn fits(pattern: &str, name: &str) -> bool {
    if pattern == "all" {
        return true;
    }
    let mut pieces = pattern.split('*');
    let first = pieces.next().unwrap_or_default();
    let Some(mut rest) = name.strip_prefix(first) else { return false };
    let mut last = None;
    for p in pieces {
        if let Some(before) = last.replace(p) {
            let Some(at) = rest.find(before) else { return false };
            rest = &rest[at + before.len()..];
        }
    }
    match last {
        Some(end) => rest.ends_with(end),
        None => rest.is_empty(),
    }
}

fn select<'a>(parts: &'a [Part], pattern: &str) -> Result<Vec<&'a Part>, String> {
    let found: Vec<&Part> = parts.iter().filter(|p| fits(pattern, &p.name)).collect();
    if found.is_empty() {
        let near = reze_script::diag::closest(pattern, parts.iter().map(|p| p.name.as_str()))
            .map(|c| format!("; did you mean '{c}'?"))
            .unwrap_or_default();
        let have: Vec<&str> = parts.iter().map(|p| p.name.as_str()).take(20).collect();
        let more = if parts.len() > 20 { ", .." } else { "" };
        return Err(format!("no part is called '{pattern}'{near} (parts: {}{more})", have.join(", ")));
    }
    Ok(found)
}

fn bounds(p: &Part, axis: usize) -> (f64, f64) {
    p.tris.iter().flatten().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v: &DVec3| (lo.min(v[axis]), hi.max(v[axis])))
}

fn shown(v: f64) -> f64 {
    let r = (v * 1e4).round() / 1e4;
    if r == 0.0 {
        0.0
    } else {
        r
    }
}

fn off(got: f64, want: f64, tolerance: f64) -> Option<String> {
    // a tenth of a micron of slack for the f32 points of the mesh
    ((got - want).abs() > tolerance + 1e-6).then(|| {
        format!("measured {} m, want {} m ({:+} mm, allowed {} mm)", shown(got), shown(want), ((got - want) * 1e4).round() / 10.0, (tolerance * 1e4).round() / 10.0)
    })
}

/// None when it holds, else what was measured.
fn judge(parts: &[Part], subject: &str, want: &Want) -> Result<Option<String>, String> {
    if let Want::Count(n) = want {
        let found = parts.iter().filter(|p| fits(subject, &p.name)).count();
        return Ok((found != *n).then(|| format!("found {found}, want {n}")));
    }
    let mine = select(parts, subject)?;
    Ok(match want {
        Want::Count(_) => None,
        Want::Pieces(n) => {
            let wrong = |found: usize| (found != *n).then(|| format!("found {found} pieces, want {n}"));
            // "all" is the model as one thing
            if subject == "all" {
                wrong(reze_check::pieces(&mine.iter().flat_map(|p| p.tris.iter().copied()).collect::<Vec<_>>()))
            } else {
                mine.iter().find_map(|p| wrong(reze_check::pieces(&p.tris)).map(|why| if mine.len() > 1 { format!("{}: {why}", p.name) } else { why }))
            }
        }
        Want::Holes(n) | Want::Sealed(n) => {
            let through = matches!(want, Want::Holes(_));
            for p in &mine {
                let h = reze_check::holes(&p.tris).map_err(|why| format!("{}: holes can't be counted: {why}", p.name))?;
                let (got, what) = if through { (h.through, "holes that go through") } else { (h.sealed, "sealed hollows") };
                if got != *n {
                    return Ok(Some(format!("{}: found {got} {what}, want {n}", p.name)));
                }
            }
            None
        }
        Want::Wall(least) => {
            for p in &mine {
                let b = reze_check::making::solid(&p.tris).map_err(|why| format!("{}: {why}", p.name))?;
                let w = b.wall.ok_or_else(|| format!("{}: no two faces look away from each other", p.name))?;
                if w.least < least * (1.0 - 1e-5) - 1e-6 {
                    return Ok(Some(format!("{}: thinnest {} mm at [{} {} {}], want at least {} mm", p.name, (w.least * 1e5).round() / 100.0, shown(w.at.x), shown(w.at.y), shown(w.at.z), (least * 1e5).round() / 100.0)));
                }
            }
            None
        }
        Want::Volume(v, give) => {
            let mut sum = 0.0;
            for p in &mine {
                sum += reze_check::making::solid(&p.tris).map_err(|why| format!("{}: {why}", p.name))?.volume;
            }
            let cm3 = |v: f64| (v * 1e8).round() / 100.0;
            ((sum - v).abs() > *give + 1e-12).then(|| format!("measured {} cm3, want {} cm3 (allowed {} cm3)", cm3(sum), cm3(*v), cm3(*give)))
        }
        Want::Gap(other, v, tolerance) => {
            let theirs = select(parts, other)?;
            let best = measure::nearest_gap(&mine, &theirs);
            if !best.is_finite() {
                return Err(format!("a gap needs two different parts, not only '{subject}'"));
            }
            off(best, *v, *tolerance)
        }
        Want::Along(metric, axis, v, tolerance) => {
            let whole = subject == "all";
            let each: Vec<(f64, f64)> = mine.iter().map(|p| bounds(p, *axis)).collect();
            let lo = each.iter().fold(f64::INFINITY, |a, b| a.min(b.0));
            let hi = each.iter().fold(f64::NEG_INFINITY, |a, b| a.max(b.1));
            match *metric {
                "size" => off(hi - lo, *v, *tolerance),
                "mid" => off((lo + hi) / 2.0, *v, *tolerance),
                "spread" => {
                    let mids = each.iter().map(|(a, b)| (a + b) / 2.0);
                    let span = mids.clone().fold(f64::NEG_INFINITY, f64::max) - mids.fold(f64::INFINITY, f64::min);
                    off(span, *v, *tolerance)
                }
                // "all" is the model as one thing
                "min" if whole => off(lo, *v, *tolerance),
                "max" if whole => off(hi, *v, *tolerance),
                // else every selected part has to meet it: each foot on the floor, not only the lowest
                _ => mine.iter().zip(&each).find_map(|(p, b)| {
                    let got = if *metric == "min" { b.0 } else { b.1 };
                    off(got, *v, *tolerance).map(|why| if mine.len() > 1 { format!("{}: {why}", p.name) } else { why })
                }),
            }
        }
    })
}

/// Measures every `expect` comment of `source` on the built scene. None when it has none.
pub fn report(source: &str, store: &SceneStore) -> Option<Report> {
    let all: Vec<(usize, &str)> = lines(source).collect();
    if all.is_empty() {
        return None;
    }
    let parts = measure::parts(store);
    Some(report_on_parts(&all, &parts))
}

/// Measures a script's `expect` comments against parts already transformed to world space.
pub(crate) fn report_parts(source: &str, parts: &[Part]) -> Option<Report> {
    let all: Vec<(usize, &str)> = lines(source).collect();
    if all.is_empty() {
        return None;
    }
    Some(report_on_parts(&all, parts))
}

fn report_on_parts(all: &[(usize, &str)], parts: &[Part]) -> Report {
    let bad: Vec<String> = all
        .iter()
        .filter_map(|(line, text)| {
            let why = parse(text).and_then(|(subject, want)| judge(parts, &subject, &want)).unwrap_or_else(Some)?;
            Some(format!("\n  line {line}: expect {text} -> {why}"))
        })
        .collect();
    let text = format!("expect: {} of {} hold{}", all.len() - bad.len(), all.len(), bad.concat());
    Report { total: all.len(), failed: bad.len(), text }
}

/// Whether the brief was measured at all, so that silence never passes for success: what
/// `make` and `check` say after `brief: `.
pub fn verdict(report: Option<&Report>) -> String {
    match report {
        Some(r) => format!("{}/{} expect pass", r.total - r.failed, r.total),
        None => "NOT CHECKED (no \"# expect\" lines)".into(),
    }
}

/// Show a failed brief separately from a clean geometry or profile report.
pub fn notice(report: Option<&Report>) -> String {
    let mut text = String::new();
    if let Some(e) = report.filter(|e| e.failed > 0) {
        text += "NOT READY: the script's brief failed.\n";
        if let Some(why) = e.text.lines().nth(1) {
            text += &format!("{why}\n");
        }
    }
    text + &format!("brief: {}", verdict(report))
}

#[cfg(test)]
mod flow_tests {
    use super::*;

    fn store_with_box() -> SceneStore {
        let mut store = SceneStore::new();
        for line in [
            r#"{"op":"create_mesh","id":"box_mesh","recipe":{"op":"box","w":1.0,"h":2.0,"d":3.0}}"#,
            r#"{"op":"create_node","id":"body","mesh_id":"box_mesh"}"#,
        ] {
            let request = reze_protocol::parse_wire_request(line).unwrap();
            assert!(store.apply_wire(request).ok);
        }
        store
    }

    #[test]
    fn flow_report_matches_store_wrapper_for_shared_parts() {
        let store = store_with_box();
        let parts = measure::parts(&store);
        let source = "# expect body: size x 1m\n# expect body: size y 2m\n# expect body: size z 3m";
        let shared = report_parts(source, &parts).unwrap();
        let wrapped = report(source, &store).unwrap();
        assert_eq!(shared.total, wrapped.total);
        assert_eq!(shared.failed, wrapped.failed);
        assert_eq!(shared.text, wrapped.text);
        assert_eq!(shared.failed, 0);
    }

    #[test]
    fn flow_report_keeps_no_expect_early_return() {
        let store = store_with_box();
        assert!(report("# no measured expectations", &store).is_none());
        assert!(report_parts("# no measured expectations", &measure::parts(&store)).is_none());
    }

    #[test]
    fn flow_report_rejects_empty_part_selectors_but_allows_absent_patterns() {
        let store = store_with_box();
        let source = "# expect : count 0\n# expect   \t : count 0\n# expect wheel*: count 0\n# expect body: count 1\n# expect body: count 0\n# expect body: count zero";
        let result = report(source, &store).unwrap();
        assert_eq!((result.total, result.failed), (6, 4));
        let text = result.text;
        assert!(text.contains("expect: 2 of 6 hold"), "{text}");
        assert!(text.contains("line 1: expect : count 0 -> a part selector is missing"), "{text}");
        assert!(text.lines().any(|line| line.contains("line 2:") && line.contains("a part selector is missing")), "{text}");
        assert!(text.contains("line 5: expect body: count 0 -> found 1, want 0"), "{text}");
        assert!(text.contains("line 6: expect body: count zero -> count needs a whole number"), "{text}");
    }

    #[test]
    fn missing_selector_is_a_failed_check_even_when_count_is_zero() {
        let store = store_with_box();
        for source in ["# expect : count 0", "# expect : count 1", "# expect : bottom 0m"] {
            let r = report(source, &store).unwrap();
            assert_eq!((r.total, r.failed), (1, 1));
            assert!(r.text.contains("line 1:") && r.text.contains("a part selector is missing"), "{}", r.text);
        }
        let valid = "# expect missing*: count 0\n# expect b*: count 1\n# expect   body  : count 1\n# expect all: count 1";
        let r = report(valid, &store).unwrap();
        assert_eq!((r.total, r.failed), (4, 0), "{}", r.text);
    }
}
