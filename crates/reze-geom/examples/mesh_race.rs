//! Heavy mesh jobs, timed as whole program runs:
//!
//!     cargo run --release -p reze-geom --example mesh_race -- NEW.exe [OLD.exe] [--runs 3] [--only join,cut] [--dir DIR]
//!
//! Prints seconds, processor seconds and peak memory (medians). With OLD.exe both take turns, and the
//! exit code is 1 when NEW needs clearly more processor time or memory for a job, or gives an error.
//! Processor time is what counts: it hardly changes when the PC is busy.
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::time::Instant;

fn file(dir: &str, name: &str) -> Value {
    json!({"op": "file", "path": format!("{dir}/{name}.glb")})
}

fn moved(x: f64, y: f64, z: f64, inner: Value) -> Value {
    json!({"op": "transform", "translation": [x, y, z], "inner": inner})
}

fn boolean(kind: &str, lhs: Value, rhs: Value) -> Value {
    json!({"op": "boolean", "kind": kind, "lhs": lhs, "rhs": rhs})
}

fn rod(r: f64, h: f64) -> Value {
    json!({"op": "cylinder", "r": r, "h": h, "segs": 32})
}

fn make(recipe: Value) -> Vec<Value> {
    vec![json!({"op": "create_mesh", "id": "a", "recipe": recipe})]
}

fn save(recipe: Value, path: String) -> Vec<Value> {
    let mut all = make(recipe);
    all.push(json!({"op": "create_node", "id": "n", "mesh_id": "a"}));
    all.push(json!({"op": "export_glb", "path": path}));
    all
}

fn ball(segs: u32) -> Value {
    json!({"op": "sphere", "r": 1.0, "segs": segs})
}

/// Name and commands of every job. The balls have about a million triangles.
fn jobs(dir: &str) -> Vec<(&'static str, Vec<Value>)> {
    let big = || file(dir, "ball");
    let next = || moved(1.0, 0.0, 0.0, big());
    let one_by_one = (0..24).fold(big(), |body, i| {
        let turn = i as f64 * std::f64::consts::TAU / 24.0;
        boolean("difference", body, moved(0.6 * turn.cos(), -1.5, 0.6 * turn.sin(), rod(0.05, 3.0)))
    });
    let rods: Vec<Value> = (0..11).map(|i| moved(i as f64 - 5.0, -1.5, 0.0, rod(0.3, 3.0))).collect();
    let block = json!({"op": "box", "w": 12, "h": 2, "d": 1, "segs": [1, 1, 1]});
    let grid = json!({"op": "box", "w": 2, "h": 2, "d": 2, "segs": [24, 24, 24]});
    vec![
        ("start", vec![json!({"op": "ping"})]),
        ("join", make(boolean("union", big(), next()))),
        ("cut", make(boolean("difference", big(), next()))),
        ("holes24", make(one_by_one)),
        ("holes11", make(boolean("difference", block, json!({"op": "merge", "ops": rods})))),
        ("unwrap", make(json!({"op": "unwrap_uv", "tex_size": 2048, "padding_px": 4, "inner": file(dir, "part")}))),
        ("remesh", make(json!({"op": "modify", "kind": "remesh", "size": 0.02, "inner": file(dir, "part")}))),
        ("smooth", make(json!({"op": "subdiv", "levels": 4, "creases": [], "preserve_uvs": false, "inner": grid}))),
        ("reduce", make(json!({"op": "modify", "kind": "decimate", "ratio": 0.1, "inner": big()}))),
        ("open", vec![json!({"op": "import_glb", "path": format!("{dir}/ball.glb"), "prefix": "p_"})]),
        ("save", save(big(), format!("{dir}/saved.glb"))),
    ]
}

/// Files the jobs read: a ball of a million triangles and a part of 90 thousand with holes in it.
fn inputs(dir: &str) -> Vec<(&'static str, Vec<Value>)> {
    let ring = json!({"op": "torus", "major_r": 1.0, "minor_r": 0.4, "maj_segs": 300, "min_segs": 150});
    let rods: Vec<Value> = (0..8)
        .map(|i| i as f64 * std::f64::consts::TAU / 8.0)
        .map(|t| moved(t.cos(), -1.0, t.sin(), rod(0.15, 2.0)))
        .collect();
    let part = boolean("difference", ring, json!({"op": "merge", "ops": rods}));
    vec![("ball", save(ball(1000), format!("{dir}/ball.glb"))), ("part", save(part, format!("{dir}/part.glb")))]
}

#[derive(Clone, Copy, Default, PartialEq, PartialOrd)]
struct Cost {
    wall: f64,
    cpu: f64,
    peak: f64,
}

fn run(exe: &str, dir: &str, name: &str, commands: &[Value]) -> Result<Cost, String> {
    let path = format!("{dir}/{name}.jsonl");
    let text: Vec<String> = commands.iter().map(Value::to_string).collect();
    std::fs::write(&path, text.join("\n") + "\n").map_err(|e| e.to_string())?;
    let start = Instant::now();
    let mut child = Command::new(exe)
        .args(["run-script", &path, "--quiet"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("{exe}: {e}"))?;
    let status = child.wait().map_err(|e| e.to_string())?;
    let wall = start.elapsed().as_secs_f64();
    if !status.success() {
        return Err(format!("{name} failed: {status}"));
    }
    let (cpu, peak) = used(&child);
    Ok(Cost { wall, cpu, peak })
}

/// Processor seconds and peak megabytes of a finished program.
#[cfg(windows)]
fn used(child: &std::process::Child) -> (f64, f64) {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[derive(Default)]
    struct Memory {
        size: u32,
        faults: u32,
        peak: usize,
        rest: [usize; 7],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetProcessTimes(p: *mut std::ffi::c_void, made: *mut u64, ended: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        fn K32GetProcessMemoryInfo(p: *mut std::ffi::c_void, m: *mut Memory, size: u32) -> i32;
    }
    let size = std::mem::size_of::<Memory>() as u32;
    let (mut t, mut m) = ([0u64; 4], Memory { size, ..Default::default() });
    let p = child.as_raw_handle();
    let [made, ended, kernel, user] = &mut t;
    // SAFETY: the handle is open as long as `child` is, and every pointer is to a local of the size named.
    unsafe {
        GetProcessTimes(p, made, ended, kernel, user);
        K32GetProcessMemoryInfo(p, &mut m, size);
    }
    ((t[2] + t[3]) as f64 * 1e-7, m.peak as f64 / 1048576.0)
}

#[cfg(not(windows))]
fn used(_: &std::process::Child) -> (f64, f64) {
    (f64::NAN, f64::NAN)
}

fn median(all: &[Cost]) -> Cost {
    let mid = |get: fn(&Cost) -> f64| {
        let mut v: Vec<f64> = all.iter().map(get).collect();
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    Cost { wall: mid(|c| c.wall), cpu: mid(|c| c.cpu), peak: mid(|c| c.peak) }
}

fn main() -> ExitCode {
    let (mut exes, mut runs, mut only, mut dir) = (Vec::new(), 3, None, "target/mesh-race".to_string());
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut value = || args.next().expect("a value after the option");
        match a.as_str() {
            "--runs" => runs = value().parse().expect("a number of runs"),
            "--only" => only = Some(value().split(',').map(String::from).collect::<Vec<_>>()),
            "--dir" => dir = value(),
            _ => exes.push(a),
        }
    }
    assert!((1..=2).contains(&exes.len()), "mesh_race NEW.exe [OLD.exe] [--runs 3] [--only join,cut] [--dir DIR]");
    std::fs::create_dir_all(&dir).expect("the folder can be made");
    let dir = std::path::absolute(&dir).expect("a path").to_string_lossy().replace('\\', "/");
    for (name, commands) in inputs(&dir) {
        if !Path::new(&format!("{dir}/{name}.glb")).exists() {
            run(exes.last().unwrap(), &dir, &format!("make-{name}"), &commands).expect("the input can be made");
        }
    }
    let mut slower = Vec::new();
    println!("job\tprogram\tseconds\tcpu\tpeak MB\tcpu of every run");
    for (name, commands) in jobs(&dir) {
        if only.as_ref().is_some_and(|o| !o.iter().any(|x| x == name)) {
            continue;
        }
        let mut costs = vec![Vec::new(); exes.len()];
        for turn in 0..runs {
            for k in 0..exes.len() {
                let k = (k + turn) % exes.len();
                match run(&exes[k], &dir, name, &commands) {
                    Ok(c) => costs[k].push(c),
                    Err(e) if k == 0 => slower.push(e),
                    Err(e) => println!("{name}\told\t{e}"),
                }
            }
        }
        for (k, c) in costs.iter().enumerate().filter(|c| !c.1.is_empty()) {
            let m = median(c);
            let each: Vec<String> = c.iter().map(|c| format!("{:.2}", c.cpu)).collect();
            println!("{name}\t{}\t{:.2}\t{:.2}\t{:.0}\t{}", ["new", "old"][k], m.wall, m.cpu, m.peak, each.join(" "));
        }
        if let [new, old] = &costs[..] {
            if new.is_empty() || old.is_empty() {
                continue;
            }
            // the best runs: anything above them is the other programs' doing
            let best = |c: &[Cost], get: fn(&Cost) -> f64| c.iter().map(get).fold(f64::MAX, f64::min);
            let (a, b) = (best(new, |c| c.cpu), best(old, |c| c.cpu));
            if a > b * 1.25 + 0.05 {
                slower.push(format!("{name} takes {a:.2} s of processor time, it was {b:.2}"));
            }
            let (a, b) = (best(new, |c| c.peak), best(old, |c| c.peak));
            if a > b * 1.2 + 16.0 {
                slower.push(format!("{name} takes {a:.0} MB, it was {b:.0}"));
            }
        }
    }
    let _ = std::fs::remove_file(format!("{dir}/saved.glb"));
    slower.iter().for_each(|s| println!("WORSE: {s}"));
    ExitCode::from(!slower.is_empty() as u8)
}
