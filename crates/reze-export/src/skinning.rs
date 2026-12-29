use crate::{norm_f64, BinBuilder};
use reze_types::{ErrorCode, ExportSceneView, MeshData, RezeError, RezeResult};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub(crate) struct SkinExportResult {
    pub skins: Vec<Value>,
    pub skin_idx_by_id: HashMap<String, usize>,
    pub joint_node_by_key: HashMap<String, usize>,
}

pub(crate) fn push_skin_vertex_accessors(
    bin: &mut BinBuilder,
    data: &MeshData,
) -> (Option<usize>, Option<usize>) {
    if data.joints.is_empty() || data.weights.is_empty() {
        (None, None)
    } else {
        let j_acc = bin.push_u16_vec4(&data.joints, Some(34962));
        let w_acc = bin.push_f32_vec4(&data.weights, Some(34962));
        (Some(j_acc), Some(w_acc))
    }
}

pub(crate) fn export_skins_and_joints<'a>(
    scene: &ExportSceneView<'a>,
    bin: &mut BinBuilder,
    gltf_nodes: &mut Vec<Value>,
    children_by_parent: &mut crate::FastMap<&'a str, Vec<usize>>,
    root_node_indices: &mut Vec<usize>,
    deterministic: bool,
) -> RezeResult<SkinExportResult> {
    if scene.skeletons.is_empty() {
        return Ok(SkinExportResult::default());
    }

    let mut skeletons_sorted: Vec<_> = scene.skeletons.iter().copied().collect();
    if deterministic {
        skeletons_sorted.sort_by_key(|(id, _)| *id);
    }

    let mut res = SkinExportResult::default();

    for (_sid, skel) in skeletons_sorted {
        if skel.joints.is_empty() {
            return Err(RezeError::new(
                ErrorCode::InvalidParameter,
                format!("skeleton '{}' has no joints", skel.id),
            ));
        }

        let base_node_idx = gltf_nodes.len();
        let n_joints = skel.joints.len();
        let mut children_by_joint: Vec<Vec<usize>> = vec![Vec::new(); n_joints];
        let mut root_joint_nodes: Vec<usize> = Vec::new();
        let mut joint_node_indices: Vec<usize> = Vec::with_capacity(n_joints);
        let mut ibms: Vec<[f32; 16]> = Vec::with_capacity(n_joints);

        for (ji, j) in skel.joints.iter().enumerate() {
            let node_idx = base_node_idx + ji;
            joint_node_indices.push(node_idx);
            ibms.push(j.inverse_bind_matrix);
            if let Some(pi) = j.parent_index {
                if pi >= n_joints {
                    return Err(RezeError::new(
                        ErrorCode::InvalidParameter,
                        format!(
                            "skeleton '{}' joint '{}' has out-of-bounds parent_index {pi}",
                            skel.id, j.name
                        ),
                    ));
                }
                children_by_joint[pi].push(node_idx);
            } else {
                root_joint_nodes.push(node_idx);
                match j.on_node.as_deref() {
                    None => root_node_indices.push(node_idx),
                    Some(n) if scene.nodes.iter().any(|x| x.id == n) => children_by_parent.entry(n).or_default().push(node_idx),
                    Some(n) => {
                        return Err(RezeError::new(
                            ErrorCode::NotFound,
                            format!("skeleton '{}' hangs on node '{n}', which is gone", skel.id),
                        ))
                    }
                }
            }
        }

        for (ji, j) in skel.joints.iter().enumerate() {
            let node_idx = base_node_idx + ji;
            let mut j_map = Map::new();
            j_map.insert("name".into(), json!(j.name));
            j_map.insert("translation".into(), json!(j.translation.map(norm_f64)));
            j_map.insert("rotation".into(), json!(j.rotation.map(norm_f64)));
            j_map.insert("scale".into(), json!(j.scale.map(norm_f64)));
            if !children_by_joint[ji].is_empty() {
                j_map.insert("children".into(), json!(children_by_joint[ji]));
            }
            gltf_nodes.push(Value::Object(j_map));

            let scoped_key = format!("{}::{}", skel.id, j.name);
            res.joint_node_by_key.insert(scoped_key, node_idx);
            res.joint_node_by_key
                .entry(j.name.clone())
                .or_insert(node_idx);
        }

        let ibm_acc = bin.push_f32_mat4(&ibms);
        let mut skin_obj = Map::new();
        skin_obj.insert("name".into(), json!(skel.id));
        skin_obj.insert("joints".into(), json!(joint_node_indices));
        skin_obj.insert("inverseBindMatrices".into(), json!(ibm_acc));
        if root_joint_nodes.len() == 1 {
            skin_obj.insert("skeleton".into(), json!(root_joint_nodes[0]));
        }

        let skin_idx = res.skins.len();
        res.skins.push(Value::Object(skin_obj));
        res.skin_idx_by_id.insert(skel.id.clone(), skin_idx);
    }

    Ok(res)
}

#[cfg(test)]
mod tests {
    use crate::export_glb_bytes;
    use reze_types::{
        ClipDef, ClipId, ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack, ExportMeshEntry,
        ExportSceneView, JointDef, MatId, MaterialDef, MeshData, MeshId, NodeDef, PartId, SkelId,
        SkeletonDef,
    };
    use serde_json::Value;

    #[test]
    fn exports_skeleton_roots_in_scene_ibms_and_joint_animation() {
        let mesh = MeshData {
            positions: vec![
                [0.0, 0.0, 0.0],
                [0.1, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            indices: vec![[0, 1, 2]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            mat_slots: vec![0],
            closed: false,
            joints: vec![[0, 0, 0, 0], [0, 0, 0, 0], [1, 0, 0, 0]],
            weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
            ..Default::default()
        };
        let mat = MaterialDef {
            id: "rubber".into(),
            ..Default::default()
        };
        let node = NodeDef {
            id: "hose_node".into(),
            handle: PartId(1),
            parent: None,
            pivot: [0.0; 3],
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            mesh_id: Some("hose_mesh".into()),
            material_override: None,
            skin_id: Some("hose_rig".into()),
        };
        let ident = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let skel = SkeletonDef {
            id: "hose_rig".into(),
            handle: SkelId(1),
            joints: vec![
                JointDef {
                    name: "j0".into(),
                    parent_index: None,
                    translation: [0.0, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                    inverse_bind_matrix: ident,
                    on_node: None,
                },
                JointDef {
                    name: "j1".into(),
                    parent_index: Some(0),
                    translation: [0.0, 0.5, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                    inverse_bind_matrix: [
                        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, -0.5, 0.0,
                        1.0,
                    ],
                    on_node: None,
                },
            ],
        };
        let clip = ClipDef {
            id: "flex".into(),
            handle: ClipId(1),
            duration_s: 1.0,
            tracks: vec![ClipTrack {
                node_id: "hose_rig::j1".into(),
                path: ClipPath::Rotation,
                interpolation: ClipInterpolation::Linear,
                keyframes: vec![
                    ClipKeyframe {
                        time_s: 0.0,
                        value: vec![0.0, 0.0, 0.0, 1.0],
                    },
                    ClipKeyframe {
                        time_s: 1.0,
                        value: vec![0.0, 0.0, 0.3826834, 0.9238795],
                    },
                ],
            }],
        };

        let view = ExportSceneView {
            materials: vec![(MatId(1), &mat)],
            textures: vec![],
            meshes: vec![ExportMeshEntry {
                id: "hose_mesh",
                handle: MeshId(1),
                material_id: Some("rubber"),
                data: &mesh,
            }],
            nodes: vec![&node],
            skeletons: vec![(SkelId(1), &skel)],
            clips: vec![&clip],
            attached: None,
        };

        let glb = export_glb_bytes(&view, true).expect("skinned export");
        let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let root: Value = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();

        let scene_roots: Vec<u64> = root["scenes"][0]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        let skin_joints: Vec<u64> = root["skins"][0]["joints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert_eq!(skin_joints.len(), 2);
        // Root joint must be attached to scenes[0].nodes
        assert!(scene_roots.contains(&skin_joints[0]));
        assert_eq!(root["nodes"][0]["skin"], 0);
        let ibm_acc = root["skins"][0]["inverseBindMatrices"].as_u64().unwrap() as usize;
        assert_eq!(root["accessors"][ibm_acc]["type"], "MAT4");
        assert_eq!(root["accessors"][ibm_acc]["count"], 2);
        // Animation channel targets j1
        assert_eq!(
            root["animations"][0]["channels"][0]["target"]["node"],
            skin_joints[1]
        );
        assert!(root["meshes"][0]["primitives"][0]["attributes"]["JOINTS_0"].is_u64());
        assert!(root["meshes"][0]["primitives"][0]["attributes"]["WEIGHTS_0"].is_u64());
        // Single-root skeleton keeps "skeleton" property
        assert_eq!(root["skins"][0]["skeleton"], skin_joints[0]);
    }

    #[test]
    fn multi_root_skeleton_omits_skeleton_property_for_gltf2_validity() {
        let mesh = MeshData {
            positions: vec![
                [0.0, 0.0, 0.0],
                [0.1, 0.0, 0.0],
                [0.0, 1.0, 0.0],
            ],
            indices: vec![[0, 1, 2]],
            normals: vec![[0.0, 0.0, 1.0]; 3],
            uvs: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            mat_slots: vec![0],
            closed: false,
            joints: vec![[0, 0, 0, 0], [0, 0, 0, 0], [1, 0, 0, 0]],
            weights: vec![[1.0, 0.0, 0.0, 0.0]; 3],
            ..Default::default()
        };
        let mat = MaterialDef {
            id: "rubber".into(),
            ..Default::default()
        };
        let node = NodeDef {
            id: "dual_node".into(),
            handle: PartId(1),
            parent: None,
            pivot: [0.0; 3],
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
            mesh_id: Some("dual_mesh".into()),
            material_override: None,
            skin_id: Some("dual_rig".into()),
        };
        let ident = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        // Two sibling root joints (both parent_index: None) -> no common skeleton root
        let skel = SkeletonDef {
            id: "dual_rig".into(),
            handle: SkelId(1),
            joints: vec![
                JointDef {
                    name: "root_a".into(),
                    parent_index: None,
                    translation: [-0.2, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                    inverse_bind_matrix: ident,
                    on_node: None,
                },
                JointDef {
                    name: "root_b".into(),
                    parent_index: None,
                    translation: [0.2, 0.0, 0.0],
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    scale: [1.0, 1.0, 1.0],
                    inverse_bind_matrix: ident,
                    on_node: None,
                },
            ],
        };
        let view = ExportSceneView {
            materials: vec![(MatId(1), &mat)],
            textures: vec![],
            meshes: vec![ExportMeshEntry {
                id: "dual_mesh",
                handle: MeshId(1),
                material_id: Some("rubber"),
                data: &mesh,
            }],
            nodes: vec![&node],
            skeletons: vec![(SkelId(1), &skel)],
            clips: vec![],
            attached: None,
        };

        let glb = export_glb_bytes(&view, true).expect("multi-root skinned export");
        let json_len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
        let root: Value = serde_json::from_slice(&glb[20..20 + json_len]).unwrap();

        let skin = &root["skins"][0];
        assert!(
            skin.get("skeleton").is_none(),
            "multi-root skin must omit 'skeleton' to avoid SKIN_SKELETON_INVALID, got: {skin}"
        );
        let scene_roots: Vec<u64> = root["scenes"][0]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        let skin_joints: Vec<u64> = skin["joints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_u64().unwrap())
            .collect();
        assert_eq!(skin_joints.len(), 2);
        assert!(scene_roots.contains(&skin_joints[0]));
        assert!(scene_roots.contains(&skin_joints[1]));
    }
}
