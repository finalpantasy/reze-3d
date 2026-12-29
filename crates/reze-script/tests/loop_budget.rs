use reze_script::compile;

#[test]
fn nested_function_loops_charge_one_script_budget() {
    // Bounded 1,002,501 iteration attempts on the old evaluator; each
    // individual loop is below the 200,000 limit, and creates no geometry.
    let src = "fn blank(n) = for j in 0..n: nothing()\nshow for i in 0..501: blank(2000)";
    let err = compile(src, &[]).expect_err("nested loops must not bypass the cumulative iteration budget");
    assert!(err.contains("line 1:") && err.contains("script") && err.contains("1000000") && err.contains("iterations"), "{err}");
}

#[test]
fn moderate_nested_geometry_and_empty_loops_succeed() {
    let source = "show for i in 0..20: (for j in 0..30: box(1cm,1cm,1cm) |> move(i*2cm,j*2cm,0m))\nshow for i in 0..1000: (for j in 0..300: nothing())";
    let commands = compile(source, &[]).expect("moderate script remains within the total budget");
    let mesh = commands.iter().find(|c| c["op"] == "create_mesh").unwrap();
    assert_eq!(mesh["recipe"]["ops"].as_array().unwrap().len(), 600);
}

#[test]
fn separate_show_statements_share_budget_but_compilations_reset() {
    let src = "show for i in 0..200000: nothing()\n".repeat(6);
    let err = compile(&src, &[]).expect_err("six independent loops exceed the same budget");
    assert!(err.contains("line 6:") && err.contains("1000000"), "{err}");
    let commands = compile("show for i in 0..1: box(1m,1m,1m)", &[]).expect("next compile starts with new budget");
    assert!(commands.iter().any(|v|v["op"]=="create_mesh"));
}
