//! Compare two sets of three complete four-model cycles.
use super::{medians, Case, Result, STEPS};
use reze_qa::sha256_hex;
use serde_json::{json, Value};
use std::{collections::BTreeMap, env, fs, path::{Path, PathBuf}};

pub(super) fn environment() -> Value {
    let manifest = env::var_os("REZE_SCANS")
        .and_then(|dir| fs::read(PathBuf::from(dir).join("manifest.json")).ok());
    let mut data = json!({"scan_sha256":manifest.as_deref().map(sha256_hex)});
    for name in ["REZE_COMPACT", "REZE_GPU", "REZE_GPU_MB", "REZE_ATLAS_GPU"] {
        data[name] = json!(env::var(name).ok());
    }
    data
}

pub(super) struct Reference {
    digest: String,
    rows: BTreeMap<String, Summary>,
}

struct Summary {
    median: Value,
    // Background observations ordered by the elapsed time of the same run.
    load: [Option<f64>; 3],
}

// Minimum increases absorb sampling jitter and startup overhead on small models.
// Require both the percentage and the absolute increase before reporting a loss.
const MIB: f64 = 1048576.0;
const LIMITS: &[(&str, f64, f64)] = &[
    ("/meter/cpu_ms", 0.25, 125.0),
    ("/meter/wall_ms", 0.40, 350.0),
    ("/meter/peak_bytes", 0.15, 16.0 * MIB),
    ("/meter/gpu_peak_bytes", 0.15, 16.0 * MIB),
    ("/meter/gpu_shared_peak_bytes", 0.15, 16.0 * MIB),
    ("/glb/rgba_bytes", 0.05, 0.0),
    ("/glb/bc7_bytes", 0.05, 0.0),
    ("/glb/bytes", 0.05, 0.0),
    ("/glb/draws", 0.0, 0.0),
    ("/glb/materials", 0.0, 0.0),
    ("/check/errors", 0.0, 0.0),
    ("/check/warnings", 0.0, 0.0),
];

fn number(row: &Value, path: &str) -> Option<f64> {
    row.pointer(path)?.as_f64().filter(|x| *x >= 0.0)
}

fn validate(key: &str, row: &Value) -> Result<()> {
    for &(path, _, _) in LIMITS {
        if number(row, path).is_none() && !path.starts_with("/meter/gpu_") {
            return Err(format!("{key}: missing or invalid {path}").into());
        }
    }
    let digest = row["glb"]["sha256"].as_str().unwrap_or_default();
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        || row["meter"]["exit"] != i32::from(row["check"]["errors"] != 0)
        || row["glb"]["draws"].as_u64().unwrap_or(0) == 0
        || row["glb"]["bytes"].as_u64().unwrap_or(0) == 0
        || number(row, "/meter/peak_bytes") == Some(0.0)
        || number(row, "/meter/wall_ms") == Some(0.0) {
        return Err(format!("{key}: invalid measurement or exit status").into());
    }
    Ok(())
}

fn background(row: &Value) -> Option<f64> {
    number(row, "/meter/background_pct").filter(|n| *n <= 100.0)
}

fn comparable(old: &[Option<f64>; 3], now: &[Option<f64>; 3]) -> bool {
    let (Some(a), Some(b)) = (old[1], now[1]) else { return false; };
    if a.max(b) <= 85.0 { return (a - b).abs() <= 8.0; }
    // Near saturation require a second independent pair in the same narrow
    // load band. Never search for a more favorable elapsed time to compare.
    (a - b).abs() <= 3.0 && [old[0], old[2]].into_iter().flatten().any(|x| {
        [now[0], now[2]].into_iter().flatten().any(|y| {
            a.max(b).max(x).max(y) - a.min(b).min(x).min(y) <= 3.0
        })
    })
}

impl Reference {
    pub(super) fn read(path: &Path, models: &[Case], current: &Value) -> Result<Self> {
        Self::parse(&fs::read(path)?, models, current)
    }

    fn parse(data: &[u8], models: &[Case], current: &Value) -> Result<Self> {
        let report: Value = serde_json::from_slice(data)?;
        let rows = Self::group(&report, models, current)?;
        Ok(Self { digest:sha256_hex(data), rows })
    }

    fn group(report: &Value, models: &[Case], current: &Value) -> Result<BTreeMap<String, Summary>> {
        let samples = report["samples"].as_array().ok_or("expected measurement samples")?;
        if models.len() != 4 || samples.len() != 48 || report["steps"] != 4 || report["runs"] != 3
            || report["binary_sha256"].as_object().is_none_or(|bins| bins.len() != 1)
            || !report["binary_sha256"]["a"].is_string() {
            return Err("need three complete rounds of the four standard models with one program".into());
        }
        let threads = current["rayon"].as_str().and_then(|s| s.parse::<usize>().ok());
        if threads.unwrap_or(0) == 0 || report["rayon"] != current["rayon"] {
            return Err("set RAYON_NUM_THREADS to the reference worker count".into());
        }
        if !current["environment"]["scan_sha256"].is_string() || report["environment"] != current["environment"] {
            return Err("missing or different scan manifest or export settings, check REZE_SCANS and GPU settings".into());
        }
        // Recompute medians from verified samples. Never trust a partial or
        // separately edited summary, or silently compare a control to an edit.
        let mut rows = BTreeMap::new();
        for m in models {
            for (step, script) in STEPS.iter().zip([&m.original, &m.original, &m.moved, &m.color]) {
                let key = format!("a/{}/{step}", m.name);
                let hash = sha256_hex(script.as_bytes());
                let mut group = Vec::new();
                for round in 1..=3 {
                    let row = samples.iter().find(|r| r["arm"] == "a" && r["case"] == m.name
                        && r["step"] == *step && r["round"] == round)
                        .ok_or_else(|| format!("missing {key} round {round}"))?;
                    if row["script_sha256"] != hash {
                        return Err(format!("{key}: different script digest").into());
                    }
                    validate(&key, row)?;
                    group.push(row);
                }
                let first = group[0];
                if group.iter().any(|s| s["glb"]["sha256"] != first["glb"]["sha256"]
                    || s["check"]["errors"] != first["check"]["errors"]
                    || s["check"]["warnings"] != first["check"]["warnings"]) {
                    return Err(format!("{key}: GLB or check counts vary across rounds").into());
                }
                let mut median = medians(&group);
                median["glb"]["sha256"] = first["glb"]["sha256"].clone();
                group.sort_by(|x,y| {
                    let wall = |r| number(r, "/meter/wall_ms").unwrap();
                    wall(x).total_cmp(&wall(y))
                });
                let load = std::array::from_fn(|i| background(group[i]));
                rows.insert(key, Summary { median, load });
            }
        }
        Ok(rows)
    }

    pub(super) fn compare(&self, models: &[Case], report: &Value) -> Result<Value> {
        let mut failures = Vec::new();
        let mut skipped = Vec::new();
        let mut changed = Vec::new();
        let mut compared = 0;
        let mut missing_wall = 0;
        let candidate = Self::group(report, models, report)?;
        for (key, base) in &self.rows {
            let trial = candidate.get(key).ok_or_else(|| format!("missing candidate {key}"))?;
            let (old, now) = (&base.median, &trial.median);
            if old["glb"]["sha256"] != now["glb"]["sha256"] { changed.push(key); }
            for &(path, ratio, floor) in LIMITS {
                if path == "/meter/wall_ms" && !comparable(&base.load, &trial.load) {
                    missing_wall += 1;
                    skipped.push(json!({"case":key,"metric":path,"reason":"background load",
                        "reference_pct":base.load[1],"current_pct":trial.load[1],
                        "reference_by_wall_pct":base.load,"current_by_wall_pct":trial.load}));
                    continue;
                }
                let (Some(before), Some(after)) = (number(old, path), number(now, path)) else {
                    // Only GPU counters can be absent after validate().
                    skipped.push(json!({"case":key,"metric":path,"reason":"counter unavailable"}));
                    continue;
                };
                compared += 1;
                let limit = before + (ratio * before).max(floor);
                if after > limit {
                    failures.push(json!({"case":key,"metric":path,"reference":before,"limit":limit,"actual":after}));
                }
            }
        }
        let status = if !failures.is_empty() { "regression" }
            else if missing_wall != 0 { "inconclusive" } else { "passed" };
        Ok(json!({"reference_sha256":self.digest,"elapsed_ms":report["elapsed_ms"],
            "comparisons":compared,"skipped":skipped,"changed_glbs":changed,
            "status":status,"missing_wall":missing_wall,"passed":status == "passed","regressions":failures}))
    }
}

pub(super) fn summarize(outcome: &Value) -> Result<()> {
    for failure in outcome["regressions"].as_array().unwrap() {
        eprintln!("regression {failure}");
    }
    let skipped = outcome["skipped"].as_array().unwrap().len();
    let changed = outcome["changed_glbs"].as_array().unwrap().len();
    println!("{} comparisons, {skipped} skipped, {changed} changed GLBs, {:.2} s. See gate.json.",
        outcome["comparisons"], outcome["elapsed_ms"].as_f64().unwrap_or_default() / 1000.0);
    if outcome["missing_wall"] != 0 {
        eprintln!("{} elapsed comparisons need more closely matched load", outcome["missing_wall"]);
    }
    if outcome["status"] == "inconclusive" { return Err("speed gate inconclusive".into()); }
    if outcome["passed"] != true { return Err("speed gate detected a regression".into()); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Vec<Case>, Value, Value) {
        let cases: Vec<_> = super::super::NAMES[..4].iter().map(|&name| Case {
            name, original:format!("{name} A"), moved:format!("{name} B"), color:format!("{name} C"),
        }).collect();
        let mut samples = Vec::new();
        for round in 1..=3 {
            for m in &cases {
                for (step, script) in STEPS.iter().zip([&m.original, &m.original, &m.moved, &m.color]) {
                    let shop = m.name == "shop";
                    let hash = sha256_hex(script.as_bytes());
                    samples.push(json!({"case":m.name,"step":step,"script_sha256":hash,"arm":"a","round":round,
                        "check":{"errors":if shop {2} else {0},"warnings":if shop {23} else {0}},
                        "meter":{"cpu_ms":([990,1000,1100][round-1]),"wall_ms":2000,"background_pct":22.5,
                            "peak_bytes":100*1024*1024,"gpu_peak_bytes":0,"gpu_shared_peak_bytes":null,
                            "exit":i32::from(shop)},
                        "glb":{"bytes":400,"draws":10,"materials":8,"rgba_bytes":2048,"bc7_bytes":512,
                            "sha256":hash}}));
                }
            }
        }
        let mut report = json!({"samples":samples,"runs":3,"steps":4,"rayon":"8",
            "binary_sha256":{"a":sha256_hex(b"reference")},"environment":{"scan_sha256":sha256_hex(b"scans")}});
        // A summary edited separately from the raw samples cannot hide a loss.
        report["median"]["a/signal/first"]["meter"]["cpu_ms"] = json!(9000);
        let mut current = report.clone();
        current["elapsed_ms"] = json!(50000);
        (cases, report, current)
    }

    fn read(models: &[Case], saved: &Value, candidate: &Value) -> Result<Reference> {
        Reference::parse(&serde_json::to_vec(saved)?, models, candidate)
    }

    #[test]
    fn known_findings_and_jitter_pass_with_missing_gpu_counter_reported() {
        let (models, saved, mut now) = fixture();
        let base = read(&models, &saved, &now).unwrap();
        for index in [0, 16, 32] {
            now["samples"][index]["meter"]["cpu_ms"] = json!(1250.0);
            now["samples"][index]["meter"]["peak_bytes"] = json!(116*1024*1024);
        }
        now["samples"][16]["meter"]["cpu_ms"] = json!(5000.0);
        let report = base.compare(&models, &now).unwrap();
        assert_eq!(report["comparisons"], 16 * (LIMITS.len() - 1));
        assert_eq!(report["skipped"].as_array().unwrap().len(), 16);
        assert!(summarize(&report).is_ok());
    }

    #[test]
    fn regressions_fail_for_each_metric_and_are_local_to_the_step() {
        let (models, saved, now) = fixture();
        let base = read(&models, &saved, &now).unwrap();
        for &(path, _, _) in LIMITS {
            if path == "/meter/gpu_shared_peak_bytes" { continue; }
            let mut trial = now.clone();
            for index in [3, 19, 35] {
                let row = &mut trial["samples"][index];
                *row.pointer_mut(path).unwrap() = json!(999999999);
                if path == "/check/errors" { row["meter"]["exit"] = json!(1); }
            }
            let report = base.compare(&models, &trial).unwrap();
            let failures = report["regressions"].as_array().unwrap();
            assert_eq!(failures.len(), 1, "{path}");
            assert_eq!(failures[0]["metric"], path);
            assert_eq!(failures[0]["case"], "a/signal/color");
            assert!(summarize(&report).is_err());
        }
    }

    #[test]
    fn load_masks_only_elapsed_time_and_byte_changes_are_visible() {
        let (models, saved, mut now) = fixture();
        let base = read(&models, &saved, &now).unwrap();
        for load in [json!(31), json!(92), Value::Null] {
            for index in [0, 16, 32] {
                let row = &mut now["samples"][index];
                row["meter"]["wall_ms"] = json!(99999);
                row["meter"]["background_pct"] = load.clone();
                row["meter"]["cpu_ms"] = json!(1251);
                row["glb"]["sha256"] = json!(sha256_hex(b"changed"));
            }
            let report = base.compare(&models, &now).unwrap();
            assert_eq!(report["regressions"].as_array().unwrap().len(), 1);
            assert_eq!(report["regressions"][0]["reference"], 1000.0);
            assert_eq!(report["changed_glbs"], json!(["a/signal/first"]));
            assert_eq!(report["skipped"].as_array().unwrap().len(), 17);
        }
    }

    #[test]
    fn use_the_load_of_the_actual_wall_median_and_require_coverage() {
        let (models, saved, mut now) = fixture();
        let base = read(&models, &saved, &now).unwrap();
        // The independent load median is still 22.5. Only the middle elapsed
        // observation is busy, or has no load data.
        for load in [json!(95.0), Value::Null] {
            for (index, wall) in [(0,2000), (16,3600), (32,1500)] {
                now["samples"][index]["meter"]["wall_ms"] = json!(wall);
            }
            now["samples"][0]["meter"]["background_pct"] = load.clone();
            let report = base.compare(&models, &now).unwrap();
            assert_eq!(report["status"], "inconclusive");
            assert_eq!(report["missing_wall"], 1);
            assert_eq!(report["passed"], false);
            assert_eq!(report["regressions"], json!([]));
            let skip = report["skipped"].as_array().unwrap().iter()
                .find(|s| s["metric"] == "/meter/wall_ms").unwrap();
            assert_eq!(skip["current_pct"], load);
            assert!(summarize(&report).is_err());
        }
    }

    #[test]
    fn saturation_needs_two_distinct_pairs_in_a_tight_band() {
        let busy = [Some(94.0), Some(95.0), Some(85.0)];
        assert!(comparable(&busy, &[None, Some(96.0), Some(97.0)]));
        assert!(!comparable(&busy, &[None, Some(96.0), Some(84.0)]));
        assert!(!comparable(&busy, &[Some(94.0), Some(98.1), Some(94.0)]));
        assert!(!comparable(&busy, &[Some(92.0), None, Some(94.0)]));
        let (models, mut saved, mut now) = fixture();
        for i in [0,16,32] {
            saved["samples"][i]["meter"]["background_pct"] = json!(92);
            now["samples"][i]["meter"]["background_pct"] = json!(94);
            now["samples"][i]["meter"]["wall_ms"] = json!(3200);
        }
        let report = read(&models, &saved, &now).unwrap().compare(&models, &now).unwrap();
        assert_eq!(report["status"], "regression");
        assert_eq!(report["regressions"][0]["metric"], "/meter/wall_ms");
        assert_eq!(report["missing_wall"], 0);
    }

    #[test]
    fn reject_wrong_inputs_incomplete_rounds_and_missing_measurements() {
        let (models, mut saved, mut now) = fixture();
        let base = read(&models, &saved, &now).unwrap();
        for (path, bad) in [
            ("/rayon", json!("4")), ("/environment/scan_sha256",json!("changed")),
            ("/samples/17/script_sha256",json!("edited")), ("/samples/0/round",json!(2)),
            ("/samples/0/glb/sha256",json!(sha256_hex(b"other"))),
            ("/samples/1/meter/peak_bytes",Value::Null), ("/samples/2/check/errors",json!(1)),
        ] {
            let old = std::mem::replace(saved.pointer_mut(path).unwrap(), bad);
            assert!(read(&models, &saved, &now).is_err(), "{path}");
            *saved.pointer_mut(path).unwrap() = old;
        }
        now["samples"][10]["meter"]["cpu_ms"] = Value::Null;
        assert!(base.compare(&models, &now).is_err());
        saved["samples"].as_array_mut().unwrap().pop();
        assert!(read(&models, &saved, &now).is_err());
    }
}
