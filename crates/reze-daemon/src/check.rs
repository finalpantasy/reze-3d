//! `reze check`: crossings, floating parts, pulled joints and passed limits, at rest and in clips.

mod dashboard;
mod flicker;

use std::fs;
use std::path::Path;

use crate::brief::{expectations, Details};
use reze_check::{Options, Report};
use reze_mcp::expect;
use reze_scene::SceneStore;
use reze_script::Share;
use serde_json::{json, Value};

pub fn options(name: &str, value: &str, o: &mut Options) -> Result<bool, String> {
    let to = match name {
        "--tol" => &mut o.tol,
        "--gap" => &mut o.gap,
        _ => return Ok(false),
    };
    let number = value.strip_suffix("mm").unwrap_or(value).parse::<f64>().ok().filter(|v| *v > 0.0 && *v < 1000.0);
    *to = number.ok_or(format!("{name} needs millimeters, like 0.5mm, not '{value}'"))? / 1e3;
    // a gap asked for by hand holds for fixed parts too
    if name == "--gap" {
        o.fixed_gap = o.gap;
    }
    Ok(true)
}

#[derive(Debug, Default)]
struct OutputOptions {
    json: bool,
    compact: bool,
    totals_only: bool,
    flicker: bool,
    offset: usize,
    limit: usize,
    offset_seen: bool,
    limit_seen: bool,
    html: Option<String>,
}

struct ParsedCheck {
    file: String,
    settings: Vec<(String, String)>,
    options: Options,
    output: OutputOptions,
    has_set: bool,
}

fn parse_count(name: &str, value: &str) -> Result<usize, String> {
    value
        .parse::<usize>()
        .map_err(|_| format!("{name} needs a non-negative integer, not '{value}'"))
}

fn parse(args: &[String]) -> Result<ParsedCheck, String> {
    let (mut file, mut settings, mut o) = (None, Vec::new(), Options::default());
    let mut output = OutputOptions { limit: 10, ..OutputOptions::default() };
    let mut has_set = false;
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--json" => output.json = true,
            "--flicker" => {
                if output.flicker {
                    return Err("--flicker can only be specified once".into());
                }
                output.flicker = true;
            }
            "--compact" => {
                if output.compact {
                    return Err("--compact can only be specified once".into());
                }
                output.compact = true;
            }
            "--totals-only" => {
                if output.totals_only {
                    return Err("--totals-only can only be specified once".into());
                }
                output.totals_only = true;
            }
            "--offset" => {
                let v = args.next().ok_or("--offset needs a value")?;
                if output.offset_seen {
                    return Err("--offset can only be specified once".into());
                }
                output.offset = parse_count("--offset", v)?;
                output.offset_seen = true;
            }
            "--limit" => {
                let v = args.next().ok_or("--limit needs a value")?;
                if output.limit_seen {
                    return Err("--limit can only be specified once".into());
                }
                let limit = parse_count("--limit", v)?;
                if !(1..=100).contains(&limit) {
                    return Err("--limit must be from 1 through 100".into());
                }
                output.limit = limit;
                output.limit_seen = true;
            }
            "--html" => {
                let path = args.next().ok_or("--html needs a report path")?;
                if output.html.is_some() {
                    return Err("--html can only be specified once".into());
                }
                if !Path::new(path).extension().is_some_and(|x| x.eq_ignore_ascii_case("html")) {
                    return Err("--html needs an output path ending in .html".into());
                }
                output.html = Some(path.clone());
            }
            "--set" | "--tol" | "--gap" => {
                let v = args.next().ok_or(format!("{a} needs a value"))?;
                if !options(a, v, &mut o)? {
                    has_set = true;
                    let (name, v) = v.split_once('=').ok_or(format!("--set needs name=value, not '{v}'"))?;
                    settings.push((name.to_string(), v.to_string()));
                }
            }
            _ if a.starts_with('-') => return Err(format!("unknown check option: {a}")),
            _ if file.is_none() => file = Some(a),
            _ => return Err("check takes one file".into()),
        }
    }
    let file = file.ok_or("check needs a file: reze check FILE.rz|FILE.glb [--json|--compact|--totals-only] [--offset N] [--limit N] [--html REPORT.html] [--tol 0.5mm] [--gap 2mm]")?;
    if output.json && output.compact {
        return Err("--compact cannot be combined with --json".into());
    }
    if output.totals_only && (output.json || output.compact) {
        return Err("--totals-only cannot be combined with --json or --compact".into());
    }
    if (output.offset_seen || output.limit_seen) && !output.compact {
        return Err("--offset and --limit require --compact".into());
    }
    o.all = output.json || output.compact || output.totals_only || output.html.is_some();
    let is_script = file.to_ascii_lowercase().ends_with(".rz");
    if !is_script && !settings.is_empty() {
        return Err("--set options require a .rz input; use .rz before exporting to .glb".into());
    }
    Ok(ParsedCheck { file: file.to_string(), settings, options: o, output, has_set })
}

type Checked = (Report, Option<expect::Report>, Option<flicker::Report>);

fn evaluate(parsed: &ParsedCheck) -> Result<Checked, String> {
    let file = &parsed.file;
    let settings = &parsed.settings;
    let o = &parsed.options;
    let is_script = file.to_ascii_lowercase().ends_with(".rz");
    reze_files::used(file);
    if !is_script {
        let bytes = fs::read(file).map_err(|e| format!("failed reading '{file}': {e}"))?;
        let result = reze_check::check(&bytes, o).map_err(|e| format!("{file}: {e}"))?;
        if let Some(path) = &parsed.output.html {
            dashboard::write(path, file, &result, None)?;
        }
        let flicker = parsed.output.flicker.then(|| flicker::check(&bytes, None));
        return Ok((result, None, flicker));
    }
    let (store, made, source) = crate::make::build_with_source(file, settings)?;
    // Keep the original temporary export lifetime in the ordinary check.
    // Only the explicit visual pass needs the same GLB after source tracing.
    let (mut r, visual_bytes) = if parsed.output.flicker {
        let bytes = plain(&store, made.motion.as_ref())?;
        let r = reze_check::check(&bytes, o).map_err(|e| format!("{file}: {e}"))?;
        (r, Some(bytes))
    } else {
        let r = reze_check::check(&plain(&store, made.motion.as_ref())?, o).map_err(|e| format!("{file}: {e}"))?;
        (r, None)
    };
    let dir = Path::new(file).parent().unwrap_or(Path::new("."));
    reze_mcp::name_cuts(&source, (settings, dir, (Share::Off, false, false)), made.detail, &mut r.findings);
    let measured = expect::report(&source, &store);
    if let Some(path) = &parsed.output.html {
        dashboard::write(path, file, &r, measured.as_ref())?;
    }
    let flicker = visual_bytes.as_ref().map(|bytes| flicker::check(bytes, Some(flicker::Source {
        source: &source, given: (settings, dir, (Share::Off, false, false)), detail: made.detail,
    })));
    Ok((r, measured, flicker))
}

pub(super) fn run(args: &[String]) -> Result<Checked, String> {
    let parsed = parse(args)?;
    if parsed.output.compact {
        return Err("--compact is only available as a `reze check FILE --compact` output format".into());
    }
    if parsed.output.totals_only {
        return Err("--totals-only is only available as a `reze check FILE --totals-only` output format".into());
    }
    evaluate(&parsed)
}

fn totals(report: &Report) -> Value {
    let errors = report.errors();
    let total = report.findings.len();
    let status = if errors > 0 {
        "error"
    } else if !report.skipped.is_empty() || report.not_proven() > 0 {
        "incomplete"
    } else if total > 0 {
        "warning"
    } else {
        "clean"
    };
    let mut value = json!({
        "ok": errors == 0,
        "geometry_status": status,
        "errors": errors,
        "warnings": total - errors,
        "total": total,
        "allowed_count": report.allowed.len(),
        "allowed_overlap_count": report.depths.len(),
        "skipped_count": report.skipped.len(),
    });
    report.count_not_proven(&mut value);
    value
}

/// Exit code 0: clean, 1: something is wrong with the model, 2: could not check.
pub fn cmd_check(args: &[String]) -> i32 {
    let (json, compact, totals_only, has_set) = output_flags(args);
    let parsed = match parse(args) {
        Ok(parsed) => parsed,
        Err(e) => return fail(&e, compact || totals_only || (json && !has_set)),
    };
    match evaluate(&parsed) {
        Ok((r, measured, flicker)) => {
            let o = &parsed.output;
            if o.json || o.compact || o.totals_only {
                let (mut v, details) = if o.totals_only {
                    (totals(&r), Details::Counts)
                } else if o.compact {
                    (r.compact(o.offset, o.limit), Details::First)
                } else {
                    (r.json(), Details::All)
                };
                expectations(&mut v, measured.as_ref(), details);
                if let Some(f) = &flicker { v["flicker"] = if o.json { f.json() } else { f.summary() }; }
                println!("{v}");
            } else {
                println!("{}\n{}", r.text(), expect::notice(measured.as_ref()));
                if let Some(f) = &flicker { println!("{}", f.text()); }
            }
            (r.errors() > 0) as i32
        }
        Err(e) => fail(&e, parsed.output.compact || parsed.output.totals_only || (parsed.output.json && !parsed.has_set)),
    }
}

fn fail(error: &str, json: bool) -> i32 {
    // Legacy check --set callers parse stdout as a model report. Keep
    // invalid overrides on stderr. Global --json uses brief::run.
    if json {
        return crate::brief::failure("check", 2, error);
    }
    eprintln!("{error}");
    2
}

fn output_flags(args: &[String]) -> (bool, bool, bool, bool) {
    let (mut json, mut compact, mut totals_only, mut has_set) = (false, false, false, false);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--json" => json = true,
            "--compact" => compact = true,
            "--totals-only" => totals_only = true,
            "--set" => {
                has_set = true;
                i += 1;
            }
            "--tol" | "--gap" | "--offset" | "--limit" | "--html" => i += 1,
            _ => {}
        }
        i += 1;
    }
    (json, compact, totals_only, has_set)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_string()).collect()
    }

    fn error(values: &[&str]) -> String {
        match parse(&args(values)) {
            Ok(_) => panic!("expected invalid check options: {values:?}"),
            Err(error) => error,
        }
    }

    #[test]
    fn flow_totals_distinguish_skipped_from_clean() {
        let mut report = Report::default();
        report.skipped.push("unavailable motion sample".into());
        let value = totals(&report);
        assert_eq!(value["geometry_status"], "incomplete");
        assert_eq!(value["skipped_count"], 1);
        assert_eq!(value["errors"], 0);
        report.findings.push(reze_check::Finding {
            kind: "overlap", warning: true, a: "door".into(), b: None,
            clip: None, time: None, time_is_witness: false, worst: None,
            depth_mm: 1.0, over_deg: 0.0, at: Default::default(),
            what: "overlap".into(), fix: "add clearance".into(),
        });
        assert_eq!(totals(&report)["geometry_status"], "incomplete");
        report.findings[0].warning = false;
        assert_eq!(totals(&report)["geometry_status"], "error");
        // a warning that something is not proven is not clean either
        report.skipped.clear();
        report.findings[0] = reze_check::Finding { kind: "unproven", warning: true, ..Default::default() };
        let value = totals(&report);
        assert_eq!((&value["geometry_status"], &value["not_proven"]), (&json!("incomplete"), &json!(1)));
    }

    #[test]
    fn flow_compact_defaults_and_requests_all_findings() {
        let parsed = parse(&args(&["model.glb", "--compact"])).unwrap();
        assert!(parsed.output.compact);
        assert_eq!(parsed.output.offset, 0);
        assert_eq!(parsed.output.limit, 10);
        assert!(parsed.options.all);
    }

    #[test]
    fn flow_compact_accepts_pagination_and_html_sidecar() {
        let parsed = parse(&args(&[
            "model.glb",
            "--compact",
            "--offset",
            "23",
            "--limit",
            "7",
            "--html",
            "report.html",
        ]))
        .unwrap();
        assert_eq!(parsed.output.offset, 23);
        assert_eq!(parsed.output.limit, 7);
        assert_eq!(parsed.output.html.as_deref(), Some("report.html"));
        assert!(parsed.options.all);
    }

    #[test]
    fn flow_html_works_with_default_output_and_requests_all_findings() {
        let parsed = parse(&args(&["model.glb", "--html", "report.html"])).unwrap();
        assert!(!parsed.output.json);
        assert!(!parsed.output.compact);
        assert_eq!(parsed.output.html.as_deref(), Some("report.html"));
        assert!(parsed.options.all);
    }

    #[test]
    fn flow_flag_looking_values_are_consumed_as_values() {
        let flags = args(&["model.glb", "--offset", "--json"]);
        assert_eq!(output_flags(&flags), (false, false, false, false));
        assert!(parse(&flags).is_err());

        let totals_value = args(&["model.glb", "--html", "--totals-only"]);
        assert_eq!(output_flags(&totals_value), (false, false, false, false));
        assert!(parse(&totals_value).is_err());

        assert!(error(&["model.glb", "--html", "--compact"]).contains(".html"));
        let parsed = parse(&args(&["model.glb", "--html", "--compact.html"])).unwrap();
        assert_eq!(parsed.output.html.as_deref(), Some("--compact.html"));
        assert!(!parsed.output.compact);
    }

    #[test]
    fn flow_rejects_duplicate_and_conflicting_output_options() {
        assert!(error(&["model.glb", "--compact", "--compact"]).contains("once"));
        assert!(error(&["model.glb", "--totals-only", "--totals-only"]).contains("once"));
        assert!(error(&["model.glb", "--compact", "--offset", "0", "--offset", "1"]).contains("--offset can only"));
        assert!(error(&["model.glb", "--compact", "--limit", "1", "--limit", "2"]).contains("--limit can only"));
        assert!(error(&["model.glb", "--html", "one.html", "--html", "two.html"]).contains("--html can only"));
        assert!(error(&["model.glb", "--json", "--compact"]).contains("cannot be combined"));
        assert!(error(&["model.glb", "--json", "--totals-only"]).contains("cannot be combined"));
        assert!(error(&["model.glb", "--offset", "4"]).contains("require --compact"));
    }

    #[test]
    fn flow_limit_is_inclusive_from_one_through_one_hundred() {
        for value in ["0", "101"] {
            assert!(error(&["model.glb", "--compact", "--limit", value]).contains("1 through 100"));
        }
        let parsed = parse(&args(&["model.glb", "--compact", "--limit", "100"])).unwrap();
        assert_eq!(parsed.output.limit, 100);
    }
}

/// The model as an unpacked .glb in memory, with its joint notes.
pub fn plain(store: &SceneStore, notes: Option<&Value>) -> Result<Vec<u8>, String> {
    let mut glb = reze_export::layout_glb(
        &store.state.as_export_view(),
        true,
        Default::default(),
        None,
        &Default::default(),
    )
    .map_err(|e| e.to_string())?;
    if let Some(n) = notes {
        glb.patch_json(|json| reze_check::attach_json(json, n))?;
    }
    Ok(glb.to_vec())
}
