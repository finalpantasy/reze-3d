use reze_files::{write, Out};
use std::fs;

#[test]
fn staging_owns_only_the_paths_it_created() {
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("reze-staging-{pid}"));
    fs::create_dir_all(&dir).unwrap();
    let artist = dir.join("model.rz");
    let out = dir.join("model.glb");
    fs::write(&artist, b"original").unwrap();
    fs::write(&out, b"previous export").unwrap();
    // Simulate names left by an interrupted process whose PID was reused.
    let stale: Vec<_> = (0..4).map(|i| dir.join(format!(".model.glb.{pid}.{i}.tmp"))).collect();
    for path in &stale {
        fs::hard_link(&artist, path).unwrap();
    }
    let staged = Out::new(&out).unwrap();
    let path = staged.path().to_owned();
    fs::write(&path, b"incomplete").unwrap();
    drop(staged);
    assert_eq!(fs::read(&artist).unwrap(), b"original");
    assert_eq!(fs::read(&out).unwrap(), b"previous export");
    assert!(!path.exists());

    write(&out, b"new export").unwrap();
    assert_eq!(fs::read(&out).unwrap(), b"new export");
    for path in stale {
        assert_eq!(fs::read(path).unwrap(), b"original");
    }
    // Streaming callers can create previously missing output folders.
    let nested = dir.join("new/output/model.glb");
    let staged = Out::new(&nested).unwrap();
    assert!(staged.path().is_file());
    fs::write(staged.path(), b"complete").unwrap();
    staged.done().unwrap();
    assert_eq!(fs::read(&nested).unwrap(), b"complete");
    fs::remove_dir_all(dir).unwrap();
}
