//! Compare complete, checked edit cycles of installed Reze programs on Windows.
//! See docs/speed.md. Timed commands never include the independent GLB inspection.
#[path = "speed/export.rs"]
mod export;
#[path = "speed/gate.rs"]
mod gate;
#[path = "speed/measure.rs"]
mod measure;

use reze_qa::sha256_hex;
use serde_json::{json, Value};
use std::{collections::BTreeMap, env, fs::{self, File}, io::Write, path::{Path, PathBuf}, process::Command};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const USAGE: &str = "speed NEW_DIR REZE (SIGNAL.rz PUMP.rz AIRLINER.rz SHOP.rz [--atlas-pump PATH] [--case signal|pump|airliner|shop|atlas] [--first|--control] | --first MODEL.rz) [--pair REZE] [--runs 1|3]\n       speed NEW_DIR REZE SIGNAL.rz PUMP.rz AIRLINER.rz SHOP.rz --gate GOOD/results.json";
const NAMES: [&str; 5] = ["signal", "pump", "airliner", "shop", "atlas"];
const STEPS: [&str; 5] = ["first", "unchanged", "move", "color", "control"];

struct Case {
    name: &'static str,
    original: String,
    moved: String,
    color: String,
}

fn prepare(i: usize, original: String) -> Result<Case> {
    let name = NAMES[i];
    let (placement, paint) = [
        (("let lamp_y = 2.5m", "let lamp_y = 2.502m"), ("\"#e2a90f\", 0.42", "\"#d99318\", 0.42")),
        (("-10cm + i*72cm", "-10cm + i*72cm + floor((i+j)/2)*2mm"), ("#b08d3c", "#90572b")),
        (("move(16.05m, 3.87m, -2.75m)", "move(16.052m, 3.87m, -2.75m)"), ("#0d5560", "#2050a0")),
        (("knob |> move(40.5cm, 1.05m", "knob |> move(40.7cm, 1.05m"), ("#17382f", "#285047")),
        (("= b(-24cm, 23.5cm)", "= b(-23.8cm, 23.5cm)"), ("let red = \"#a81f1b\"", "let red = \"#ac351d\"")),
    ][i];
    let edit = |s: &str, (from, to): (&str, &str)| -> Result<String> {
        if s.matches(from).count() != 1 { return Err(format!("{name}: need exactly one {from}").into()); }
        Ok(s.replacen(from, to, 1))
    };
    let moved = edit(&original, placement)?;
    let color = edit(&moved, paint)?;
    Ok(Case { name, original, moved, color })
}

fn save(path: &Path, data: &Value) -> Result<()> {
    writeln!(File::create_new(path)?, "{data:#}")?;
    Ok(())
}

fn cycle(exe: &Path, folder: &Path, model: &Case, steps: usize, keep: bool, input: Option<&Path>,
    timeout: Option<std::time::Duration>) -> Result<Vec<Value>> {
    if input.is_some() && steps != 1 { return Err(USAGE.into()); }
    fs::create_dir(folder)?;
    // Read a cold-only custom model in place so its relative imports work.
    // Only private copies in edit cycles can be written.
    let copy = folder.join("model.rz");
    let script = input.unwrap_or(&copy);
    let mut last = Value::Null;
    let mut samples = Vec::new();
    let sources = [&model.original, &model.original, &model.moved, &model.color, &model.color];
    for (&step, source) in STEPS.iter().zip(sources).take(steps) {
        if input.is_none() && step != "unchanged" && step != "control" { fs::write(script, source)?; }
        let cache = folder.join(if step == "control" { "control-cache" } else { "cache" });
        let output = folder.join(if step == "control" { "control.glb" } else { "model.glb" });
        let path = |ext: &str| folder.join(format!("{step}.{ext}"));
        let mut cmd = Command::new(exe);
        cmd.arg("make").arg(script).arg("-o").arg(&output).arg("--cache").arg(&cache)
            .arg("--times").env("REZE_CACHE_DIR", &cache).env("REZE_CACHE", &cache)
            .stdout(File::create_new(path("json"))?).stderr(File::create_new(path("log"))?);
        let meter = measure::run(&mut cmd, timeout)
            .map_err(|e| format!("{} {step}: {e}, see {}", model.name, path("log").display()))?;
        save(&path("meter.json"), &meter)?;
        let stats: Value = serde_json::from_slice(&fs::read(path("json"))?)
            .map_err(|e| format!("{}: {e}, see {}", model.name, path("log").display()))?;
        let check = &stats["check"];
        if !check["errors"].is_u64() || meter["exit"] != i32::from(check["errors"] != 0)
            || !stats["times"]["total"]["ms"].is_number() || !stats["cache"].is_object() {
            return Err(format!("incomplete run, see {}", path("log").display()).into());
        }
        let data = fs::read(&output)?;
        let glb = export::inspect(&data)?;
        let same = last == glb["sha256"];
        if glb["bytes"] != stats["glb_bytes"] || same != matches!(step, "unchanged" | "control") {
            return Err(format!("unexpected output for {} {step}", model.name).into());
        }
        if step == "unchanged" && stats["cache_hits"].as_u64().unwrap_or_default() == 0 {
            return Err(format!("{}: missing warm cache hits", model.name).into());
        }
        if input.is_some() && fs::read(script)? != source.as_bytes() {
            return Err("input changed during measurement".into());
        }
        // Require a fresh file at the same path on every edit. The meter
        // created the folder above and owns all four generated files.
        if steps > 1 && matches!(step, "first" | "unchanged" | "move") {
            if keep && step != "unchanged" { fs::rename(&output, path("glb"))?; }
            else { fs::remove_file(&output)?; }
        }
        last = glb["sha256"].clone();
        println!("{} {step}  {} ms  {} cpu ms  peak {} B  {} draws  {} errors",
            model.name, meter["wall_ms"], meter["cpu_ms"], meter["peak_bytes"], glb["draws"], check["errors"]);
        samples.push(json!({"step":step,"meter":meter,"glb":glb,"check":check,"warnings":stats["warnings"],
            "times":stats["times"],"triangles":stats["total_triangles"],"render":stats["render"],
            "cache":stats["cache"],"hits":stats["cache_hits"],"misses":stats["cache_misses"],
            "script_sha256":sha256_hex(source.as_bytes())}));
    }
    Ok(samples)
}

// Each field is a separate median. A missing counter is unknown, never a zero.
fn medians(values: &[&Value]) -> Value {
    if values.iter().all(|v| v.is_object()) {
        let mut result = json!({});
        for k in values[0].as_object().unwrap().keys() {
            let items: Vec<_> = values.iter().map(|v| &v[k]).collect();
            let mid = medians(&items);
            if !mid.is_null() { result[k] = mid; }
        }
        return result;
    }
    if !values.iter().all(|v| v.is_number()) { return Value::Null; }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a,b| a.as_f64().unwrap().total_cmp(&b.as_f64().unwrap()));
    sorted[sorted.len()/2].clone()
}

fn main() -> Result<()> {
    let start = std::time::Instant::now();
    let args: Vec<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    let [out, exe, args @ ..] = args.as_slice() else { return Err(USAGE.into()); };
    let (input, standard, mut tail) = match args {
        [flag, file, rest @ ..] if flag == Path::new("--first") => (Some(file.as_path()), &args[..0], rest),
        [_, _, _, _, rest @ ..] => (None, &args[..4], rest),
        _ => return Err(USAGE.into()),
    };
    let mut bins = vec![("a", exe)];
    let mut selected = None;
    let mut atlas = None;
    let mut requested = None;
    let mut reference = None;
    let mut steps = if input.is_some() { 1 } else { 4 };
    while let Some((key, rest)) = tail.split_first() {
        tail = rest;
        let mut value = || -> Result<&PathBuf> {
            let (arg, rest) = tail.split_first().ok_or(USAGE)?;
            tail = rest;
            Ok(arg)
        };
        match key.to_str() {
            Some("--runs") if requested.is_none() => requested = Some(match value()?.to_str() {
                Some("1") => 1, Some("3") => 3, _ => return Err(USAGE.into()),
            }),
            Some("--gate") if reference.is_none() => reference = Some(value()?),
            Some("--pair") if bins.len() == 1 => bins.push(("b", value()?)),
            Some("--case") if input.is_none() => selected = Some(value()?.to_str().ok_or(USAGE)?),
            Some("--atlas-pump") if input.is_none() && atlas.is_none() => atlas = Some(value()?),
            Some("--first") if steps == 4 => steps = 1,
            Some("--control") if steps == 4 => steps = 5,
            _ => return Err(USAGE.into()),
        }
    }
    if reference.is_some() && (steps != 4 || atlas.is_some() || selected.is_some()
        || requested.is_some() || bins.len() != 1) {
        return Err(USAGE.into());
    }
    let rounds = requested.unwrap_or(3);
    let mut models = Vec::new();
    if let Some(file) = input {
        models.push(Case { name: "custom", original: fs::read_to_string(file)?, moved: String::new(), color: String::new() });
    }
    for (i, file) in standard.iter().chain(atlas).enumerate() {
        if selected.is_none_or(|s| s == NAMES[i]) {
            models.push(prepare(i, fs::read_to_string(file)?)?);
        }
    }
    if models.is_empty() { return Err(USAGE.into()); }
    let mut report = json!({"runs":rounds,"steps":steps,"rayon":env::var("RAYON_NUM_THREADS").ok(),
        "environment":gate::environment(),"samples":[],"median":{}});
    let gate = reference.map(|file| gate::Reference::read(file, &models, &report)).transpose()?;
    let timeout = gate.as_ref().map(|_| std::time::Duration::from_secs(60));
    for (arm, bin) in &bins {
        report["binary_sha256"][arm] = json!(sha256_hex(&fs::read(bin)?));
    }
    fs::create_dir(out)?;
    let mut groups = BTreeMap::<String, Vec<usize>>::new();
    for round in 1..=rounds {
        if round > 1 { models.reverse(); bins.reverse(); }
        for model in &models {
            for &(arm, bin) in &bins {
                let dir = out.join(format!("{round}-{arm}-{}", model.name));
                println!("round {round} {arm} {}", model.name);
                for mut row in cycle(bin, &dir, model, steps, round == 1, input, timeout)? {
                    row["round"] = json!(round);
                    row["arm"] = json!(arm);
                    row["case"] = json!(model.name);
                    let key = format!("{arm}/{}/{}", model.name, row["step"].as_str().unwrap());
                    let all = report["samples"].as_array_mut().unwrap();
                    groups.entry(key).or_default().push(all.len());
                    all.push(row);
                }
            }
        }
    }
    for (key, ids) in groups {
        let group: Vec<_> = ids.iter().map(|&i| &report["samples"][i]).collect();
        let mut median = medians(&group);
        median["same_glb"] = json!(group.iter().all(|r| r["glb"]["sha256"] == group[0]["glb"]["sha256"]));
        report["median"][key] = median;
    }
    report["elapsed_ms"] = json!(start.elapsed().as_secs_f64() * 1000.0);
    save(&out.join("results.json"), &report)?;
    if let Some(reference) = gate {
        let outcome = reference.compare(&models, &report)?;
        save(&out.join("gate.json"), &outcome)?;
        return gate::summarize(&outcome);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_input_never_enters_the_edit_cycle() {
        let model = Case { name: "custom", original: "test".into(), moved: String::new(), color: String::new() };
        let invalid = Path::new("");
        assert_eq!(cycle(invalid, invalid, &model, 4, false, Some(invalid), None).unwrap_err().to_string(), USAGE);
    }

    #[test]
    fn independent_medians_and_unavailable_counters() {
        let a = json!({"cpu":9,"ram":5,"gpu":1});
        let b = json!({"cpu":7,"ram":10,"gpu":null});
        let c = json!({"cpu":4,"ram":8,"gpu":2});
        assert_eq!(medians(&[&a,&b,&c]), json!({"cpu":7,"ram":8}));
    }

    #[test]
    fn atlas_edits_one_bolt_and_only_the_named_color() {
        let case = prepare(4, "let red = \"#a81f1b\"\npart a = b(-24cm, 23.5cm)\n\"#a81f1b\"".into()).unwrap();
        assert!(case.moved.contains("= b(-23.8cm, 23.5cm)"));
        assert_eq!(case.color.matches("#a81f1b").count(), 1);
        assert!(case.color.contains("#ac351d"));
    }

    #[test]
    fn cumulative_pump_edits_and_ambiguous_input() {
        let source = include_str!("../../../docs/parts/pump.rz");
        let case = prepare(1, source.to_owned()).unwrap();
        assert_ne!(case.original, case.moved);
        assert_eq!(case.color.replace("#90572b", "#b08d3c"), case.moved);
        assert!(prepare(1, source.repeat(2)).is_err());
    }
}
