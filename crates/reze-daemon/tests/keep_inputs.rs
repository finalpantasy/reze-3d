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
