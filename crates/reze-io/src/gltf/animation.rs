//! Check sampler layout against the source graph before adding any synthetic nodes.
use super::{floats, list, Doc};
use crate::Channel;
use serde_json::Value;

fn index(v: &Value) -> Option<usize> {
    v.as_u64().and_then(|i| usize::try_from(i).ok())
}

fn item<'a>(array: &'a [Value], i: &Value) -> Option<&'a Value> {
    array.get(index(i)?)
}

pub(super) fn channel(doc: &Doc<'_>, clip: &Value, c: &Value) -> Result<Option<Channel>, String> {
    let target = &c["target"];
    // glTF permits extension targets with no node. Leave them in the original
    // document for a lossless repack, without inventing a transform channel.
    let Some(id) = target.get("node") else { return Ok(None) };
    let node = index(id).ok_or("invalid target node")?;
    let source = list(&doc.root, "nodes").get(node).ok_or("target node out of range")?;
    let (path, kind, width, tracks) = match target["path"].as_str() {
        Some("translation") => ("translation", "VEC3", 3, 1),
        Some("rotation") => ("rotation", "VEC4", 4, 1),
        Some("scale") => ("scale", "VEC3", 3, 1),
        Some("weights") => {
            let mesh = item(list(&doc.root, "meshes"), &source["mesh"]).ok_or("weights channel without mesh")?;
            let prims = list(mesh, "primitives");
            let n = prims.first().map_or(0, |p| list(p, "targets").len());
            if n == 0 || prims.iter().any(|p| list(p, "targets").len() != n) {
                return Err("weights channel needs matching morph targets on every primitive".into());
            }
            ("weights", "SCALAR", 1, n)
        }
        _ => return Ok(None),
    };
    let sampler = item(list(clip, "samplers"), &c["sampler"]).ok_or("invalid sampler index")?;
    let (interpolation, rows) = match sampler.get("interpolation") {
        None => ("LINEAR", 1),
        Some(mode) => match mode.as_str() {
            Some("LINEAR") => ("LINEAR", 1),
            Some("STEP") => ("STEP", 1),
            Some("CUBICSPLINE") => ("CUBICSPLINE", 3),
            _ => return Err("unknown sampler interpolation".into()),
        },
    };
    let accessors = list(&doc.root, "accessors");
    let input = item(accessors, &sampler["input"]).ok_or("invalid input accessor")?;
    let output = item(accessors, &sampler["output"]).ok_or("invalid output accessor")?;
    if input["type"] != "SCALAR" || input["componentType"] != 5126 || input["normalized"] == true {
        return Err("key times must be floating-point scalars".into());
    }
    let component_ok = match output["componentType"].as_u64() {
        Some(5126) => output["normalized"] != true,
        Some(5120..=5123) => matches!(path, "rotation" | "weights") && output["normalized"] == true,
        _ => false,
    };
    if output["type"] != kind || !component_ok {
        return Err(format!("invalid {path} output accessor, expected {kind}"));
    }
    let count = index(&input["count"]).filter(|&n| n > 0).ok_or("no key times")?;
    let expected = count.checked_mul(rows).and_then(|n| n.checked_mul(tracks)).ok_or("too many keys")?;
    if index(&output["count"]) != Some(expected) {
        return Err(format!("{path} sampler needs {expected} output elements for {count} keys"));
    }
    let times = floats(doc, &sampler["input"], 1)?;
    if times.iter().any(|t| !t.is_finite() || *t < 0.) || times.windows(2).any(|t| t[0] >= t[1]) {
        return Err("key times must be finite, nonnegative and strictly increasing".into());
    }
    let values = floats(doc, &sampler["output"], width)?;
    if !values.iter().all(|v| v.is_finite()) {
        return Err(format!("non-finite {path} output"));
    }
    Ok(Some(Channel { node, path, interpolation, times, values }))
}
