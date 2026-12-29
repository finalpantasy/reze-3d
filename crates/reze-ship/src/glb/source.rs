//! Choose the source graph before computing bounds, collision, textures or detail levels.

use super::{for_each, list, prune, Doc};
use serde_json::{json, Value};

const LOD: &str = "MSFT_lod";

fn index(v: &Value) -> Option<usize> {
    v.as_u64().and_then(|i| usize::try_from(i).ok())
}

// Filter bindings before compacting nodes. Otherwise a discarded channel or
// skin could retain a hidden subtree, or point at an unrelated visible node.
fn select_bindings(j: &mut Value, active: &[bool]) -> Result<(), String> {
    let visible = |v: &Value| index(v).and_then(|i| active.get(i)).copied();
    let skins = list(j, "skins");
    for id in list(j, "nodes").iter().filter_map(|node| node.get("skin")) {
        if !index(id).and_then(|i| skins.get(i)).is_some_and(Value::is_object) {
            return Err("missing skin on selected node".into());
        }
    }
    if !skins.is_empty() {
        prune(j, "skins", |j, f| {
            for_each(j, "nodes", |node| {
                if let Some(skin) = node.get_mut("skin") {
                    f(skin);
                }
            });
        });
        for skin in list(j, "skins") {
            let joints = list(skin, "joints");
            if joints.is_empty() || joints.iter().chain(skin.get("skeleton")).any(|v| visible(v) != Some(true)) {
                return Err("skin joints and skeleton must belong to the selected scene".into());
            }
        }
        if list(j, "skins").is_empty() {
            j.as_object_mut().unwrap().remove("skins");
        }
    }

    if let Some(clips) = j.get_mut("animations").and_then(Value::as_array_mut) {
        for clip in clips.iter_mut() {
            let samplers = list(clip, "samplers");
            for channel in list(clip, "channels") {
                // glTF: a target without a node is ignored, so that channel is dropped.
                if channel["target"].as_object().is_some_and(|t| !t.contains_key("node")) {
                    continue;
                }
                let keep = visible(&channel["target"]["node"]).ok_or("invalid animation target node")?;
                if keep && !index(&channel["sampler"]).and_then(|i| samplers.get(i)).is_some_and(Value::is_object) {
                    return Err("invalid animation sampler".into());
                }
            }
            let channels = clip.get_mut("channels").and_then(Value::as_array_mut).ok_or("missing animation channels")?;
            channels.retain(|c| visible(&c["target"]["node"]) == Some(true));
            if !channels.is_empty() {
                // Unused samplers can inflate the clip duration in the manifest.
                prune(clip, "samplers", |clip, f| for_each(clip, "channels", |c| f(&mut c["sampler"])));
                for_each(clip, "samplers", |s| {
                    s.as_object_mut().unwrap().remove("_old");
                });
            }
        }
        clips.retain(|clip| !list(clip, "channels").is_empty());
        if clips.is_empty() {
            j.as_object_mut().unwrap().remove("animations");
        }
    }
    Ok(())
}

impl Doc {
    /// Choose the scene whose rest pose determines measurements and detail levels.
    /// Keep the clips and rigs bound to its visible nodes.
    pub(crate) fn select_static_scene(&mut self) -> Result<(), String> {
        let j = &mut self.json;
        let scenes = list(j, "scenes");
        let nodes = list(j, "nodes");
        if scenes.is_empty() {
            return Ok(());
        }

        let scene = j.get("scene").map(|v| index(v).ok_or("invalid default scene")).transpose()?.unwrap_or(0);
        let selected = scenes.get(scene).ok_or("missing default scene")?;
        if !selected.is_object() || selected.get("nodes").is_some_and(|v| !v.is_array()) {
            return Err("invalid scene node list".into());
        }
        let mut active = vec![false; nodes.len()];
        let mut stack: Vec<_> = list(selected, "nodes").iter().collect();
        while let Some(v) = stack.pop() {
            let i = index(v).ok_or("invalid scene node")?;
            let n = nodes.get(i).ok_or("scene node out of range")?;
            if !n.is_object() || n.get("children").is_some_and(|v| !v.is_array()) {
                return Err(format!("malformed scene node {i}"));
            }
            if std::mem::replace(&mut active[i], true) {
                return Err(format!("duplicate or cyclic scene node {i}"));
            }
            stack.extend(list(n, "children"));
        }
        let lod = nodes.iter().any(|n| n["extensions"].get(LOD).is_some());
        if !lod && active.iter().all(|v| *v) {
            return Ok(());
        }

        // Only rewrite graphs whose remaining extension references are understood.
        for e in list(j, "extensionsUsed").iter().chain(list(j, "extensionsRequired")) {
            match e.as_str().unwrap_or("") {
                LOD | super::instances::EXT | "KHR_lights_punctual" | "KHR_texture_transform" | "KHR_texture_basisu"
                | "KHR_mesh_quantization" | "KHR_materials_clearcoat" | "KHR_materials_emissive_strength"
                | "KHR_materials_transmission" | "KHR_materials_ior" | "KHR_materials_unlit"
                | "KHR_materials_sheen" | "KHR_materials_specular" | "KHR_materials_anisotropy"
                | "KHR_materials_volume" | "KHR_materials_iridescence" => {}
                other => return Err(format!("cannot remap {other} across scenes or detail levels. Export the chosen scene at full detail")),
            }
        }
        if list(j, "materials").iter().any(|m| m["extensions"].get(LOD).is_some()) {
            return Err("cannot remap material MSFT_lod. Export the chosen scene at full detail".into());
        }

        for key in ["meshes", "materials", "textures", "images", "samplers"] {
            if list(j, key).iter().any(|v| !v.is_object()) {
                return Err(format!("invalid entry in {key}"));
            }
        }
        let selected = selected.clone();
        j["scenes"] = json!([selected]);
        j["scene"] = json!(0);
        for (node, keep) in j["nodes"].as_array_mut().ok_or("missing scene nodes")?.iter_mut().zip(&active) {
            if !keep {
                // Drop these child edges before pruning, including off-scene subtrees.
                *node = Value::Null;
            } else if node["extensions"].get(LOD).is_some() {
                for (field, key) in [("extensions", LOD), ("extras", "MSFT_screencoverage")] {
                    if let Some(o) = node.get_mut(field).and_then(Value::as_object_mut) {
                        if o.remove(key).is_some() && o.is_empty() {
                            node.as_object_mut().unwrap().remove(field);
                        }
                    }
                }
            }
        }
        if lod {
            for key in ["extensionsUsed", "extensionsRequired"] {
                if let Some(ext) = j.get_mut(key).and_then(Value::as_array_mut) {
                    ext.retain(|e| e != LOD);
                }
            }
        }
        select_bindings(j, &active)?;
        // Use the writer's stable compaction for shared geometry and textures too.
        prune(j, "nodes", |j, f| {
            for_each(j, "scenes", |s| for_each(s, "nodes", |v| f(v)));
            for_each(j, "nodes", |n| for_each(n, "children", |v| f(v)));
            for_each(j, "skins", |skin| {
                for_each(skin, "joints", |v| f(v));
                if let Some(root) = skin.get_mut("skeleton") {
                    f(root);
                }
            });
            for_each(j, "animations", |a| for_each(a, "channels", |c| f(&mut c["target"]["node"])));
        });
        Self::retain_mesh_assets(j);
        for key in ["nodes", "skins", "meshes", "materials", "textures", "images", "samplers"] {
            for_each(j, key, |v| {
                if let Some(o) = v.as_object_mut() {
                    o.remove("_old");
                }
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn graph() -> Doc {
        Doc {
            // The binary data is deliberately absent. Selection must not read or repack it.
            json: json!({
                "asset":{"version":"2.0"}, "scene":1, "scenes":[{"nodes":[0]},{"name":"show","nodes":[2]}],
                "nodes":[
                    {"name":"other","children":[1]},
                    {"name":"low","mesh":0},
                    {"name":"group","children":[3,4]},
                    {"name":"near","mesh":1,"extras":{"label":"keep","MSFT_screencoverage":[0.5,0]},
                     "extensions":{"MSFT_lod":{"ids":[0]},"KHR_lights_punctual":{"light":0}}},
                    {"name":"copy","mesh":1}
                ],
                "extensionsUsed":["MSFT_lod","KHR_lights_punctual"],
                "extensions":{"KHR_lights_punctual":{"lights":[{"type":"point"}]}},
                "meshes":[
                    {"primitives":[{"attributes":{"POSITION":1},"material":0}]},
                    {"primitives":[{"attributes":{"POSITION":3},"material":1,"targets":[{"POSITION":4}]}]}
                ],
                "materials":[{"normalTexture":{"index":0}},{"name":"green","normalTexture":{"index":1}}],
                "textures":[{"source":0,"sampler":0},{"source":1,"sampler":1}],
                "images":[{"bufferView":0},{"bufferView":9}],
                "samplers":[{"name":"dormant"},{"name":"kept"}]
            }),
            bin: vec![1, 2, 3, 4],
        }
    }

    #[test]
    fn shared_geometry_and_asset_references_follow_the_selected_scene() {
        let mut d = graph();
        d.select_static_scene().unwrap();
        let j = &d.json;
        assert_eq!(j["scene"], 0);
        assert_eq!(j["scenes"], json!([{"name":"show","nodes":[0]}]));
        assert_eq!(j["nodes"], json!([
            {"name":"group","children":[1,2]},
            {"name":"near","mesh":0,"extras":{"label":"keep"},"extensions":{"KHR_lights_punctual":{"light":0}}},
            {"name":"copy","mesh":0}
        ]));
        assert_eq!(j["extensionsUsed"], json!(["KHR_lights_punctual"]));
        assert_eq!(j["meshes"], json!([{"primitives":[{"attributes":{"POSITION":3},"material":0,"targets":[{"POSITION":4}]}]}]));
        assert_eq!(j["materials"], json!([{"name":"green","normalTexture":{"index":0}}]));
        assert_eq!(j["textures"], json!([{"source":0,"sampler":0}]));
        assert_eq!(j["images"], json!([{"bufferView":9}]));
        assert_eq!(j["samplers"], json!([{"name":"kept"}]));
        assert_eq!(d.bin, [1, 2, 3, 4]);
    }

    #[test]
    fn explicit_placement_wins_even_if_the_node_is_also_a_level() {
        let mut d = graph();
        d.json.as_object_mut().unwrap().remove("scene");
        d.json["scenes"][0]["nodes"] = json!([0, 2]);
        d.select_static_scene().unwrap();
        assert_eq!(d.json["scenes"][0]["nodes"], json!([0, 2]));
        assert_eq!(list(&d.json, "nodes").len(), 5);
        assert_eq!(list(&d.json, "meshes").len(), 2);
        assert!(d.json["nodes"][3]["extensions"].get(LOD).is_none());
    }

    #[test]
    fn hidden_rigs_and_clips_are_removed_without_leaving_empty_arrays() {
        let mut d = graph();
        d.json["nodes"][1]["skin"] = json!(0);
        d.json["skins"] = json!([{"joints":[0]}]);
        d.json["animations"] = json!([{
            "channels":[{"sampler":0,"target":{"node":1,"path":"translation"}}],
            "samplers":[{"input":10,"output":11}]
        }]);
        d.select_static_scene().unwrap();
        assert!(d.json.get("skins").is_none());
        assert!(d.json.get("animations").is_none());
        assert_eq!(list(&d.json, "nodes").len(), 3);
    }

    #[test]
    fn shared_morph_sampler_tracks_both_selected_placements() {
        let mut d = graph();
        d.json["animations"] = json!([{
            "channels":[
                {"sampler":0,"target":{"node":3,"path":"weights"}},
                {"sampler":0,"target":{"node":4,"path":"weights"}}
            ],
            "samplers":[{"input":10,"output":11,"interpolation":"STEP"}]
        }]);
        d.select_static_scene().unwrap();
        let clip = &d.json["animations"][0];
        assert_eq!(clip["channels"][0]["target"]["node"], 1);
        assert_eq!(clip["channels"][1]["target"]["node"], 2);
        assert_eq!(clip["samplers"], json!([{"input":10,"output":11,"interpolation":"STEP"}]));
    }

    #[test]
    fn a_channel_without_a_target_node_is_dropped() {
        let mut d = graph();
        d.json["animations"] = json!([{
            "channels":[
                {"sampler":0,"target":{"path":"translation"}},
                {"sampler":0,"target":{"node":3,"path":"weights"}}
            ],
            "samplers":[{"input":10,"output":11}]
        }, {
            "channels":[{"sampler":0,"target":{"path":"rotation"}}],
            "samplers":[{"input":10,"output":11}]
        }]);
        d.select_static_scene().unwrap();
        assert_eq!(list(&d.json, "animations").len(), 1);
        let channels = &d.json["animations"][0]["channels"];
        assert_eq!(channels, &json!([{"sampler":0,"target":{"node":1,"path":"weights"}}]));
    }

    #[test]
    fn broken_skin_or_animation_bindings_do_not_alias_another_node() {
        let mut d = graph();
        d.json["nodes"][3]["skin"] = json!(0);
        d.json["skins"] = json!([{"joints":[1]}]);
        assert!(d.select_static_scene().unwrap_err().contains("selected scene"));
        for (node, sampler, reason) in [(99, 0, "target node"), (3, 7, "sampler")] {
            let mut d = graph();
            d.json["animations"] = json!([{
                "channels":[{"sampler":sampler,"target":{"node":node,"path":"translation"}}],
                "samplers":[{"input":10,"output":11}]
            }]);
            assert!(d.select_static_scene().unwrap_err().contains(reason));
        }
    }

    #[test]
    fn standard_materials_with_their_own_maps_follow_the_scene() {
        for ext in ["KHR_materials_sheen", "KHR_materials_specular", "KHR_materials_anisotropy", "KHR_materials_volume", "KHR_materials_iridescence"] {
            let mut d = graph();
            d.json["extensionsUsed"] = json!(["MSFT_lod", ext]);
            d.json["materials"][1]["extensions"] = json!({ext:{"someTexture":{"index":1}}});
            d.select_static_scene().unwrap();
            assert_eq!(d.json["materials"][0]["extensions"][ext]["someTexture"]["index"], 0, "{ext}");
        }
    }

    #[test]
    fn refuse_unknown_reference_types_before_remapping() {
        let mut d = graph();
        d.json["extensionsUsed"] = json!(["MSFT_lod","VENDOR_node_link"]);
        assert!(d.select_static_scene().unwrap_err().contains("VENDOR_node_link"));
        let mut d = graph();
        d.json["materials"][1]["extensions"] = json!({"MSFT_lod":{"ids":[0]}});
        assert!(d.select_static_scene().unwrap_err().contains("material MSFT_lod"));
    }
}
