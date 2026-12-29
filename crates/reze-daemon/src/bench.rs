//! `reze bench`: builds large models with this program and prints time, memory and file size.

mod scoreboard;

use serde_json::Value;
use std::path::PathBuf;
use std::process::Command;
use std::time::Instant;

const STREET: &str = include_str!("../bench/street.rz");
const GEARS: &str = include_str!("../bench/gears.rz");
const DENSE: &str = include_str!("../bench/dense.rz");

const HELP: &str = "reze bench [--quick | --big] [--keep DIR]\n\
  no option  1 and 10 million triangles, about a minute\n\
  --quick    1 million only\n\
  --big      also 50 million (several GB of memory and disk)\n\
  --keep DIR write the scripts and models there and leave them\n\
reze bench --scoreboard CROSSING-SIGNAL.rz --json REPORT.json [--keep NEW_DIR]\n\
  Three runs each of the pump, pipe elbow and crossing signal. Includes edits\n\
  and first picture (Vulkan). --keep saves the first cold GLB and PNG of each.";

/// The most memory this process has asked for so far, in bytes. 0 when the system does not say.
#[cfg(windows)]
pub fn peak_bytes() -> u64 {
    #[repr(C)]
    #[derive(Default)]
    struct Counters {
        size: u32,
        faults: u32,
        /// peak working set, working set, four pool numbers, commit, peak commit
        amounts: [usize; 8],
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(process: isize, out: *mut Counters, size: u32) -> i32;
    }
    let size = std::mem::size_of::<Counters>() as u32;
    let mut c = Counters { size, ..Default::default() };
    // SAFETY: the struct has the documented layout and `size` is its real size.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, size) };
    if ok == 0 {
        0
    } else {
        c.amounts[7] as u64
    }
}

#[cfg(not(windows))]
pub fn peak_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("VmHWM:")).unwrap_or_default();
    line.split_whitespace().next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(0) * 1024
}

pub fn cmd_bench(args: &[String]) -> i32 {
    match bench(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn bench(args: &[String]) -> Result<(), String> {
    let (mut most, mut keep) = (1, None);
    let (mut signal, mut report) = (None, None);
    let mut args = args.iter();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--quick" => most = 0,
            "--big" => most = 2,
            "--scoreboard" => signal = Some(PathBuf::from(args.next().ok_or("--scoreboard needs the crossing-signal script")?)),
            "--json" => report = Some(PathBuf::from(args.next().ok_or("--json needs a report path")?)),
            "--keep" => keep = Some(PathBuf::from(args.next().ok_or("--keep needs a folder")?)),
            "-h" | "--help" => {
                println!("{HELP}");
                return Ok(());
            }
            _ => return Err(format!("unknown bench option: {a}\n{HELP}")),
        }
    }
    if signal.is_some() || report.is_some() {
        let (Some(input), Some(output)) = (signal, report) else {
            return Err(format!("use --scoreboard and --json together\n{HELP}"));
        };
        if most != 1 {
            return Err("--quick and --big are for the triangle benchmark only".into());
        }
        return scoreboard::run(&input, &output, keep.as_deref());
    }
    let dir = keep.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("reze-bench-{}", std::process::id())));
    std::fs::create_dir_all(&dir).map_err(|e| format!("failed making '{}': {e}", dir.display()))?;
    let done = table(&dir, most, keep.is_some());
    if keep.is_none() {
        let _ = std::fs::remove_dir_all(&dir);
    }
    done
}

fn table(dir: &std::path::Path, most: usize, keep: bool) -> Result<(), String> {
    let reze = std::env::current_exe().map_err(|e| format!("cannot find this program: {e}"))?;
    let scripts = [
        ("street", STREET, "houses", [2, 23, 115]),
        ("gears", GEARS, "side", [10, 33, 74]),
        ("dense", DENSE, "cuts", [289, 913, 2042]),
    ];
    for (name, text, ..) in scripts {
        std::fs::write(dir.join(format!("{name}.rz")), text).map_err(|e| e.to_string())?;
    }
    println!("{:<20} {:>9} {:>7} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8} {:>7} {:>9}",
        "model", "triangles", "meshes", "read s", "shapes s", "scene s", "save s", "check s",
        "report s", "total s", "peak GB", "file MB");
    let run = |label: String, name: &str, extra: &[String]| -> Result<(), String> {
        let glb = dir.join(format!("{}.glb", label.replace([' ', ','], "_")));
        let start = Instant::now();
        let out = Command::new(&reze)
            .arg("make")
            .arg(dir.join(format!("{name}.rz")))
            .arg("-o")
            .arg(&glb)
            .arg("--times")
            .args(extra)
            .output()
            .map_err(|e| format!("cannot start this program again: {e}"))?;
        let total = start.elapsed().as_secs_f64();
        if !out.status.success() {
            return Err(format!("{label}: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| format!("{label}: {e}"))?;
        let t = &v["times"];
        let s = |names: &[&str]| names.iter().filter_map(|n| t[*n]["ms"].as_f64()).sum::<f64>() / 1e3;
        // Validation can be the high-water mark, well after the write.
        let peak = t.as_object().into_iter().flat_map(|m| m.values())
            .filter_map(|step| step["peak_gb"].as_f64()).fold(0.0, f64::max);
        println!(
            "{label:<20} {:>9} {:>7} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {total:>8.2} {peak:>7.2} {:>9.1}",
            v["total_triangles"].as_u64().unwrap_or(0),
            v["meshes"].as_u64().unwrap_or(0),
            s(&["read", "target", "cache"]),
            s(&["shapes", "bakes", "compact", "atlas", "paint"]),
            s(&["scene"]),
            s(&["detail", "courses", "layout", "write", "output"]),
            s(&["check_input", "check"]),
            s(&["bounds", "expect", "report", "tidy"]),
            v["glb_bytes"].as_f64().unwrap_or(0.0) / 1e6,
        );
        if !keep {
            let _ = std::fs::remove_file(&glb);
        }
        Ok(())
    };
    let set = |k: &str, v: usize| vec!["--set".to_string(), format!("{k}={v}")];
    let plus = |mut a: Vec<String>, more: &[&str]| {
        a.extend(more.iter().map(|s| s.to_string()));
        a
    };
    for (size, label) in ["1M", "10M", "50M"].iter().enumerate().take(most + 1) {
        for (name, _, key, counts) in &scripts {
            run(format!("{name} {label}"), name, &plus(set(key, counts[size]), &["--no-cache"]))?;
        }
    }
    let (name, _, key, counts) = scripts[0];
    let n = counts[most.min(1)];
    let cache = dir.join("cache").to_string_lossy().into_owned();
    run("street unshared".into(), name, &plus(set(key, n), &["--no-cache", "--share", "off"]))?;
    run("street packed".into(), name, &plus(set(key, n), &["--no-cache", "--quantize", "--compress"]))?;
    run("street 4 levels".into(), name, &plus(set(key, n), &["--no-cache", "--lods", "4"]))?;
    run("street, first".into(), name, &plus(set(key, n), &["--cache", &cache]))?;
    run("street, one more".into(), name, &plus(set(key, n + 1), &["--cache", &cache]))
}
