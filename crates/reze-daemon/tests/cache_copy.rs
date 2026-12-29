//! A copy of a script, under another name or in another folder, builds from what was made before.

use std::fs;
use std::process::Command;

#[test]
fn a_copy_of_a_script_is_found_and_builds_the_same_file() {
    let d = std::env::temp_dir().join(format!("reze-copy-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(d.join("sub")).unwrap();
    let script = "let a = box(1m, 1m, 1m) |> bevel(5cm, 2) |> paint(\"#8a8f96\", 0.4, 0.8)\n\
        let hole = cylinder(20cm, 2m, 32)\n\
        show (a - hole)\n";
    fs::write(d.join("first.rz"), script).unwrap();
    fs::write(d.join("other.rz"), script).unwrap();
    fs::write(d.join("sub/first.rz"), script).unwrap();
    let make = |name: &str, out: &str, more: &[&str]| -> (serde_json::Value, Vec<u8>) {
        let r = Command::new(env!("CARGO_BIN_EXE_reze"))
            .args(["make", name, "-o", out])
            .args(more)
            .current_dir(&d)
            .env("REZE_CACHE_DIR", d.join("cache"))
            .output()
            .unwrap();
        assert!(r.status.success(), "{name}: {}", String::from_utf8_lossy(&r.stderr));
        (serde_json::from_slice(&r.stdout).unwrap(), fs::read(d.join(out)).unwrap())
    };
    let (first, _) = make("first.rz", "first.glb", &[]);
    assert!(first["cache_misses"].as_u64().unwrap() > 0, "{first}");
    let (_, clean) = make("first.rz", "clean.glb", &["--no-cache"]);
    for (name, out) in [("other.rz", "other.glb"), ("sub/first.rz", "sub.glb")] {
        let (stats, bytes) = make(name, out, &[]);
        assert_eq!(stats["cache_misses"], 0, "{name}: {stats}");
        assert!(stats["cache_hits"].as_u64().unwrap() > 0, "{name}: {stats}");
        assert!(bytes == clean, "{name} differs from a build without the cache");
    }
    let _ = fs::remove_dir_all(d);
}

#[test]
fn an_imported_file_replaced_under_the_same_length_and_time_is_read_again() {
    let d = std::env::temp_dir().join(format!("reze-replaced-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    // a tetrahedron, then warped, so the import is also part of a shape made from it
    let obj = |w: &str| format!("v 0 0 0\nv {w} 0 0\nv 0 1 0\nv 0 0 1\nf 1 3 2\nf 1 2 4\nf 1 4 3\nf 2 3 4\n");
    let at = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let put = |w: &str| {
        fs::write(d.join("m.obj"), obj(w)).unwrap();
        fs::File::options().write(true).open(d.join("m.obj")).unwrap().set_modified(at).unwrap();
    };
    fs::write(d.join("s.rz"), "let p = import(\"m.obj\")\nshow p + (p |> bevel(2cm, 3) |> move(3m, 0m, 0m))\n").unwrap();
    let make = |out: &str, more: &[&str]| {
        let r = Command::new(env!("CARGO_BIN_EXE_reze"))
            .args(["make", "s.rz", "-o", out])
            .args(more)
            .current_dir(&d)
            .env("REZE_CACHE_DIR", d.join("cache"))
            .output()
            .unwrap();
        assert!(d.join(out).is_file(), "{}", String::from_utf8_lossy(&r.stderr));
        fs::read(d.join(out)).unwrap()
    };
    put("1");
    let a = make("a.glb", &[]);
    put("2");
    let b = make("b.glb", &[]);
    assert!(a != b, "the old import was used");
    assert!(b == make("clean.glb", &["--no-cache"]), "differs from a build without the cache");
    let _ = fs::remove_dir_all(d);
}
