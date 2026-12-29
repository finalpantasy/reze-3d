//! Lights (`KHR_lights_punctual`) and cameras on the nodes of the parts that carry them.

use reze_types::{Attachment, RezeError, RezeResult};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) const LIGHTS: &str = "KHR_lights_punctual";

/// Hangs each one on the node `node_of` gives for its part, and returns the lights and the cameras of the file.
pub(crate) fn add(
    nodes: &mut [Value],
    attached: &BTreeMap<String, Attachment>,
    node_of: impl Fn(&str) -> Option<usize>,
) -> RezeResult<(Vec<Value>, Vec<Value>)> {
    let mut found = Vec::with_capacity(attached.len());
    for (part, what) in attached {
        let at = node_of(part).ok_or_else(|| {
            RezeError::not_found(format!("a light or camera belongs to part '{part}', which is not in this file"))
        })?;
        if let Some(problem) = what.problem() {
            return Err(RezeError::invalid(format!("the light or camera of part '{part}': {problem}")));
        }
        found.push((at, part, what));
    }
    found.sort_by_key(|f| f.0);
    let (mut lights, mut cameras) = (Vec::new(), Vec::new());
    for (at, name, what) in found {
        let node = &mut nodes[at];
        match what {
            Attachment::Light(l) => {
                let mut light = json!({"name": name, "type": l.kind, "color": l.color, "intensity": l.intensity});
                if let Some(r) = l.range.filter(|_| l.kind != "directional") {
                    light["range"] = json!(r);
                }
                if l.kind == "spot" {
                    light["spot"] = json!({"innerConeAngle": l.inner, "outerConeAngle": l.outer});
                }
                node["extensions"][LIGHTS] = json!({"light": lights.len()});
                lights.push(light);
            }
            Attachment::Camera(c) => {
                node["camera"] = json!(cameras.len());
                cameras.push(json!({"name": name, "type": "perspective",
                    "perspective": {"yfov": c.yfov, "znear": c.near, "zfar": c.far}}));
            }
        }
    }
    Ok((lights, cameras))
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_light_without_its_part_is_an_error() {
        let lamp = serde_json::from_str(r#"{"light":{"kind":"point","color":[1,1,1],"intensity":1}}"#).unwrap();
        let attached = std::collections::BTreeMap::from([("gone".to_string(), lamp)]);
        let view = reze_types::ExportSceneView { attached: Some(&attached), ..Default::default() };
        let e = crate::export_glb_bytes(&view, true).unwrap_err();
        assert!(e.message.contains("'gone'"), "{}", e.message);
    }

    #[test]
    fn numbers_a_file_cannot_hold_are_errors() {
        use reze_types::{Attachment::{Camera, Light}, CameraDef, LightDef, NodeDef};
        let light = LightDef { kind: "point".into(), color: [1.0; 3], intensity: 1.0, range: None, inner: 0.0, outer: 0.0 };
        let camera = CameraDef { yfov: 1.0, near: 0.05, far: 1000.0 };
        let node: NodeDef = serde_json::from_str(
            r#"{"id":"lamp","handle":1,"parent":null,"pivot":[0,0,0],"translation":[0,0,0],"rotation":[0,0,0,1],"scale":[1,1,1],"mesh_id":null,"material_override":null}"#,
        ).unwrap();
        let export = |what| {
            let attached = std::collections::BTreeMap::from([("lamp".to_string(), what)]);
            crate::export_glb_bytes(&reze_types::ExportSceneView { nodes: vec![&node], attached: Some(&attached), ..Default::default() }, true)
        };
        assert!(export(Light(light.clone())).is_ok() && export(Camera(camera.clone())).is_ok());
        for bad in [f64::NAN, f64::INFINITY] {
            assert!(export(Light(LightDef { intensity: bad, ..light.clone() })).is_err());
            assert!(export(Light(LightDef { color: [bad, 0.0, 0.0], ..light.clone() })).is_err());
            assert!(export(Light(LightDef { range: Some(bad), ..light.clone() })).is_err());
            assert!(export(Camera(CameraDef { far: bad, ..camera.clone() })).is_err());
        }
    }
}
