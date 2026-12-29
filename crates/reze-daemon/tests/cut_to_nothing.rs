//! `make`: a shape that its cuts take away whole is left out with a remark; the rest is built.
use std::process::Command;

fn make(name: &str, script: &str) -> (bool, String, usize) {
    let dir = std::env::temp_dir().join(format!("reze_nothing_{}_{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (rz, glb) = (dir.join("a.rz"), dir.join("a.glb"));
    std::fs::write(&rz, script).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_reze")).arg("make").arg(&rz).arg("-o").arg(&glb).output().unwrap();
    let size = std::fs::metadata(&glb).map_or(0, |m| m.len() as usize);
    let _ = std::fs::remove_dir_all(&dir);
    (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned(), size)
}

const SLAB: &str = "let slab = prism(1m, 0m, 0m,0m,0m, 2m,0m,0m, 2m,2m,1m, 0m,2m,0m)\n";
const BODY: &str = "show box(1m,1m,1m) |> paint(\"#ff0000\", 0.5, 0)\n";
const CORNER: &str = "(box(10cm,10cm,10cm) |> move(1.98m,1.98m,0m) |> common(slab))";

#[test]
fn a_shape_cut_away_whole_is_left_out() {
    let gone = format!("{SLAB}{BODY}show {CORNER} |> paint(\"#00ff00\", 0.5, 0)\n");
    let (ok, said, size) = make("whole", &gone);
    assert!(ok && size > 0, "{said}");
    assert!(said.contains("nothing is left of") && said.contains("00ff00"), "{said}");
}

#[test]
fn pieces_cut_away_are_counted() {
    let (ok, said, _) = make("piece", &format!("{SLAB}show box(1m,1m,1m) + {CORNER}\n"));
    assert!(ok && said.contains("1 of 2 pieces are cut away"), "{said}");
}

const GONE: &str = "(box(10cm,10cm,10cm) - box(20cm,20cm,20cm))";

#[test]
fn a_model_with_nothing_left_is_an_error_and_keeps_the_old_file() {
    let dir = std::env::temp_dir().join(format!("reze_nothing_{}_all", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (rz, glb) = (dir.join("a.rz"), dir.join("a.glb"));
    std::fs::write(&glb, "the old file").unwrap();
    for script in [format!("show {GONE}\n"), format!("part pin at (0m,1m,0m) = {GONE} |> texture(\"metal\",10cm,\"#aabbcc\") |> wear(0.5)\n")] {
        std::fs::write(&rz, script).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_reze")).arg("make").arg(&rz).arg("-o").arg(&glb).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && said.contains("nothing is left of the whole model"), "{said}");
        assert_eq!(std::fs::read_to_string(&glb).unwrap(), "the old file");
    }
    for script in ["show nothing()\n", "show box(1m,1m,1m) |> common(box(1m,1m,1m) |> move(5m,0m,0m))\n"] {
        std::fs::write(&rz, script).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_reze")).arg("make").arg(&rz).arg("-o").arg(&glb).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && said.contains("the model is empty"), "{said}");
        assert_eq!(std::fs::read_to_string(&glb).unwrap(), "the old file");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn what_was_made_from_a_shape_goes_with_it() {
    let (ok, said, size) = make("wear", &format!(
        "{BODY}part pin at (0m,1m,0m) = {GONE} |> texture(\"metal\",10cm,\"#aabbcc\") |> wear(0.5)\n"));
    assert!(ok && size > 0 && said.contains("nothing is left of pin"), "{said}");
}

#[test]
fn the_commands_written_out_run_too() {
    let dir = std::env::temp_dir().join(format!("reze_nothing_{}_emit", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (rz, glb, list) = (dir.join("a.rz"), dir.join("a.glb"), dir.join("a.jsonl"));
    std::fs::write(&rz, format!("{BODY}part pin at (0m,1m,0m) = {GONE} |> texture(\"metal\",10cm,\"#aabbcc\") |> wear(0.5)\n")).unwrap();
    let reze = || Command::new(env!("CARGO_BIN_EXE_reze"));
    assert!(reze().arg("make").arg(&rz).arg("--emit").arg(&list).arg("-o").arg(&glb).status().unwrap().success());
    std::fs::remove_file(&glb).unwrap();
    let out = reze().arg("run-script").arg(&list).output().unwrap();
    assert!(out.status.success() && glb.exists(), "{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn other_mistakes_still_stop_the_build() {
    let (ok, said, _) = make("mistake", "show lathe(8, 0m,0m, 0m,1m)\n");
    assert!(!ok, "{said}");
}
