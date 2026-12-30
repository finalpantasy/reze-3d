//! No command may write over a file it was made from, under any name that file goes by.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let dir = std::env::temp_dir().join(format!("reze-keep-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        Folder(dir)
    }

    fn put(&self, name: &str, bytes: impl AsRef<[u8]>) {
        fs::write(self.0.join(name), bytes).unwrap();
    }

    fn get(&self, name: &str) -> Vec<u8> {
        fs::read(self.0.join(name)).unwrap()
    }

    fn reze(&self, args: &str) -> Output {
        let mut c = Command::new(env!("CARGO_BIN_EXE_reze"));
        c.args(args.split(' ')).current_dir(&self.0).env("REZE_CACHE_DIR", self.0.join("cache")).output().unwrap()
    }

    fn works(&self, args: &str) {
        let r = self.reze(args);
        assert!(r.status.success(), "{args}: {}", String::from_utf8_lossy(&r.stderr));
        self.tidy();
    }

    /// The command must refuse, say why, and leave `name` as it was.
    fn keeps(&self, name: &str, args: &str) {
        self.refuses(name, args, "made from");
    }

    fn refuses(&self, name: &str, args: &str, why: &str) {
        let before = self.get(name);
        let r = self.reze(args);
        assert!(self.get(name) == before, "'{args}' destroyed {name}");
        let said = String::from_utf8_lossy(&r.stderr).to_string() + &String::from_utf8_lossy(&r.stdout);
        assert!(!r.status.success(), "'{args}' said it worked: {said}");
        assert!(said.contains(why), "'{args}': {said}");
        self.tidy();
    }

    fn tidy(&self) {
        for d in [self.0.clone(), self.0.join("sub")] {
            for f in fs::read_dir(d).unwrap() {
                let f = f.unwrap().file_name();
                assert!(!f.to_string_lossy().ends_with(".tmp"), "left behind: {f:?}");
            }
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const BOX: &str = "show box(1m,1m,1m)\n";

fn link_folder(to: &Path, link: &Path) {
    #[cfg(windows)]
    assert!(Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(to).output().unwrap().status.success());
    #[cfg(unix)]
    std::os::unix::fs::symlink(to, link).unwrap();
}

#[test]
fn a_directory_blocking_a_late_output_keeps_the_previous_delivery() {
    for (blocked, previous, command) in [
        ("stock.ship.json", "stock_lod0.glb", "ship stock.rz --for engine-a -o sub"),
        ("variants.json", "A1.glb", "vary stock.rz --set w=2m,3m --size 128 --out sub"),
        ("contact_sheet.png", "A1.glb", "vary stock.rz --set w=2m,3m --size 128 --out sub"),
        ("A2.glb", "A1.glb", "vary stock.rz --set w=2m,3m --size 128 --out sub"),
    ] {
        let f = Folder::new(&format!("blocked-{blocked}"));
        f.put("stock.rz", "let w = 1m\nshow box(w, 1m, 1m)\n");
        let old = format!("sub/{previous}");
        f.works(&format!("make stock.rz -o {old}"));
        fs::create_dir(f.0.join("sub").join(blocked)).unwrap();
        f.refuses(&old, command, "directory");
        assert_eq!(fs::read_dir(f.0.join("sub")).unwrap().count(), 2);
    }
}

#[test]
fn make_never_replaces_its_script() {
    let f = Folder::new("make");
    f.put("a.rz", BOX);
    fs::hard_link(f.0.join("a.rz"), f.0.join("twin.glb")).unwrap();
    link_folder(&f.0, &f.0.join("linked"));
    let mut names = vec!["a.rz", "sub/../a.rz", "./a.rz", "twin.glb", "linked/a.rz"];
    if cfg!(windows) {
        names.push("A.RZ");
    }
    for name in names {
        f.keeps("a.rz", &format!("make a.rz -o {name}"));
        f.keeps("a.rz", &format!("make a.rz --emit {name}"));
        f.keeps("a.rz", &format!("make a.rz -o ok.glb --emit {name}"));
        assert!(!f.0.join("ok.glb").exists());
    }
    // the folder link goes first, so that tidying up cannot follow it
    let _ = fs::remove_dir(f.0.join("linked")).or_else(|_| fs::remove_file(f.0.join("linked")));
}

#[test]
fn make_never_replaces_what_the_script_uses() {
    let f = Folder::new("uses");
    f.put("part.rz", "fn p() = box(1m,1m,1m)\n");
    f.put("a.rz", "use \"part.rz\"\nshow p()\n");
    // no model is ever written to such a name, whatever the script reads
    f.refuses("part.rz", "make a.rz -o part.rz", "make writes .glb");
    f.keeps("part.rz", "make a.rz --emit part.rz");
    f.works("make a.rz -o part.glb --no-check");
    f.put("b.rz", "show import(\"part.glb\")\n");
    f.keeps("part.glb", "make b.rz -o part.glb");
    f.keeps("part.glb", "make b.rz -o c.glb --emit part.glb");
    assert!(!f.0.join("c.glb").exists());
    // an output of the last run is no input
    f.works("make a.rz -o part.glb --emit part.jsonl --no-check");
    f.works("make a.rz -o part.glb --emit part.jsonl --no-check");
    f.keeps("part.jsonl", "run-script part.jsonl --save-op-log part.jsonl");
}

#[test]
fn an_implicit_replay_export_cannot_target_an_input_or_directory() {
    let f = Folder::new("emit-implicit");
    f.put("prior.rz", BOX);
    f.works("make prior.rz -o prior.glb --emit saved.jsonl --no-check");
    let old = f.get("prior.glb");
    f.put("piece.rz", "show box(20cm,30cm,22mm)\n");
    f.works("make piece.rz -o panel.glb --no-check");
    let input = f.get("panel.glb");
    fs::hard_link(f.0.join("panel.glb"), f.0.join("other.glb")).unwrap();
    for name in ["panel", "other"] {
        f.put(&format!("{name}.rz"), "show import(\"panel.glb\") |> move(20cm,0m,0m)\n");
        f.keeps("saved.jsonl", &format!("make {name}.rz --emit saved.jsonl --no-check"));
        assert!(f.get("panel.glb") == input);
    }
    f.put("blocked.rz", BOX);
    fs::create_dir(f.0.join("blocked.glb")).unwrap();
    f.refuses("saved.jsonl", "make blocked.rz --emit saved.jsonl --no-check", "blocked.glb");
    f.works("run-script saved.jsonl");
    assert!(f.get("prior.glb") == old);
    // An explicit destination still permits editing a same-stem import.
    f.works("make panel.rz -o adjusted.glb --emit adjusted.jsonl --no-check");
    f.works("run-script adjusted.jsonl");
    assert!(f.get("panel.glb") == input);
    assert!(f.get("adjusted.glb") != input);
}

#[test]
fn a_failed_build_keeps_the_old_model() {
    let f = Folder::new("failed");
    f.put("a.rz", BOX);
    f.works("make a.rz -o a.glb");
    let old = f.get("a.glb");
    f.put("a.rz", "show box(1m,1m,\n");
    assert!(!f.reze("make a.rz -o a.glb").status.success());
    assert!(f.get("a.glb") == old);
    f.tidy();
}

#[test]
fn the_other_commands_keep_their_inputs() {
    let f = Folder::new("others");
    f.put("a.rz", BOX);
    f.works("make a.rz -o a.glb --emit a.jsonl --no-check");
    let model = f.get("a.glb");
    f.put("log.jsonl", "{\"op\":\"create_node\",\"id\":\"x\"}\n{\"op\":\"save_scene\",\"path\":\"scene.json\"}\n");
    f.works("run-script log.jsonl");
    f.works("export scene.json out.glb");
    f.works("export scene.json out.glb");
    f.keeps("scene.json", "export scene.json sub/../scene.json");
    f.keeps("scene.json", "export scene.json scene.json --format bc7");
    f.keeps("log.jsonl", "replay log.jsonl --export log.jsonl");
    f.keeps("log.jsonl", "replay log.jsonl --save-scene log.jsonl");
    f.keeps("log.jsonl", "run-script log.jsonl --wal log.jsonl");
    f.put("self.jsonl", "{\"op\":\"create_node\",\"id\":\"x\"}\n{\"op\":\"export_glb\",\"path\":\"self.jsonl\"}\n");
    f.keeps("self.jsonl", "run-script self.jsonl");
    f.keeps("a.glb", "pack-ktx2 a.glb a.glb");
    f.keeps("a.glb", "convert a.glb -o sub/../a.glb");
    f.keeps("a.glb", "convert a.glb -o a.glb --unit cm");
    f.put("a_lod0.glb", &model);
    f.keeps("a_lod0.glb", "ship a_lod0.glb --name a --for engine-a -o .");
    fs::hard_link(f.0.join("a.glb"), f.0.join("model.png")).unwrap();
    f.keeps("a.glb", "shot a.glb -o model.png");
    f.keeps("a.glb", "film a.glb --out model.png");
    f.keeps("a.glb", "view a.glb --save model.png --close-after 1");
    f.works("pack-ktx2 a.glb b.glb");
    f.works("convert a.glb -o b.glb");
    assert!(f.get("a.glb") == model);
}

#[test]
fn vary_keeps_imports_in_built_and_failed_cells() {
    for (cell, axis) in [("A1", "w=1m,2m"), ("A2", "w=1m,2kg")] {
        let f = Folder::new(&format!("vary-{cell}"));
        let model = format!("sub/{cell}.glb");
        f.put("box.rz", BOX);
        f.works(&format!("make box.rz -o {model}"));
        let source = format!("let w = 1m\nshow import(\"{model}\")\nshow box(w, 10cm, 10cm) |> move(y: 2m)\n");
        f.put("model.rz", source);
        f.keeps(&model, &format!("vary model.rz --set {axis} --size 128 --out sub"));
        // Neither a partial sheet nor a stray successful cell was published.
        assert_eq!(fs::read_dir(f.0.join("sub")).unwrap().count(), 1);
    }
}

#[test]
fn vary_preflights_the_sheet_and_manifest_before_writing_any_cell() {
    for name in ["contact_sheet.png", "variants.json", "A2.glb"] {
        let f = Folder::new(&format!("vary-{name}"));
        let source = "let w = 1m\nshow box(w, 10cm, 10cm)\n";
        f.put("model.rz", source);
        let alias = format!("sub/{name}");
        fs::hard_link(f.0.join("model.rz"), f.0.join(&alias)).unwrap();
        f.keeps(&alias, "vary model.rz --set w=1m,2m --size 128 --out sub");
        assert_eq!(fs::read_dir(f.0.join("sub")).unwrap().count(), 1);
        assert_eq!(f.get("model.rz"), source.as_bytes());
    }
}

#[cfg(windows)]
#[test]
fn a_locked_sheet_never_costs_the_older_model_of_a_failed_cell() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = Folder::new("vary-locked");
    f.put("stock.rz", "let w = 1m\nshow box(w, 1m, 1m)\n");
    f.works("vary stock.rz --set w=2m,3m --size 128 --out sub");
    let older = f.get("sub/A1.glb");
    // others may read it, nobody may replace it
    let held = fs::OpenOptions::new().read(true).share_mode(1).open(f.0.join("sub/contact_sheet.png")).unwrap();
    let r = f.reze("vary stock.rz --set w=unknown_width,3m --size 128 --out sub");
    drop(held);
    let said = String::from_utf8_lossy(&r.stderr);
    assert!(!r.status.success() && said.contains("contact_sheet.png"), "{said}");
    assert!(fs::read(f.0.join("sub/A1.glb")).is_ok_and(|now| now == older), "A1.glb went although the sheet still names it");
    f.tidy();
}

#[cfg(windows)]
#[test]
fn a_read_only_sheet_or_cell_keeps_every_earlier_variant_file() {
    let f = Folder::new("vary-read-only");
    f.put("stock.rz", "let w = 1m\nshow box(w, 1m, 1m)\n");
    f.works("vary stock.rz --set w=2m,3m --size 128 --out sub");
    let files = ["sub/A1.glb", "sub/A2.glb", "sub/contact_sheet.png", "sub/variants.json"];
    let lock = |name: &str, on: bool| {
        let mut p = fs::metadata(f.0.join(name)).unwrap().permissions();
        p.set_readonly(on);
        fs::set_permissions(f.0.join(name), p).unwrap();
    };
    for target in ["sub/A2.glb", "sub/contact_sheet.png", "sub/variants.json"] {
        let before = files.map(|n| f.get(n));
        lock(target, true);
        let r = f.reze("vary stock.rz --set w=4m,5m --size 128 --out sub");
        lock(target, false);
        assert!(!r.status.success(), "vary said it worked over a read-only {target}");
        assert!(files.map(|n| f.get(n)) == before, "an earlier file changed although {target} is read-only");
        f.tidy();
    }
}

#[test]
fn a_failed_make_keeps_the_previous_command_file() {
    let f = Folder::new("emit-stage");
    f.put("piece.rz", BOX);
    f.works("make piece.rz -o panel.glb --emit archive.jsonl --no-check");
    let original = f.get("panel.glb");
    f.put("piece.rz", "show box(10cm,10cm,10cm) - box(20cm,20cm,20cm)\n");
    f.refuses("archive.jsonl", "make piece.rz -o panel.glb --emit archive.jsonl --no-check", "nothing is left");
    assert_eq!(f.get("panel.glb"), original);
    f.put("piece.rz", "show box(10cm,10cm,10cm)\n");
    fs::create_dir(f.0.join("blocked.glb")).unwrap();
    f.refuses("archive.jsonl", "make piece.rz -o blocked.glb --emit archive.jsonl --no-check", "blocked.glb");
    fs::create_dir(f.0.join("blocked.jsonl")).unwrap();
    f.refuses("panel.glb", "make piece.rz -o panel.glb --emit blocked.jsonl --no-check", "blocked.jsonl");
    f.works("run-script archive.jsonl");
    assert_eq!(f.get("panel.glb"), original);
}

#[test]
fn make_writes_the_command_file_and_model_to_distinct_names() {
    let f = Folder::new("emit-products");
    f.put("piece.rz", BOX);
    let new = f.reze("make piece.rz -o panel.glb --emit sub/../panel.glb --no-check");
    assert!(!new.status.success() && !f.0.join("panel.glb").exists());
    f.put("panel.glb", "prior model");
    fs::hard_link(f.0.join("panel.glb"), f.0.join("linked.jsonl")).unwrap();
    for path in ["panel.glb", "sub/../panel.glb", "linked.jsonl"] {
        f.refuses("panel.glb", &format!("make piece.rz -o panel.glb --emit {path} --no-check"), "--emit");
        assert_eq!(f.get("linked.jsonl"), b"prior model");
    }
    f.put("sheet.png", "prior picture");
    f.refuses("sheet.png", "make piece.rz -o panel.glb --sheet sheet.png --emit sheet.png", "--emit");
    assert_eq!(f.get("panel.glb"), b"prior model");
    f.put("piece.glb", "the implicit model");
    f.refuses("piece.glb", "make piece.rz --emit piece.glb", "--emit");
    f.works("make piece.rz --emit commands.jsonl");
    assert_eq!(f.get("piece.glb"), b"the implicit model");
    f.works("run-script commands.jsonl");
    assert!(f.get("piece.glb").starts_with(b"glTF"));
}

#[test]
fn missing_folders_cannot_hide_a_shared_output() {
    let f = Folder::new("emit-missing");
    f.put("piece.rz", BOX);
    f.put("model.glb", "prior GLB");
    link_folder(&f.0, &f.0.join("linked"));
    f.refuses("model.glb", "make piece.rz -o model.glb --emit absent/../model.glb --no-check", "--emit");
    for log in ["new/more/out.glb", "linked/new/more/out.glb"] {
        let result = f.reze(&format!("make piece.rz -o new/more/out.glb --emit {log} --no-check"));
        assert!(!result.status.success() && !f.0.join("new/more/out.glb").exists());
        assert!(String::from_utf8_lossy(&result.stderr).contains("--emit"));
    }
    let _ = fs::remove_dir(f.0.join("linked")).or_else(|_| fs::remove_file(f.0.join("linked")));
    // A link outside the requested output set still names the previous file.
    fs::hard_link(f.0.join("model.glb"), f.0.join("archive.glb")).unwrap();
    f.put("edit.jsonl", "prior commands");
    fs::hard_link(f.0.join("edit.jsonl"), f.0.join("archive.jsonl")).unwrap();
    f.works("make piece.rz -o model.glb --emit edit.jsonl --no-check");
    assert_eq!(f.get("archive.glb"), b"prior GLB");
    assert_eq!(f.get("archive.jsonl"), b"prior commands");
    assert!(f.get("model.glb").starts_with(b"glTF"));
}

#[test]
fn one_output_cannot_be_a_folder_needed_by_the_other() {
    let f = Folder::new("emit-parent");
    f.put("piece.rz", BOX);
    f.put("model.glb", "prior GLB");
    f.put("archive.jsonl", "prior commands");
    f.refuses("model.glb", "make piece.rz -o out/../model.glb --emit out --no-check", "--emit");
    assert!(!f.0.join("out").exists());
    for (model, log) in [("out/more/model.glb", "out"), ("new.glb", "new.glb/../archive.jsonl")] {
        f.refuses("archive.jsonl", &format!("make piece.rz -o {model} --emit {log} --no-check"), "--emit");
        assert!(!f.0.join(model).exists());
    }
    assert_eq!(f.get("model.glb"), b"prior GLB");
}

#[test]
fn sheet_outputs_do_not_replace_each_other_or_the_command_file() {
    let f = Folder::new("sheet-clash");
    f.put("piece.rz", BOX);
    f.put("panel.glb", "prior model");
    f.put("panel.glb.round.json", "prior round");
    f.put("sheet.png", "prior sheet");
    let make = "make piece.rz -o panel.glb --sheet sheet.png";
    f.refuses("panel.glb.round.json", &format!("{make} --emit panel.glb.round.json"), "--emit");
    assert_eq!(f.get("panel.glb"), b"prior model");
    fs::remove_file(f.0.join("panel.glb.round.json")).unwrap();
    fs::hard_link(f.0.join("sheet.png"), f.0.join("panel.glb.round.json")).unwrap();
    f.refuses("sheet.png", make, "--sheet");
    assert_eq!(f.get("panel.glb"), b"prior model");
    fs::remove_file(f.0.join("panel.glb.round.json")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("panel.glb", f.0.join("panel.glb.round.json")).unwrap();
    #[cfg(windows)]
    fs::hard_link(f.0.join("panel.glb"), f.0.join("panel.glb.round.json")).unwrap();
    f.refuses("panel.glb", make, "--sheet");
    assert_eq!(f.get("sheet.png"), b"prior sheet");
}

#[test]
fn a_blocked_sheet_or_history_file_keeps_the_last_model_and_replay() {
    let f = Folder::new("sheet-blocked");
    f.put("piece.rz", BOX);
    f.put("panel.glb", "prior model");
    f.put("archive.jsonl", "prior commands");
    let make = "make piece.rz -o panel.glb --sheet sheet.png --emit archive.jsonl";
    for name in ["panel.glb.round.json", "sheet.png"] {
        fs::create_dir(f.0.join(name)).unwrap();
        f.refuses("panel.glb", make, name);
        assert_eq!(f.get("archive.jsonl"), b"prior commands");
        fs::remove_dir(f.0.join(name)).unwrap();
    }
}

#[test]
fn a_sheet_cannot_replace_an_input_found_during_the_build() {
    let f = Folder::new("sheet-input");
    f.put("piece.rz", BOX);
    f.works("make piece.rz -o imported.glb --no-check");
    f.put("scene.rz", "show import(\"imported.glb\")\n");
    f.put("panel.glb", "prior model");
    f.put("archive.jsonl", "prior commands");
    let make = "make scene.rz -o panel.glb --sheet sheet.png --emit archive.jsonl";
    for name in ["panel.glb.round.json", "sheet.png"] {
        fs::hard_link(f.0.join("imported.glb"), f.0.join(name)).unwrap();
        f.keeps(name, make);
        assert_eq!(f.get("panel.glb"), b"prior model");
        assert_eq!(f.get("archive.jsonl"), b"prior commands");
        fs::remove_file(f.0.join(name)).unwrap();
    }
}

#[test]
fn a_failed_drawing_keeps_the_previous_sheet_and_round_for_comparison() {
    let f = Folder::new("sheet-history");
    f.put("piece.rz", BOX);
    f.put("panel.glb.round.json", "prior round");
    f.put("sheet.png", "prior picture");
    let make = "make piece.rz -o panel.glb --sheet sheet.png --views bad";
    f.refuses("panel.glb.round.json", make, "--views");
    assert_eq!(f.get("sheet.png"), b"prior picture");
    // The checked model is still available when only the drawing failed.
    assert!(f.get("panel.glb").starts_with(b"glTF"));
    fs::remove_file(f.0.join("panel.glb.round.json")).unwrap();
    let result = f.reze(make);
    assert!(!result.status.success());
    assert!(!f.0.join("panel.glb.round.json").exists());
    f.tidy();
}

#[test]
fn placed_models_cannot_emit_an_incomplete_replay() {
    let f = Folder::new("emit-placed");
    f.put("piece.rz", BOX);
    f.works("make piece.rz -o piece.glb --no-check");
    f.put("scene.rz", "part front = model(\"piece.glb\")\n");
    f.put("scene.jsonl", "old commands");
    f.put("scene.glb", "old model");
    for out in ["", " -o scene.glb"] {
        f.refuses("scene.jsonl", &format!("make scene.rz --emit scene.jsonl{out} --no-check"), "--emit");
        assert_eq!(f.get("scene.glb"), b"old model");
        let new = f.reze(&format!("make scene.rz --emit new.jsonl{out} --no-check"));
        assert!(!new.status.success() && !f.0.join("new.jsonl").exists());
    }
}

#[test]
fn the_sheet_accepts_the_same_card_selection_as_shot() {
    let f = Folder::new("sheet-card");
    f.put("piece.rz", BOX);
    f.put("panel.glb", "prior model");
    f.refuses("panel.glb", "make piece.rz -o panel.glb --card software", "--sheet");
    // An invalid angle must be reported by shot, before opening any device.
    let result = f.reze("make piece.rz -o panel.glb --card software --sheet sheet.png --views bad");
    let said = String::from_utf8_lossy(&result.stderr);
    assert!(!result.status.success() && said.contains("--views"), "{said}");
    assert!(!f.0.join("sheet.png").exists());
}
