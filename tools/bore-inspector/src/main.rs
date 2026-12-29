//! Inspect the exported triangles, including material inside the nominal opening.
mod bevel;
mod glb;
mod inspect;
mod rims;
mod spatial;
mod sweep;
mod walls;

use glam::DVec3;
use serde::Serialize;

type Triangle = [DVec3; 3];

#[derive(Debug)]
struct Part {
    name: String,
    triangles: Vec<Triangle>,
}

#[derive(Serialize, Debug)]
struct Section {
    from_mm: f64,
    to_mm: f64,
    diameter_mm: f64,
    end_diameter_mm: f64,
    rim_fit_error_mm: f64,
    part: String,
}

#[derive(Serialize, Debug)]
struct Obstruction {
    floor: bool,
    part: String,
    from_mm: f64,
    to_mm: f64,
    thickness_mm: f64,
    start_mm: [f64; 3],
    end_mm: [f64; 3],
    axis_clearance_mm: f64,
}

#[derive(Serialize, Debug)]
struct Bore {
    kind: &'static str,
    start_mm: [f64; 3],
    end_mm: [f64; 3],
    axis: [f64; 3],
    diameter_mm: f64,
    inscribed_diameter_mm: f64,
    length_mm: f64,
    sections: Vec<Section>,
    obstructions: Vec<Obstruction>,
}

use std::{env, fs::File, io::Read, path::PathBuf, process::ExitCode};

const USAGE: &str = "bore-inspector FILE.glb [--json] [--require-through MM [--at X,Y,Z]
                    [--length MM] [--count N] [--tolerance MM]]

Find circular bores in the default scene at rest. All measurements are in mm.
--require-through checks the nominal minimum diameter. At least one match is
required and every match must be through. --at restricts matches to axes
passing through a point on the bore segment. Tolerance defaults to 0.05 mm.
Exit 0 inventory or pass, 1 requirement failed, 2 invalid input or usage.";

#[derive(Serialize)]
struct Requirement {
    diameter_mm: f64,
    length_mm: Option<f64>,
    at_mm: Option<[f64; 3]>,
    tolerance_mm: f64,
    count: Option<usize>,
    matched: usize,
    failures: Vec<String>,
}

impl Requirement {
    fn check(&mut self, bores: &[Bore]) {
        for (i, b) in bores.iter().enumerate() {
            if (b.diameter_mm - self.diameter_mm).abs() > self.tolerance_mm {
                continue;
            }
            if let Some(p) = self.at_mm {
                let d = DVec3::from_array(p) - DVec3::from_array(b.start_mm);
                let axis = DVec3::from_array(b.axis);
                if (d - axis * d.dot(axis).clamp(0., b.length_mm)).length() > self.tolerance_mm {
                    continue;
                }
            }
            self.matched += 1;
            if b.kind != "through" {
                self.failures.push(format!("bore {} is {}", i + 1, b.kind));
            }
            if let Some(expected) = self.length_mm {
                if (expected - b.length_mm).abs() > self.tolerance_mm {
                    self.failures.push(format!(
                        "bore {} length {:.4} mm, expected {expected} mm",
                        i + 1,
                        b.length_mm
                    ));
                }
            }
        }
        if self.matched == 0 {
            self.failures
                .push(format!("no matching {:.4} mm bore", self.diameter_mm));
        } else if let Some(n) = self.count {
            if n != self.matched {
                self.failures
                    .push(format!("matched {} bores, expected {n}", self.matched));
            }
        }
    }
}

fn number(s: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .ok()
        .filter(|n| n.is_finite())
        .ok_or_else(|| format!("expected a finite number, got {s:?}"))
}

fn parse() -> Result<(PathBuf, Option<Requirement>), String> {
    let mut args = env::args_os().skip(1);
    let mut path = None;
    let mut req = Requirement {
        diameter_mm: 0.,
        length_mm: None,
        at_mm: None,
        tolerance_mm: 0.05,
        count: None,
        matched: 0,
        failures: vec![],
    };
    let mut filtered = false;
    let mut seen = std::collections::HashSet::new();
    while let Some(arg) = args.next() {
        let flag = arg.to_string_lossy();
        if !flag.starts_with('-') {
            if path.replace(PathBuf::from(arg)).is_some() {
                return Err("provide one GLB at a time".into());
            }
            continue;
        }
        if !seen.insert(flag.to_string()) {
            return Err(format!("duplicate option {flag}"));
        }
        let mut value = || {
            args.next()
                .and_then(|v| v.into_string().ok())
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match &*flag {
            "--json" => continue,
            "--require-through" | "--tolerance" | "--length" => {
                let n = number(&value()?)?;
                if n <= 0. {
                    return Err(format!("{flag} must be positive"));
                }
                match &*flag {
                    "--require-through" => req.diameter_mm = n,
                    "--length" => req.length_mm = Some(n),
                    _ => req.tolerance_mm = n,
                }
            }
            "--count" => {
                req.count = Some(
                    value()?
                        .parse::<usize>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or("--count must be a positive integer")?,
                )
            }
            "--at" => {
                let v = value()?
                    .split(',')
                    .map(|s| number(s.trim()))
                    .collect::<Result<Vec<_>, _>>()?;
                req.at_mm = Some(v.try_into().map_err(|_| "--at needs X,Y,Z in mm")?);
            }
            _ => return Err(format!("unknown option {flag}, see --help")),
        }
        filtered = true;
    }
    if filtered && req.diameter_mm == 0. {
        return Err("use --require-through MM with requirement options".into());
    }
    Ok((path.ok_or(USAGE)?, filtered.then_some(req)))
}

fn xyz(p: [f64; 3]) -> String {
    format!("[{:.4}, {:.4}, {:.4}]", p[0], p[1], p[2])
}
fn show(bores: &[Bore]) {
    println!("{} bore(s) in mm, world coordinates", bores.len());
    for (i, b) in bores.iter().enumerate() {
        println!(
            "#{} {}  diameter {:.4}  across flats {:.4}  length {:.4}",
            i + 1,
            b.kind,
            b.diameter_mm,
            b.inscribed_diameter_mm,
            b.length_mm
        );
        println!(
            "  {} -> {}  axis {}",
            xyz(b.start_mm),
            xyz(b.end_mm),
            xyz(b.axis)
        );
        for s in &b.sections {
            let slope = if s.diameter_mm == s.end_diameter_mm {
                String::new()
            } else {
                format!(" -> {:.4}", s.end_diameter_mm)
            };
            println!(
                "  wall {:.4}..{:.4}  diameter {:.4}{}  {:?}",
                s.from_mm, s.to_mm, s.diameter_mm, slope, s.part
            );
            if s.rim_fit_error_mm > 0.01 {
                println!(
                    "    curved or uneven rim, plane fit within {:.4} mm",
                    s.rim_fit_error_mm
                );
            }
        }
        for o in &b.obstructions {
            println!(
                "  {} {:.4}..{:.4}  thickness {:.4}  axis clearance {:.4}  {:?}",
                if o.floor { "floor" } else { "obstruction" },
                o.from_mm,
                o.to_mm,
                o.thickness_mm,
                o.axis_clearance_mm,
                o.part
            );
            println!("    {} -> {}", xyz(o.start_mm), xyz(o.end_mm));
        }
    }
}

fn run(json: bool) -> Result<bool, String> {
    let (path, mut requirement) = parse()?;
    const MAX: u64 = glb::MAX_FILE_BYTES as u64;
    let mut bytes = Vec::new();
    File::open(&path)
        .and_then(|f| f.take(MAX + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX {
        return Err("GLB exceeds 512 MiB, export a smaller assembly".into());
    }
    let mut parts = glb::load(&bytes)?;
    drop(bytes);
    let triangles = parts.iter().map(|p| p.triangles.len()).sum::<usize>();
    let bores = inspect::inspect(&mut parts)?;
    if let Some(req) = &mut requirement {
        req.check(&bores)
    }
    let passed = requirement.as_ref().is_none_or(|r| r.failures.is_empty());
    if json {
        println!(
            "{}",
            serde_json::json!({"ok":passed,"units":"mm","pose":"rest","triangles":triangles,"bores":bores,"requirement":requirement})
        );
    } else {
        show(&bores);
        if let Some(r) = requirement {
            println!(
                "{}  {:.4} mm through, matched {}",
                if passed { "PASS" } else { "FAIL" },
                r.diameter_mm,
                r.matched
            );
            for s in r.failures {
                println!("  {s}")
            }
        }
    }
    Ok(passed)
}

fn main() -> ExitCode {
    if env::args_os().skip(1).any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let json = env::args_os().skip(1).any(|a| a == "--json");
    match run(json) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            if json {
                println!("{}", serde_json::json!({"ok":false,"error":e}));
            } else {
                eprintln!("bore-inspector: {e}")
            }
            ExitCode::from(2)
        }
    }
}
