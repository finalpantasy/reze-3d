use std::{fs,process::Command};
use serde_json::Value;

#[test]
fn actual_reze_export_and_rejection(){
    let Some(exe)=std::env::var_os("REZE_EXE") else {
        eprintln!("Set REZE_EXE to exercise Reze in this test");return
    };
    let dir=std::env::temp_dir().join(format!("cable-router-test-{}",std::process::id()));
    fs::create_dir(&dir).unwrap();
    let run=|out:&str|Command::new(env!("CARGO_BIN_EXE_cable-router")).current_dir(&dir)
        .args(["cube.glb","spec.json",out]).output().unwrap();
    fs::write(dir.join("cube.rz"),"part block = box(30mm,30mm,30mm)").unwrap();
    assert!(Command::new(exe).current_dir(&dir).args(["make","cube.rz","-o","cube.glb"]).status().unwrap().success());
    let spec=r##"[{"name":"alpha","color":"#f08526","radius":2,"bend":10,"clearance":1,
      "start":{"at":[-90,0,0],"out":[1,0,0],"lead":8},
      "end":{"at":[90,0,0],"out":[-1,0,0],"lead":8}}]"##;
    fs::write(dir.join("spec.json"),spec).unwrap();
    let ok=run("first");
    assert!(ok.status.success(),"{}",String::from_utf8_lossy(&ok.stderr));
    let report:Value=serde_json::from_slice(&fs::read(dir.join("first/report.json")).unwrap()).unwrap();
    assert!(report["routes"][0]["min_clearance"].as_f64().unwrap()>=1.);
    let raw=fs::read(dir.join("first/harness.glb")).unwrap();
    assert!(!run("first").status.success());
    assert_eq!(raw,fs::read(dir.join("first/harness.glb")).unwrap());
    fs::write(dir.join("spec.json"),spec.replace("-90","-20")).unwrap();
    assert!(!run("blocked").status.success());
    assert!(!dir.join("blocked/harness.glb").exists());
    let error=fs::read_to_string(dir.join("blocked/report.json")).unwrap();
    assert!(error.contains("margin") && error.contains("false"),"{error}");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn dense_baffles_and_material_extensions(){
    let Some(exe)=std::env::var_os("REZE_EXE") else {return};
    let root=std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let work=std::env::temp_dir().join(format!("cable-router-author-{}",std::process::id()));
    fs::create_dir(&work).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {let _=fs::remove_dir_all(&self.0);}
    }
    let _guard=Cleanup(work.clone());
    for (name,source) in [("baffle","examples/baffle.rz"),("held","../../crates/reze-script/examples/pipe_manifold.rz")] {
        let input=work.join(format!("{name}.glb"));
        let built=Command::new(&exe).current_dir(&work).arg("make").arg(root.join(source)).arg("-o").arg(&input).output().unwrap();
        assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
        let route=Command::new(env!("CARGO_BIN_EXE_cable-router")).current_dir(&work)
            .arg(input).arg(root.join(format!("examples/{name}.json"))).arg(name).output().unwrap();
        assert!(route.status.success(),"{name}: {}",String::from_utf8_lossy(&route.stderr));
        let report:Value=serde_json::from_slice(&fs::read(work.join(name).join("report.json")).unwrap()).unwrap();
        let cable=&report["routes"][0];
        assert!(cable["min_clearance"].as_f64().unwrap()>=if name=="held" {8.} else {1.3});
        assert!(cable["bends"].as_u64().unwrap()>=if name=="held" {4} else {6});
    }
}
