//! The number that wears one copy differently from the next.

use reze_script::compile;

#[test]
fn a_seed_numbers_the_copy() {
    let layer = |s: &str| {
        let all = compile(&format!("show box(1m,1m,1m) |> paint(\"#dddddd\") |> {s}"), &[]).unwrap_or_else(|e| panic!("{s}\n{e}"));
        all.iter().find(|c| c["op"] == "create_texture").expect("a look")["recipe"]["layers"][0].clone()
    };
    assert!(layer("worn(0.5)")["coat"]["marks"].as_u64().unwrap_or(0) == 0);
    assert_eq!(layer("worn(0.5, seed: 3)")["coat"]["marks"], 3);
    assert_eq!(layer("worn(0.5, \"#c9b28a\", seed: 12)")["coat"]["marks"], 12);
    let e = compile("show box(1m,1m,1m) |> paint(\"#dddddd\") |> worn(0.5, seed: 1.5)", &[]).expect_err("half a copy");
    assert!(e.contains("whole number"), "{e}");
}
