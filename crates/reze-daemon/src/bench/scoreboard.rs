//! A repeatable edit cycle through the installed CLI, including process startup.
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command, time::Instant};

const PUMP: &str = include_str!("../../../../docs/parts/pump.rz");
const ELBOW: &str = include_str!("../../../reze-script/examples/pipe_elbow.rz");

struct Case<'a> {
    name: &'static str,
    source: &'a str,
    bolt: String,
    color: String,
}

fn case<'a>(
    name: &'static str,
    source: &'a str,
    moves: &[(&str, &str)],
    paint: (&str, &str),
) -> Result<Case<'a>, String> {
    let edit = |s: &str, (from, to): (&str, &str)| {
        if s.matches(from).count() != 1 {
            return Err(format!(
                "{name}: expected exactly one '{from}'. Use the original benchmark script."
            ));
        }
        Ok(s.replacen(from, to, 1))
    };
    let bolt = moves.iter().try_fold(source.to_string(), |s, &pair| edit(&s, pair))?;
    // An edit must change just one thing relative to the preceding step.
    let color = edit(&bolt, paint)?;
    Ok(Case {
        name,
        source,
        bolt,
        color,
    })
}

fn cases(signal: &str) -> Result<[Case<'_>; 3], String> {
    Ok([
        case(
            "pump",
            PUMP,
            &[("-10cm + i*72cm", "-10cm + i*72cm + floor((i+j)/2)*2mm")],
            ("#b08d3c", "#90572b"),
        )?,
        case(
            "pipe_elbow",
            ELBOW,
            &[
                ("fn flange()", "fn flange(dx = 0mm)"),
                ("move(8.5cm, 3cm, 0m)", "move(8.5cm + floor(i/5)*dx, 3cm, 0m)"),
                ("let foot = flange()", "let foot = flange(2mm)"),
            ],
            ("#2d6a4f", "#375d8a"),
        )?,
        case(
            "crossing-signal",
            signal,
            &[(
                "boltf(24mm,30mm) |> move(0m,0m,39mm)",
                "boltf(24mm,30mm) |> move(2mm,0m,39mm)",
            )],
            ("\"#e2a90f\", 0.42", "\"#d99318\", 0.42"),
        )?,
    ])
}

fn timed(child: &mut Command) -> Result<(f64, Value), String> {
    let start = Instant::now();
    let out = child.output().map_err(|e| format!("cannot launch reze: {e}"))?;
    let ms = start.elapsed().as_secs_f64() * 1000.;
    if !out.status.success() {
        return Err(format!(
            "{}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let result = serde_json::from_slice(&out.stdout).map_err(|e| format!("invalid command result: {e}"))?;
    Ok((ms, result))
}

fn sample(exe: &Path, dir: &Path, model: &Case, keep: Option<&Path>) -> Result<Value, String> {
    let rz = dir.join("model.rz");
    let glb = dir.join("model.glb");
    let png = dir.join("first.png");
    let cache = dir.join("cache");
    let make = |source: Option<&str>| {
        if let Some(text) = source {
            reze_files::write(&rz, text).map_err(|e| e.to_string())?;
        }
        timed(
            Command::new(exe)
                .arg("make")
                .arg(&rz)
                .arg("-o")
                .arg(&glb)
                .arg("--cache")
                .arg(&cache)
                .arg("--times"),
        )
    };
    let (cold, built) = make(Some(model.source))?;
    let (shot, picture) = timed(
        Command::new(exe)
            .args(["shot", "--notes"])
            .arg(&glb)
            .arg("-o")
            .arg(&png)
            .args(["--size", "1280x720"]),
    )?;
    if !png.is_file() || picture["width"] != 1280 || picture["height"] != 720 {
        return Err("expected one 1280x720 picture".into());
    }
    let read = || fs::read(&glb).map_err(|e| e.to_string());
    let original = read()?;
    if let Some(out) = keep {
        reze_files::write(out.join(format!("{}.glb", model.name)), &original).map_err(|e| e.to_string())?;
        fs::copy(&png, out.join(format!("{}.png", model.name))).map_err(|e| e.to_string())?;
    }
    let (unchanged, warm) = make(None)?;
    if read()? != original {
        return Err("unchanged rebuild changed the GLB".into());
    }
    let (bolt, moved) = make(Some(&model.bolt))?;
    let moved_bytes = read()?;
    if moved_bytes == original {
        return Err("bolt edit left the GLB unchanged".into());
    }
    let (color, painted) = make(Some(&model.color))?;
    if read()? == moved_bytes {
        return Err("color edit left the GLB unchanged".into());
    }
    Ok(json!({
        "cold_ms":cold, "unchanged_ms":unchanged, "bolt_ms":bolt, "color_ms":color,
        "first_picture_ms":cold+shot, "shot_ms":shot, "file_bytes":original.len(),
        "draw_calls":built["render"]["draw_calls"], "texture_mib_rgba8":built["render"]["texture_mb_rgba8"],
        "stages":{"cold":built["times"], "unchanged":warm["times"], "bolt":moved["times"], "color":painted["times"]},
        "triangles":built["total_triangles"], "card":picture["card"], "notes":picture["notes"],
        "check":built["check"], "warnings":built["warnings"]
    }))
}

const METRICS: [&str; 9] = [
    "cold_ms",
    "unchanged_ms",
    "bolt_ms",
    "color_ms",
    "first_picture_ms",
    "shot_ms",
    "file_bytes",
    "draw_calls",
    "texture_mib_rgba8",
];

fn median(runs: &[Value]) -> Result<Value, String> {
    if runs.len() != 3 {
        return Err("need three complete runs".into());
    }
    let mut mid = json!({});
    for k in METRICS {
        let mut values = [0, 1, 2].map(|i| &runs[i][k]);
        if values.iter().any(|v| !v.is_number()) {
            return Err(format!("missing measurement: {k}"));
        }
        values.sort_by(|a, b| a.as_f64().unwrap().total_cmp(&b.as_f64().unwrap()));
        mid[k] = values[1].clone();
    }
    Ok(mid)
}

pub(super) fn run(input: &Path, output: &Path, keep: Option<&Path>) -> Result<(), String> {
    reze_files::used(input);
    let signal = fs::read_to_string(input).map_err(|e| format!("{}: {e}", input.display()))?;
    let models = cases(&signal)?;
    // A missing scan library would otherwise fail only after six complete edit cycles.
    for name in ["metal046b", "paintedmetal012", "concrete036", "diamondplate008c"] {
        reze_tex::scan::find(name).map_err(|e| format!("crossing-signal: {e}"))?;
    }
    let report = reze_files::Out::new(output).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(path) = keep {
        fs::create_dir(path).map_err(|e| format!("use a new folder for --keep '{}': {e}", path.display()))?;
    }
    let mut rows = vec![];
    println!(
        "{:<16} {:>9} {:>10} {:>9} {:>9} {:>11} {:>10} {:>6} {:>8}",
        "median of 3",
        "cold ms",
        "repeat ms",
        "bolt ms",
        "color ms",
        "picture ms",
        "GLB bytes",
        "draws",
        "tex MiB"
    );
    for model in models {
        let mut runs = vec![];
        for n in 1..=3 {
            let dir = output.with_file_name(format!(".reze-score-{}-{n}", std::process::id()));
            // Never reuse or remove a directory that already existed.
            fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            eprintln!("{} {n}/3", model.name);
            let result = sample(&exe, &dir, &model, keep.filter(|_| n == 1));
            let cleanup = fs::remove_dir_all(&dir);
            runs.push(result.map_err(|e| format!("{} run {n}: {e}", model.name))?);
            cleanup.map_err(|e| format!("removing '{}': {e}", dir.display()))?;
        }
        let m = median(&runs)?;
        let f = |k: &str| m[k].as_f64().unwrap();
        println!(
            "{:<16} {:>9.1} {:>10.1} {:>9.1} {:>9.1} {:>11.1} {:>10} {:>6} {:>8.1}",
            model.name,
            f("cold_ms"),
            f("unchanged_ms"),
            f("bolt_ms"),
            f("color_ms"),
            f("first_picture_ms"),
            m["file_bytes"],
            m["draw_calls"],
            f("texture_mib_rgba8")
        );
        rows.push(json!({"model":model.name, "median":m, "samples":runs}));
    }
    let data = json!({"version":1, "runs":3, "models":rows,
        "method":"Wall ms, new process per command, empty model cache per run. Cold + 1280x720 shot = first picture. Cumulative 2 mm bolt and paint edits. Render estimates: one draw per mesh node, RGBA8 with mips."});
    fs::write(report.path(), format!("{data:#}\n")).map_err(|e| e.to_string())?;
    report.done().map_err(|e| e.to_string())?;
    println!("Saved {}", output.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn medians_are_per_metric_and_never_fill_in_a_missing_value() {
        let mut rows =
            [2, 3, 1].map(|n| Value::Object(METRICS.map(|k| (k.to_string(), json!(n))).into_iter().collect()));
        rows[0]["bolt_ms"] = json!(4.5);
        let m = median(&rows).unwrap();
        assert_eq!(m["bolt_ms"], 3);
        assert_eq!(m["cold_ms"], 2);
        rows[0]["draw_calls"] = Value::Null;
        assert!(median(&rows).is_err());
    }

    #[test]
    fn both_examples_compile_and_each_edit_changes_the_commands() {
        assert!(cases("not the crossing signal").is_err());
        let models = cases("boltf(24mm,30mm) |> move(0m,0m,39mm) \"#e2a90f\", 0.42").unwrap();
        for m in &models[..2] {
            let [before, moved, painted] =
                [m.source, &m.bolt, &m.color].map(|s| reze_script::compile(s, &[]).unwrap());
            assert!(before != moved && moved != painted, "{}", m.name);
        }
    }
}
