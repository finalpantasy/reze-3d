//! Errors and edge cases an AI met while building a fish.

fn run(source: &str) -> Result<reze_script::Compiled, String> {
    reze_script::compile_in(source, &[], std::path::Path::new("."))
}

#[test]
fn an_error_in_nested_functions_names_the_callers() {
    let e = run("fn q(s) = sqrt(1 - s/1cm)\nfn a(s) = q(s)\nfn b(s) = a(s*2)\nshow box(b(3cm)*1cm, 1cm, 1cm)\n").err().unwrap();
    assert!(e.starts_with("line 1: sqrt"), "{e}");
    for caller in ["q() called on line 2", "a() called on line 3", "b() called on line 4"] {
        assert!(e.contains(caller), "{e}");
    }
}

#[test]
fn common_drops_a_piece_that_only_touches() {
    let made = run("show (for i in 0..5: box(1cm, 1cm, 1cm) |> move(i*3cm, 0m, 0m)) |> common(box(5cm, 5cm, 5cm))\n").unwrap();
    let text = made.commands.iter().map(|c| c.to_string()).collect::<String>();
    assert_eq!(text.matches("\"intersection\"").count(), 1, "{text}");
}

#[test]
fn a_warp_formula_that_is_too_long_names_the_line_and_the_limit() {
    let sum = |name: &str, of: &str| format!("fn {name}(v) = {}\n", vec![of; 12].join(" + "));
    let source = format!("{}{}{}{}warp w() = [x + d(z/1m)*1mm, y, z]\nshow sphere(10cm) |> w()\n",
        sum("a", "v*v"), sum("b", "a(v)"), sum("c", "b(v)"), sum("d", "c(v)"));
    let e = run(&source).err().unwrap();
    assert!(e.starts_with("line 6: warp w") && e.contains("65536"), "{e}");
}
