use reze_geom::eval_geom_op;
use reze_geom::modify::is_watertight;

#[test]
fn script_custom_warp_on_plain_box_auto_splits_and_reaches_arch_height() {
    let src = r#"
warp arch(h) = [x, y + h * sin(180deg * (x + 5cm) / 10cm), z]
show box(10cm, 2mm, 10cm) |> arch(6mm)
"#;
    let cmds = reze_script::compile(src, &[]).expect("compile warp script");
    let create = cmds
        .iter()
        .find(|c| c["op"] == "create_mesh")
        .expect("create_mesh command");
    let op = serde_json::from_value(create["recipe"].clone()).expect("deserialize GeomOp");
    let (mesh, _) = eval_geom_op(&op, true).expect("eval warped box");
    let (lo, hi) = mesh.bounds();
    let height = (hi[1] - lo[1]) as f64;
    assert!(
        height > 0.0075,
        "script custom warp on plain 2mm box must auto-split and reach ~8mm height, got {:.4} mm",
        height * 1000.0
    );
    assert!(
        is_watertight(&mesh),
        "auto-split script-warped box must remain watertight"
    );
}

#[test]
fn script_builtin_twist_and_multipiece_custom_warp_auto_split_cleanly() {
    for turns in ["360deg", "720deg"] {
        let src = format!("show box(4cm, 20cm, 2cm) |> twist({turns} / 20cm)\n");
        let cmds = reze_script::compile(&src, &[]).expect("compile twist script");
        let create = cmds
            .iter()
            .find(|c| c["op"] == "create_mesh")
            .expect("create_mesh command");
        let op = serde_json::from_value(create["recipe"].clone()).expect("deserialize GeomOp");
        let (mesh, _) = eval_geom_op(&op, true).expect("eval twisted bar");
        let (lo, hi) = mesh.bounds();
        let z_span = (hi[2] - lo[2]) as f64;
        assert!(
            z_span > 0.035,
            "{turns} script twist on plain 4cm x 2cm bar must auto-split so Z span reaches ~4cm, got {:.4} cm",
            z_span * 100.0
        );
        assert!(
            is_watertight(&mesh),
            "auto-split {turns} script-twisted bar must remain watertight"
        );
    }

    let multi = r##"
warp arch(h) = [x, y + h * sin(180deg * (x + 5cm) / 10cm), z]
let a = box(10cm, 2mm, 4cm) |> paint("#cc4433", 0.5, 0.0)
let b = box(10cm, 2mm, 4cm) |> move(0m, 0m, 5cm) |> paint("#3366cc", 0.5, 0.0)
show (a + b) |> arch(6mm)
"##;
    let cmds = reze_script::compile(multi, &[]).expect("compile multipiece warp");
    let creates: Vec<_> = cmds.iter().filter(|c| c["op"] == "create_mesh").collect();
    assert_eq!(creates.len(), 2);
    for c in creates {
        let op = serde_json::from_value(c["recipe"].clone()).expect("deserialize GeomOp");
        let (mesh, _) = eval_geom_op(&op, true).expect("eval warped piece");
        let (lo, hi) = mesh.bounds();
        assert!((hi[1] - lo[1]) > 0.0075);
        assert!(is_watertight(&mesh));
    }
}
