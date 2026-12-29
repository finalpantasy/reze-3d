use super::{check, json, load, row, Options};

#[test]
fn literal_suffixes_keep_separate_contacts_and_instance_coverage() {
    for name in ["Row__geom", "Row__pivot", "Stop__geom", "Stop__pivot"] {
        let bytes = row(|root, _| {
            root["nodes"][2]["name"] = json!(name);
            root["extras"]["reze_motion"]["parts"][1]["name"] = json!(name);
        });
        let r = check(&bytes, &Options::default()).unwrap();
        assert!(r.skipped.is_empty(), "{name}: {:?}", r.skipped);
        let cut = r.findings.iter().find(|f| f.kind == "overlap").unwrap();
        assert_eq!((&*cut.a, cut.b.as_deref()), ("Row", Some(name)));
        assert!((cut.depth_mm - 250.).abs() < 0.01);
    }
}

#[test]
fn explicit_part_names_win_even_when_they_look_like_a_pivot_pair() {
    let bytes = row(|root, _| {
        root["nodes"][0]["name"] = json!("Item__pivot");
        root["nodes"][1]["name"] = json!("Item__geom");
        root["extras"]["reze_motion"]["parts"][0]["name"] = json!("Item__pivot");
        root["extras"]["reze_motion"]["parts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"Item__geom","kind":"fixed","at":[0,0,0]}));
    });
    let r = check(&bytes, &Options::default()).unwrap();
    assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    let cut = r.findings.iter().find(|f| f.kind == "overlap").unwrap();
    assert!(
        cut.a == "Item__geom" || cut.b.as_deref() == Some("Item__geom"),
        "{cut:?}"
    );
}

#[test]
fn generated_pivot_owns_its_geometry_even_with_a_literal_namesake() {
    for literal in ["Row__geom", "Row__pivot"] {
        let bytes = row(|root, _| {
            for (i, suffix) in ["pivot", "geom"].into_iter().enumerate() {
                root["nodes"][i]["name"] = json!(format!("Row__{suffix}"));
                root["nodes"][i]["extras"] = json!({"reze_node_id":"Row","reze_pivot":[0,0.5,0]});
            }
            root["nodes"][2]["name"] = json!(literal);
            root["extras"]["reze_motion"]["parts"][1]["name"] = json!(literal);
        });
        let r = check(&bytes, &Options::default()).unwrap();
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        let cut = r.findings.iter().find(|f| f.kind == "overlap").unwrap();
        assert_eq!((&*cut.a, cut.b.as_deref()), ("Row", Some(literal)));
        assert!((cut.depth_mm - 250.).abs() < 0.01);
    }
}

#[test]
fn a_real_pivot_still_gets_exactly_one_mover_after_extras_are_stripped() {
    for marked in [false, true] {
        let bytes = row(|root, _| {
            for (i, suffix) in ["pivot", "geom"].into_iter().enumerate() {
                root["nodes"][i]["name"] = json!(format!("Row__geom__{suffix}"));
                if marked {
                    root["nodes"][i]["extras"] =
                        json!({"reze_node_id":"Row__geom","reze_pivot":[0,0.5,0]});
                }
            }
            root["extras"]["reze_motion"]["parts"][0] =
                json!({"name":"Row__geom","kind":"turn","at":[0,0.5,0],"axis":[1,0,0]});
        });
        let m = load(&bytes).unwrap();
        assert_eq!(m.movers.len(), 1);
        assert_eq!(m.movers[0].name, "Row__geom");
        assert_eq!(m.movers[0].node, 0);
        assert_eq!(m.soups[1].tris.len(), 24);
        assert!(m.soups[1]
            .part
            .iter()
            .all(|&p| m.part_names[p as usize] == "Row__geom"));
    }
}

#[test]
fn a_named_raw_static_child_is_distinct_from_material_and_anonymous_children() {
    for kind in ["none", "fixed", "turn"] {
        let bytes = row(|root, _| {
            root["extras"]["reze_motion"]["parts"][0]["kind"] = json!(kind);
            root["nodes"][0]["children"] = json!([1, 3, 4]);
            root["nodes"].as_array_mut().unwrap().extend([
                json!({"name":"raw_child","mesh":0,"translation":[0,5,0]}),
                json!({"mesh":0,"translation":[0,7,0]}),
            ]);
        });
        let m = load(&bytes).unwrap();
        let mut counts = std::collections::BTreeMap::new();
        for &p in m.soups.iter().flat_map(|s| &s.part) {
            *counts.entry(m.part_names[p as usize].as_str()).or_insert(0) += 1;
        }
        assert_eq!(counts["Stop"], 12);
        if kind == "turn" {
            assert_eq!(counts["Row"], 48);
            assert_eq!(counts.len(), 2);
        } else {
            assert_eq!(counts["Row"], 36);
            assert_eq!(counts["raw_child"], 12);
            assert_eq!(counts.len(), 3);
        }
    }
}

#[test]
fn arbitrary_glb_names_are_not_reserved_words() {
    let bytes = row(|root, _| {
        root.as_object_mut().unwrap().remove("extras");
        root["nodes"][2]["name"] = json!("Row__geom");
    });
    let m = load(&bytes).unwrap();
    assert!(m.part_names.iter().any(|s| s == "Row__geom"));
    assert!(m.part_names.iter().any(|s| s == "Row"));
}

#[test]
fn a_packed_raw_mesh_keeps_its_holder_name_in_the_selected_scene() {
    let bytes = row(|root, _| {
        root["nodes"][0]["children"] = json!([1, 3]);
        root["nodes"].as_array_mut().unwrap().extend([
            json!({"name":"packed_child","children":[4]}),
            json!({"mesh":0,"scale":[0.4,0.4,0.4],"translation":[0,4,0]}),
            json!({"name":"elsewhere","mesh":0}),
        ]);
        root["scenes"]
            .as_array_mut()
            .unwrap()
            .push(json!({"nodes":[5]}));
        root["extras"]["reze_motion"]["parts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"name":"elsewhere","kind":"turn","at":[0,0,0],"axis":[1,0,0]}));
    });
    let m = load(&bytes).unwrap();
    assert!(m.movers.is_empty());
    let s = &m.soups[0];
    assert_eq!(s.tris.len(), 48);
    assert_eq!(
        s.part
            .iter()
            .filter(|&&p| m.part_names[p as usize] == "packed_child")
            .count(),
        12
    );
}

#[test]
fn a_literal_geom_may_itself_be_the_moving_part() {
    let bytes = row(|root, _| {
        root["nodes"][2]["name"] = json!("Stop__geom");
        root["extras"]["reze_motion"]["parts"][1] =
            json!({"name":"Stop__geom","kind":"turn","at":[1.75,0.17,0.14],"axis":[1,0,0]});
    });
    let m = load(&bytes).unwrap();
    assert!(m.skipped.is_empty());
    assert_eq!(m.movers.len(), 1);
    assert_eq!(
        (m.movers[0].name.as_str(), m.movers[0].node),
        ("Stop__geom", 2)
    );
    assert_eq!(m.soups[1].tris.len(), 12);
}
