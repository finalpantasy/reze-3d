use reze_files::{check, guard, used};
use std::{cell::Cell, fs, path::Path};

#[test]
fn the_output_is_examined_only_when_there_are_inputs_to_protect() {
    struct Output<'a> {
        path: &'a Path,
        examined: Cell<bool>,
    }
    impl AsRef<Path> for Output<'_> {
        fn as_ref(&self) -> &Path {
            self.examined.set(true);
            self.path
        }
    }

    let dir = std::env::temp_dir().join(format!("reze-guard-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let input = dir.join("source.glb");
    let alias = dir.join("copy.glb");
    fs::write(&input, b"source").unwrap();
    fs::hard_link(&input, &alias).unwrap();

    let out = Output { path: &alias, examined: Cell::new(false) };
    check(&out).unwrap();
    guard();
    check(&out).unwrap();
    let skipped = !out.examined.replace(false);
    used(&input);
    let blocked = check(&out).is_err();
    fs::remove_dir_all(dir).unwrap();
    assert!(skipped);
    assert!(out.examined.get() && blocked);
}
