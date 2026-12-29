//! `reze make` from the outside: sharing, streaming to disk and the cache.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;

fn folder(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("reze-massive-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn make(d: &Path, script: &str, args: &[&str]) -> (Value, Vec<u8>) {
    std::fs::write(d.join("a.rz"), script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reze"))
        .current_dir(d)
        .args(["make", "a.rz", "-o", "a.glb"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    (serde_json::from_slice(&out.stdout).unwrap(), std::fs::read(d.join("a.glb")).unwrap())
}

const BOLTS: &str = "let h = 5cm
let bolt = (cylinder(2cm, h, 48) |> bevel(2mm, 2)) - (box(1cm, 1cm, 1cm) |> move(0m, h, 0m))
show box(3m, 1cm, 3m)
show for i in 0..40: bolt |> rotate_y(i*7deg) |> move(i*6cm, 1cm, 0m)";

#[test]
fn repeated_parts_become_one_mesh_with_the_same_triangles() {
    let d = folder("share");
    let (off, big) = make(&d, BOLTS, &["--no-cache", "--share", "off"]);
    let (all, small) = make(&d, BOLTS, &["--no-cache", "--share", "all"]);
    assert_eq!(off["total_triangles"], all["total_triangles"]);
    assert_eq!((off["meshes"].as_u64(), all["meshes"].as_u64()), (Some(1), Some(2)));
    assert!(small.len() * 3 < big.len());
    let (_, one) = make(&d, BOLTS, &["--no-cache", "--share", "all", "--instancing"]);
    assert!(String::from_utf8_lossy(&one).contains("EXT_mesh_gpu_instancing") && one.len() < small.len());
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn dry_run_predicts_and_make_warns_of_hundreds_of_draws_for_less_than_one_mb() {
    let dir = folder("draws");
    let pins = "show for i in 0..270: cylinder(1cm, 3cm, 16) |> move(i*6cm, 0m, 0m)";
    std::fs::write(dir.join("a.rz"), pins).unwrap();
    let run = |extra: &[&str]| Command::new(env!("CARGO_BIN_EXE_reze"))
        .current_dir(&dir)
        .args(["make", "a.rz", "--share", "all", "--no-cache"])
        .args(extra)
        .output()
        .unwrap();
    let dry = run(&["--share-plan"]);
    assert!(dry.status.success(), "{}", String::from_utf8_lossy(&dry.stderr));
    let est: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(est["joined_draws"], 1);
    assert_eq!(est["draws"], 270);
    assert_eq!(est["worthwhile"], false);
    assert!(!dir.join("a.glb").exists());
    let told = run(&["-o", "a.glb"]);
    assert!(told.status.success() && dir.join("a.glb").exists());
    let said = [told.stdout, told.stderr].concat();
    assert!(String::from_utf8_lossy(&said).contains("1 to 270 draws"));
    let (joined, big) = make(&dir, pins, &["--no-cache"]);
    assert_eq!(joined["render"]["draw_calls"], 1);
    assert!(big.len().abs_diff(est["joined_geometry_bytes"].as_u64().unwrap() as usize) < 4096);
    let (gpu, small) = make(&dir, pins, &["--no-cache", "--instancing"]);
    assert_eq!(gpu["sharing"]["draws"], 1);
    assert!(small.len().abs_diff(gpu["sharing"]["geometry_bytes"].as_u64().unwrap() as usize) < 4096);
    assert!(String::from_utf8_lossy(&small).contains("EXT_mesh_gpu_instancing"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_cache_never_changes_the_file() {
    let d = folder("cache");
    let with = ["--cache", "c"];
    let clean = make(&d, BOLTS, &["--no-cache"]).1;
    assert_eq!(make(&d, BOLTS, &with).1, clean, "first run");
    assert_eq!(make(&d, BOLTS, &with).1, clean, "from the cache");
    let pack = std::fs::read_dir(d.join("c")).unwrap().next().unwrap().unwrap().path();
    assert!(std::fs::metadata(&pack).unwrap().len() > 1000);
    let changed = ["--set", "h=7cm"];
    let want = make(&d, BOLTS, &["--no-cache", "--set", "h=7cm"]).1;
    assert_ne!(want, clean);
    assert_eq!(make(&d, BOLTS, &[&with[..], &changed].concat()).1, want, "one number changed");
    // damage in the middle and a cut off end
    let mut bytes = std::fs::read(&pack).unwrap();
    let n = bytes.len();
    bytes[n / 2] ^= 0x55;
    bytes[200] ^= 0x55;
    std::fs::write(&pack, &bytes[..n - 7]).unwrap();
    assert_eq!(make(&d, BOLTS, &with).1, clean, "damaged");
    std::fs::write(&pack, b"junk").unwrap();
    assert_eq!(make(&d, BOLTS, &with).1, clean, "junk");
    let _ = std::fs::remove_dir_all(d);
}
