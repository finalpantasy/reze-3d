//! Glow brighter than 1 leaves as a legal color plus KHR_materials_emissive_strength.
use reze_types::{imported::parse_materials, ClearcoatDef, ExportSceneView, MatId, MaterialDef};
use serde_json::{json, Value};

const EXT: &str = "KHR_materials_emissive_strength";

fn view(materials: Vec<(MatId, &MaterialDef)>) -> ExportSceneView<'_> {
    ExportSceneView { materials, textures: vec![], meshes: vec![], nodes: vec![], skeletons: vec![], clips: vec![], attached: None }
}

fn root(scene: &ExportSceneView<'_>) -> Value {
    let bytes = reze_export::export_glb_bytes(scene, true).unwrap();
    let len = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
    serde_json::from_slice(&bytes[20..20 + len]).unwrap()
}

#[test]
fn glow_above_one_keeps_its_brightness_and_clearcoat() {
    let lamp = MaterialDef {
        id: "lamp".into(),
        emissive: [0.8, 2.4, 2.8],
        clearcoat: Some(ClearcoatDef { factor: 0.125, roughness: 0.25 }),
        ..Default::default()
    };
    let marker = MaterialDef { id: "marker".into(), emissive: [0.0, 0.5, 1.0], ..Default::default() };
    let doc = root(&view(vec![(MatId(1), &lamp), (MatId(2), &marker)]));
    let m = &doc["materials"][0];
    assert!(m["emissiveFactor"].as_array().unwrap().iter().all(|v| (0.0..=1.0).contains(&v.as_f64().unwrap())), "{m}");
    assert_eq!(m["extensions"][EXT]["emissiveStrength"].as_f64().unwrap() as f32, 2.8);
    assert_eq!(m["extensions"]["KHR_materials_clearcoat"]["clearcoatFactor"], 0.125);
    assert_eq!(doc["extensionsUsed"].as_array().unwrap().iter().filter(|v| *v == EXT).count(), 1);
    assert!(doc.get("extensionsRequired").is_none());

    // glow within range is written as before
    assert_eq!(doc["materials"][1]["emissiveFactor"], json!([0.0, 0.5, 1.0]));
    assert!(doc["materials"][1].get("extensions").is_none());
    assert!(root(&view(vec![(MatId(2), &marker)])).get("extensionsUsed").is_none());

    // our own strict importer takes the file back at the same brightness, and writes it out again
    let back = parse_materials(&doc, |_, _| unreachable!()).unwrap();
    let strength = back[0].imported.as_ref().unwrap().extensions.emissive_strength.unwrap();
    for (got, want) in back[0].emissive.iter().zip(lamp.emissive) {
        assert!((got * strength - want).abs() < 1e-5);
    }
    assert_eq!(root(&view(vec![(MatId(1), &back[0])]))["materials"][0]["emissiveFactor"], m["emissiveFactor"]);
}

#[test]
fn negative_glow_from_old_data_leaves_as_zero() {
    let old = MaterialDef { id: "old".into(), emissive: [-1.0, 0.5, 2.0], ..Default::default() };
    let doc = root(&view(vec![(MatId(1), &old)]));
    assert_eq!(doc["materials"][0]["emissiveFactor"], json!([0.0, 0.25, 1.0]));
}

#[test]
fn glow_that_is_not_a_number_is_refused() {
    for bad in [f32::NAN, f32::INFINITY] {
        let m = MaterialDef { id: "bad".into(), emissive: [bad, 0.0, 0.0], ..Default::default() };
        assert!(reze_export::export_glb_bytes(&view(vec![(MatId(1), &m)]), true).is_err(), "{bad}");
    }
}
