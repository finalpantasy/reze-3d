//! Turn EXT_mesh_gpu_instancing into ordinary placements before measuring
//! the source. Each placement still points at the same mesh.
use super::{list, Doc};
use glam::Quat;
use serde_json::{json, Value};

pub(super) const EXT: &str = "EXT_mesh_gpu_instancing";

impl Doc {
    pub(crate) fn expand_instances(&mut self) -> Result<(), String> {
        self.expand_with_budget(512 << 20)
    }

    fn expand_with_budget(&mut self, mut budget: usize) -> Result<(), String> {
        // Append only. Existing child, socket and animation indices stay valid.
        let n = list(&self.json, "nodes").len();
        for i in 0..n {
            if self.json["nodes"][i]["extensions"].get(EXT).is_some() {
                self.expand_carrier(i, &mut budget).map_err(|why| {
                    format!("{EXT} on node {i}: {why}. Export with separate nodes instead of --instancing")
                })?;
            }
        }
        // A carrier in an unselected scene may already have been pruned.
        for field in ["extensionsUsed", "extensionsRequired"] {
            if let Some(ext) = self.json.get_mut(field).and_then(Value::as_array_mut) {
                ext.retain(|e| e != EXT);
            }
        }
        Ok(())
    }

    fn expand_carrier(&mut self, i: usize, budget: &mut usize) -> Result<(), String> {
        let node = &self.json["nodes"][i];
        let m = node["mesh"].as_u64().ok_or("missing mesh")? as usize;
        let mesh = list(&self.json, "meshes").get(m).ok_or("invalid mesh index")?;
        if node.get("skin").is_some()
            || node.get("weights").is_some()
            || list(mesh, "primitives").iter().any(|p| !list(p, "targets").is_empty())
        {
            return Err("bake skinned or morphing instances to a static mesh first".into());
        }
        let attrs = node["extensions"][EXT]["attributes"]
            .as_object()
            .ok_or("missing attributes")?;
        let mut count = None;
        let (mut t, mut r, mut s) = (None, None, None);
        for (key, value) in attrs {
            let (out, kind) = match key.as_str() {
                "TRANSLATION" => (&mut t, "VEC3"),
                "ROTATION" => (&mut r, "VEC4"),
                "SCALE" => (&mut s, "VEC3"),
                _ => return Err(format!("cannot preserve instance attribute {key}")),
            };
            let a = value.as_u64().ok_or("invalid accessor index")? as usize;
            let acc = list(&self.json, "accessors").get(a).ok_or("missing accessor")?;
            let normalized = acc.get("normalized").map_or(Some(false), Value::as_bool);
            let valid = match (acc["componentType"].as_u64(), normalized) {
                (Some(5126), Some(false)) => true,
                (Some(5120 | 5122), Some(true)) => key == "ROTATION",
                _ => false,
            };
            if !valid || acc["type"] != kind {
                return Err(format!("invalid {key} accessor"));
            }
            let count_value = acc["count"].as_u64().ok_or("invalid instance count")?;
            let n = usize::try_from(count_value)
                .map_err(|_| "instance count outside supported range")?;
            if n == 0 || count.replace(n).is_some_and(|prev| prev != n) {
                return Err("instance counts must be positive and match".into());
            }
            *out = Some(a);
        }

        // The same accessor can create many arrays of independently named
        // placements. Charge each carrier before decoding its transforms.
        // Estimate a node, child index, five fields and ten TRS components,
        // plus keys, the label and suffix, and decoded transform buffers.
        let count = count.ok_or("empty attributes")?;
        let bytes = std::mem::size_of::<[Value; 17]>()
            + std::mem::size_of::<[String; 5]>()
            + node["name"].as_str().map_or(24, str::len)
            + 48
            + std::mem::size_of::<[f32; 10]>();
        *budget = count
            .checked_mul(bytes)
            .and_then(|used| budget.checked_sub(used))
            .ok_or("instance count outside placement budget. Split the model or shorten names")?;
        let decode = |a: Option<usize>| a.map(|i| self.floats(i).map(|(data, _)| data)).transpose();
        let (t, r, s) = (decode(t)?, decode(r)?, decode(s)?);
        let name = node["name"].as_str().map_or_else(|| format!("node{i}"), str::to_owned);
        let nodes = self.json["nodes"].as_array_mut().unwrap();
        let first = nodes.len();
        nodes.try_reserve(count).map_err(|_| "too many placements")?;
        for k in 0..count {
            let mut placement = json!({"mesh":m,"name":format!("{name}_{k}")});
            if let Some(v) = &t {
                placement["translation"] = json!(&v[k * 3..k * 3 + 3]);
            }
            if let Some(v) = &r {
                let q = Quat::from_slice(&v[k * 4..k * 4 + 4]);
                if !q.length_squared().is_finite() || q.length_squared() <= 1e-12 {
                    return Err(format!("invalid rotation for instance {k}"));
                }
                placement["rotation"] = json!(q.normalize().to_array());
            }
            if let Some(v) = &s {
                placement["scale"] = json!(&v[k * 3..k * 3 + 3]);
            }
            nodes.push(placement);
        }

        // Compose parent * carrier * instance, including the carrier's mirror
        // and each instance's quantization scale. Ordinary children stay put.
        let carrier = nodes[i].as_object_mut().unwrap();
        carrier.remove("mesh");
        let ext = carrier.get_mut("extensions").unwrap().as_object_mut().unwrap();
        ext.remove(EXT);
        if ext.is_empty() {
            carrier.remove("extensions");
        }
        let children = carrier.entry("children").or_insert_with(|| json!([]));
        children
            .as_array_mut()
            .ok_or("invalid children")?
            .extend((first..first + count).map(Value::from));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group() -> Doc {
        let mut d = Doc {
            json: json!({
                "scene":1, "scenes":[{"nodes":[0]},{"nodes":[1]}],
                "nodes":[
                    {"mesh":0,"extensions":{(EXT):{"attributes":{"TRANSLATION":99}}}},
                    {"translation":[4,0,0],"children":[2]},
                    {"name":"lamps","scale":[-1,1,1],"mesh":0,"children":[3],
                     "extensions":{(EXT):{"attributes":{"TRANSLATION":0}},"KHR_lights_punctual":{"light":0}}},
                    {"name":"SOCKET_base"}
                ],
                "meshes":[{"primitives":[{}]}],
                "extensionsUsed":[EXT,"KHR_lights_punctual"], "extensionsRequired":[EXT]
            }),
            bin: vec![],
        };
        d.add_floats(&[0., 0., 0., 3., 0., 0.], "VEC3");
        d.select_static_scene().unwrap();
        d
    }

    #[test]
    fn selected_group_keeps_parent_transform_light_and_socket_once() {
        for ct in [5120, 5122] {
            let mut d = group();
            let bytes = if ct == 5120 {
                vec![0, 0, 0, 127, 0, 128, 0, 0]
            } else {
                [0, 0, 0, i16::MAX, 0, i16::MIN, 0, 0]
                    .into_iter()
                    .flat_map(i16::to_le_bytes)
                    .collect()
            };
            let a = d.add_accessor(&bytes, ct, "VEC4", 2);
            d.json["accessors"][a]["normalized"] = json!(true);
            d.json["nodes"][1]["extensions"][EXT]["attributes"]["ROTATION"] = json!(a);
            d.expand_instances().unwrap();
            let nodes = list(&d.json, "nodes");
            assert_eq!(nodes.len(), 5);
            assert_eq!(nodes[1]["children"], json!([2, 3, 4]));
            assert_eq!(nodes[1]["extensions"], json!({"KHR_lights_punctual":{"light":0}}));
            assert!(nodes[1].get("mesh").is_none());
            assert_eq!(nodes[2]["name"], "SOCKET_base");
            assert_eq!(nodes[3]["mesh"], 0);
            assert_eq!(nodes[4]["mesh"], 0);
            assert!(!d.json.to_string().contains(EXT));
            let sc = crate::scene::read(&d).unwrap();
            let x = glam::Vec3::X;
            assert_eq!(sc.nodes[3].world.transform_point3(x), 3. * x);
            assert_eq!(sc.nodes[4].world.transform_point3(x), 2. * x);
        }
    }

    #[test]
    fn malformed_or_lossy_placements_fail_before_budgeting() {
        let mut original = group();
        original.add_floats(&[0.; 8], "VEC4");
        original.add_floats(&[1.; 3], "VEC3");
        let attrs = "/nodes/1/extensions/EXT_mesh_gpu_instancing/attributes";
        for (path, value, expected) in [
            (attrs, json!({}), "empty"),
            (attrs, json!({"_COLOR":0}), "_COLOR"),
            (attrs, json!({"ROTATION":1}), "invalid rotation"),
            (attrs, json!({"SCALE":2,"TRANSLATION":0}), "match"),
            (attrs, json!({"TRANSLATION":9}), "missing accessor"),
            ("/accessors/0/type", json!("VEC4"), "invalid TRANSLATION"),
            ("/accessors/0/count", json!(0), "positive"),
            ("/accessors/0/count", json!(u64::MAX), "outside"),
            ("/bufferViews/0/byteLength", json!(20), "buffer view"),
            ("/bufferViews/0/byteOffset", json!(u64::MAX), "outside"),
            ("/bufferViews/0/buffer", json!(1), "missing buffer"),
            ("/nodes/1/mesh", json!(42), "invalid mesh"),
        ] {
            let mut d = original.clone();
            *d.json.pointer_mut(path).unwrap() = value;
            let msg = d.expand_instances().unwrap_err();
            assert!(
                msg.contains(EXT) && msg.contains(expected) && msg.contains("--instancing"),
                "{path}: {msg}"
            );
        }
        for (obj, key, value, expected) in [
            ("/nodes/1", "skin", json!(0), "skinned"),
            ("/meshes/0/primitives/0", "targets", json!([{}]), "morphing"),
            ("/accessors/0", "sparse", json!({}), "sparse"),
            ("/accessors/0", "normalized", json!(true), "invalid TRANSLATION"),
            ("/bufferViews/0", "byteStride", json!(0), "stride"),
        ] {
            let mut d = original.clone();
            d.json.pointer_mut(obj).unwrap()[key] = value;
            assert!(d.expand_instances().unwrap_err().contains(expected));
        }
    }

    #[test]
    fn repeated_streams_charge_each_carrier_and_generated_name() {
        let mut d = group();
        d.json["nodes"][1]["name"] = json!("lamp".repeat(1024));
        let mut second = d.json["nodes"][1].clone();
        second.as_object_mut().unwrap().remove("children");
        let i = d.push("nodes", second);
        d.json["nodes"][0]["children"] = json!([1, i]);
        // Two carriers share one accessor. Four generated names alone use
        // over 16 KiB, although the source stores only two names.
        let mut enough = d.clone();
        enough.expand_with_budget(24 << 10).unwrap();
        assert_eq!(list(&enough.json, "nodes").len(), 8);
        let err = d.expand_with_budget(14 << 10).unwrap_err();
        assert!(
            err.contains("node 3") && err.contains("placement budget"),
            "{err}"
        );
    }
}
