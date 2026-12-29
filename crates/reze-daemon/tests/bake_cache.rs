//! Looks baked onto shapes are kept from one `reze make` to the next: nothing is baked twice, nothing
//! old is used, and the file is the one a clean build gives.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

const SCRIPT: &str = "let post = box(20cm,1m,20cm) |> bevel(5mm,2) |> paint(\"#e2a90f\",0.42) |> weathered(0.2) |> res(256)
let bolt = cylinder(1cm,3cm,8) |> move(10cm,22cm,0m)
let lid = box(40cm,4cm,40cm) + bolt |> paint(\"#334455\",0.5) |> rust(0.3) |> res(256)
part a = post
part b = lid |> move(1m,0m,0m)
";

fn folder(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("bake_cache_{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn start(dir: &Path, script: &str, out: &str, more: &[&str]) -> Child {
    std::fs::write(dir.join("a.rz"), script).unwrap();
    Command::new(env!("CARGO_BIN_EXE_reze"))
        .current_dir(dir)
        .args(["make", "a.rz", "-o", out, "--times", "--cache", "kept"])
        .args(more)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn done(dir: &Path, run: Child, out: &str) -> (Value, Vec<u8>) {
    let o = run.wait_with_output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    (serde_json::from_slice(&o.stdout).unwrap(), std::fs::read(dir.join(out)).unwrap())
}

fn make(dir: &Path, script: &str, more: &[&str]) -> (Value, Vec<u8>) {
    done(dir, start(dir, script, "a.glb", more), "a.glb")
}

/// The bakes that had to be made, as (name, why).
fn baked(v: &Value) -> Vec<(String, String)> {
    let text = |v: &Value| v.as_str().unwrap().to_string();
    v["made"].as_array().unwrap().iter().filter(|m| m["kind"] == "bake").map(|m| (text(&m["name"]), text(&m["why"]))).collect()
}

/// Only this part was baked, and for `why`.
fn part(all: &[(String, String)], part: &str, why: &str) -> bool {
    all.len() == 1 && all[0].0.starts_with(&format!("tex_{part}_")) && all[0].1 == why
}

#[test]
fn only_what_changed_is_baked_again_and_the_file_is_that_of_a_clean_build() {
    let dir = folder("edits");
    let clean = |script: &str| make(&dir, script, &["--no-cache"]).1;
    let (cold, first) = make(&dir, SCRIPT, &[]);
    assert_eq!(baked(&cold).len(), 2, "{cold}");
    assert!(baked(&cold).iter().all(|b| b.1 == "new"), "{cold}");
    assert!(first == clean(SCRIPT), "a build that fills the cache differs from one without");

    let (warm, again) = make(&dir, SCRIPT, &[]);
    assert_eq!(warm["cache"]["bake"], serde_json::json!({"found": 2}), "{warm}");
    assert!(warm["made"].as_array().unwrap().is_empty(), "{warm}");
    assert!(first == again, "warm and cold differ");

    let moved = SCRIPT.replace("move(10cm,22cm", "move(9cm,22cm");
    let (v, file) = make(&dir, &moved, &[]);
    assert!(part(&baked(&v), "b", "changed"), "{v}");
    assert!(file != first && file == clean(&moved), "moving a bolt gave an old file");

    // a look in another color keeps its short name, so the picture under that name has changed
    let tinted = moved.replace("#e2a90f", "#c02010");
    let (v, tint) = make(&dir, &tinted, &[]);
    assert!(part(&baked(&v), "a", "changed"), "{v}");
    assert!(tint != file && tint == clean(&tinted), "the old tint was used");

    // so do the size, the wear and the gloss of the look
    for (old, new) in [("weathered(0.2)", "weathered(0.6)"), ("0.42) |>", "0.12) |>"), ("|> res(256)\nlet bolt", "|> res(512)\nlet bolt")] {
        let edited = tinted.replace(old, new);
        assert_ne!(edited, tinted);
        let (v, file) = make(&dir, &edited, &[]);
        assert!(part(&baked(&v), "a", "changed"), "{new}: {v}");
        assert!(file == clean(&edited), "{new}");
    }
    // back to the start: what the first build kept is still good
    let (v, file) = make(&dir, SCRIPT, &[]);
    assert!(baked(&v).is_empty() && file == first, "{v}");
}

#[test]
fn two_builds_at_once_give_the_same_file() {
    let dir = folder("twice");
    let names = ["one.glb", "two.glb", "three.glb"];
    let runs: Vec<Child> = names.iter().map(|n| start(&dir, SCRIPT, n, &[])).collect();
    let files: Vec<Vec<u8>> = runs.into_iter().zip(names).map(|(r, n)| done(&dir, r, n).1).collect();
    assert!(files.iter().all(|f| *f == files[0]));
    let (v, file) = make(&dir, SCRIPT, &[]);
    assert!(baked(&v).is_empty() && file == files[0], "{v}");
}
