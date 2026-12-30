use reze_types::{ClearcoatDef, MaterialPatch};
use serde_json::{json, Value};

const OLD_NO_OP: &str = r#"{"base_color":null,"metallic":null,"roughness":null,"emissive":null,"alpha_mode":null,"clearcoat":null,"double_sided":null,"texture_id":null}"#;

#[test]
fn explicit_clear_is_distinct_from_no_change_on_the_wire() {
    let patch = MaterialPatch {
        clearcoat: Some(None),
        texture_id: Some(None),
        ..Default::default()
    };
    let wire = serde_json::to_value(&patch).unwrap();
    assert_eq!(wire["clearcoat"], json!({"$op":"clear"}));
    assert_eq!(wire["texture_id"], json!({"$op":"clear"}));
    assert_eq!(
        serde_json::from_value::<MaterialPatch>(wire).unwrap(),
        patch
    );
}

#[test]
fn historical_no_ops_stay_no_ops_and_keep_the_same_bytes() {
    let expected = MaterialPatch::default();
    assert_eq!(serde_json::to_string(&expected).unwrap(), OLD_NO_OP);
    for wire in [
        OLD_NO_OP,
        "{}",
        r#"{"texture_id":null}"#,
        r#"{"clearcoat":null}"#,
    ] {
        assert_eq!(
            serde_json::from_str::<MaterialPatch>(wire).unwrap(),
            expected
        );
    }
}

#[test]
fn all_nine_keep_set_clear_combinations_roundtrip_independently() {
    let coat = ClearcoatDef {
        factor: 0.5,
        roughness: 0.25,
    };
    for clearcoat in [None, Some(Some(coat)), Some(None)] {
        for texture_id in [None, Some(Some("clear".to_owned())), Some(None)] {
            let patch = MaterialPatch {
                clearcoat,
                texture_id,
                ..Default::default()
            };
            let wire = serde_json::to_value(&patch).unwrap();
            assert_eq!(
                serde_json::from_value::<MaterialPatch>(wire.clone()).unwrap(),
                patch
            );
            if patch.clearcoat == Some(Some(coat)) {
                assert_eq!(wire["clearcoat"], json!({"factor":0.5,"roughness":0.25}));
            }
            if patch.texture_id == Some(Some("clear".to_owned())) {
                assert_eq!(wire["texture_id"], json!("clear"));
            }
        }
    }
}

#[test]
fn malformed_clear_cannot_strip_a_surface() {
    for marker in [
        json!(true),
        json!({"$op":true}),
        json!({"$op":"erase"}),
        json!({"$op":"clear","unexpected":1}),
        json!(["clear"]),
    ] {
        for key in ["texture_id", "clearcoat"] {
            let mut wire = json!({});
            wire[key] = marker.clone();
            assert!(
                serde_json::from_value::<MaterialPatch>(wire).is_err(),
                "{key}: {marker}"
            );
        }
    }
}

#[test]
fn legacy_coat_with_extra_metadata_is_set_not_cleared() {
    let patch: MaterialPatch = serde_json::from_value(json!({
        "clearcoat": {"factor": 0.5, "roughness": 0.25, "$op": "clear", "author": "studio"}
    }))
    .unwrap();
    assert_eq!(
        patch.clearcoat,
        Some(Some(ClearcoatDef {
            factor: 0.5,
            roughness: 0.25
        }))
    );
    assert_eq!(patch.texture_id, None);
    assert_eq!(
        serde_json::to_value(&patch).unwrap()["texture_id"],
        Value::Null
    );
}
