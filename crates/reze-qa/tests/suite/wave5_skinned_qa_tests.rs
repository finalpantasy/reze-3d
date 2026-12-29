use reze_qa::{verify_glb, GateStatus, IntentSpec, Severity};
use serde_json::{json, Value};
use std::path::PathBuf;

struct SkinnedGlbBuilder {
    bin: Vec<u8>,
    buffer_views: Vec<Value>,
    accessors: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    scenes_nodes: Vec<usize>,
    materials: Vec<Value>,
    skins: Vec<Value>,
    animations: Vec<Value>,
}

impl SkinnedGlbBuilder {
    fn new() -> Self {
        Self {
            bin: Vec::new(),
            buffer_views: Vec::new(),
            accessors: Vec::new(),
            meshes: Vec::new(),
            nodes: Vec::new(),
            scenes_nodes: Vec::new(),
            materials: vec![json!({
                "name": "default",
                "pbrMetallicRoughness": {
                    "baseColorFactor": [0.7, 0.7, 0.75, 1.0],
                    "metallicFactor": 0.2,
                    "roughnessFactor": 0.5
                }
            })],
            skins: Vec::new(),
            animations: Vec::new(),
        }
    }

    fn pad_bin_4(&mut self) {
        while self.bin.len() % 4 != 0 {
            self.bin.push(0);
        }
    }

    fn push_bytes_bv(&mut self, bytes: &[u8]) -> usize {
        self.pad_bin_4();
        let offset = self.bin.len();
        self.bin.extend_from_slice(bytes);
        let idx = self.buffer_views.len();
        self.buffer_views.push(json!({
            "buffer": 0,
            "byteOffset": offset,
            "byteLength": bytes.len()
        }));
        idx
    }

    fn add_accessor_f32(
        &mut self,
        data: &[f32],
        acc_type: &str,
        count: usize,
        min: Option<Vec<f32>>,
        max: Option<Vec<f32>>,
    ) -> usize {
        let mut bytes = Vec::with_capacity(data.len() * 4);
        for &v in data {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let bv = self.push_bytes_bv(&bytes);
        let mut acc = json!({
            "bufferView": bv,
            "componentType": 5126,
            "count": count,
            "type": acc_type
        });
        if let Some(mn) = min {
            acc["min"] = json!(mn);
        }
        if let Some(mx) = max {
            acc["max"] = json!(mx);
        }
        let idx = self.accessors.len();
        self.accessors.push(acc);
        idx
    }

    fn add_accessor_u16_vec4(&mut self, data: &[[u16; 4]]) -> usize {
        let mut bytes = Vec::with_capacity(data.len() * 8);
        for v in data {
            for c in v {
                bytes.extend_from_slice(&c.to_le_bytes());
            }
        }
        let bv = self.push_bytes_bv(&bytes);
        let idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv,
            "componentType": 5123,
            "count": data.len(),
            "type": "VEC4"
        }));
        idx
    }

    fn add_accessor_u32(&mut self, data: &[u32]) -> usize {
        let mut bytes = Vec::with_capacity(data.len() * 4);
        for &v in data {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        let bv = self.push_bytes_bv(&bytes);
        let idx = self.accessors.len();
        self.accessors.push(json!({
            "bufferView": bv,
            "componentType": 5125,
            "count": data.len(),
            "type": "SCALAR"
        }));
        idx
    }

    fn add_skinned_mesh(
        &mut self,
        name: &str,
        pos: &[[f32; 3]],
        nrm: &[[f32; 3]],
        joints: &[[u16; 4]],
        weights: &[[f32; 4]],
        idx: &[u32],
    ) -> usize {
        let pflat: Vec<f32> = pos.iter().flat_map(|v| *v).collect();
        let nflat: Vec<f32> = nrm.iter().flat_map(|v| *v).collect();
        let wflat: Vec<f32> = weights.iter().flat_map(|v| *v).collect();
        let mut mn = [f32::INFINITY; 3];
        let mut mx = [f32::NEG_INFINITY; 3];
        for p in pos {
            for i in 0..3 {
                mn[i] = mn[i].min(p[i]);
                mx[i] = mx[i].max(p[i]);
            }
        }
        let p_acc = self.add_accessor_f32(&pflat, "VEC3", pos.len(), Some(mn.to_vec()), Some(mx.to_vec()));
        let n_acc = self.add_accessor_f32(&nflat, "VEC3", nrm.len(), None, None);
        let j_acc = self.add_accessor_u16_vec4(joints);
        let w_acc = self.add_accessor_f32(&wflat, "VEC4", weights.len(), None, None);
        let i_acc = self.add_accessor_u32(idx);

        let mesh_idx = self.meshes.len();
        self.meshes.push(json!({
            "name": name,
            "primitives": [{
                "attributes": {
                    "POSITION": p_acc,
                    "NORMAL": n_acc,
                    "JOINTS_0": j_acc,
                    "WEIGHTS_0": w_acc
                },
                "indices": i_acc,
                "material": 0
            }]
        }));
        mesh_idx
    }

    fn add_node(&mut self, node: Value, is_root: bool) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(node);
        if is_root {
            self.scenes_nodes.push(idx);
        }
        idx
    }

    fn build(mut self) -> Vec<u8> {
        self.pad_bin_4();
        let mut root = json!({
            "asset": { "version": "2.0", "generator": "reze-qa-wave5-test" },
            "scene": 0,
            "scenes": [{ "nodes": self.scenes_nodes }],
            "nodes": self.nodes,
            "meshes": self.meshes,
            "materials": self.materials,
            "skins": self.skins,
            "accessors": self.accessors,
            "bufferViews": self.buffer_views,
            "buffers": [{ "byteLength": self.bin.len() }]
        });
        if !self.animations.is_empty() {
            root["animations"] = json!(self.animations);
        }
        let mut json_bytes = serde_json::to_vec(&root).unwrap();
        while json_bytes.len() % 4 != 0 {
            json_bytes.push(b' ');
        }
        let total_len = 12 + 8 + json_bytes.len() + 8 + self.bin.len();
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&0x4654_6C67u32.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total_len as u32).to_le_bytes());
        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        out.extend_from_slice(&json_bytes);
        out.extend_from_slice(&(self.bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(&self.bin);
        out
    }
}

fn box_geometry(cx: f32, cy: f32, cz: f32, hx: f32, hy: f32, hz: f32) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<u32>) {
    let faces = [
        ([-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz], [0.0, 0.0, 1.0]),
        ([hx, -hy, -hz], [-hx, -hy, -hz], [-hx, hy, -hz], [hx, hy, -hz], [0.0, 0.0, -1.0]),
        ([hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz], [1.0, 0.0, 0.0]),
        ([-hx, -hy, -hz], [-hx, -hy, hz], [-hx, hy, hz], [-hx, hy, -hz], [-1.0, 0.0, 0.0]),
        ([-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz], [0.0, 1.0, 0.0]),
        ([-hx, -hy, -hz], [hx, -hy, -hz], [hx, -hy, hz], [-hx, -hy, hz], [0.0, -1.0, 0.0]),
    ];
    let mut pos = Vec::with_capacity(24);
    let mut nrm = Vec::with_capacity(24);
    let mut idx = Vec::with_capacity(36);
    for (fi, &(a, b, c, d, n)) in faces.iter().enumerate() {
        let base = (fi * 4) as u32;
        for p in [a, b, c, d] {
            pos.push([p[0] + cx, p[1] + cy, p[2] + cz]);
        }
        nrm.extend_from_slice(&[n, n, n, n]);
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (pos, nrm, idx)
}

fn identity_ibm() -> [f32; 16] {
    [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ]
}

#[test]
fn skinned_floating_part_and_disconnected_subcomponent_caught() {
    // 1. Two separate skinned nodes with a 60 mm gap (> max_floating_gap_m 0.015) -> FLOATING_PART
    {
        let mut b = SkinnedGlbBuilder::new();
        let (p0, n0, i0) = box_geometry(0.0, 0.0, 0.0, 0.1, 0.1, 0.1);
        let (p1, n1, i1) = box_geometry(0.26, 0.0, 0.0, 0.1, 0.1, 0.1); // gap = 0.26 - 0.1 - 0.1 = 0.06 m
        let j0 = vec![[0u16, 0, 0, 0]; p0.len()];
        let j1 = vec![[1u16, 0, 0, 0]; p1.len()];
        let w = vec![[1.0f32, 0.0, 0.0, 0.0]; p0.len()];
        let m0 = b.add_skinned_mesh("pelvis", &p0, &n0, &j0, &w, &i0);
        let m1 = b.add_skinned_mesh("hip_detached", &p1, &n1, &j1, &w, &i1);

        let jn1 = b.add_node(json!({ "name": "joint_hip", "translation": [0.26, 0.0, 0.0] }), false);
        let jn0 = b.add_node(json!({ "name": "joint_pelvis", "children": [jn1] }), true);
        let mut ibm = Vec::new();
        ibm.extend_from_slice(&identity_ibm());
        ibm.extend_from_slice(&[
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            -0.26, 0.0, 0.0, 1.0,
        ]);
        let ibm_acc = b.add_accessor_f32(&ibm, "MAT4", 2, None, None);
        b.skins.push(json!({ "joints": [jn0, jn1], "inverseBindMatrices": ibm_acc }));
        b.add_node(json!({ "name": "pelvis", "mesh": m0, "skin": 0 }), true);
        b.add_node(json!({ "name": "hip_detached", "mesh": m1, "skin": 0 }), true);

        let r = verify_glb(
            &b.build(),
            Some(&IntentSpec {
                closed_parts: vec!["pelvis".into(), "hip_detached".into()],
                require_skinning: true,
                max_floating_gap_m: Some(0.015),
                ..Default::default()
            }),
            None,
        );
        assert_eq!(r.gate, GateStatus::Fail, "findings: {:?}", r.findings);
        assert!(
            r.findings.iter().any(|f| {
                f.code == "FLOATING_PART"
                    && f.severity == Severity::Fail
                    && f.subject == "hip_detached"
                    && f.message.contains("60.0 mm")
            }),
            "expected FLOATING_PART on skinned hip_detached with 60.0 mm, got {:?}",
            r.findings
        );
    }

    // 2. Single skinned mesh containing two disconnected sub-components separated by 80 mm -> FLOATING_PART
    {
        let mut b = SkinnedGlbBuilder::new();
        let (p0, n0, i0) = box_geometry(0.0, 0.0, 0.0, 0.1, 0.1, 0.1);
        let (p1, n1, i1) = box_geometry(0.0, 0.28, 0.0, 0.1, 0.1, 0.1); // gap = 0.08 m
        let mut pos = p0.clone();
        pos.extend(p1);
        let mut nrm = n0.clone();
        nrm.extend(n1);
        let mut idx = i0.clone();
        let base = p0.len() as u32;
        idx.extend(i1.iter().map(|&v| v + base));
        let mut joints = vec![[0u16, 0, 0, 0]; p0.len()];
        joints.extend(vec![[1u16, 0, 0, 0]; p0.len()]);
        let weights = vec![[1.0f32, 0.0, 0.0, 0.0]; pos.len()];

        let m = b.add_skinned_mesh("combined_body", &pos, &nrm, &joints, &weights, &idx);
        let jn1 = b.add_node(json!({ "name": "joint_top", "translation": [0.0, 0.28, 0.0] }), false);
        let jn0 = b.add_node(json!({ "name": "joint_base", "children": [jn1] }), true);
        let mut ibm = Vec::new();
        ibm.extend_from_slice(&identity_ibm());
        ibm.extend_from_slice(&[
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, -0.28, 0.0, 1.0,
        ]);
        let ibm_acc = b.add_accessor_f32(&ibm, "MAT4", 2, None, None);
        b.skins.push(json!({ "joints": [jn0, jn1], "inverseBindMatrices": ibm_acc }));
        b.add_node(json!({ "name": "combined_body", "mesh": m, "skin": 0 }), true);

        let r = verify_glb(
            &b.build(),
            Some(&IntentSpec {
                closed_parts: vec!["combined_body".into()],
                require_skinning: true,
                max_floating_gap_m: Some(0.015),
                ..Default::default()
            }),
            None,
        );
        assert_eq!(r.gate, GateStatus::Fail, "findings: {:?}", r.findings);
        assert!(
            r.findings.iter().any(|f| {
                f.code == "FLOATING_PART"
                    && f.severity == Severity::Fail
                    && f.subject.starts_with("combined_body#comp")
                    && f.message.contains("80.0 mm")
            }),
            "expected FLOATING_PART on disconnected subcomponent with 80.0 mm, got {:?}",
            r.findings
        );
    }

    // 3. Connected skinned control (5 mm gap <= 15 mm) -> PassScope
    {
        let mut b = SkinnedGlbBuilder::new();
        let (p0, n0, i0) = box_geometry(0.0, 0.0, 0.0, 0.1, 0.1, 0.1);
        let (p1, n1, i1) = box_geometry(0.205, 0.0, 0.0, 0.1, 0.1, 0.1); // gap = 5 mm
        let j0 = vec![[0u16, 0, 0, 0]; p0.len()];
        let j1 = vec![[1u16, 0, 0, 0]; p1.len()];
        let w = vec![[1.0f32, 0.0, 0.0, 0.0]; p0.len()];
        let m0 = b.add_skinned_mesh("pelvis", &p0, &n0, &j0, &w, &i0);
        let m1 = b.add_skinned_mesh("hip_seated", &p1, &n1, &j1, &w, &i1);
        let jn1 = b.add_node(json!({ "name": "joint_hip", "translation": [0.205, 0.0, 0.0] }), false);
        let jn0 = b.add_node(json!({ "name": "joint_pelvis", "children": [jn1] }), true);
        let mut ibm = Vec::new();
        ibm.extend_from_slice(&identity_ibm());
        ibm.extend_from_slice(&[
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            -0.205, 0.0, 0.0, 1.0,
        ]);
        let ibm_acc = b.add_accessor_f32(&ibm, "MAT4", 2, None, None);
        b.skins.push(json!({ "joints": [jn0, jn1], "inverseBindMatrices": ibm_acc }));
        b.add_node(json!({ "name": "pelvis", "mesh": m0, "skin": 0 }), true);
        b.add_node(json!({ "name": "hip_seated", "mesh": m1, "skin": 0 }), true);

        let r = verify_glb(
            &b.build(),
            Some(&IntentSpec {
                closed_parts: vec!["pelvis".into(), "hip_seated".into()],
                require_skinning: true,
                max_floating_gap_m: Some(0.015),
                ..Default::default()
            }),
            None,
        );
        assert_eq!(r.gate, GateStatus::PassScope, "findings: {:?}", r.findings);
        assert!(!r.has_finding_code("FLOATING_PART"));
    }
}

#[test]
fn skinned_clash_during_animation_caught_without_clearance_pairs() {
    // 1. Two separate skinned nodes NOT listed in clearance_pairs; joint 1 swings node_b into node_a at t=0.5
    {
        let mut b = SkinnedGlbBuilder::new();
        let (p0, n0, i0) = box_geometry(0.0, 0.0, 0.0, 0.1, 0.1, 0.1);
        let (p1, n1, i1) = box_geometry(0.30, 0.0, 0.0, 0.1, 0.1, 0.1);
        let j0 = vec![[0u16, 0, 0, 0]; p0.len()];
        let j1 = vec![[1u16, 0, 0, 0]; p1.len()];
        let w = vec![[1.0f32, 0.0, 0.0, 0.0]; p0.len()];
        let m0 = b.add_skinned_mesh("torso", &p0, &n0, &j0, &w, &i0);
        let m1 = b.add_skinned_mesh("forearm", &p1, &n1, &j1, &w, &i1);

        let jn1 = b.add_node(json!({ "name": "j_arm", "translation": [0.30, 0.0, 0.0] }), false);
        let jn0 = b.add_node(json!({ "name": "j_root", "children": [jn1] }), true);
        let mut ibm = Vec::new();
        ibm.extend_from_slice(&identity_ibm());
        ibm.extend_from_slice(&[
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            -0.30, 0.0, 0.0, 1.0,
        ]);
        let ibm_acc = b.add_accessor_f32(&ibm, "MAT4", 2, None, None);
        b.skins.push(json!({ "joints": [jn0, jn1], "inverseBindMatrices": ibm_acc }));
        b.add_node(json!({ "name": "torso", "mesh": m0, "skin": 0 }), true);
        b.add_node(json!({ "name": "forearm", "mesh": m1, "skin": 0 }), true);

        let t_acc = b.add_accessor_f32(&[0.0, 0.5, 1.0], "SCALAR", 3, Some(vec![0.0]), Some(vec![1.0]));
        let tr_acc = b.add_accessor_f32(
            &[0.30, 0.0, 0.0, 0.05, 0.0, 0.0, 0.30, 0.0, 0.0],
            "VEC3",
            3,
            None,
            None,
        );
        b.animations.push(json!({
            "name": "walk_cycle",
            "samplers": [{ "input": t_acc, "interpolation": "LINEAR", "output": tr_acc }],
            "channels": [{ "sampler": 0, "target": { "node": jn1, "path": "translation" } }]
        }));

        let r = verify_glb(
            &b.build(),
            Some(&IntentSpec {
                closed_parts: vec!["torso".into(), "forearm".into()],
                required_clips: vec!["walk_cycle".into()],
                require_skinning: true,
                ..Default::default()
            }),
            None,
        );
        assert_eq!(r.gate, GateStatus::Fail, "findings: {:?}", r.findings);
        assert!(
            r.has_finding_code("SKINNED_CLEARANCE_INTERPENETRATION"),
            "expected SKINNED_CLEARANCE_INTERPENETRATION, got {:?}",
            r.findings
        );
        assert!(r.metrics.interpenetrations > 0);
    }

    // 2. Single skinned mesh with two disconnected sub-components clashing during animation (self-clash)
    {
        let mut b = SkinnedGlbBuilder::new();
        let (p0, n0, i0) = box_geometry(0.0, 0.0, 0.0, 0.1, 0.1, 0.1);
        let (p1, n1, i1) = box_geometry(0.25, 0.0, 0.0, 0.1, 0.1, 0.1);
        let mut pos = p0.clone();
        pos.extend(p1);
        let mut nrm = n0.clone();
        nrm.extend(n1);
        let mut idx = i0.clone();
        let base = p0.len() as u32;
        idx.extend(i1.iter().map(|&v| v + base));
        let mut joints = vec![[0u16, 0, 0, 0]; p0.len()];
        joints.extend(vec![[1u16, 0, 0, 0]; p0.len()]);
        let weights = vec![[1.0f32, 0.0, 0.0, 0.0]; pos.len()];

        let m = b.add_skinned_mesh("arm_and_torso", &pos, &nrm, &joints, &weights, &idx);
        let jn1 = b.add_node(json!({ "name": "j_arm", "translation": [0.25, 0.0, 0.0] }), false);
        let jn0 = b.add_node(json!({ "name": "j_root", "children": [jn1] }), true);
        let mut ibm = Vec::new();
        ibm.extend_from_slice(&identity_ibm());
        ibm.extend_from_slice(&[
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            -0.25, 0.0, 0.0, 1.0,
        ]);
        let ibm_acc = b.add_accessor_f32(&ibm, "MAT4", 2, None, None);
        b.skins.push(json!({ "joints": [jn0, jn1], "inverseBindMatrices": ibm_acc }));
        b.add_node(json!({ "name": "arm_and_torso", "mesh": m, "skin": 0 }), true);

        let t_acc = b.add_accessor_f32(&[0.0, 0.5, 1.0], "SCALAR", 3, Some(vec![0.0]), Some(vec![1.0]));
        let tr_acc = b.add_accessor_f32(
            &[0.25, 0.0, 0.0, 0.02, 0.0, 0.0, 0.25, 0.0, 0.0],
            "VEC3",
            3,
            None,
            None,
        );
        b.animations.push(json!({
            "name": "walk_cycle",
            "samplers": [{ "input": t_acc, "interpolation": "LINEAR", "output": tr_acc }],
            "channels": [{ "sampler": 0, "target": { "node": jn1, "path": "translation" } }]
        }));

        let r = verify_glb(
            &b.build(),
            Some(&IntentSpec {
                closed_parts: vec!["arm_and_torso".into()],
                required_clips: vec!["walk_cycle".into()],
                require_skinning: true,
                ..Default::default()
            }),
            None,
        );
        assert_eq!(r.gate, GateStatus::Fail, "findings: {:?}", r.findings);
        assert!(
            r.has_finding_code("SKINNED_CLEARANCE_INTERPENETRATION"),
            "expected SKINNED_CLEARANCE_INTERPENETRATION on self-clashing subcomponents, got {:?}",
            r.findings
        );
    }

    // 3. Clean animated skinned control (never collides) -> PassScope
    {
        let mut b = SkinnedGlbBuilder::new();
        let (p0, n0, i0) = box_geometry(0.0, 0.0, 0.0, 0.1, 0.1, 0.1);
        let (p1, n1, i1) = box_geometry(0.205, 0.0, 0.0, 0.1, 0.1, 0.1);
        let j0 = vec![[0u16, 0, 0, 0]; p0.len()];
        let j1 = vec![[1u16, 0, 0, 0]; p1.len()];
        let w = vec![[1.0f32, 0.0, 0.0, 0.0]; p0.len()];
        let m0 = b.add_skinned_mesh("torso", &p0, &n0, &j0, &w, &i0);
        let m1 = b.add_skinned_mesh("forearm", &p1, &n1, &j1, &w, &i1);
        let jn1 = b.add_node(json!({ "name": "j_arm", "translation": [0.205, 0.0, 0.0] }), false);
        let jn0 = b.add_node(json!({ "name": "j_root", "children": [jn1] }), true);
        let mut ibm = Vec::new();
        ibm.extend_from_slice(&identity_ibm());
        ibm.extend_from_slice(&[
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            -0.205, 0.0, 0.0, 1.0,
        ]);
        let ibm_acc = b.add_accessor_f32(&ibm, "MAT4", 2, None, None);
        b.skins.push(json!({ "joints": [jn0, jn1], "inverseBindMatrices": ibm_acc }));
        b.add_node(json!({ "name": "torso", "mesh": m0, "skin": 0 }), true);
        b.add_node(json!({ "name": "forearm", "mesh": m1, "skin": 0 }), true);

        let t_acc = b.add_accessor_f32(&[0.0, 0.5, 1.0], "SCALAR", 3, Some(vec![0.0]), Some(vec![1.0]));
        let tr_acc = b.add_accessor_f32(
            &[0.205, 0.0, 0.0, 0.35, 0.0, 0.0, 0.205, 0.0, 0.0],
            "VEC3",
            3,
            None,
            None,
        );
        b.animations.push(json!({
            "name": "walk_cycle",
            "samplers": [{ "input": t_acc, "interpolation": "LINEAR", "output": tr_acc }],
            "channels": [{ "sampler": 0, "target": { "node": jn1, "path": "translation" } }]
        }));

        let r = verify_glb(
            &b.build(),
            Some(&IntentSpec {
                closed_parts: vec!["torso".into(), "forearm".into()],
                required_clips: vec!["walk_cycle".into()],
                require_skinning: true,
                max_floating_gap_m: Some(0.015),
                ..Default::default()
            }),
            None,
        );
        assert_eq!(r.gate, GateStatus::PassScope, "findings: {:?}", r.findings);
        assert_eq!(r.metrics.interpenetrations, 0);
    }
}

#[test]
fn character_v1_catches_hip_gap_and_backpack_clash_while_stored_receipts_verify() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let artifacts = manifest_dir.join("..").join("..").join("..").join("artifacts");
    let char_dir = artifacts.join("wave4_character");
    let glb_bytes = std::fs::read(char_dir.join("character_v1.glb")).expect("read character_v1.glb");
    let raw_intent = std::fs::read(char_dir.join("intent.json")).expect("read character_v1 intent.json");
    let intent_bytes = raw_intent.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw_intent);
    let mut intent: IntentSpec = serde_json::from_slice(intent_bytes).expect("parse intent.json");

    // 1. Live skinned self-clash check catches character_v1's disconnected armor_backpack subcomponents
    //    shearing across chest/clavicle joints during walk_cycle!
    let r_orig = verify_glb(&glb_bytes, Some(&intent), Some(intent_bytes));
    assert_eq!(r_orig.gate, GateStatus::Fail);
    assert!(
        r_orig
            .findings
            .iter()
            .any(|f| f.code == "SKINNED_CLEARANCE_INTERPENETRATION" && f.subject.starts_with("armor_backpack#")),
        "expected armor_backpack self-clash on character_v1, got {:?}",
        r_orig.findings
    );

    // 2. Enabling max_floating_gap_m = 0.015 also catches character_v1's hip & thigh floating gaps!
    intent.max_floating_gap_m = Some(0.015);
    let r_strict = verify_glb(&glb_bytes, Some(&intent), None);
    assert_eq!(r_strict.gate, GateStatus::Fail);
    for expected_part in ["armor_pelvis", "armor_abdomen", "armor_hip_l", "armor_hip_r"] {
        assert!(
            r_strict
                .findings
                .iter()
                .any(|f| f.code == "FLOATING_PART" && f.subject == expected_part),
            "expected FLOATING_PART on {expected_part}, got {:?}",
            r_strict.findings
        );
    }

    // 3. Wave 4.6 semi_v4 (which has a skinned air_hose AND max_floating_gap_m = 0.015) still passes PassScope!
    let fixes_dir = artifacts.join("wave4_6_fixes");
    let semi_glb = std::fs::read(fixes_dir.join("semi_v4.glb")).expect("read semi_v4.glb");
    let semi_raw_intent =
        std::fs::read(fixes_dir.join("semi_v4").join("intent.json")).expect("read semi_v4 intent.json");
    let semi_intent_bytes = semi_raw_intent
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&semi_raw_intent);
    let semi_intent: IntentSpec =
        serde_json::from_slice(semi_intent_bytes).expect("parse semi_v4 intent.json");
    let r_semi = verify_glb(&semi_glb, Some(&semi_intent), Some(semi_intent_bytes));
    assert_eq!(r_semi.gate, GateStatus::PassScope, "semi_v4 findings: {:?}", r_semi.findings);
}
