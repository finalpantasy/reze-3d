use reze_script::compile;
use serde_json::Value;

fn recipe(s: &str) -> Value {
    let out = compile(s, &[]).unwrap();
    out.iter().find(|c| c["op"] == "create_mesh").unwrap()["recipe"].clone()
}
fn error(s: &str) -> String {
    compile(s, &[]).unwrap_err()
}

#[test]
fn outlines_become_a_skin() {
    let r = recipe("let a = oval(1m, 2m)\nshow skin(10cm, 0m, a, a |> move(0m,0m,3m) |> crease(), half(0.02, 1m,0m,5cm, 80cm,1m,0m) |> move(0m,0m,4m))");
    assert_eq!(r["op"], "skin");
    assert_eq!(r["sections"][1]["place"][11], 3.0);
    assert_eq!(r["sections"][1]["crease"], true);
    assert_eq!(r["sections"][2]["shape"]["half"], true);
}

#[test]
fn panel_and_opening_share_a_body() {
    let r = recipe("let b = skin(0m,0m, oval(1m,1m), oval(1m,1m) |> move(0m,0m,3m))\nshow opening(b, outline(0, 0m,0m,1cm, 1m,0m,1cm, 1m,30cm,1cm) |> rotate_y(90deg), 4mm, 2cm)");
    assert_eq!((&r["op"], &r["part"], &r["inner"]["op"]), (&"panel".into(), &"opening".into(), &"skin".into()));
}

#[test]
fn values_can_be_named() {
    let a = recipe("show wing(\"2412\", 5m, 2m, 1m, 0deg, 0deg, 0deg, \"0010\")");
    assert_eq!(a, recipe("show wing(\"2412\", span: 5m, root: 2m, tip: 1m, tip_code: \"0010\")"));
    let b = recipe("show shell(skin(0m,0m, oval(1m,1m), oval(1m,1m) |> move(0m,0m,3m)), 2cm)");
    assert_eq!(b, recipe("show skin(0m,0m, oval(w: 1m, h: 1m), oval(1m,1m) |> move(z: 3m)) |> shell(thickness: 2cm)"));
}

#[test]
fn a_loop_makes_sections_and_points() {
    let r = recipe("let a = oval(2m,1m)\nlet b = outline(0, 0m,0m,1cm, 1m,0m,1cm, 1m,1m,1cm)\nshow skin(\"open\", 5cm, for i in 0..5: mid(a, b, i/4) |> scale(1 - i/10) |> rotate_y(i*10deg) |> move(0m,0m,i*1m))");
    assert_eq!((&r["open"], &r["ends"]), (&serde_json::json!([true, false]), &serde_json::json!([0.0, 0.05])));
    assert_eq!(r["sections"].as_array().unwrap().len(), 5);
    assert_eq!((&r["sections"][2]["shape"]["kind"], &r["sections"][2]["shape"]["share"]), (&"between".into(), &0.5.into()));
    let r = recipe("let ball = sphere(1m)\nshow box(1cm,1cm,1cm) |> along(9, ball, for i in 0..4: [i*10cm, 1m, 0m])");
    assert_eq!((&r["kind"], r["points"].as_array().unwrap().len()), (&"along".into(), 4));
    assert!(r["on"]["op"].is_string());
    let r = recipe("show box(1cm,1cm,1m) |> bend_along(sphere(1m), [0m,1m,0m], [1m,0m,0m])");
    assert_eq!((&r["kind"], &r["points"][1][0]), (&"bend_along".into(), &1.0.into()));
}

#[test]
fn mistakes_are_explained() {
    assert!(error("show skin(0m,0m, oval(1m,1m))").contains("2 or more outlines"));
    assert!(error("show oval(1m,1m)").contains("show needs a shape"));
    assert!(error("show oval(1m,1m) |> paint(\"#ffffff\")").contains("skin("));
    assert!(error("show panel(box(1m,1m,1m)+box(1m,1m,1m), oval(1m,1m), 4mm, 2cm)").contains("one solid"));
    assert!(error("show wing(\"2412\", 5m, 2)").contains("should be a length"));
    assert!(error("show cage(2, \"0 1 9\", \"\", 0m,0m,0m, 1m,0m,0m, 0m,1m,0m, 0m,0m,1m)").contains("no point 9"));
    assert!(error("show cage(2, \"0 1 2, 0 1 3\", \"2-3\", 0m,0m,0m, 1m,0m,0m, 0m,1m,0m, 0m,0m,1m)").contains("no face has the edge"));
}
