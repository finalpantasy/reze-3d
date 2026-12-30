//! `reze convert` and `reze info` for model files (see reze-io).

use std::{path::Path, time::Instant};

use reze_io::{Options, Up};
use serde_json::json;

const USAGE: &str = "reze convert IN -o OUT.glb|.fbx|.obj|.stl|.3mf [--unit mm|cm|m|in|NUMBER] [--up y|z]\nreze info IN [--unit ..] [--up ..]";

/// True when `info` should treat the argument as a model file.
pub fn is_model(path: &str) -> bool {
    let ext = Path::new(path).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    reze_io::EXTENSIONS.contains(&ext.as_str())
}

struct Args<'a> {
    input: &'a str,
    output: Option<&'a str>,
    options: Options,
}

fn parse(args: &[String]) -> Result<Args<'_>, String> {
    let (mut input, mut output, mut options) = (None, None, Options::default());
    let mut args = args.iter();
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "-o" | "--out" => output = Some(value()?.as_str()),
            "--unit" => {
                let v = value()?;
                options.unit = Some(match v.as_str() {
                    "mm" => 0.001,
                    "cm" => 0.01,
                    "m" => 1.0,
                    "in" => 0.0254,
                    other => other.parse().ok().filter(|x: &f64| *x > 0.0 && x.is_finite()).ok_or(format!("--unit is mm, cm, m, in or meters per file unit, not '{other}'"))?,
                });
            }
            "--up" => {
                options.up = Some(match value()?.as_str() {
                    "y" | "Y" => Up::Y,
                    "z" | "Z" => Up::Z,
                    other => return Err(format!("--up is y or z, not '{other}'")),
                })
            }
            _ if a.starts_with('-') => return Err(format!("unknown option {a}\n{USAGE}")),
            _ if input.is_none() => input = Some(a.as_str()),
            _ => return Err(format!("one input file only\n{USAGE}")),
        }
    }
    Ok(Args { input: input.ok_or(USAGE)?, output, options })
}

fn report(result: Result<String, String>) -> i32 {
    match result {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

pub fn cmd_info(args: &[String]) -> i32 {
    report(info(args))
}

pub(super) fn info(args: &[String]) -> Result<String, String> {
    parse(args).and_then(|a| {
        let start = Instant::now();
        let model = reze_io::load(Path::new(a.input), a.options)?;
        let open = start.elapsed().as_secs_f64() * 1e3;
        let mut info = model.info();
        info["bytes"] = json!(std::fs::metadata(a.input).map(|m| m.len()).unwrap_or(0));
        info["open_ms"] = json!((open * 100.0).round() / 100.0);
        Ok(info.to_string())
    })
}

pub fn cmd_convert(args: &[String]) -> i32 {
    report(convert(args))
}

pub(super) fn convert(args: &[String]) -> Result<String, String> {
    parse(args).and_then(|a| {
        let out = a.output.ok_or(format!("convert needs -o OUT.glb, .fbx, .obj, .stl or .3mf\n{USAGE}"))?;
        reze_files::used(a.input);
        reze_files::check(out).map_err(|e| e.to_string())?;
        let start = Instant::now();
        let model = reze_io::convert(Path::new(a.input), Path::new(out), a.options)?;
        Ok(json!({
            "triangles": model.triangles(),
            "bytes": std::fs::metadata(out).map(|m| m.len()).unwrap_or(0),
            "ms": (start.elapsed().as_secs_f64() * 1e4).round() / 10.0,
            "units": model.units,
            "warnings": model.warnings,
        })
        .to_string())
    })
}
