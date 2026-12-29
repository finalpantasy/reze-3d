//! One machine-readable reply for a one-shot modeling job. Run the same handlers as
//! the regular CLI, once, keeping the job's exit status and any files it produced.
use serde_json::{json, Value};
use std::{fs, path::Path};

fn clip(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((end, _)) => format!("{}…", &s[..end]),
        None => s.to_string(),
    }
}

pub(super) enum Details { Counts, First, All }

/// Keep command status and geometry/profile counts independent of the script's brief.
pub(super) fn expectations(v: &mut Value, measured: Option<&reze_mcp::expect::Report>, details: Details) {
    v["brief"] = reze_mcp::expect::verdict(measured).into();
    let Some(e) = measured else { return };
    let mut expect = json!({"of": e.total, "failed": e.failed});
    match details {
        Details::Counts => {}
        Details::First => {
            if let Some(why) = e.text.lines().nth(1) {
                expect["first"] = clip(why.trim(), 420).into();
            }
        }
        Details::All => expect["text"] = json!(e.text),
    }
    v["expect"] = expect;
}

// The script and geometry APIs return a formatted error. Keep the first diagnostic
// together, even if a later line has a stronger suggestion or the path has a colon.
fn diagnostic(job: &str, e: &str) -> Value {
    let mut lines = e.lines();
    let cause = lines.next().unwrap_or("no result");
    let line = cause.split("line ").skip(1).find_map(|s| {
        s.split_once(':')?
            .0
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
    });
    let hint = lines.take_while(|s| s.starts_with(' ')).find_map(|s| {
        let s = s.trim();
        s.strip_prefix("try: ")
            .map(str::to_owned)
            .or_else(|| s.strip_prefix("form: ").map(|form| format!("Use {form}")))
    });
    let fix = hint.unwrap_or_else(|| {
        if cause.contains("would destroy") {
            "Choose a different output path.".into()
        } else if cause.contains("failed reading")
            || cause.contains("cannot read")
            || cause.contains("No such file")
        {
            "Check the input path and read permissions.".into()
        } else if let Some((_, s)) = cause.split_once(". Use ") {
            format!("Use {s}")
        } else if let Some((_, s)) = cause.split_once("; did you mean ") {
            format!("Check the spelling. Did you mean {s}")
        } else if line.is_some() {
            "Check the named line against reze guide words, including argument order and units."
                .into()
        } else {
            super::usage_of(job)
                .and_then(|s| s.lines().next().map(str::to_owned))
                .unwrap_or_else(|| "Run reze --help to choose a modeling job.".into())
        }
    });
    json!({"line":line, "cause":clip(cause, 420), "fix":clip(&fix, 420)})
}

pub(super) fn failure(job: &str, code: i32, e: &str) -> i32 {
    println!(
        "{}",
        json!({"job":job,"ok":false,"error":diagnostic(job, e)})
    );
    code
}

fn edit(a: &[String]) -> Result<Value, String> {
    let [file, name, code, flag, out] = a else {
        return Err("edit needs a script, statement name, replacement and -o OUT.rz".into());
    };
    if !matches!(flag.as_str(), "-o" | "--out") || !out.to_lowercase().ends_with(".rz") {
        return Err("edit needs -o OUT.rz".into());
    }
    reze_files::used(file);
    reze_files::check(out).map_err(|e| e.to_string())?;
    let source = fs::read_to_string(file).map_err(|e| format!("failed reading '{file}': {e}"))?;
    let changed = reze_script::split::replace(&source, name, code)?;
    // Resolve relative imports exactly as a later make of the saved file will.
    let dir = Path::new(out).parent().unwrap_or(Path::new("."));
    let (store, _) = super::make::shapes(&changed, &[], dir).map_err(|e| format!("{out}: {e}"))?;
    // what the edit did to each part; a script that did not build before has nothing to compare with
    let before = super::make::shapes(&source, &[], Path::new(file).parent().unwrap_or(Path::new("."))).ok();
    let changes = before.map(|(old, _)| reze_mcp::changes::between(&reze_mcp::changes::shapes(&old), &reze_mcp::changes::shapes(&store)));
    let expect = reze_mcp::expect::report(&changed, &store).map(|e| e.text);
    reze_files::write(out, changed).map_err(|e| format!("cannot write '{out}': {e}"))?;
    Ok(json!({"out":out,"name":name,"triangles":store.stats().total_triangles,"changes":changes,"expect":expect}))
}

fn measure(a: &[String]) -> Result<Value, String> {
    let Some((file, rest)) = a.split_first() else {
        return Err("measure needs a script".into());
    };
    let ask = match rest {
        [] => json!({}),
        [k, p] if k == "--part" => json!({"part":p}),
        [k, a, b] if k == "--gap" => json!({"gap":[a,b]}),
        [k, x, y, z] if k == "--at" => {
            let m = |s: &str| {
                s.parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite())
                    .ok_or("--at needs three numbers in meters")
            };
            json!({"at":[m(x)?,m(y)?,m(z)?]})
        }
        _ => return Err("choose one of --part NAME, --gap A B or --at X Y Z".into()),
    };
    let (store, made) = super::make::build_beside(file)?;
    let text = if made.models.is_empty() {
        reze_mcp::measure::measure(&store, &ask)?
    } else {
        super::scene_models::measure(&store, &made.models, &ask).map_err(|e| format!("{file}: {e}"))?
    };
    Ok(json!({"meters":clip(&text, 700)}))
}

fn read(text: &str) -> Result<Value, String> {
    serde_json::from_str(text).map_err(|e| format!("invalid job result: {e}"))
}

fn pictures(a: &[String], compile: reze_view::Compile) -> Result<Value, String> {
    let lines = reze_view::shot::shot(a, compile)?;
    let mut v = read(lines.first().ok_or("no picture written")?)?;
    v["files"] = json!(lines.len());
    v.as_object_mut().unwrap().remove("card");
    Ok(v)
}

fn run_job(job: &str, a: &[String]) -> Result<(i32, Value), String> {
    let result = match job {
        "guide" | "examples" => {
            let q = a.join(" ");
            let text = if job == "guide" {
                reze_mcp::library::guide(&q)
            } else {
                reze_mcp::library::examples(&q)
            };
            json!({"text":clip(text.trim_end(),650),"lines":text.lines().count()})
        }
        "edit" => edit(a)?,
        "measure" => measure(a)?,
        "make" => {
            if a.iter().any(|a| a == "--sheet") {
                return Err("make --sheet answers in a few plain lines: use it without --json".into());
            }
            let (text, clean) = super::make::make(a)?;
            let mut v = read(&text)?;
            if v.get("worthwhile").is_none() {
                v["draw_calls"] = v["render"]["draw_calls"].clone();
                v.as_object_mut().unwrap().retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "out"
                            | "emit"
                            | "size"
                            | "span"
                            | "total_triangles"
                            | "glb_bytes"
                            | "usda_bytes"
                            | "draw_calls"
                            | "texture_memory_mb"
                            | "warnings"
                            | "check"
                            | "brief"
                            | "clips"
                            | "left_out"
                    )
                });
            }
            return Ok((!clean as i32, v));
        }
        "check" => {
            let (r, measured, flicker) = super::check::run(a)?;
            let first = r
                .findings
                .iter()
                .min_by_key(|f| f.warning)
                .map(|f| f.json());
            let mut v = json!({
                "errors":r.errors(), "warnings":r.findings.len()-r.errors(), "triangles":r.triangles,
                "not_checked":r.skipped,"first":first
            });
            r.count_not_proven(&mut v);
            expectations(&mut v, measured.as_ref(), Details::First);
            if let Some(f) = &flicker { v["flicker"] = f.json(); }
            return Ok(((r.errors() > 0) as i32, v));
        }
        "shot" => pictures(a, super::picture::compile)?,
        "mask" => {
            let (text, shot) = super::mask::mask(a, true)?;
            let mut v = read(&text)?;
            if let Some(args) = shot {
                v["picture"] = pictures(&args, super::mask::model)?["file"].take();
            }
            v
        }
        "vary" => read(&super::vary::run_vary(a)?)?,
        "fit" => {
            let mut v = super::fit::run(a)?;
            v.as_object_mut().unwrap().retain(|k, _| {
                matches!(k.as_str(), "variant" | "summary" | "overrides" | "evaluations" | "invalid" | "loss" | "warnings")
            });
            v
        }
        "ship" => return super::ship::report(a),
        "info" => {
            let mut v = read(&super::io_cmd::info(a)?)?;
            for field in ["parts", "materials", "clips"] {
                if let Some(items) = v[field].as_array() {
                    v[field] = json!(items.len());
                }
            }
            v
        }
        "convert" => read(&super::io_cmd::convert(a)?)?,
        "compare" | "measure-ref" | "look-check" => {
            let r = match job {
                "compare" => reze_eyes::cli::compare_run(a),
                "measure-ref" => reze_eyes::cli::measure_run(a),
                _ => reze_eyes::look::go(a),
            }?;
            let mut v = r.json;
            if job == "compare" {
                v.as_object_mut().unwrap().retain(|k, _| {
                    matches!(
                        k.as_str(),
                        "camera_sure"
                            | "camera_why"
                            | "outline_error_percent"
                            | "differences"
                            | "notes"
                            | "change"
                    )
                });
                if let Some(change) = v.get_mut("change") {
                    *change = change["verdict"].take();
                }
            }
            return Ok((r.code, v));
        }
        _ => return Err(format!("unknown one-shot job '{job}'")),
    };
    Ok((0, result))
}

// A completed job with findings still has a useful result (and may have written files).
fn finding(job: &str, v: &Value) -> Value {
    let (cause, fix) = match job {
        "look-check" => (
            &v["found"][0]["text"],
            "Inspect the named part and its close-up, then run look-check again.",
        ),
        "compare" => (
            &v["camera_why"],
            "Set --view, supply --mask or provide four or more --pairs.",
        ),
        "ship" => (
            &v["first"]["detail"],
            v["first"]["fix"]
                .as_str()
                .unwrap_or("Review the failed shipping rule."),
        ),
        _ => {
            let first = if job == "make" {
                &v["check"]["first"]
            } else {
                &v["first"]
            };
            (
                &first["message"],
                first["fix"]
                    .as_str()
                    .unwrap_or("Run reze check to inspect the finding."),
            )
        }
    };
    json!({"line":null,"cause":cause.as_str().unwrap_or("model needs attention"),"fix":fix})
}

pub(super) fn run(args: &[String]) -> i32 {
    let Some((job, a)) = args.split_first() else {
        return failure("", 2, "choose a job after --json");
    };
    if a.iter().any(|s| s == "--help" || s == "-h") {
        if let Some(help) = super::usage_of(job) {
            println!(
                "{}",
                json!({"job":job,"ok":true,"result":{"usage":clip(&help,650)}})
            );
            return 0;
        }
    }
    let outcome = if job == "pack-ktx2" {
        super::pack(a).map(|v| (0, v))
    } else {
        let bad = match job.as_str() {
            "check" | "ship" => 2,
            "mask" if a.len() < 2 => 2,
            "shot" if a.is_empty() => 2,
            _ if super::usage_of(job).is_none() => 2,
            _ => 1,
        };
        run_job(job, a).map_err(|e| (bad, e))
    };
    let (code, mut v) = match outcome {
        Ok(r) => r,
        Err((code, e)) => return failure(job, code, &e),
    };
    let mut answer = json!({"job":job,"ok":code == 0});
    if code != 0 {
        answer["error"] = finding(job, &v);
    }
    // Never truncate coordinates, dimensions or other numeric tuples.
    for field in [
        "warnings",
        "notes",
        "found",
        "differences",
        "parts",
        "sizes",
        "not_checked",
        "left_out",
        "files",
    ] {
        if let Some(list) = v.get_mut(field).and_then(Value::as_array_mut) {
            let count = list.len();
            let keep = if matches!(field, "found" | "differences" | "parts") {
                1
            } else {
                3
            };
            if count > keep {
                list.truncate(keep);
                v[format!("{field}_count")] = json!(count);
            }
        }
    }
    answer["result"] = v;
    println!("{answer}");
    code
}
