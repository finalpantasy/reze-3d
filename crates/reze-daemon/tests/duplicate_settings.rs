use std::{path::{Path, PathBuf}, process::{Command, Output}};
use serde_json::Value;

struct Fixture {
    dir: PathBuf,
}
impl Fixture {
    fn new(label:&str)->Self {
        let dir=std::env::temp_dir().join(format!("reze_duplicate_settings_{}_{}",std::process::id(),label));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("main.rz"),"let width = 1m\nlet height = 1m\nshow box(width, height, 1m)\n").unwrap();
        std::fs::write(dir.join("part.rz"),"let width = 1m\nlet height = 1m\nshow box(width, height, 1m)\n").unwrap();
        Self{dir}
    }
    fn make(&self,label:&str,script:&Path,args:&[&str])->Output{
        let out=Command::new(env!("CARGO_BIN_EXE_reze")).arg("make").arg(script)
            .arg("-o").arg(self.dir.join(format!("{label}.glb")))
            .arg("--emit").arg(self.dir.join(format!("{label}.jsonl"))).args(args)
            .output().unwrap();
        out
    }
    fn use_script(&self,label:&str,source:&str)->Output {
        let path=self.dir.join(format!("{label}.rz"));
        std::fs::write(&path,source).unwrap();
        self.make(label,&path,&[])
    }
    fn width(&self,label:&str)->f64 {
        let text=std::fs::read_to_string(self.dir.join(format!("{label}.jsonl"))).unwrap();
        let recipe=text.lines().map(|l|serde_json::from_str::<Value>(l).unwrap()).find(|v|v["op"]=="create_mesh").unwrap();
        recipe["recipe"]["w"].as_f64().unwrap()
    }
    fn duplicate(&self,label:&str,out:Output,first:&str,second:&str) {
        let e=String::from_utf8_lossy(&out.stderr);
        assert!(!out.status.success(),"{label}: duplicate silently accepted");
        assert!(e.contains("duplicate") && e.contains("width") && e.contains(first) && e.contains(second),"{label}: {e}");
        assert!(!e.contains("I don't know how to 'unknown_override'"),"second value evaluated: {e}");
        assert!(!self.dir.join(format!("{label}.glb")).exists(),"invalid script produced a GLB");
        assert!(!self.dir.join(format!("{label}.jsonl")).exists(),"invalid script produced commands");
    }
}
impl Drop for Fixture {fn drop(&mut self){let _=std::fs::remove_dir_all(&self.dir);}}
#[test]
fn cli_settings_reject_duplicate_before_evaluation() {
    let f=Fixture::new("cli");
    let main=f.dir.join("main.rz");
    let out=f.make("single",&main,&["--set","width=2m"]);
    assert!(out.status.success(),"{:?}",out.stderr);
    assert_eq!(f.width("single"),2.);
    for (label,args,second) in [
        ("dup",vec!["--set","width=2m","--set","width=3m"],"3m"),
        ("same",vec!["--set","width=2m","--set","width=2m"],"2m"),
        ("separated",vec!["--set","width=2m","--set","height=4m","--set","width=3m"],"3m"),
        ("bad_value",vec!["--set","width=2m","--set","width=unknown_override()"],"unknown_override()"),
        ("bad_syntax",vec!["--set","width=2m","--set","width=2m+"],"2m+"),
    ] {
        f.duplicate(label,f.make(label,&main,&args),"2m",second);
    }
}
#[test]
fn imported_settings_reject_duplicate_but_keep_independent_aliases() {
    let f=Fixture::new("import");
    let out=f.use_script("single","use \"part\" (width: 2m) as chosen\nshow chosen\n");
    assert!(out.status.success(),"{:?}",out.stderr);
    assert_eq!(f.width("single"),2.);
    let out=f.use_script("aliases","use \"part\" (width: 2m) as smaller\nuse \"part\" (width: 3m) as bigger\nshow bigger\n");
    assert!(out.status.success(),"{:?}",out.stderr);
    assert_eq!(f.width("aliases"),3.);
    f.duplicate("dup",f.use_script("dup","use \"part\" (width: 2m, width: 3m) as chosen\nshow chosen\n"),"2","3");
    f.duplicate("same",f.use_script("same","use \"part\" (width: 2m, width: 2m) as chosen\nshow chosen\n"),"2","2");
    f.duplicate("separated",f.use_script("separated","use \"part\" (width: 2m, height: 4m, width: 3m) as chosen\nshow chosen\n"),"2","3");
    f.duplicate("bad_value",f.use_script("bad_value","use \"part\" (width: 2m, width: unknown_override()) as chosen\nshow chosen\n"),"2","unknown_override");
}
