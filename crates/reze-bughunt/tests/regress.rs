//! Every shrunk script whose fault is fixed stays fixed.

#[allow(dead_code)]
#[path = "../src/check.rs"]
mod check;

#[test]
fn fixed_scripts_stay_fixed() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/cases");
    let mut bad = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let script = std::fs::read_to_string(&path).unwrap();
        let faults = check::check(&script, None, || {});
        if !faults.is_empty() {
            bad.push(format!("{}: {faults:?}", path.display()));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
