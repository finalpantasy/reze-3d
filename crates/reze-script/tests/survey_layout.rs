use reze_script::compile;
use serde_json::Value;

fn recipe(src: &str) -> Value {
    let cmds = compile(src, &[]).unwrap_or_else(|e| panic!("{e}\n{src}"));
    cmds.iter()
        .find(|c| c["op"] == "create_mesh")
        .expect("mesh")["recipe"]
        .clone()
}

#[test]
fn shelf_and_facade_match_longer_explicit_layouts() {
    for (layout, explicit, part) in [
        (
            "split(116cm,4cm,repeat(20cm,2cm),4cm)",
            "[[14cm,20cm],[36cm,20cm],[58cm,20cm],[80cm,20cm],[102cm,20cm]]",
            "box(1m,b[1],30cm) |> move(0m,b[0],0m)",
        ),
        (
            "split(6m,10cm,repeat(90cm,8cm),10cm)",
            "[[55cm,90cm],[153cm,90cm],[251cm,90cm],[349cm,90cm],[447cm,90cm],[545cm,90cm]]",
            "box(b[1],2m,5cm) |> move(b[0],0m,0m)",
        ),
    ] {
        assert!(layout.len() < explicit.len());
        let make = |row: &str| recipe(&format!("show for b in {row}: {part}"));
        assert_eq!(make(layout), make(explicit));
    }
}

#[test]
fn split_keeps_a_single_full_bay_when_the_gap_cannot_fit() {
    for gap in ["15cm", "10cm"] {
        let src = format!("let row = split(10cm,0m,repeat(1cm,{gap}),0m)\nlet b = row[0]\nshow box(b[0],b[1],1cm*len(row))");
        assert_eq!(recipe(&src), recipe("show box(5cm,10cm,1cm)"));
    }
}

#[test]
fn belt_and_constraint_points_drive_script_geometry() {
    let src = r#"let t = tangent_points([0m,0m],1cm,[5cm,0m],1cm,1)
let p = sketch("B",["base","fix","A",0m,0m],["level","horizontal","A","B"],["span","dx","A","B",5cm])
let a = t[0]
let b = t[1]
show box(p[0],a[1],b[0])"#;
    assert_eq!(recipe(src), recipe("show box(5cm,1cm,5cm)"));
}

#[test]
fn rejects_named_conflicts_bad_units_and_large_allocations() {
    for (expr, hint) in [
        (
            r#"sketch("B",["base","fix","A",0m,0m],["level","horizontal","A","B"],["rise","dy","A","B",1cm])"#,
            "level, rise",
        ),
        (
            r#"sketch("B",["level","horizontal","A","B"])"#,
            "underconstrained",
        ),
        ("split(1m,0m,repeat(3deg,2cm),0m)", "length"),
        ("split(1000m,0m,repeat(1mm,0m),0m)", "exceeds"),
        (
            "tangent_points([0m,0m],3m,[1m,0m],1m,1)",
            "external tangents",
        ),
    ] {
        let msg = compile(&format!("let test = {expr}\nshow box(1m,1m,1m)"), &[]).unwrap_err();
        assert!(msg.contains(hint), "{msg}");
    }
}
