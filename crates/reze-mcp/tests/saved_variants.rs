//! The approved variant should survive a fresh session without replaying settings.
use reze_mcp::Server;
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};

fn sandbox(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("reze-saved-{name}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn call(server: &mut Server, name: &str, mut args: Value, fails: bool) -> String {
    if matches!(name, "make" | "edit") {
        args["picture"] = json!(false);
    }
    let request = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}});
    let line = server.handle_line(&request.to_string()).unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    let result = &response["result"];
    assert_eq!(result["isError"], fails, "{line}");
    let text = result["content"][0]["text"].as_str().unwrap();
    assert!(!text.contains("the engine failed"), "{text}");
    text.into()
}

fn verify(s: &mut Server, dir: &Path, width: f32) {
    let saved = dir.join("chosen.rz");
    let out = dir.join("chosen.glb");
    let reopened = dir.join("reopened.glb");
    let text = call(s, "excerpt", json!({"find":"let w"}), false);
    assert!(text.contains(&format!("let w = {width}m")), "{text}");
    let measure = call(s, "measure", json!({}), false);
    assert!(measure.contains(&format!("size {width} 0.2 0.2")), "{measure}");
    call(&mut Server::default(), "make", json!({"file":saved,"out":reopened}), false);
    for file in [out, reopened] {
        let glb = reze_eyes::scene::load(&file).unwrap();
        assert!((glb.hi.x - glb.lo.x - width).abs() < 1e-5);
    }
}

#[test]
fn selected_width_survives_edit_failed_save_and_undo() {
    let dir = sandbox("width");
    let save = dir.join("chosen.rz");
    let out = dir.join("chosen.glb");
    let script = "let w = 1m\nshow box(w, 20cm, 20cm) |> move(y: 10cm)";
    let mut s = Server::default();
    call(&mut s, "make", json!({"script":script,"set":{"w":"1.2m"},"save":save,"out":out}), false);
    verify(&mut s, &dir, 1.2);
    call(&mut s, "edit", json!({"name":"w","code":"1.3m"}), false);
    verify(&mut s, &dir, 1.3);

    let prior = (fs::read(&save).unwrap(), fs::read(&out).unwrap());
    let bad = call(&mut s, "edit", json!({"name":"w","code":"not_a_length"}), true);
    assert!(bad.contains("not_a_length") && bad.contains("not kept"), "{bad}");
    let bad = call(&mut s, "make", json!({"script":script,"set":{"w":"5m"},"out":out,"save":dir}), true);
    assert!(bad.contains("could not save"), "{bad}");
    assert_eq!((fs::read(&save).unwrap(), fs::read(&out).unwrap()), prior);
    verify(&mut s, &dir, 1.3);

    // A temporary obstruction at the followed filename must not consume undo.
    fs::rename(&save, dir.join("before.rz")).unwrap();
    fs::create_dir(&save).unwrap();
    let bad = call(&mut s, "edit", json!({"undo":1}), true);
    assert!(bad.contains("could not save"), "{bad}");
    assert_eq!(fs::read(&out).unwrap(), prior.1);
    fs::remove_dir(&save).unwrap();
    fs::rename(dir.join("before.rz"), &save).unwrap();
    call(&mut s, "edit", json!({"undo":1}), false);
    verify(&mut s, &dir, 1.2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn editing_an_unsaved_override_replaces_only_that_setting() {
    let dir = sandbox("override");
    let out = dir.join("chosen.glb");
    let mut s = Server::default();
    let script = "let w = 1m\nlet h = 10cm\nshow box(w, h, 20cm)";
    call(&mut s, "make", json!({"script":script,"out":out,"set":{"w":"1.2m","h":"20cm"}}), false);
    let bad = call(&mut s, "edit", json!({"name":"w","code":"not_a_length"}), true);
    assert!(bad.contains("not_a_length") && bad.contains("not kept"), "{bad}");
    call(&mut s, "edit", json!({"name":"w","code":"1.3m"}), false);
    let measure = call(&mut s, "measure", json!({}), false);
    assert!(measure.contains("size 1.3 0.2 0.2"), "{measure}");
    call(&mut s, "edit", json!({"undo":1}), false);
    let measure = call(&mut s, "measure", json!({}), false);
    assert!(measure.contains("size 1.2 0.2 0.2"), "{measure}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn saving_a_warm_template_uses_its_active_expression_and_keeps_imports() {
    let dir = sandbox("template");
    let template = dir.join("input.rz");
    let save = dir.join("chosen.rz");
    let out = dir.join("chosen.glb");
    let source = "let w = (80cm +\n20cm) # template\nuse \"piece.rz\" (width: w)\nshow piece";
    fs::write(&template, source).unwrap();
    fs::write(dir.join("piece.rz"), "let width = 1m\nshow box(width,20cm,20cm)").unwrap();
    let mut s = Server::default();
    call(&mut s, "make", json!({"file":template,"out":out,"set":{"w":"60cm + 60cm"}}), false);
    call(&mut s, "make", json!({"save":save}), false);
    assert_eq!(fs::read_to_string(&template).unwrap(), source);
    assert_eq!(fs::read_to_string(&save).unwrap(), source.replace("(80cm +\n20cm)", "60cm + 60cm"));
    call(&mut s, "make", json!({"set":{"w":"1.4m"}}), false);
    verify(&mut s, &dir, 1.4);
    let before = fs::read(&out).unwrap();
    let error = call(&mut s, "make", json!({"save":dir.join("other/copy.rz")}), true);
    assert!(error.contains("save beside the source"), "{error}");
    assert_eq!(fs::read(&out).unwrap(), before);
    assert!(!dir.join("other/copy.rz").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn repairing_a_replacement_does_not_write_the_previous_script() {
    let dir = sandbox("repair");
    let original = dir.join("first.rz");
    let original_out = dir.join("first.glb");
    let second = dir.join("second.glb");
    let mut s = Server::default();
    let script = "let w = 1m\nshow box(w, 20cm, 20cm)";
    call(&mut s, "make", json!({"script":script,"save":original,"out":original_out}), false);
    let previous = fs::read(&original_out).unwrap();
    let broken = "let w = bad_width\nshow box(w, 20cm, 20cm)";
    call(&mut s, "make", json!({"script":broken,"out":second}), true);
    call(&mut s, "edit", json!({"name":"w","code":"2m"}), false);
    assert_eq!(fs::read_to_string(&original).unwrap(), script);
    assert_eq!(fs::read(&original_out).unwrap(), previous);
    let model = reze_eyes::scene::load(&second).unwrap();
    assert!((model.hi.x - model.lo.x - 2.).abs() < 1e-5);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn undo_past_the_first_save_does_not_reinsert_the_same_template() {
    let dir = sandbox("past-save");
    let mut s = Server::default();
    let script = "let w = 1m\nshow box(w, 20cm, 20cm)";
    let out = dir.join("chosen.glb");
    let saved = dir.join("chosen.rz");
    call(&mut s, "make", json!({"script":script,"out":out,"set":{"w":"1.1m"}}), false);
    call(&mut s, "make", json!({"set":{"w":"1.2m"}}), false);
    call(&mut s, "make", json!({"set":{"w":"1.3m"},"save":saved}), false);
    for expected in [1.2, 1.1] {
        call(&mut s, "edit", json!({"undo":1}), false);
        verify(&mut s, &dir, expected);
    }
    let err = call(&mut s, "edit", json!({"undo":1}), true);
    assert!(err.contains("0 steps"), "{err}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_selector_counts_an_earlier_function_but_a_setting_only_counts_lets() {
    let dir = sandbox("selectors");
    let mut s = Server::default();
    let script = "fn w(n) = n\nlet w = 1m\nshow box(w,20cm,20cm)";
    let out = dir.join("chosen.glb");
    call(&mut s, "make", json!({"script":script,"out":out,"set":{"w":"1.2m"}}), false);
    call(&mut s, "edit", json!({"name":"w","code":"n * 2"}), false);
    let report = call(&mut s, "measure", json!({}), false);
    assert!(report.contains("size 1.2 0.2 0.2"), "{report}");
    call(&mut s, "edit", json!({"name":"w:2","code":"1.3m"}), false);
    let report = call(&mut s, "measure", json!({}), false);
    assert!(report.contains("size 1.3 0.2 0.2"), "{report}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn measuring_a_cooled_variant_cannot_revert_the_artists_file() {
    let dir = sandbox("outside");
    let mut s = Server::default();
    let saved = dir.join("chosen.rz");
    let out = dir.join("chosen.glb");
    let source = "let w = 1m\nshow box(w, 20cm, 20cm)";
    call(&mut s, "make", json!({"model":"chosen","script":source,"save":saved,"out":out}), false);
    for name in ["cup", "jar", "can", "lid"] {
        call(&mut s, "make", json!({"model":name,"script":source,"out":dir.join(format!("{name}.glb"))}), false);
    }
    let model = fs::read(&out).unwrap();
    let artist = source.replace("1m", "2m");
    fs::write(&saved, &artist).unwrap();
    let why = call(&mut s, "measure", json!({"model":"chosen"}), true);
    assert!(why.contains("chosen.rz") && why.contains("changed"), "{why}");
    assert_eq!(fs::read_to_string(&saved).unwrap(), artist);
    assert_eq!(fs::read(&out).unwrap(), model);

    // Explicitly load the artist's revision and continue following it.
    call(&mut s, "make", json!({"model":"chosen","file":saved,"save":saved,"out":out}), false);
    let text = call(&mut s, "measure", json!({"model":"chosen"}), false);
    assert!(text.contains("size 2 0.2 0.2"), "{text}");
    call(&mut s, "edit", json!({"model":"chosen","name":"w","code":"3m"}), false);
    assert_eq!(fs::read_to_string(&saved).unwrap(), source.replace("1m", "3m"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_changed_script_blocks_rebuilds_without_consuming_undo() {
    let dir = sandbox("changed");
    let mut s = Server::default();
    let saved = dir.join("chosen.rz");
    let out = dir.join("chosen.glb");
    let piece = dir.join("piece.rz");
    let input = dir.join("template.rz");
    let source = "let w = 1m\nuse \"piece.rz\" (width: w)\nshow piece";
    fs::write(&input, source).unwrap();
    fs::write(&piece, "let width = 1m\nshow box(width,20cm,20cm)").unwrap();
    call(&mut s, "make", json!({"file":input,"save":saved,"out":out}), false);
    call(&mut s, "edit", json!({"name":"w","code":"2m"}), false);
    let before = fs::read(&out).unwrap();
    let latest = fs::read_to_string(&saved).unwrap();
    let artist = latest.replace("2m", "9m");
    fs::write(&saved, &artist).unwrap();
    fs::write(&piece, "let width = 1m\nshow box(width,50cm,20cm)").unwrap();
    for (tool, args) in [
        ("check", json!({})),
        ("make", json!({})),
        ("edit", json!({"name":"w","code":"4m"})),
        ("edit", json!({"undo":1})),
    ] {
        let why = call(&mut s, tool, args, true);
        assert!(why.contains("chosen.rz") && why.contains("changed"), "{why}");
        assert_eq!(fs::read_to_string(&saved).unwrap(), artist);
        assert_eq!(fs::read(&out).unwrap(), before);
    }
    fs::write(&saved, latest).unwrap();
    call(&mut s, "edit", json!({"undo":1}), false);
    assert_eq!(fs::read_to_string(&saved).unwrap(), source);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_second_spelling_of_the_followed_script_keeps_an_artists_edit() {
    let dir = sandbox("save-spelling");
    let mut server = Server::default();
    let save = dir.join("chosen.rz");
    let out = dir.join("chosen.glb");
    let script = "let w = 1m\nshow box(w,20cm,10cm)";
    call(&mut server, "make", json!({"script":script,"save":save,"out":out}), false);
    let before = fs::read(&out).unwrap();
    let edited = script.replace("1m", "2m");
    fs::write(&save, &edited).unwrap();
    fs::create_dir_all(dir.join("parts")).unwrap();
    let other = dir.join("parts/../chosen.rz");
    let why = call(&mut server, "make", json!({"set":{"w":"3m"},"save":other}), true);
    assert!(why.contains("changed"), "{why}");
    assert_eq!(fs::read(&out).unwrap(), before);
    assert_eq!(fs::read_to_string(&save).unwrap(), edited);
    #[cfg(unix)]
    {
        let link = dir.join("alias.rz");
        std::os::unix::fs::symlink(&save, &link).unwrap();
        call(&mut server, "make", json!({"set":{"w":"3m"},"save":link}), true);
        assert_eq!(fs::read_to_string(&save).unwrap(), edited);
        assert_eq!(fs::read(&out).unwrap(), before);
    }
    call(&mut server, "make", json!({"set":{"w":"3m"},"save":dir.join("copy.rz")}), false);
    assert_eq!(fs::read_to_string(&save).unwrap(), edited);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reloading_an_edited_script_into_itself_accepts_new_settings() {
    let dir = sandbox("reload-set");
    let mut server = Server::default();
    let live = dir.join("live.rz");
    let out = dir.join("live.glb");
    let script = "let w = 1m\nlet h = 1m\nshow box(w, h, 10cm)";
    call(&mut server, "make", json!({"script":script,"save":live,"out":out}), false);
    fs::write(&live, script.replace("w = 1m", "w = 3m")).unwrap();
    call(&mut server, "make", json!({"file":live,"save":live,"out":out,"set":{"h":"2m"}}), false);
    let text = fs::read_to_string(&live).unwrap();
    assert!(text.contains("let w = 3m") && text.contains("let h = 2m"), "{text}");
    // the check is back for the next build
    fs::write(&live, text.replace("3m", "4m")).unwrap();
    let why = call(&mut server, "make", json!({"set":{"h":"5m"}}), true);
    assert!(why.contains("changed"), "{why}");
    fs::remove_dir_all(dir).unwrap();
}
