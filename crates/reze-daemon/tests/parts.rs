//! `reze make` and `reze check` on every ready part at two sizes, and on the demos, through the real program.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::Value;

const LIST: &str = include_str!("../../../docs/parts/parts.txt");

fn dir() -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join("parts");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn check(name: &str, script: &str) -> Value {
    let (rz, glb) = (dir().join(format!("{name}.rz")), dir().join(format!("{name}.glb")));
    std::fs::write(&rz, script).unwrap();
    let reze = env!("CARGO_BIN_EXE_reze");
    let made = Command::new(reze).args(["make", rz.to_str().unwrap(), "-o", glb.to_str().unwrap(), "--no-check"]).output().unwrap();
    assert!(made.status.success(), "{name}: {}", String::from_utf8_lossy(&made.stderr));
    let r = Command::new(reze).args(["check", glb.to_str().unwrap(), "--json"]).output().unwrap();
    serde_json::from_slice(&r.stdout).unwrap_or_else(|_| panic!("{name}: {}", String::from_utf8_lossy(&r.stderr)))
}

/// What is wrong with it, if anything.
fn faults(name: &str, script: &str) -> Option<String> {
    let v = check(name, script);
    let clean = v["errors"] == 0 && v["warnings"] == 0;
    (!clean).then(|| format!("{script}\n{:#}", v["findings"]))
}

#[test]
fn every_part_is_clean_at_two_sizes() {
    let jobs: Vec<(String, String)> = LIST
        .lines()
        .filter(|l| !l.is_empty())
        .flat_map(|l| {
            let (a, b) = l.split_once('|').unwrap();
            [(a, "a"), (b, "b")].map(|(call, n)| {
                let name = call.split('(').next().unwrap();
                // these two are loose heads until they sit on a plate
                let plate = if ["rivet_row", "bolt_ring"].contains(&name) { " + (box(2m, 1cm, 2m) |> move(0m, -5mm, 0m))" } else { "" };
                (format!("{name}_{n}"), format!("use \"parts\"\nshow {call}{plate}"))
            })
        })
        .collect();
    assert!(jobs.len() >= 120);
    let next = AtomicUsize::new(0);
    let bad: Vec<String> = std::thread::scope(|s| {
        let work = || {
            let mut bad = Vec::new();
            while let Some((name, script)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) {
                bad.extend(faults(name, script));
            }
            bad
        };
        let hands: Vec<_> = (0..4).map(|_| s.spawn(work)).collect();
        hands.into_iter().flat_map(|h| h.join().unwrap()).collect()
    });
    assert!(bad.is_empty(), "{} are not clean:\n{}", bad.len(), bad.join("\n"));
}

#[test]
fn the_demos_move_without_a_clash() {
    for name in ["moving_fittings", "lifting_ram", "gear_pair", "chain_drive", "pump"] {
        let script = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/parts").join(format!("{name}.rz"))).unwrap();
        let v = check(name, &script);
        // the fittings hang in the air on purpose, so only that demo may have loose pieces
        let loose = name == "moving_fittings" && v["findings"].as_array().unwrap().iter().all(|f| f["kind"] == "loose");
        // lugs and guards are welded on, sunk a little into what carries them, which is only pointed out
        let welded = v["findings"].as_array().unwrap().iter().all(|f| f["kind"] == "overlap");
        assert!(v["errors"] == 0 && (welded || loose), "{name}: {v:#}");
    }
}

/// The check that the two tests above rest on does see a wrong fit.
#[test]
fn gears_too_close_are_caught() {
    let demo = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/parts/gear_pair.rz")).unwrap();
    let from = "let g = gear_gap(3mm, 20, 31)";
    assert!(demo.contains(from));
    let v = check("gears_close", &demo.replace(from, "let g = gear_gap(3mm, 20, 31) - 2mm"));
    assert!(v["errors"].as_i64().unwrap() > 0, "{v:#}");
}
