use reze_qa::{
    verify_glb, verify_receipt_binding, GateStatus, IntentSpec, QaReceipt,
};
use reze_types::{ClearancePair, ExpectedPivot};
use serde_json::{json, Value};
use std::f32::consts::FRAC_PI_2;
use std::process::Command;

struct GlbBuilder {
    bin: Vec<u8>,
    buffer_views: Vec<Value>,
    accessors: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    scenes_nodes: Vec<usize>,
    materials: Vec<Value>,
    animations: Vec<Value>,
}

impl GlbBuilder {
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
                    "baseColorFactor": [0.8, 0.8, 0.8, 1.0],
                    "metallicFactor": 0.2,
                    "roughnessFactor": 0.5
                }
            })],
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

    fn add_accessor_f32(&mut self, data: &[f32], acc_type: &str, count: usize, min: Option<Vec<f32>>, max: Option<Vec<f32>>) -> usize {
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

    fn add_mesh(&mut self, name: &str, positions: &[[f32; 3]], normals: &[[f32; 3]], uvs: &[[f32; 2]], indices: &[u32]) -> usize {
        let mut pflat = Vec::with_capacity(positions.len() * 3);
        let mut mn = [f32::INFINITY; 3];
        let mut mx = [f32::NEG_INFINITY; 3];
        for p in positions {
            pflat.extend_from_slice(p);
            for i in 0..3 {
                if p[i].is_finite() {
                    mn[i] = mn[i].min(p[i]);
                    mx[i] = mx[i].max(p[i]);
                }
            }
        }
        let mut nflat = Vec::with_capacity(normals.len() * 3);
        for n in normals {
            nflat.extend_from_slice(n);
        }
        let mut uvflat = Vec::with_capacity(uvs.len() * 2);
        for uv in uvs {
            uvflat.extend_from_slice(uv);
        }
        let p_acc = self.add_accessor_f32(&pflat, "VEC3", positions.len(), Some(mn.to_vec()), Some(mx.to_vec()));
        let n_acc = self.add_accessor_f32(&nflat, "VEC3", normals.len(), None, None);
        let uv_acc = self.add_accessor_f32(&uvflat, "VEC2", uvs.len(), None, None);
        let i_acc = self.add_accessor_u32(indices);

        let idx = self.meshes.len();
        self.meshes.push(json!({
            "name": name,
            "primitives": [{
                "attributes": {
                    "POSITION": p_acc,
                    "NORMAL": n_acc,
                    "TEXCOORD_0": uv_acc
                },
                "indices": i_acc,
                "material": 0
            }]
        }));
        idx
    }

    fn add_node(&mut self, node: Value, is_root: bool) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(node);
        if is_root {
            self.scenes_nodes.push(idx);
        }
        idx
    }

    fn build(self) -> Vec<u8> { self.build_with_generator("reze-qa-test-fixture") }
    fn build_with_generator(mut self, generator: &str) -> Vec<u8> {
        self.pad_bin_4();
        let root = json!({
            "asset": { "version": "2.0", "generator": generator },
            "scene": 0,
            "scenes": [{ "nodes": self.scenes_nodes }],
            "nodes": self.nodes,
            "meshes": self.meshes,
            "materials": self.materials,
            "accessors": self.accessors,
            "bufferViews": self.buffer_views,
            "buffers": [{ "byteLength": self.bin.len() }],
            "animations": self.animations
        });
        let mut json_bytes = serde_json::to_vec(&root).unwrap();
        while json_bytes.len() % 4 != 0 {
            json_bytes.push(b' ');
        }

        let total_len = 12 + 8 + json_bytes.len() + 8 + self.bin.len();
        let mut out = Vec::with_capacity(total_len);
        out.extend_from_slice(&0x4654_6C67u32.to_le_bytes()); // glTF
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total_len as u32).to_le_bytes());

        out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes()); // JSON
        out.extend_from_slice(&json_bytes);

        out.extend_from_slice(&(self.bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes()); // BIN\0
        out.extend_from_slice(&self.bin);
        out
    }
}

/// Generates a crisp hard-edge cube (24 split vertices, 12 CCW outward triangles)
fn unit_box_geometry(hx: f32, hy: f32, hz: f32) -> (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>) {
    let faces = [
        // +Z
        ([-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz], [0.0, 0.0, 1.0]),
        // -Z
        ([hx, -hy, -hz], [-hx, -hy, -hz], [-hx, hy, -hz], [hx, hy, -hz], [0.0, 0.0, -1.0]),
        // +X
        ([hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz], [1.0, 0.0, 0.0]),
        // -X
        ([-hx, -hy, -hz], [-hx, -hy, hz], [-hx, hy, hz], [-hx, hy, -hz], [-1.0, 0.0, 0.0]),
        // +Y
        ([-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz], [0.0, 1.0, 0.0]),
        // -Y
        ([-hx, -hy, -hz], [hx, -hy, -hz], [hx, -hy, hz], [-hx, -hy, hz], [0.0, -1.0, 0.0]),
    ];
    let mut pos = Vec::with_capacity(24);
    let mut nrm = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    let mut idx = Vec::with_capacity(36);
    for (fi, &(a, b, c, d, n)) in faces.iter().enumerate() {
        let base = (fi * 4) as u32;
        pos.extend_from_slice(&[a, b, c, d]);
        nrm.extend_from_slice(&[n, n, n, n]);
        uvs.extend_from_slice(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (pos, nrm, uvs, idx)
}

#[test]
fn valid_closed_control_passes() {
    let (p, n, uv, idx) = unit_box_geometry(0.5, 0.5, 0.5);
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("box", &p, &n, &uv, &idx);
    b.add_node(json!({ "name": "box", "mesh": m }), true);
    let glb = b.build();

    let intent = IntentSpec {
        closed_parts: vec!["box".into()],
        ..Default::default()
    };
    let receipt = verify_glb(&glb, Some(&intent), None);
    assert_eq!(receipt.gate, GateStatus::PassScope, "findings: {:?}", receipt.findings);
    assert_eq!(receipt.metrics.welded_boundary_edges, 0);
    assert!(receipt.metrics.raw_boundary_edges > 0); // split normals create raw seams, welded is 0!
}

#[test]
fn valid_open_shell_control_passes_and_fails_when_claimed_closed() {
    let (p, n, uv, mut idx) = unit_box_geometry(0.5, 0.5, 0.5);
    // Drop top face (last 6 indices = -Y, or +Y at index 24..30)
    idx.truncate(30);
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("shade", &p, &n, &uv, &idx);
    b.add_node(json!({ "name": "shade", "mesh": m }), true);
    let glb = b.build();

    let open_intent = IntentSpec {
        open_parts: vec!["shade".into()],
        ..Default::default()
    };
    let receipt_open = verify_glb(&glb, Some(&open_intent), None);
    assert_eq!(receipt_open.gate, GateStatus::PassScope, "findings: {:?}", receipt_open.findings);
    assert!(receipt_open.metrics.welded_boundary_edges > 0);

    let closed_intent = IntentSpec {
        closed_parts: vec!["shade".into()],
        ..Default::default()
    };
    let receipt_closed = verify_glb(&glb, Some(&closed_intent), None);
    assert_eq!(receipt_closed.gate, GateStatus::Fail);
    assert!(receipt_closed.has_finding_code("OPEN_EDGE_ON_CLOSED_PART"));
}

#[test]
fn rejects_multi_parent_and_cycle_nodes() {
    let (p, n, uv, idx) = unit_box_geometry(0.2, 0.2, 0.2);
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("part", &p, &n, &uv, &idx);
    let child = b.add_node(json!({ "name": "shared_child", "mesh": m }), false);
    b.add_node(json!({ "name": "parent_a", "children": [child] }), true);
    b.add_node(json!({ "name": "parent_b", "children": [child] }), true);
    let glb = b.build();

    let intent = IntentSpec {
        closed_parts: vec!["shared_child".into()],
        ..Default::default()
    };
    let receipt = verify_glb(&glb, Some(&intent), None);
    assert_eq!(receipt.gate, GateStatus::Fail);
    assert!(receipt.has_finding_code("MULTI_PARENT_NODE"));

    // Cycle check
    let mut bc = GlbBuilder::new();
    let mc = bc.add_mesh("part", &p, &n, &uv, &idx);
    bc.add_node(json!({ "name": "n0", "children": [1], "mesh": mc }), true);
    bc.add_node(json!({ "name": "n1", "children": [0] }), false);
    let glb_cycle = bc.build();
    let rc = verify_glb(&glb_cycle, Some(&intent), None);
    assert_eq!(rc.gate, GateStatus::Fail);
    assert!(rc.has_finding_code("CYCLE_DETECTED"));
}

#[test]
fn rejects_inverted_winding_and_inconsistent_edge_winding() {
    let (p, n, uv, mut idx) = unit_box_geometry(0.5, 0.5, 0.5);
    // Invert ALL triangles
    let mut inv_idx = idx.clone();
    for tri in inv_idx.chunks_exact_mut(3) {
        tri.swap(1, 2);
    }
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("inv_box", &p, &n, &uv, &inv_idx);
    b.add_node(json!({ "name": "inv_box", "mesh": m }), true);
    let glb = b.build();

    let intent = IntentSpec {
        closed_parts: vec!["inv_box".into()],
        ..Default::default()
    };
    let receipt = verify_glb(&glb, Some(&intent), None);
    assert_eq!(receipt.gate, GateStatus::Fail);
    assert!(receipt.has_finding_code("INVERTED_WINDING"));

    // Flip just ONE triangle to create inconsistent winding across shared edges
    idx.swap(1, 2);
    let mut b2 = GlbBuilder::new();
    let m2 = b2.add_mesh("bad_edge", &p, &n, &uv, &idx);
    b2.add_node(json!({ "name": "bad_edge", "mesh": m2 }), true);
    let glb2 = b2.build();
    let intent2 = IntentSpec {
        closed_parts: vec!["bad_edge".into()],
        ..Default::default()
    };
    let r2 = verify_glb(&glb2, Some(&intent2), None);
    assert_eq!(r2.gate, GateStatus::Fail);
    assert!(r2.has_finding_code("INCONSISTENT_WINDING"));
}

#[test]
fn rejects_zero_normal_and_degenerate_sliver() {
    let (p, mut n, uv, idx) = unit_box_geometry(0.5, 0.5, 0.5);
    n[0] = [0.0, 0.0, 0.0]; // zero normal!
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("bad_norm", &p, &n, &uv, &idx);
    b.add_node(json!({ "name": "bad_norm", "mesh": m }), true);
    let glb = b.build();

    let intent = IntentSpec {
        closed_parts: vec!["bad_norm".into()],
        ..Default::default()
    };
    let r = verify_glb(&glb, Some(&intent), None);
    assert_eq!(r.gate, GateStatus::Fail);
    assert!(r.has_finding_code("NON_UNIT_NORMAL"));

    // Degenerate sliver: add a triangle with altitude 1e-9 on a ~1.7m box
    let (mut ps, mut ns, mut uvs, mut idxs) = unit_box_geometry(0.5, 0.5, 0.5);
    let base = ps.len() as u32;
    ps.extend_from_slice(&[[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 1e-9, 0.0]]);
    ns.extend_from_slice(&[[0.0, 0.0, 1.0]; 3]);
    uvs.extend_from_slice(&[[0.0, 0.0]; 3]);
    idxs.extend_from_slice(&[base, base + 1, base + 2]);
    let mut bs = GlbBuilder::new();
    let ms = bs.add_mesh("sliver", &ps, &ns, &uvs, &idxs);
    bs.add_node(json!({ "name": "sliver", "mesh": ms }), true);
    let glb_s = bs.build();
    let intent_s = IntentSpec {
        open_parts: vec!["sliver".into()],
        ..Default::default()
    };
    let rs = verify_glb(&glb_s, Some(&intent_s), None);
    assert_eq!(rs.gate, GateStatus::Fail);
    assert!(rs.has_finding_code("DEGENERATE_TRIANGLES"));
}

#[test]
fn rejects_moved_meshless_pivot() {
    let (p, n, uv, idx) = unit_box_geometry(0.2, 0.5, 0.2);
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("arm", &p, &n, &uv, &idx);
    // Intended pivot at [0, 0.5, 0], so geom should be at [0, -0.5, 0],
    // but we deliberately move geom to [0, -0.25, 0]!
    let geom = b.add_node(
        json!({
            "name": "arm__geom",
            "mesh": m,
            "translation": [0.0, -0.25, 0.0],
            "extras": { "reze_pivot": [0.0, 0.5, 0.0] }
        }),
        false,
    );
    b.add_node(
        json!({
            "name": "arm__pivot",
            "translation": [0.0, 0.5, 0.0],
            "children": [geom]
        }),
        true,
    );
    let glb = b.build();

    let intent = IntentSpec {
        closed_parts: vec!["arm".into()],
        expected_pivots: vec![ExpectedPivot {
            node_id: "arm".into(),
            pivot: [0.0, 0.5, 0.0],
            tol_m: 1e-4,
        }],
        ..Default::default()
    };
    let r = verify_glb(&glb, Some(&intent), None);
    assert_eq!(r.gate, GateStatus::Fail);
    assert!(r.has_finding_code("PIVOT_OFFSET_MISMATCH"));
    let mut zero_intent = intent.clone();
    zero_intent.expected_pivots[0].pivot = [0.0; 3];
    let zero = verify_glb(&glb, Some(&zero_intent), None);
    assert!(zero.has_finding_code("EXPECTED_PIVOT_MISMATCH"), "{:?}", zero.findings);
}

#[test]
fn detects_lost_instancing_vs_proper_instancing() {
    let (p, n, uv, idx) = unit_box_geometry(0.1, 0.1, 0.1);

    // Proper instancing: 1 mesh, 2 nodes
    let mut b_ok = GlbBuilder::new();
    let m0 = b_ok.add_mesh("bolt", &p, &n, &uv, &idx);
    b_ok.add_node(json!({ "name": "bolt_0", "mesh": m0, "translation": [0.0, 0.0, 0.0] }), true);
    b_ok.add_node(json!({ "name": "bolt_1", "mesh": m0, "translation": [0.5, 0.0, 0.0] }), true);
    let glb_ok = b_ok.build();
    let intent_ok = IntentSpec {
        closed_parts: vec!["bolt".into()],
        ..Default::default()
    };
    let r_ok = verify_glb(&glb_ok, Some(&intent_ok), None);
    assert_eq!(r_ok.gate, GateStatus::PassScope, "findings: {:?}", r_ok.findings);
    assert_eq!(r_ok.metrics.unique_meshes, 1);
    assert_eq!(r_ok.metrics.mesh_instances, 2);
    assert_eq!(r_ok.metrics.instanced_meshes, 1);

    // Lost instancing: 2 identical meshes, 2 nodes
    let mut b_lost = GlbBuilder::new();
    let ma = b_lost.add_mesh("bolt_a", &p, &n, &uv, &idx);
    let mb = b_lost.add_mesh("bolt_b", &p, &n, &uv, &idx);
    b_lost.add_node(json!({ "name": "bolt_0", "mesh": ma, "translation": [0.0, 0.0, 0.0] }), true);
    b_lost.add_node(json!({ "name": "bolt_1", "mesh": mb, "translation": [0.5, 0.0, 0.0] }), true);
    let glb_lost = b_lost.build();
    let intent_lost = IntentSpec {
        closed_parts: vec!["bolt_a".into(), "bolt_b".into()],
        ..Default::default()
    };
    let r_lost = verify_glb(&glb_lost, Some(&intent_lost), None);
    assert_ne!(r_lost.gate, GateStatus::PassScope);
    assert!(r_lost.has_finding_code("DUPLICATE_MESH_DEF"));
    assert_eq!(r_lost.metrics.unique_meshes, 2);
    assert_eq!(r_lost.metrics.mesh_instances, 2);
    assert_eq!(r_lost.metrics.instanced_meshes, 0);
}

#[test]
fn detects_colliding_animation_midpoint_and_passes_clear_hinge_sweep() {
    let (p, n, uv, idx) = unit_box_geometry(0.2, 0.2, 0.2);

    // Case 1: Box A sits at origin; Box B starts at x=1.0, sweeps to x=0.1 at t=0.5 (collides!), returns to x=1.0 at t=1.0
    let mut b_col = GlbBuilder::new();
    let ma = b_col.add_mesh("part_a", &p, &n, &uv, &idx);
    let mb = b_col.add_mesh("part_b", &p, &n, &uv, &idx);
    b_col.add_node(json!({ "name": "part_a", "mesh": ma }), true);
    let nb = b_col.add_node(json!({ "name": "part_b", "mesh": mb, "translation": [1.0, 0.0, 0.0] }), true);

    let t_acc = b_col.add_accessor_f32(&[0.0, 0.5, 1.0], "SCALAR", 3, Some(vec![0.0]), Some(vec![1.0]));
    let pos_acc = b_col.add_accessor_f32(
        &[1.0, 0.0, 0.0, 0.1, 0.0, 0.0, 1.0, 0.0, 0.0],
        "VEC3",
        3,
        None,
        None,
    );
    b_col.animations.push(json!({
        "name": "sweep",
        "samplers": [{ "input": t_acc, "interpolation": "LINEAR", "output": pos_acc }],
        "channels": [{ "sampler": 0, "target": { "node": nb, "path": "translation" } }]
    }));
    let glb_col = b_col.build();

    let intent = IntentSpec {
        closed_parts: vec!["part_a".into(), "part_b".into()],
        clearance_pairs: vec![ClearancePair {
            a: "part_a".into(),
            b: "part_b".into(),
            min_clearance_m: 0.01,
        }],
        fixed_mounts: vec!["part_a".into()],
        ..Default::default()
    };
    let rc = verify_glb(&glb_col, Some(&intent), None);
    assert_eq!(rc.gate, GateStatus::Fail);
    assert!(rc.has_finding_code("CLEARANCE_INTERPENETRATION"));
    assert!(rc.metrics.interpenetrations > 0);
    assert_eq!(rc.metrics.min_clearance_m, Some(0.0));

    // Case 2: Clear pivoted swing: part_a fixed at [0,0,0], part_b (distinct geometry) pivoted at [0.6, 0.3, 0] rotating +90 deg outward
    let (pb, nb2, uvb, idxb) = unit_box_geometry(0.12, 0.3, 0.12);
    let mut b_ok = GlbBuilder::new();
    let ma2 = b_ok.add_mesh("part_a", &p, &n, &uv, &idx);
    let mb2 = b_ok.add_mesh("part_b", &pb, &nb2, &uvb, &idxb);
    b_ok.add_node(json!({ "name": "part_a", "mesh": ma2 }), true);
    let geom_b = b_ok.add_node(
        json!({
            "name": "part_b__geom",
            "mesh": mb2,
            "translation": [0.0, -0.3, 0.0],
            "extras": { "reze_pivot": [0.0, 0.3, 0.0] }
        }),
        false,
    );
    let piv_b = b_ok.add_node(
        json!({
            "name": "part_b__pivot",
            "translation": [0.6, 0.3, 0.0],
            "children": [geom_b]
        }),
        true,
    );
    let half = FRAC_PI_2 * 0.5;
    let t2 = b_ok.add_accessor_f32(&[0.0, 1.0], "SCALAR", 2, Some(vec![0.0]), Some(vec![1.0]));
    let r2 = b_ok.add_accessor_f32(
        &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, half.sin(), half.cos()],
        "VEC4",
        2,
        None,
        None,
    );
    b_ok.animations.push(json!({
        "name": "swing_away",
        "samplers": [{ "input": t2, "interpolation": "LINEAR", "output": r2 }],
        "channels": [{ "sampler": 0, "target": { "node": piv_b, "path": "rotation" } }]
    }));
    let glb_ok = b_ok.build();

    let intent_ok = IntentSpec {
        closed_parts: vec!["part_a".into(), "part_b".into()],
        clearance_pairs: vec![ClearancePair {
            a: "part_a".into(),
            b: "part_b".into(),
            min_clearance_m: 0.10,
        }],
        expected_pivots: vec![ExpectedPivot {
            node_id: "part_b".into(),
            pivot: [0.0, 0.3, 0.0],
            tol_m: 1e-4,
        }],
        fixed_mounts: vec!["part_a".into()],
        ..Default::default()
    };
    let ro = verify_glb(&glb_ok, Some(&intent_ok), None);
    assert_eq!(ro.gate, GateStatus::PassScope, "findings: {:?}", ro.findings);
    assert!(ro.metrics.min_clearance_m.unwrap() >= 0.25);
    assert!(ro.metrics.pivot_max_drift_m <= 1e-6);
    assert!(ro.metrics.fixed_mount_max_drift_m <= 1e-6);

    // Case 3: Non-increasing timestamps & non-unit quaternion rejected
    let mut b_bad_anim = GlbBuilder::new();
    let ma3 = b_bad_anim.add_mesh("part_a", &p, &n, &uv, &idx);
    let na3 = b_bad_anim.add_node(json!({ "name": "part_a", "mesh": ma3 }), true);
    let t3 = b_bad_anim.add_accessor_f32(&[0.0, 0.5, 0.5], "SCALAR", 3, Some(vec![0.0]), Some(vec![0.5]));
    let r3 = b_bad_anim.add_accessor_f32(
        &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 1.0],
        "VEC4",
        3,
        None,
        None,
    );
    b_bad_anim.animations.push(json!({
        "name": "bad_anim",
        "samplers": [{ "input": t3, "interpolation": "LINEAR", "output": r3 }],
        "channels": [{ "sampler": 0, "target": { "node": na3, "path": "rotation" } }]
    }));
    let r_bad = verify_glb(&b_bad_anim.build(), Some(&IntentSpec {
        closed_parts: vec!["part_a".into()],
        ..Default::default()
    }), None);
    assert_eq!(r_bad.gate, GateStatus::Fail);
    assert!(r_bad.has_finding_code("ANIM_NON_INCREASING_TIMESTAMPS"));
    assert!(r_bad.has_finding_code("ANIM_NON_UNIT_QUATERNION"));
}

#[test]
fn stale_or_incomplete_receipt_never_passes() {
    let (p, n, uv, idx) = unit_box_geometry(0.5, 0.5, 0.5);
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("box", &p, &n, &uv, &idx);
    b.add_node(json!({ "name": "box", "mesh": m }), true);
    let glb = b.build();

    let intent = IntentSpec {
        closed_parts: vec!["box".into()],
        ..Default::default()
    };
    let intent_bytes = serde_json::to_vec(&intent).unwrap();
    let receipt: QaReceipt = verify_glb(&glb, Some(&intent), Some(&intent_bytes));
    assert_eq!(receipt.gate, GateStatus::PassScope);
    assert_eq!(
        verify_receipt_binding(Some(&receipt), &glb, Some(&intent_bytes)),
        GateStatus::PassScope
    );

    // Missing receipt -> Fail
    assert_eq!(verify_receipt_binding(None, &glb, Some(&intent_bytes)), GateStatus::Fail);

    // Mutate GLB bytes -> stale glb_sha256 -> Fail
    let mut glb_mut = glb.clone();
    let last = glb_mut.len() - 1;
    glb_mut[last] ^= 0xFF;
    assert_eq!(
        verify_receipt_binding(Some(&receipt), &glb_mut, Some(&intent_bytes)),
        GateStatus::Fail
    );

    // Mutate intent -> stale intent_sha256 -> Fail
    let mut intent2 = intent.clone();
    intent2.open_parts.push("extra".into());
    let intent2_bytes = serde_json::to_vec(&intent2).unwrap();
    assert_eq!(
        verify_receipt_binding(Some(&receipt), &glb, Some(&intent2_bytes)),
        GateStatus::Fail
    );

    // Incomplete coverage -> Fail (and verify_glb without intent never emits PassScope)
    let no_intent_receipt = verify_glb(&glb, None, None);
    assert_ne!(no_intent_receipt.gate, GateStatus::PassScope);
    assert!(!no_intent_receipt.coverage_complete);
    assert_eq!(
        verify_receipt_binding(Some(&no_intent_receipt), &glb, None),
        GateStatus::Fail
    );
}

#[test]
fn rejects_corrupt_glb_headers_and_cli_exits_properly() {
    // Bad magic
    let bad_glb = b"NOTGLTF200001234";
    let r = verify_glb(bad_glb, None, None);
    assert_eq!(r.gate, GateStatus::Fail);
    assert!(r.has_finding_code("GLB_INVALID_MAGIC"));

    // CLI binary end-to-end check
    let bin = env!("CARGO_BIN_EXE_reze-qa");
    let tmp = std::env::temp_dir().join(format!("reze_qa_cli_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();

    let (p, n, uv, idx) = unit_box_geometry(0.5, 0.5, 0.5);
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("box", &p, &n, &uv, &idx);
    b.add_node(json!({ "name": "box", "mesh": m }), true);
    let glb_path = tmp.join("ok.glb");
    let intent_path = tmp.join("intent.json");
    let out_path = tmp.join("receipt.json");
    let bad_path = tmp.join("bad.glb");
    std::fs::write(&glb_path, b.build()).unwrap();
    std::fs::write(
        &intent_path,
        serde_json::to_vec(&IntentSpec {
            closed_parts: vec!["box".into()],
            ..Default::default()
        })
        .unwrap(),
    )
    .unwrap();
    std::fs::write(&bad_path, bad_glb).unwrap();

    let ok_status = Command::new(bin)
        .args([
            "--glb",
            glb_path.to_str().unwrap(),
            "--intent",
            intent_path.to_str().unwrap(),
            "--out",
            out_path.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(ok_status.success());
    let receipt: QaReceipt = serde_json::from_slice(&std::fs::read(&out_path).unwrap()).unwrap();
    assert_eq!(receipt.gate, GateStatus::PassScope);

    let fail_status = Command::new(bin)
        .args(["--glb", bad_path.to_str().unwrap()])
        .status()
        .unwrap();
    assert!(!fail_status.success());

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn tampered_gate_or_findings_receipt_rejected() {
    let (p, mut n, uv, idx) = unit_box_geometry(0.5, 0.5, 0.5);
    n[0] = [0.0, 0.0, 0.0]; // triggers NON_UNIT_NORMAL Fail finding
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("bad_norm", &p, &n, &uv, &idx);
    b.add_node(json!({ "name": "bad_norm", "mesh": m }), true);
    let glb = b.build();

    let intent = IntentSpec {
        closed_parts: vec!["bad_norm".into()],
        ..Default::default()
    };
    let intent_bytes = serde_json::to_vec(&intent).unwrap();
    let fail_receipt = verify_glb(&glb, Some(&intent), Some(&intent_bytes));
    assert_eq!(fail_receipt.gate, GateStatus::Fail);
    assert!(!fail_receipt.findings.is_empty());

    // Tamper 1: flip "gate": "Fail" -> "PassScope" while Fail finding remains
    let mut tampered_gate = fail_receipt.clone();
    tampered_gate.gate = GateStatus::PassScope;
    assert_eq!(
        verify_receipt_binding(Some(&tampered_gate), &glb, Some(&intent_bytes)),
        GateStatus::Fail
    );

    // Tamper 2: clear findings and flip gate without valid receipt_digest
    let mut tampered_cleared = fail_receipt.clone();
    tampered_cleared.findings.clear();
    tampered_cleared.gate = GateStatus::PassScope;
    assert_eq!(
        verify_receipt_binding(Some(&tampered_cleared), &glb, Some(&intent_bytes)),
        GateStatus::Fail
    );

    // CLI --verify-receipt must also reject tampered JSON with non-zero exit
    let bin = env!("CARGO_BIN_EXE_reze-qa");
    let tmp = std::env::temp_dir().join(format!("reze_qa_tamper_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let glb_path = tmp.join("bad.glb");
    let intent_path = tmp.join("intent.json");
    let tampered_path = tmp.join("tampered_receipt.json");
    std::fs::write(&glb_path, &glb).unwrap();
    std::fs::write(&intent_path, &intent_bytes).unwrap();
    std::fs::write(&tampered_path, serde_json::to_vec_pretty(&tampered_gate).unwrap()).unwrap();

    let status = Command::new(bin)
        .args([
            "--glb",
            glb_path.to_str().unwrap(),
            "--intent",
            intent_path.to_str().unwrap(),
            "--verify-receipt",
            tampered_path.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(!status.success(), "CLI --verify-receipt must fail on tampered gate");
    let _ = std::fs::remove_dir_all(&tmp);
}

fn narrow_translation_fixture(y: f32, rotate: bool, morph: bool) -> Vec<u8> {
    let (p,n,uv,idx)=unit_box_geometry(0.01,0.01,0.01);
    let (p2,n2,uv2,idx2)=unit_box_geometry(0.015,0.016,0.017);
    let mut b=GlbBuilder::new();
    let a=b.add_mesh("probe",&p,&n,&uv,&idx);
    let m=b.add_mesh("stop",&p2,&n2,&uv2,&idx2);
    if morph {
        let zero=b.add_accessor_f32(&vec![0.0;p.len()*3],"VEC3",p.len(),None,None);
        b.meshes[a]["primitives"][0]["targets"]=json!([{"POSITION":zero}]);
        b.meshes[a]["weights"]=json!([1.0]);
    }
    let probe=b.add_node(json!({"name":"probe","mesh":a}),true);
    b.add_node(json!({"name":"stop","mesh":m,"translation":[0.1,0.0,0.0]}),true);
    let ta=b.add_accessor_f32(&[0.,0.503,0.504,0.505,1.],"SCALAR",5,Some(vec![0.]),Some(vec![1.]));
    let va=b.add_accessor_f32(&[0.04,y,0., 0.,y,0., 0.2,y,0., 0.2,y,0., 0.2,y,0.],"VEC3",5,None,None);
    let mut samplers=vec![json!({"input":ta,"interpolation":"LINEAR","output":va})];
    let mut channels=vec![json!({"sampler":0,"target":{"node":probe,"path":"translation"}})];
    if rotate {
        let rt=b.add_accessor_f32(&[0.,1.],"SCALAR",2,Some(vec![0.]),Some(vec![1.]));
        let rv=b.add_accessor_f32(&[0.,0.,0.,1.,0.,0.,0.70710677,0.70710677],"VEC4",2,None,None);
        samplers.push(json!({"input":rt,"interpolation":"LINEAR","output":rv}));
        channels.push(json!({"sampler":1,"target":{"node":probe,"path":"rotation"}}));
    }
    b.animations.push(json!({"name":"pulse","samplers":samplers,"channels":channels}));
    b.build()
}

#[test]
fn opt_in_translation_proof_finds_between_key_witnesses_and_certifies_safe_sides() {
    let mut intent=IntentSpec {
        clearance_pairs:vec![ClearancePair {a:"probe".into(),b:"stop".into(),min_clearance_m:0.005}],
        required_clips:vec!["pulse".into()],..Default::default()
    };
    for (y,expected) in [(0.0,GateStatus::Fail),(0.028,GateStatus::Fail),(0.035,GateStatus::PassScope),(-0.035,GateStatus::PassScope)] {
        let glb=narrow_translation_fixture(y,false,false);
        intent.require_continuous_clearance=false;
        let legacy=verify_glb(&glb,Some(&intent),None);
        assert_eq!(legacy.gate,GateStatus::PassScope,"legacy {:?}",legacy.findings);
        assert!(!legacy.findings.iter().any(|f|f.code.starts_with("TRANSLATION_PROOF")));
        intent.require_continuous_clearance=true;
        let strict=verify_glb(&glb,Some(&intent),None);
        assert_eq!(strict.gate,expected,"y {y} {:?}",strict.findings);
        assert!(strict.coverage_complete);
        if y==0.0 {
            assert_eq!(strict.metrics.min_clearance_m,Some(0.0));
            assert!(strict.metrics.interpenetrations>0);
        } else if expected==GateStatus::Fail {
            assert!((strict.metrics.min_clearance_m.unwrap()-0.002).abs()<1e-7);
            assert!(strict.has_finding_code("CLEARANCE_BELOW_MIN"));
        } else {
            assert!(strict.has_finding_code("TRANSLATION_PROOF_CERTIFIED"));
            assert!((strict.metrics.min_clearance_m.unwrap()-0.009).abs()<1e-7);
        }
        assert!(strict.metrics.sweep_samples>legacy.metrics.sweep_samples);
        assert!(strict.metrics.sampling_disclaimer.contains("not universal CCD"));
    }
}

#[test]
fn opt_in_translation_proof_unsupported_rotation_and_missing_scope_review() {
    let glb=narrow_translation_fixture(0.05,true,false);
    let mut intent=IntentSpec {
        clearance_pairs:vec![ClearancePair {a:"probe".into(),b:"stop".into(),min_clearance_m:0.005}],
        required_clips:vec!["pulse".into()],..Default::default()
    };
    let legacy=verify_glb(&glb,Some(&intent),None);
    assert_eq!(legacy.gate,GateStatus::PassScope,"{:?}",legacy.findings);
    assert!(serde_json::to_value(&intent).unwrap().get("require_continuous_clearance").is_none());
    intent.require_continuous_clearance=true;
    let raw=serde_json::to_vec(&intent).unwrap();
    let strict=verify_glb(&glb,Some(&intent),Some(&raw));
    assert_eq!(strict.gate,GateStatus::Review,"{:?}",strict.findings);
    assert!(!strict.coverage_complete);
    assert!(strict.has_finding_code("TRANSLATION_PROOF_INCOMPLETE"));
    assert_eq!(verify_receipt_binding(Some(&strict),&glb,Some(&raw)),GateStatus::Fail);
    intent.clearance_pairs[0].min_clearance_m=f64::NAN;
    let invalid=verify_glb(&glb,Some(&intent),None);
    assert_eq!(invalid.gate,GateStatus::Review);
    assert!(!invalid.coverage_complete);
    intent.clearance_pairs.clear();
    let missing=verify_glb(&glb,Some(&intent),None);
    assert_eq!(missing.gate,GateStatus::Review);
    assert!(!missing.coverage_complete);
    assert!(missing.has_finding_code("TRANSLATION_PROOF_INCOMPLETE"));
}

fn native_pivot_fixture(kind:&str, generator:&str, parent_t:[f64;3], group_t:[f64;3], moving:bool)->Vec<u8>{
    let mut b=GlbBuilder::new();
    let (p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);
    let mi=b.add_mesh("arm_paint",&p,&n,&uv,&idx);
    let child=b.add_node(json!({"name":if kind=="bad_child_name" {"alien"}else{"arm_paint_node"},"mesh":mi,"translation":if kind=="offset_child" {[0.01,0.0,0.0]}else{[0.0,0.0,0.0]}}),false);
    let mut node=json!({"name":"arm","translation":group_t,"children":if kind=="empty_group"{vec![]}else{vec![child]}});
    if kind=="direct_mesh" { node["mesh"]=json!(mi); }
    let arm=b.add_node(node,false);
    let q=std::f64::consts::FRAC_1_SQRT_2;
    b.add_node(json!({"name":"carrier","translation":parent_t,"rotation":[0.0,0.0,q,q],"children":if kind=="unreachable"{vec![]}else{vec![arm]}}),true);
    if kind=="duplicate" { b.add_node(json!({"name":"arm"}),true); }
    if kind=="partial_legacy" {b.add_node(json!({"name":"arm__geom"}),true);}
    if moving {
      let ti=b.add_accessor_f32(&[0.0,1.0],"SCALAR",2,Some(vec![0.0]),Some(vec![1.0]));
      let a=group_t.map(|x|x as f32);
      let xi=b.add_accessor_f32(&[a[0],a[1],a[2],a[0]+0.2,a[1],a[2]],"VEC3",2,None,None);
      b.animations.push(json!({"name":"slide","samplers":[{"input":ti,"interpolation":"LINEAR","output":xi}],"channels":[{"sampler":0,"target":{"node":arm,"path":"translation"}}]}));
    }
    b.build_with_generator(generator)
}
fn pivot_intent(p:[f64;3])->IntentSpec { IntentSpec {expected_pivots:vec![ExpectedPivot{node_id:"arm".into(),pivot:p,tol_m:1e-5}],..Default::default()} }
#[test] fn native_pivot_world_parent_and_zero(){
 let g=native_pivot_fixture("ok","reze-export/0.1.0",[0.6,0.2,0.0],[0.1,0.0,0.0],true);
 let r=verify_glb(&g,Some(&pivot_intent([0.6,0.3,0.0])),None);
 assert_eq!(r.gate,GateStatus::PassScope,"{:?}",r.findings);
 for bad in [[0.1,0.0,0.0],[0.0,0.0,0.0]] { let r=verify_glb(&g,Some(&pivot_intent(bad)),None); assert!(r.has_finding_code("EXPECTED_PIVOT_MISMATCH"),"{:?}",r.findings); }
 let z=native_pivot_fixture("ok","reze-export/0.1.0",[0.0,-0.1,0.0],[0.1,0.0,0.0],false);
 assert_eq!(verify_glb(&z,Some(&pivot_intent([0.0;3])),None).gate,GateStatus::PassScope);
}
#[test] fn native_pivot_rejects_lookalikes(){
 for (kind,gen,code) in [("duplicate","reze-export/0.1.0","EXPECTED_PIVOT_AMBIGUOUS"),("unreachable","reze-export/0.1.0","EXPECTED_PIVOT_MISSING"),("ok","other-exporter","EXPECTED_PIVOT_MISSING"),("empty_group","reze-export/0.1.0","EXPECTED_PIVOT_INVALID_NATIVE_GROUP"),("direct_mesh","reze-export/0.1.0","EXPECTED_PIVOT_INVALID_NATIVE_GROUP"),("offset_child","reze-export/0.1.0","EXPECTED_PIVOT_INVALID_NATIVE_GROUP"),("bad_child_name","reze-export/0.1.0","EXPECTED_PIVOT_INVALID_NATIVE_GROUP"),("partial_legacy","reze-export/0.1.0","EXPECTED_PIVOT_MISSING")] {
 let g=native_pivot_fixture(kind,gen,[0.0;3],[0.0;3],false);let r=verify_glb(&g,Some(&pivot_intent([0.0;3])),None);assert_eq!(r.gate,GateStatus::Fail,"{kind}: {:?}",r.findings);assert!(r.has_finding_code(code),"{kind}: {:?}",r.findings);
 }
}

#[test]
fn opt_in_translation_proof_refuses_ignored_morph_geometry() {
    let glb=narrow_translation_fixture(0.035,false,true);
    let mut intent=IntentSpec {
        clearance_pairs:vec![ClearancePair {a:"probe".into(),b:"stop".into(),min_clearance_m:0.005}],
        ..Default::default()
    };
    let legacy=verify_glb(&glb,Some(&intent),None);
    assert_eq!(legacy.gate,GateStatus::PassScope);
    intent.require_continuous_clearance=true;
    let strict=verify_glb(&glb,Some(&intent),None);
    assert_eq!(strict.gate,GateStatus::Review,"{:?}",strict.findings);
    assert!(!strict.coverage_complete);
    assert!(strict.findings.iter().any(|f|f.code=="TRANSLATION_PROOF_INCOMPLETE" && f.message.contains("morph/sparse")));
}

#[test]
fn native_meshless_assembly_with_nested_part_has_real_world_pivot() {
    let mut b=GlbBuilder::new();
    let (p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);
    let mi=b.add_mesh("link_paint",&p,&n,&uv,&idx);
    let leaf=b.add_node(json!({"name":"link_paint_node","mesh":mi}),false);
    let link=b.add_node(json!({"name":"link","translation":[0.0,0.1,0.0],"children":[leaf]}),false);
    b.add_node(json!({"name":"arm","translation":[0.3,0.0,0.0],"children":[link]}),true);
    let glb=b.build_with_generator("reze-export/0.1.0");
    let good=verify_glb(&glb,Some(&pivot_intent([0.3,0.0,0.0])),None);
    assert_eq!(good.gate,GateStatus::PassScope,"{:?}",good.findings);
    let wrong=verify_glb(&glb,Some(&pivot_intent([0.0,0.0,0.0])),None);
    assert!(wrong.has_finding_code("EXPECTED_PIVOT_MISMATCH"),"{:?}",wrong.findings);
}

#[test]
fn explicit_duplicate_selector_paths_and_indices() {
    let mut b=GlbBuilder::new();
    let (p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);
    let mi=b.add_mesh("box",&p,&n,&uv,&idx);
    let left=b.add_node(json!({"name":"patch","mesh":mi}),false);
    let right=b.add_node(json!({"name":"patch","mesh":mi,"translation":[2.,0.,0.]}),false);
    b.add_node(json!({"name":"left/x","children":[left]}),true);
    b.add_node(json!({"name":"right~x","children":[right]}),true);
    b.add_node(json!({"name":"other","mesh":mi}),true);
    let g=b.build();
    let mut i=IntentSpec::default();
    let base=verify_glb(&g,Some(&i),None);
    assert_eq!(base.gate,GateStatus::Review); // empty intent is not an authorization
    assert!(!base.has_finding_code("INTENT_PART_SELECTOR_AMBIGUOUS"));
    i.clearance_pairs=vec![ClearancePair{a:"patch".into(),b:"other".into(),min_clearance_m:0.1}];
    let q=verify_glb(&g,Some(&i),None);
    assert_eq!(q.gate,GateStatus::Fail);
    assert!(!q.coverage_complete);
    assert!(q.findings.iter().any(|f|f.code=="INTENT_PART_SELECTOR_AMBIGUOUS" && f.message.contains("#0 @path:/left~1x/patch") && f.message.contains("#1 @path:/right~0x/patch")));
    for good in ["@node:1","@path:/right~0x/patch"] {
        i.clearance_pairs[0].a=good.into();
        let q=verify_glb(&g,Some(&i),None);
        assert_eq!(q.gate,GateStatus::PassScope,"{good}: {:?}",q.findings);
    }
    for bad in ["@node:0","@path:/left~1x/patch"] {
        i.clearance_pairs[0].a=bad.into();
        let q=verify_glb(&g,Some(&i),None);
        assert_eq!(q.gate,GateStatus::Fail,"{bad}: {:?}",q.findings);
        assert!(!q.has_finding_code("INTENT_PART_SELECTOR_AMBIGUOUS"));
    }
    i.clearance_pairs[0].a="@path:/bad~2".into();
    let q=verify_glb(&g,Some(&i),None);
    assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);
    assert!(q.has_finding_code("INTENT_PART_SELECTOR_INVALID"));
}

#[test]
fn explicit_native_pivot_disambiguates_only_selected_group() {
    let g=native_pivot_fixture("duplicate","reze-export/0.1.0",[0.6,0.2,0.0],[0.1,0.0,0.0],false);
    let mut i=pivot_intent([0.6,0.3,0.0]);
    let q=verify_glb(&g,Some(&i),None);
    assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);
    assert!(q.findings.iter().any(|f|f.code=="EXPECTED_PIVOT_AMBIGUOUS"&&f.message.contains("#1 @path:/carrier/arm")&&f.message.contains("#3 @path:/arm")));
    for selector in ["@node:1","@path:/carrier/arm"]{
        i.expected_pivots[0].node_id=selector.into();
        let q=verify_glb(&g,Some(&i),None);
        assert_eq!(q.gate,GateStatus::PassScope,"{selector}: {:?}",q.findings);
    }
    i.expected_pivots[0].node_id="@node:3".into();
    assert_eq!(verify_glb(&g,Some(&i),None).gate,GateStatus::Fail);
}

#[test]
fn explicit_fixed_mount_duplicate_name_and_index() {
    let mut b=GlbBuilder::new();
    let (p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);
    let mi=b.add_mesh("box",&p,&n,&uv,&idx);
    let moving=b.add_node(json!({"name":"mount","mesh":mi}),true);
    b.add_node(json!({"name":"mount","mesh":mi,"translation":[2.,0.,0.]}),true);
    let ti=b.add_accessor_f32(&[0.0,1.0],"SCALAR",2,Some(vec![0.0]),Some(vec![1.0]));
    let xi=b.add_accessor_f32(&[0.,0.,0.,0.2,0.,0.],"VEC3",2,None,None);
    b.animations.push(json!({"name":"move","samplers":[{"input":ti,"output":xi,"interpolation":"LINEAR"}],"channels":[{"sampler":0,"target":{"node":moving,"path":"translation"}}]}));
    let g=b.build();let mut i=IntentSpec::default();i.fixed_mounts=vec!["mount".into()];
    let q=verify_glb(&g,Some(&i),None);
    assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);assert!(q.has_finding_code("INTENT_PART_SELECTOR_AMBIGUOUS"));
    i.fixed_mounts=vec!["@node:1".into()];
    let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::PassScope,"{:?}",q.findings);
    i.fixed_mounts=vec!["@node:0".into()];
    let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::Fail,"{:?}",q.findings);
}

#[test]
fn explicit_duplicate_group_disambiguates_mesh_descendants() {
    let mut b=GlbBuilder::new();
    let (p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);
    let mi=b.add_mesh("box",&p,&n,&uv,&idx);
    let near=b.add_node(json!({"name":"near","mesh":mi}),false);
    let far=b.add_node(json!({"name":"far","mesh":mi,"translation":[2.,0.,0.]}),false);
    b.add_node(json!({"name":"group","children":[near]}),true);
    b.add_node(json!({"name":"group","children":[far]}),true);
    b.add_node(json!({"name":"other","mesh":mi}),true);
    let g=b.build();
    let mut i=IntentSpec::default();i.clearance_pairs=vec![ClearancePair{a:"group".into(),b:"other".into(),min_clearance_m:0.1}];
    let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);assert!(q.has_finding_code("INTENT_PART_SELECTOR_AMBIGUOUS"));
    i.clearance_pairs[0].a="@node:3".into();
    let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::PassScope,"{:?}",q.findings);
    i.clearance_pairs[0].a="@node:2".into();
    let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::Fail,"{:?}",q.findings);
}

#[test]
fn explicit_legacy_pivot_selects_corresponding_geometry_child() {
    let mut b=GlbBuilder::new();let (p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);
    let mi=b.add_mesh("arm",&p,&n,&uv,&idx);
    for y in [0.5,0.25] {
        let geom=b.add_node(json!({"name":"arm__geom","mesh":mi,"translation":[0.,-y,0.],"extras":{"reze_pivot":[0.,y,0.]}}),false);
        b.add_node(json!({"name":"arm__pivot","translation":[0.,y,0.],"children":[geom]}),true);
    }
    let g=b.build();let mut i=pivot_intent([0.,0.5,0.]);
    let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);
    assert!(q.has_finding_code("EXPECTED_PIVOT_AMBIGUOUS"));
    i.expected_pivots[0].node_id="@node:1".into();
    let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::PassScope,"{:?}",q.findings);
    i.expected_pivots[0].node_id="@node:3".into();
    let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::Fail);
    assert!(q.has_finding_code("EXPECTED_PIVOT_MISMATCH"));
}

fn with_selected_roots(g:&[u8],active:Vec<usize>,inactive:Vec<usize>)->Vec<u8>{
    let n=u32::from_le_bytes(g[12..16].try_into().unwrap())as usize;
    let mut root:serde_json::Value=serde_json::from_slice(&g[20..20+n]).unwrap();
    root["scenes"]=json!([{"nodes":active},{"nodes":inactive}]);root["scene"]=json!(0);
    let mut j=serde_json::to_vec(&root).unwrap();while j.len()%4!=0{j.push(b' ')}
    let tail=&g[20+n..];let mut glb=Vec::new();glb.extend(b"glTF");glb.extend(2u32.to_le_bytes());glb.extend(((20+j.len()+tail.len())as u32).to_le_bytes());glb.extend((j.len()as u32).to_le_bytes());glb.extend(0x4e4f534au32.to_le_bytes());glb.extend(j);glb.extend(tail);glb
}

#[test]
fn inactive_scene_pair_and_fixed_selectors_fail_closed() {
    let mut b=GlbBuilder::new();let (p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);
    let mi=b.add_mesh("box",&p,&n,&uv,&idx);
    let dormant=b.add_node(json!({"name":"off","mesh":mi,"translation":[2.,0.,0.]}),true);
    b.add_node(json!({"name":"on","mesh":mi}),true);
    let ti=b.add_accessor_f32(&[0.,1.],"SCALAR",2,Some(vec![0.]),Some(vec![1.]));
    let xi=b.add_accessor_f32(&[2.,0.,0.,3.,0.,0.],"VEC3",2,None,None);
    b.animations.push(json!({"name":"move","samplers":[{"input":ti,"output":xi,"interpolation":"LINEAR"}],"channels":[{"sampler":0,"target":{"node":dormant,"path":"translation"}}]}));
    let g=b.build();let off=with_selected_roots(&g,vec![1],vec![0]);
    for intent in [
        json!({"contact_pairs":[{"a":"off","b":"on","max_gap_m":0.1}]}),
        json!({"clearance_pairs":[{"a":"off","b":"on","min_clearance_m":0.1}]}),
        json!({"fixed_mounts":["off"]}),
        json!({"clearance_pairs":[{"a":"@node:0","b":"on","min_clearance_m":0.1}]})
    ]{
        let i:IntentSpec=serde_json::from_value(intent).unwrap();
        let q=verify_glb(&off,Some(&i),None);
        assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);
        assert!(q.findings.iter().any(|f|f.code=="INTENT_PART_SELECTOR_INVALID"&&f.message.contains("inactive node #0 @path:/off")),"{:?}",q.findings);
    }
    let i:IntentSpec=serde_json::from_value(json!({"clearance_pairs":[{"a":"off","b":"on","min_clearance_m":0.1}]})).unwrap();
    assert_eq!(verify_glb(&g,Some(&i),None).gate,GateStatus::PassScope);
}

#[test]
fn exact_syntax_like_literal_names_and_explicit_index_both_reach_real_nodes() {
    let mut b=GlbBuilder::new();let (p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);let mi=b.add_mesh("box",&p,&n,&uv,&idx);
    b.add_node(json!({"name":"@node:2","mesh":mi,"translation":[2.,0.,0.]}),true);
    b.add_node(json!({"name":"@path:/other","mesh":mi,"translation":[2.,0.,0.]}),true);
    b.add_node(json!({"name":"other","mesh":mi}),true);
    let g=b.build(); let mut i=IntentSpec::default();
    for a in ["@node:2","@path:/other","@node:0","@node:1"]{
        i.clearance_pairs=vec![ClearancePair{a:a.into(),b:"other".into(),min_clearance_m:0.1}];
        let q=verify_glb(&g,Some(&i),None);assert_eq!(q.gate,GateStatus::PassScope,"{a}: {:?}",q.findings);
    }
    let off=with_selected_roots(&g,vec![1,2],vec![0]);
    i.clearance_pairs[0].a="@node:2".into(); // exact literal is inactive, no fallback to index 2
    let q=verify_glb(&off,Some(&i),None);assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);
    assert!(q.findings.iter().any(|f|f.code=="INTENT_PART_SELECTOR_INVALID"&&f.message.contains("inactive node #0")));
}

#[test]
fn inactive_native_and_legacy_pivot_named_incomplete() {
    let g=native_pivot_fixture("unreachable","reze-export/0.1.0",[0.;3],[0.;3],false);
    let q=verify_glb(&g,Some(&pivot_intent([0.;3])),None);
    assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);
    assert!(q.findings.iter().any(|f|f.code=="EXPECTED_PIVOT_MISSING"&&f.message.contains("#1 @path:/arm")&&f.message.contains("inactive")));
    let mut b=GlbBuilder::new();let(p,n,uv,idx)=unit_box_geometry(0.05,0.05,0.05);let mi=b.add_mesh("arm",&p,&n,&uv,&idx);
    let geom=b.add_node(json!({"name":"arm__geom","mesh":mi,"translation":[0.,-0.5,0.],"extras":{"reze_pivot":[0.,0.5,0.]}}),false);
    let pivot=b.add_node(json!({"name":"arm__pivot","children":[geom],"translation":[0.,0.5,0.]}),true);
    let on=b.add_node(json!({"name":"on","mesh":mi}),true);
    let g=b.build();let off=with_selected_roots(&g,vec![on],vec![pivot]);
    let q=verify_glb(&off,Some(&pivot_intent([0.,0.5,0.])),None);
    assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);
    assert!(q.findings.iter().any(|f|f.code=="EXPECTED_PIVOT_INVALID_LEGACY_GROUP"&&f.message.contains("#1 @path:/arm__pivot")&&f.message.contains("inactive")));
    let i:IntentSpec=serde_json::from_value(json!({"contact_pairs":[{"a":"arm","b":"on","max_gap_m":0.1}]})).unwrap();
    let q=verify_glb(&off,Some(&i),None);
    assert_eq!(q.gate,GateStatus::Fail);assert!(!q.coverage_complete);
    assert!(q.findings.iter().any(|f|f.code=="INTENT_PART_SELECTOR_INVALID"&&f.message.contains("#0 @path:/arm__pivot/arm__geom")));
}

#[test]
fn material_bindings_distinguish_required_mesh_variants_from_lost_instances() {
    // A node cannot override its primitive's material in core glTF.
    // The third box repeats the second binding and must still be reported.
    for repeat in [false, true] {
        let (p, n, uv, idx) = unit_box_geometry(0.1, 0.1, 0.1);
        let mut b = GlbBuilder::new();
        b.materials.push(json!({
            "name": "signal",
            "pbrMetallicRoughness": { "baseColorFactor": [1.0, 0.0, 0.0, 1.0] }
        }));
        let mut intent = IntentSpec::default();
        for i in 0..if repeat { 3 } else { 2 } {
            let id = format!("marker_{i}");
            let mi = b.add_mesh(&id, &p, &n, &uv, &idx);
            b.meshes[mi]["primitives"][0]["material"] = json!(usize::from(i > 0));
            b.add_node(
                json!({ "name": id, "mesh": mi, "translation": [i as f32 * 0.5, 0.0, 0.0] }),
                true,
            );
            intent.closed_parts.push(id);
        }
        let report = verify_glb(&b.build(), Some(&intent), None);
        assert_eq!(report.metrics.duplicate_mesh_defs, usize::from(repeat));
        assert_eq!(report.has_finding_code("DUPLICATE_MESH_DEF"), repeat);
        if !repeat {
            assert_eq!(report.gate, GateStatus::PassScope, "{:?}", report.findings);
        }
    }
}

#[test]
fn material_bindings_include_each_primitive_in_order() {
    let mut b = GlbBuilder::new();
    let (p, n, uv, idx) = unit_box_geometry(0.1, 0.1, 0.1);
    b.materials.push(json!({ "name": "red", "emissiveFactor": [1.0, 0.0, 0.0] }));
    let mut intent = IntentSpec::default();
    for i in 0..2 {
        let id = format!("split_{i}");
        let mi = b.add_mesh(&id, &p, &n, &uv, &idx[..idx.len() / 2]);
        let tail = b.add_accessor_u32(&idx[idx.len() / 2..]);
        let mut second = b.meshes[mi]["primitives"][0].clone();
        second["indices"] = json!(tail);
        second["material"] = json!(1 - i);
        b.meshes[mi]["primitives"][0]["material"] = json!(i);
        b.meshes[mi]["primitives"].as_array_mut().unwrap().push(second);
        b.add_node(
            json!({ "name": id, "mesh": mi, "translation": [i as f32 * 0.5, 0.0, 0.0] }),
            true,
        );
        intent.closed_parts.push(id);
    }
    let report = verify_glb(&b.build(), Some(&intent), None);
    assert_eq!(report.metrics.duplicate_mesh_defs, 0, "{:?}", report.findings);
    assert!(!report.has_finding_code("DUPLICATE_MESH_DEF"));
    assert_eq!(report.metrics.total_triangles, 24);
}


#[test]
fn repeated_raw_and_welded_faces_are_counted_once_per_duplicate() {
    let mut b = GlbBuilder::new();
    let positions = [
        [0., 0., 0.], [1., 0., 0.], [0., 1., 0.],
        [1e-7, 0., 0.], [1., 0., 0.], [0., 1., 0.],
    ];
    // Reversed raw duplicate, welded duplicate, then a raw repeat of that
    // welded duplicate. The last triangle collapses only after welding.
    let mesh = b.add_mesh(
        "duplicates",
        &positions,
        &[[0., 0., 1.]; 6],
        &[[0., 0.]; 6],
        &[0, 1, 2, 2, 1, 0, 3, 4, 5, 4, 5, 3, 0, 3, 1],
    );
    b.add_node(json!({"name":"test","mesh":mesh}), true);
    let report = reze_qa::verify_glb_without_uv(&b.build());
    assert_eq!(report.metrics.duplicate_faces, 3);
    assert_eq!(report.metrics.degenerate_triangles, 1);
    // The final triangle has two fresh raw edges and shares one raw
    // edge with the repeated face. Its non-collapsed sides still count.
    assert_eq!(report.metrics.raw_boundary_edges, 2);
    assert_eq!(report.metrics.welded_boundary_edges, 0);
    assert_eq!(report.metrics.non_manifold_edges, 3);
    assert!(report.has_finding_code("DUPLICATE_FACES"));
}

#[test]
fn raw_and_welded_edges_distinguish_winding_and_non_manifold_groups() {
    let positions = [
        [0., 0., 0.], [1., 0., 0.], [0., 1., 0.],
        [1e-7, 0., 0.], [1., 0., 0.], [0., 1., 0.],
    ];
    for (indices, raw, winding, many) in [
        (vec![0, 1, 2, 3, 4, 5], 6, 3, 0),
        (vec![0, 1, 2, 3, 5, 4], 6, 0, 0),
        (vec![0, 1, 2, 3, 4, 5, 3, 5, 4], 3, 0, 3),
    ] {
        let mut b = GlbBuilder::new();
        let mesh = b.add_mesh("seams", &positions, &[[0., 0., 1.]; 6], &[[0., 0.]; 6], &indices);
        b.add_node(json!({"name":"test","mesh":mesh}), true);
        let metrics = reze_qa::verify_glb_without_uv(&b.build()).metrics;
        assert_eq!(metrics.raw_boundary_edges, raw);
        assert_eq!(metrics.welded_boundary_edges, 0);
        assert_eq!(metrics.non_manifold_edges, many);
        assert_eq!(metrics.inconsistent_winding_edges, winding);
        assert_eq!(metrics.duplicate_faces, indices.len() / 3 - 1);
    }
}
