use reze_expr::{
    compact_request_json, eval_expr_json, eval_expr_str, pbr_preset_material, reevaluate_sources,
    validate_params_acyclic, ParamGraph,
};
use reze_ops::ParamBindingSource;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn rejects_cyclic_undefined_and_division_by_zero_fail_closed() {
    let mut params = BTreeMap::new();
    params.insert("a".into(), json!("$b + 1"));
    params.insert("b".into(), json!("$a * 2"));
    params.insert("self_ref".into(), json!("$self_ref"));
    params.insert("x".into(), json!(5.0));

    assert!(validate_params_acyclic(&params).is_err());
    assert!(eval_expr_str("$a", &params).is_err());
    assert!(eval_expr_str("$self_ref", &params).is_err());

    // Undefined param
    let mut clean = BTreeMap::new();
    clean.insert("x".into(), json!(5.0));
    assert!(eval_expr_str("$missing + 1", &clean).is_err());
    assert!(eval_expr_json(&json!({"w": "$missing"}), &clean).is_err());

    // Division by zero (literal, computed, near-zero)
    assert!(eval_expr_str("10 / 0", &clean).is_err());
    assert!(eval_expr_str("10 / ($x - 5)", &clean).is_err());
    assert!(eval_expr_str("10 / 1e-18", &clean).is_err());

    // Negative sqrt fail-closed
    assert!(eval_expr_str("sqrt(-1)", &clean).is_err());
}

#[test]
fn wheelbase_reactive_cascade_and_unit_literals() {
    let mut params = BTreeMap::new();
    params.insert("wheelbase".into(), json!("3.8 m"));
    params.insert("chassis_len".into(), json!("$wheelbase + 1.4"));
    params.insert("rear_z".into(), json!("-$wheelbase * 0.5"));

    validate_params_acyclic(&params).unwrap();

    let mut graph = ParamGraph::new();
    let mut mesh_deps = BTreeSet::new();
    mesh_deps.insert("chassis_len".into());
    graph.register_target("mesh:chassis", mesh_deps);
    let mut node_deps = BTreeSet::new();
    node_deps.insert("rear_z".into());
    graph.register_target("node:rear_axle", node_deps);

    let affected = graph.affected_targets_transitive(&["wheelbase".into()], &params);
    assert!(affected.contains(&"mesh:chassis".to_string()));
    assert!(affected.contains(&"node:rear_axle".to_string()));

    let sources = vec![
        ParamBindingSource::Mesh {
            id: "chassis".into(),
            closed: true,
            material_id: None,
            recipe_json: json!({"op": "box", "w": 2.4, "h": 0.3, "d": "$chassis_len"}),
        },
        ParamBindingSource::Node {
            id: "rear_axle".into(),
            raw_request_json: json!({"op": "create_node", "id": "rear_axle", "translation": [0.0, 0.5, "$rear_z"]}),
        },
    ];

    let eval1 = reevaluate_sources(&sources, &params).unwrap();
    assert!((eval1[0]["d"].as_f64().unwrap() - 5.2).abs() < 1e-9);
    assert!((eval1[1]["translation"][2].as_f64().unwrap() - (-1.9)).abs() < 1e-9);

    // Stretch wheelbase by +300 mm -> 4.1 m
    params.insert("wheelbase".into(), json!("4.1 m"));
    let eval2 = reevaluate_sources(&sources, &params).unwrap();
    assert!((eval2[0]["d"].as_f64().unwrap() - 5.5).abs() < 1e-9);
    assert!((eval2[1]["translation"][2].as_f64().unwrap() - (-2.05)).abs() < 1e-9);

    // Mixed unit literals
    let sum_m = eval_expr_str("250 mm + $wheelbase", &params).unwrap();
    assert!((sum_m - 4.35).abs() < 1e-9);
    let ang_rad = eval_expr_str("45 deg * 2", &params).unwrap();
    assert!((ang_rad - std::f64::consts::FRAC_PI_2).abs() < 1e-9);
}

#[test]
fn pbr_preset_and_compact_jsonl_omits_defaults() {
    let steel = pbr_preset_material("m_steel", "steel", None).unwrap();
    assert!(steel.metallic > 0.8);
    assert!(pbr_preset_material("bad", "unobtanium", None).is_err());

    let verbose = json!({
        "op": "create_node",
        "id": "n1",
        "pivot": [0.0, 0.0, 0.0],
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "mesh_id": "m1"
    });
    let compact = compact_request_json(&verbose);
    assert!(compact.get("pivot").is_none());
    assert!(compact.get("translation").is_none());
    assert!(compact.get("rotation").is_none());
    assert!(compact.get("scale").is_none());
    assert_eq!(compact["id"], "n1");
    assert_eq!(compact["mesh_id"], "m1");
}

#[test]
fn bug_repro_expr_depth_limit_alias_and_compact_semantics() {
    // 1. Deeply nested parens / unary minus must fail closed with Err instead of overflowing stack
    let deep_parens = format!("{}1{}", "(".repeat(2000), ")".repeat(2000));
    let clean = BTreeMap::new();
    assert!(eval_expr_str(&deep_parens, &clean).is_err());

    let deep_unary = format!("{}1", "-".repeat(2000));
    assert!(eval_expr_str(&deep_unary, &clean).is_err());

    // 2. Aliasing a non-scalar param ($alias -> $vec) in eval_expr_json must resolve cleanly
    let mut alias_params = BTreeMap::new();
    alias_params.insert("vec".into(), json!([1.0, 2.0, 3.0]));
    alias_params.insert("alias".into(), json!("$vec"));
    let resolved = eval_expr_json(&json!({"translation": "$alias"}), &alias_params)
        .expect("alias to non-scalar param should resolve");
    assert_eq!(resolved["translation"], json!([1.0, 2.0, 3.0]));

    // 3. compact_request_json must NOT strip fields whose defaults differ or are Option<T>
    let loft_req = json!({"op": "loft", "sections": [[[0,0,0],[1,0,0],[0,1,0]], [[0,0,1],[1,0,1],[0,1,1]]], "closed": true});
    let loft_compact = compact_request_json(&loft_req);
    assert_eq!(loft_compact.get("closed"), Some(&json!(true)), "loft default closed=false must not strip closed=true");

    let edit_mesh_req = json!({"op": "edit_mesh", "id": "m1", "closed": true, "recipe": {"op": "box", "w": 1, "h": 1, "d": 1}});
    let edit_compact = compact_request_json(&edit_mesh_req);
    assert_eq!(edit_compact.get("closed"), Some(&json!(true)), "edit_mesh closed is Option<bool>");

    let reset_xf = json!({
        "op": "transform_node",
        "id": "n1",
        "mode": "set",
        "translation": [0.0, 0.0, 0.0],
        "rotation": [0.0, 0.0, 0.0, 1.0],
        "scale": [1.0, 1.0, 1.0],
        "pivot": [0.0, 0.0, 0.0]
    });
    let xf_compact = compact_request_json(&reset_xf);
    assert!(xf_compact.get("translation").is_some(), "transform_node translation reset was stripped!");
    assert!(xf_compact.get("rotation").is_some(), "transform_node rotation reset was stripped!");
    assert!(xf_compact.get("scale").is_some(), "transform_node scale reset was stripped!");
    assert!(xf_compact.get("pivot").is_some(), "transform_node pivot reset was stripped!");

    let update_mat = json!({
        "op": "update_material",
        "id": "m1",
        "patch": {
            "metallic": 0.0,
            "emissive": [0.0, 0.0, 0.0],
            "double_sided": false,
            "alpha_mode": {"mode": "opaque"}
        }
    });
    let um_compact = compact_request_json(&update_mat);
    assert_eq!(um_compact["patch"].get("metallic"), Some(&json!(0.0)), "update_material patch.metallic stripped!");
    assert_eq!(um_compact["patch"].get("double_sided"), Some(&json!(false)), "update_material patch.double_sided stripped!");
    assert!(um_compact["patch"].get("emissive").is_some(), "update_material patch.emissive stripped!");
    assert!(um_compact["patch"].get("alpha_mode").is_some(), "update_material patch.alpha_mode stripped!");
}
