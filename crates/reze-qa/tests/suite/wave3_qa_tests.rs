use reze_qa::{
    verify_glb, verify_receipt_binding, GateStatus, IntentSpec, QaReceipt, Severity,
    Wave3QaMetrics,
};
use reze_types::{ClearancePair, ContactPair};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;

struct GlbBuilder {
    bin: Vec<u8>,
    buffer_views: Vec<Value>,
    accessors: Vec<Value>,
    meshes: Vec<Value>,
    nodes: Vec<Value>,
    scenes_nodes: Vec<usize>,
    materials: Vec<Value>,
    images: Vec<Value>,
    textures: Vec<Value>,
    samplers: Vec<Value>,
    skins: Vec<Value>,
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
                    "metallicFactor": 0.1,
                    "roughnessFactor": 0.5
                }
            })],
            images: Vec::new(),
            textures: Vec::new(),
            samplers: Vec::new(),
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

    fn add_png_image(&mut self, name: &str, png_bytes: &[u8]) -> usize {
        let bv = self.push_bytes_bv(png_bytes);
        let idx = self.images.len();
        self.images.push(json!({
            "name": name,
            "mimeType": "image/png",
            "bufferView": bv
        }));
        idx
    }

    fn add_texture(&mut self, image_idx: usize, sampler_idx: usize) -> usize {
        let idx = self.textures.len();
        self.textures.push(json!({
            "source": image_idx,
            "sampler": sampler_idx
        }));
        idx
    }

    fn add_mesh(
        &mut self,
        name: &str,
        mat_idx: usize,
        pos: &[[f32; 3]],
        nrm: &[[f32; 3]],
        uvs: &[[f32; 2]],
        tans: &[[f32; 4]],
        idx: &[u32],
    ) -> usize {
        let pflat: Vec<f32> = pos.iter().flat_map(|v| *v).collect();
        let nflat: Vec<f32> = nrm.iter().flat_map(|v| *v).collect();
        let uflat: Vec<f32> = uvs.iter().flat_map(|v| *v).collect();
        let tflat: Vec<f32> = tans.iter().flat_map(|v| *v).collect();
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
        let u_acc = self.add_accessor_f32(&uflat, "VEC2", uvs.len(), None, None);
        let t_acc = self.add_accessor_f32(&tflat, "VEC4", tans.len(), None, None);
        let i_acc = self.add_accessor_u32(idx);

        let mesh_idx = self.meshes.len();
        self.meshes.push(json!({
            "name": name,
            "primitives": [{
                "attributes": {
                    "POSITION": p_acc,
                    "NORMAL": n_acc,
                    "TEXCOORD_0": u_acc,
                    "TANGENT": t_acc
                },
                "indices": i_acc,
                "material": mat_idx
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
            "asset": { "version": "2.0", "generator": "reze-qa-wave3-test" },
            "scene": 0,
            "scenes": [{ "nodes": self.scenes_nodes }],
            "nodes": self.nodes,
            "meshes": self.meshes,
            "materials": self.materials,
            "images": self.images,
            "textures": self.textures,
            "samplers": self.samplers,
            "accessors": self.accessors,
            "bufferViews": self.buffer_views,
            "buffers": [{ "byteLength": self.bin.len() }]
        });
        if !self.skins.is_empty() {
            root["skins"] = json!(self.skins);
        }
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

fn encode_rgb_png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        let mut data = Vec::with_capacity((w * h * 3) as usize);
        for _ in 0..(w * h) {
            data.extend_from_slice(&rgb);
        }
        writer.write_image_data(&data).unwrap();
    }
    out
}

fn encode_rgba_png_transparent_outside_rect(
    w: u32,
    h: u32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
) -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc.write_header().unwrap();
        let mut data = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            let v = (y as f32 + 0.5) / h as f32;
            for x in 0..w {
                let u = (x as f32 + 0.5) / w as f32;
                if u >= u0 && u <= u1 && v >= v0 && v <= v1 {
                    data.extend_from_slice(&[200, 180, 160, 255]);
                } else {
                    data.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
        writer.write_image_data(&data).unwrap();
    }
    out
}

/// 1x1x1 box with 6 non-overlapping UV islands packed in a 3x2 grid with generous gutter.
#[allow(clippy::type_complexity)]
fn packed_unique_uv_box(
    hx: f32,
    hy: f32,
    hz: f32,
) -> (
    Vec<[f32; 3]>,
    Vec<[f32; 3]>,
    Vec<[f32; 2]>,
    Vec<[f32; 4]>,
    Vec<u32>,
) {
    let faces = [
        ([-hx, -hy, hz], [hx, -hy, hz], [hx, hy, hz], [-hx, hy, hz], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0, 1.0]),
        ([hx, -hy, -hz], [-hx, -hy, -hz], [-hx, hy, -hz], [hx, hy, -hz], [0.0, 0.0, -1.0], [-1.0, 0.0, 0.0, 1.0]),
        ([hx, -hy, hz], [hx, -hy, -hz], [hx, hy, -hz], [hx, hy, hz], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0, 1.0]),
        ([-hx, -hy, -hz], [-hx, -hy, hz], [-hx, hy, hz], [-hx, hy, -hz], [-1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 1.0]),
        ([-hx, hy, hz], [hx, hy, hz], [hx, hy, -hz], [-hx, hy, -hz], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0, 1.0]),
        ([-hx, -hy, -hz], [hx, -hy, -hz], [hx, -hy, hz], [-hx, -hy, hz], [0.0, -1.0, 0.0], [1.0, 0.0, 0.0, 1.0]),
    ];
    let mut pos = Vec::with_capacity(24);
    let mut nrm = Vec::with_capacity(24);
    let mut uvs = Vec::with_capacity(24);
    let mut tan = Vec::with_capacity(24);
    let mut idx = Vec::with_capacity(36);
    for (fi, &(a, b, c, d, n, t)) in faces.iter().enumerate() {
        let base = (fi * 4) as u32;
        let col = (fi % 3) as f32;
        let row = (fi / 3) as f32;
        let u0 = col / 3.0 + 0.03;
        let u1 = (col + 1.0) / 3.0 - 0.03;
        let v0 = row / 2.0 + 0.03;
        let v1 = (row + 1.0) / 2.0 - 0.03;
        pos.extend_from_slice(&[a, b, c, d]);
        nrm.extend_from_slice(&[n, n, n, n]);
        uvs.extend_from_slice(&[[u0, v0], [u1, v0], [u1, v1], [u0, v1]]);
        tan.extend_from_slice(&[t, t, t, t]);
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (pos, nrm, uvs, tan, idx)
}

#[test]
fn wave1_and_wave2_receipts_remain_verify_receipt_compatible_historical_only() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let artifacts = manifest_dir.join("..").join("..").join("..").join("artifacts");
    let bin = env!("CARGO_BIN_EXE_reze-qa");

    for (label, rel_dir, glb_name) in [
        ("wave1_landing_gear", "landing_gear", "landing_gear.glb"),
        ("wave2_semi", "wave2_semi", "semi_v2.glb"),
    ] {
        let dir = artifacts.join(rel_dir);
        let glb_path = dir.join(glb_name);
        let intent_path = dir.join("intent.json");
        let receipt_path = dir.join("qa_receipt.json");

        let glb_bytes = std::fs::read(&glb_path).expect(label);
        let intent_bytes = std::fs::read(&intent_path).expect(label);
        let receipt_bytes = std::fs::read(&receipt_path).expect(label);
        let receipt: QaReceipt = serde_json::from_slice(&receipt_bytes).expect(label);
        assert!(receipt.wave3_metrics.is_none(), "{label} receipt has no wave3_metrics");
        assert_eq!(
            verify_receipt_binding(Some(&receipt), &glb_bytes, Some(&intent_bytes)),
            GateStatus::Fail,
            "{label} binding failed"
        );

        let historical = reze_qa::inspect_historical_receipt(Some(&receipt), &glb_bytes, Some(&intent_bytes)).expect("valid historical binding");
        assert_eq!(historical.recorded_gate, GateStatus::PassScope);
        assert!(!historical.authorized && historical.current_gate.is_none());
        let out = Command::new(bin)
            .args([
                "--glb",
                glb_path.to_str().unwrap(),
                "--intent",
                intent_path.to_str().unwrap(),
                "--verify-receipt",
                receipt_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{label} stale CLI --verify-receipt unexpectedly accepted: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let inspected = Command::new(bin).args(["--glb", glb_path.to_str().unwrap(), "--intent", intent_path.to_str().unwrap(), "--inspect-historical-receipt", receipt_path.to_str().unwrap()]).output().unwrap();
        assert!(inspected.status.success());
        let j: serde_json::Value = serde_json::from_slice(&inspected.stdout).unwrap();
        assert_eq!(j["recorded_gate"], "PassScope");
        assert_eq!(j["authorized"], false);
        assert!(j["current_gate"].is_null() && j.get("verified_gate").is_none());
    }
}

#[test]
fn wave3_metrics_tamper_rejected() {
    let mut r = QaReceipt::new("b".repeat(64), None, true);
    let d_no_w3 = r.compute_receipt_digest();
    r.wave3_metrics = Some(Wave3QaMetrics {
        max_mesh_uv_overlap: 0.0,
        min_texel_density_px_per_m: 256.0,
        median_texel_density_px_per_m: 256.0,
        padding_bad_count: 0,
        shared_material_uv_overlap: 0.0,
    });
    r.recompute_gate();
    assert_ne!(d_no_w3, r.receipt_digest);
    r.wave3_metrics.as_mut().unwrap().max_mesh_uv_overlap = 0.5;
    assert_ne!(r.compute_receipt_digest(), r.receipt_digest);
}

#[test]
fn unique_uv_audit_passes_non_overlapping_and_computes_exact_density() {
    // 1.0 x 1.0 x 1.0 cube -> each face is 1.0 m^2.
    // Packed island width = 1/3 - 0.06 = 0.27333, height = 1/2 - 0.06 = 0.44 -> area_uv = 0.120267.
    // At 1024x1024 PNG: density = sqrt(0.120267 * 1024 * 1024 / 1.0) = ~355.1 px/m.
    let (p, n, uv, tan, idx) = packed_unique_uv_box(0.5, 0.5, 0.5);
    let mut b = GlbBuilder::new();
    b.samplers.push(json!({ "magFilter": 9729, "minFilter": 9987 }));
    let ic = b.add_png_image("albedo", &encode_rgb_png(1024, 1024, [180, 180, 180]));
    let inrm = b.add_png_image("normal", &encode_rgb_png(1024, 1024, [128, 128, 255]));
    let iorm = b.add_png_image("orm", &encode_rgb_png(1024, 1024, [230, 140, 0]));
    let tc = b.add_texture(ic, 0);
    let tn = b.add_texture(inrm, 0);
    let to = b.add_texture(iorm, 0);
    b.materials[0] = json!({
        "name": "pbr_unique",
        "pbrMetallicRoughness": {
            "baseColorTexture": { "index": tc },
            "metallicRoughnessTexture": { "index": to }
        },
        "normalTexture": { "index": tn },
        "occlusionTexture": { "index": to }
    });
    let m = b.add_mesh("box", 0, &p, &n, &uv, &tan, &idx);
    b.add_node(json!({ "name": "box", "mesh": m }), true);

    let intent = IntentSpec {
        closed_parts: vec!["box".into()],
        require_textures: true,
        require_unique_uvs: true,
        ..Default::default()
    };
    let r = verify_glb(&b.build(), Some(&intent), None);
    assert_eq!(r.gate, GateStatus::PassScope, "findings: {:?}", r.findings);
    let w3 = r.wave3_metrics.expect("wave3_metrics populated");
    assert_eq!(w3.max_mesh_uv_overlap, 0.0, "adjacent quad triangles must have 0.0 overlap");
    assert_eq!(w3.padding_bad_count, 0);
    assert!(
        (w3.min_texel_density_px_per_m - 355.1).abs() < 5.0,
        "unexpected min density: {}",
        w3.min_texel_density_px_per_m
    );
    assert!(
        (w3.median_texel_density_px_per_m - 355.1).abs() < 5.0,
        "unexpected median density: {}",
        w3.median_texel_density_px_per_m
    );
}

#[test]
fn overlapping_uv_severity_and_shared_material_info_isolation() {
    let (p_pack, n_pack, uv_pack, tan_pack, idx_pack) = packed_unique_uv_box(0.2, 0.2, 0.2);

    // 1. Overlapping UVs on a single mesh (all 6 faces mapped to [0,1]^2)
    let mut uv_overlap = Vec::with_capacity(24);
    for _ in 0..6 {
        uv_overlap.extend_from_slice(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
    }
    let mut b_ov = GlbBuilder::new();
    let m_ov = b_ov.add_mesh("ov_box", 0, &p_pack, &n_pack, &uv_overlap, &tan_pack, &idx_pack);
    b_ov.add_node(json!({ "name": "ov_box", "mesh": m_ov }), true);
    let glb_ov = b_ov.build();

    let r_fail = verify_glb(
        &glb_ov,
        Some(&IntentSpec {
            closed_parts: vec!["ov_box".into()],
            require_unique_uvs: true,
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_fail.gate, GateStatus::Fail);
    assert!(r_fail.findings.iter().any(|f| f.code == "UV_OVERLAP" && f.severity == Severity::Fail));

    let r_rev = verify_glb(&glb_ov, None, None);
    assert_eq!(r_rev.gate, GateStatus::Review);
    assert!(r_rev.findings.iter().any(|f| f.code == "UV_OVERLAP" && f.severity == Severity::Review));

    let r_info = verify_glb(
        &glb_ov,
        Some(&IntentSpec {
            closed_parts: vec!["ov_box".into()],
            require_unique_uvs: false,
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_info.gate, GateStatus::PassScope, "findings: {:?}", r_info.findings);
    assert!(r_info.findings.iter().any(|f| f.code == "UV_OVERLAP" && f.severity == Severity::Info));

    // 2. Two instances of a unique-UV mesh sharing one material -> SHARED_MAT_UV_OVERLAP is Info, NOT Fail!
    let mut b_inst = GlbBuilder::new();
    b_inst.samplers.push(json!({ "magFilter": 9729, "minFilter": 9987 }));
    let ic = b_inst.add_png_image("albedo", &encode_rgb_png(256, 256, [180, 180, 180]));
    let inrm = b_inst.add_png_image("normal", &encode_rgb_png(256, 256, [128, 128, 255]));
    let iorm = b_inst.add_png_image("orm", &encode_rgb_png(256, 256, [230, 140, 0]));
    let tc = b_inst.add_texture(ic, 0);
    let tn = b_inst.add_texture(inrm, 0);
    let to = b_inst.add_texture(iorm, 0);
    b_inst.materials[0] = json!({
        "name": "bolt_mat",
        "pbrMetallicRoughness": {
            "baseColorTexture": { "index": tc },
            "metallicRoughnessTexture": { "index": to }
        },
        "normalTexture": { "index": tn },
        "occlusionTexture": { "index": to }
    });
    let m_bolt = b_inst.add_mesh("bolt", 0, &p_pack, &n_pack, &uv_pack, &tan_pack, &idx_pack);
    b_inst.add_node(json!({ "name": "bolt_0", "mesh": m_bolt, "translation": [-1.0, 0.0, 0.0] }), true);
    b_inst.add_node(json!({ "name": "bolt_1", "mesh": m_bolt, "translation": [1.0, 0.0, 0.0] }), true);

    let r_inst = verify_glb(
        &b_inst.build(),
        Some(&IntentSpec {
            closed_parts: vec!["bolt_0".into(), "bolt_1".into()],
            require_textures: true,
            require_unique_uvs: true,
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_inst.gate, GateStatus::PassScope, "findings: {:?}", r_inst.findings);
    let w3 = r_inst.wave3_metrics.unwrap();
    assert_eq!(w3.max_mesh_uv_overlap, 0.0);
    assert!(w3.shared_material_uv_overlap > 0.9);
    assert!(
        r_inst
            .findings
            .iter()
            .any(|f| f.code == "SHARED_MAT_UV_OVERLAP" && f.severity == Severity::Info),
        "expected Info SHARED_MAT_UV_OVERLAP, got {:?}",
        r_inst.findings
    );
}

#[test]
fn out_of_bounds_uv_and_bad_padding_rejected_when_unique_uvs_required() {
    let (p, n, uv, tan, idx) = packed_unique_uv_box(0.5, 0.5, 0.5);

    // 1. Out-of-bounds UVs with require_unique_uvs=true -> Fail
    let mut uv_oob = uv.clone();
    uv_oob[1] = [1.25, 0.1];
    let mut b_oob = GlbBuilder::new();
    let m_oob = b_oob.add_mesh("oob", 0, &p, &n, &uv_oob, &tan, &idx);
    b_oob.add_node(json!({ "name": "oob", "mesh": m_oob }), true);
    let r_oob = verify_glb(
        &b_oob.build(),
        Some(&IntentSpec {
            closed_parts: vec!["oob".into()],
            require_unique_uvs: true,
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_oob.gate, GateStatus::Fail);
    assert!(r_oob.has_finding_code("UV_OUT_OF_BOUNDS"));

    // 2. Unpadded transparent RGBA margin around a [0.2..0.8] island -> UV_PADDING_BAD
    let mut b_pad = GlbBuilder::new();
    b_pad.samplers.push(json!({ "magFilter": 9729, "minFilter": 9987 }));
    // Island covers [0.2..0.8]^2 (36% coverage), but RGBA alpha is 0 outside [0.2..0.8]^2 -> 0 dilation padding!
    let ic = b_pad.add_png_image(
        "albedo_unpadded",
        &encode_rgba_png_transparent_outside_rect(128, 128, 0.2, 0.2, 0.8, 0.8),
    );
    let inrm = b_pad.add_png_image("normal", &encode_rgb_png(128, 128, [128, 128, 255]));
    let iorm = b_pad.add_png_image("orm", &encode_rgb_png(128, 128, [230, 140, 0]));
    let tc = b_pad.add_texture(ic, 0);
    let tn = b_pad.add_texture(inrm, 0);
    let to = b_pad.add_texture(iorm, 0);
    b_pad.materials[0] = json!({
        "name": "unpadded",
        "pbrMetallicRoughness": {
            "baseColorTexture": { "index": tc },
            "metallicRoughnessTexture": { "index": to }
        },
        "normalTexture": { "index": tn },
        "occlusionTexture": { "index": to }
    });
    // Single front quad mapped to [0.2..0.8]^2, open shell
    let q_pos = [[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.5, 0.5, 0.0], [-0.5, 0.5, 0.0]];
    let q_nrm = [[0.0, 0.0, 1.0]; 4];
    let q_uv = [[0.2, 0.2], [0.8, 0.2], [0.8, 0.8], [0.2, 0.8]];
    let q_tan = [[1.0, 0.0, 0.0, 1.0]; 4];
    let q_idx = [0, 1, 2, 0, 2, 3];
    let mq = b_pad.add_mesh("quad", 0, &q_pos, &q_nrm, &q_uv, &q_tan, &q_idx);
    b_pad.add_node(json!({ "name": "quad", "mesh": mq }), true);

    let r_pad = verify_glb(
        &b_pad.build(),
        Some(&IntentSpec {
            open_parts: vec!["quad".into()],
            require_textures: true,
            require_unique_uvs: true,
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_pad.gate, GateStatus::Fail);
    assert!(r_pad.has_finding_code("UV_PADDING_BAD"));
    assert_eq!(r_pad.wave3_metrics.unwrap().padding_bad_count, 1);
}

#[test]
fn intent_empty_never_passes_and_deny_unknown_fields_works_across_artifacts() {
    let (p, n, uv, tan, idx) = packed_unique_uv_box(0.5, 0.5, 0.5);
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("box", 0, &p, &n, &uv, &tan, &idx);
    b.add_node(json!({ "name": "box", "mesh": m }), true);
    let glb = b.build();

    let empty = IntentSpec::default();
    let r_empty = verify_glb(&glb, Some(&empty), None);
    assert_ne!(r_empty.gate, GateStatus::PassScope);
    assert_eq!(r_empty.gate, GateStatus::Review);
    assert!(r_empty.has_finding_code("INTENT_EMPTY"));

    // Unknown field must be rejected by #[serde(deny_unknown_fields)]
    let bad: Result<IntentSpec, _> = serde_json::from_str(r#"{"unknown_field": true}"#);
    assert!(bad.is_err(), "unknown fields in IntentSpec must fail deserialization");

    // All stored W1-W4 intent JSON files in artifacts/ must still parse cleanly
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let artifacts = manifest_dir.join("..").join("..").join("..").join("artifacts");
    let mut stack = vec![artifacts];
    let mut checked = 0usize;
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.ends_with(".json") && n.contains("intent"))
            {
                let raw = std::fs::read(&path).unwrap();
                let stripped = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw);
                serde_json::from_slice::<IntentSpec>(stripped)
                    .unwrap_or_else(|e| panic!("failed to parse {}: {e}", path.display()));
                checked += 1;
            }
        }
    }
    assert!(checked >= 10, "expected >= 10 stored intent files, checked {checked}");
}

#[test]
fn required_clips_checks_presence_and_non_static_motion() {
    let (p, n, uv, tan, idx) = packed_unique_uv_box(0.4, 0.4, 0.4);

    // 1. Missing required clip -> REQUIRED_CLIP_MISSING
    let mut b_missing = GlbBuilder::new();
    let m0 = b_missing.add_mesh("box", 0, &p, &n, &uv, &tan, &idx);
    b_missing.add_node(json!({ "name": "box", "mesh": m0 }), true);
    let r_missing = verify_glb(
        &b_missing.build(),
        Some(&IntentSpec {
            closed_parts: vec!["box".into()],
            required_clips: vec!["retract".into()],
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_missing.gate, GateStatus::Fail);
    assert!(r_missing.has_finding_code("REQUIRED_CLIP_MISSING"));

    // 2. Static required clip (keyframes identical) -> REQUIRED_CLIP_STATIC
    let mut b_static = GlbBuilder::new();
    let m1 = b_static.add_mesh("box", 0, &p, &n, &uv, &tan, &idx);
    let n1 = b_static.add_node(json!({ "name": "box", "mesh": m1 }), true);
    let t_acc = b_static.add_accessor_f32(&[0.0, 1.0], "SCALAR", 2, Some(vec![0.0]), Some(vec![1.0]));
    let r_acc = b_static.add_accessor_f32(
        &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
        "VEC4",
        2,
        None,
        None,
    );
    b_static.animations.push(json!({
        "name": "retract",
        "samplers": [{ "input": t_acc, "interpolation": "LINEAR", "output": r_acc }],
        "channels": [{ "sampler": 0, "target": { "node": n1, "path": "rotation" } }]
    }));
    let r_static = verify_glb(
        &b_static.build(),
        Some(&IntentSpec {
            closed_parts: vec!["box".into()],
            required_clips: vec!["retract".into()],
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_static.gate, GateStatus::Fail);
    assert!(r_static.has_finding_code("REQUIRED_CLIP_STATIC"));

    // 3. Real moving clip -> PassScope
    let mut b_ok = GlbBuilder::new();
    let m2 = b_ok.add_mesh("box", 0, &p, &n, &uv, &tan, &idx);
    let n2 = b_ok.add_node(json!({ "name": "box", "mesh": m2 }), true);
    let t2 = b_ok.add_accessor_f32(&[0.0, 1.0], "SCALAR", 2, Some(vec![0.0]), Some(vec![1.0]));
    let r2 = b_ok.add_accessor_f32(
        &[0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.70710677, 0.70710677],
        "VEC4",
        2,
        None,
        None,
    );
    b_ok.animations.push(json!({
        "name": "retract",
        "samplers": [{ "input": t2, "interpolation": "LINEAR", "output": r2 }],
        "channels": [{ "sampler": 0, "target": { "node": n2, "path": "rotation" } }]
    }));
    let r_ok = verify_glb(
        &b_ok.build(),
        Some(&IntentSpec {
            closed_parts: vec!["box".into()],
            required_clips: vec!["retract".into()],
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_ok.gate, GateStatus::PassScope, "findings: {:?}", r_ok.findings);
}

#[test]
fn contact_lost_in_motion_detects_separation_rigid_and_skinned() {
    let (pa, na, uva, tana, idxa) = packed_unique_uv_box(0.5, 0.5, 0.5);
    let (pb, nb, uvb, tanb, idxb) = packed_unique_uv_box(0.4, 0.4, 0.4);

    // 1. Rigid pair touching at t=0 (gap=0.001 m) then separating to x=5.0 at t=1.0
    let mut b_rigid = GlbBuilder::new();
    let ma = b_rigid.add_mesh("a", 0, &pa, &na, &uva, &tana, &idxa);
    let mb = b_rigid.add_mesh("b", 0, &pb, &nb, &uvb, &tanb, &idxb);
    b_rigid.add_node(json!({ "name": "a", "mesh": ma }), true);
    let node_b = b_rigid.add_node(
        json!({ "name": "b", "mesh": mb, "translation": [0.901, 0.0, 0.0] }),
        true,
    );
    let t_acc = b_rigid.add_accessor_f32(&[0.0, 1.0], "SCALAR", 2, Some(vec![0.0]), Some(vec![1.0]));
    let p_acc = b_rigid.add_accessor_f32(
        &[0.901, 0.0, 0.0, 5.0, 0.0, 0.0],
        "VEC3",
        2,
        None,
        None,
    );
    b_rigid.animations.push(json!({
        "name": "pull_away",
        "samplers": [{ "input": t_acc, "interpolation": "LINEAR", "output": p_acc }],
        "channels": [{ "sampler": 0, "target": { "node": node_b, "path": "translation" } }]
    }));
    let r_rigid = verify_glb(
        &b_rigid.build(),
        Some(&IntentSpec {
            closed_parts: vec!["a".into(), "b".into()],
            required_clips: vec!["pull_away".into()],
            contact_pairs: vec![ContactPair {
                a: "a".into(),
                b: "b".into(),
                max_gap_m: Some(0.01),
            }],
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_rigid.gate, GateStatus::Fail);
    assert!(r_rigid.has_finding_code("CONTACT_LOST_IN_MOTION"));

    // 2. Skinned part touching at t=0 via bone, then bone pulls mesh away in motion
    let mut b_skin = GlbBuilder::new();
    let ma2 = b_skin.add_mesh("a", 0, &pa, &na, &uva, &tana, &idxa);
    b_skin.add_node(json!({ "name": "a", "mesh": ma2 }), true);

    let pflat: Vec<f32> = pb.iter().flat_map(|v| *v).collect();
    let nflat: Vec<f32> = nb.iter().flat_map(|v| *v).collect();
    let uflat: Vec<f32> = uvb.iter().flat_map(|v| *v).collect();
    let tflat: Vec<f32> = tanb.iter().flat_map(|v| *v).collect();
    let joints = vec![[0u16, 0, 0, 0]; pb.len()];
    let weights = vec![[1.0f32, 0.0, 0.0, 0.0]; pb.len()];
    let wflat: Vec<f32> = weights.iter().flat_map(|v| *v).collect();
    let mut mn = [f32::INFINITY; 3];
    let mut mx = [f32::NEG_INFINITY; 3];
    for p in &pb {
        for i in 0..3 {
            mn[i] = mn[i].min(p[i]);
            mx[i] = mx[i].max(p[i]);
        }
    }
    let pa_acc = b_skin.add_accessor_f32(&pflat, "VEC3", pb.len(), Some(mn.to_vec()), Some(mx.to_vec()));
    let na_acc = b_skin.add_accessor_f32(&nflat, "VEC3", nb.len(), None, None);
    let ua_acc = b_skin.add_accessor_f32(&uflat, "VEC2", uvb.len(), None, None);
    let ta_acc = b_skin.add_accessor_f32(&tflat, "VEC4", tanb.len(), None, None);
    let ja_acc = b_skin.add_accessor_u16_vec4(&joints);
    let wa_acc = b_skin.add_accessor_f32(&wflat, "VEC4", weights.len(), None, None);
    let ia_acc = b_skin.add_accessor_u32(&idxb);
    let mb_skin = b_skin.meshes.len();
    b_skin.meshes.push(json!({
        "name": "b_skin",
        "primitives": [{
            "attributes": {
                "POSITION": pa_acc,
                "NORMAL": na_acc,
                "TEXCOORD_0": ua_acc,
                "TANGENT": ta_acc,
                "JOINTS_0": ja_acc,
                "WEIGHTS_0": wa_acc
            },
            "indices": ia_acc,
            "material": 0
        }]
    }));
    let joint_node = b_skin.add_node(
        json!({ "name": "bone0", "translation": [0.901, 0.0, 0.0] }),
        true,
    );
    let ibm: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    let ibm_bytes: Vec<u8> = ibm.iter().flat_map(|f| f.to_le_bytes()).collect();
    let ibm_bv = b_skin.push_bytes_bv(&ibm_bytes);
    let ibm_acc = b_skin.accessors.len();
    b_skin.accessors.push(json!({
        "bufferView": ibm_bv,
        "componentType": 5126,
        "count": 1,
        "type": "MAT4"
    }));
    b_skin.skins.push(json!({
        "joints": [joint_node],
        "inverseBindMatrices": ibm_acc
    }));
    b_skin.add_node(json!({ "name": "b", "mesh": mb_skin, "skin": 0 }), true);

    let ts_acc = b_skin.add_accessor_f32(&[0.0, 1.0], "SCALAR", 2, Some(vec![0.0]), Some(vec![1.0]));
    let ps_acc = b_skin.add_accessor_f32(
        &[0.901, 0.0, 0.0, 3.5, 0.0, 0.0],
        "VEC3",
        2,
        None,
        None,
    );
    b_skin.animations.push(json!({
        "name": "skin_pull",
        "samplers": [{ "input": ts_acc, "interpolation": "LINEAR", "output": ps_acc }],
        "channels": [{ "sampler": 0, "target": { "node": joint_node, "path": "translation" } }]
    }));
    let r_skin = verify_glb(
        &b_skin.build(),
        Some(&IntentSpec {
            closed_parts: vec!["a".into(), "b".into()],
            required_clips: vec!["skin_pull".into()],
            require_skinning: true,
            contact_pairs: vec![ContactPair {
                a: "a".into(),
                b: "b".into(),
                max_gap_m: Some(0.01),
            }],
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_skin.gate, GateStatus::Fail);
    assert!(r_skin.has_finding_code("CONTACT_LOST_IN_MOTION"));
}

#[test]
fn swallowed_solid_triggers_clearance_interpenetration_rigid_and_skinned() {
    let (p_big, n_big, uv_big, tan_big, idx_big) = packed_unique_uv_box(1.0, 1.0, 1.0);
    let (p_sm, n_sm, uv_sm, tan_sm, idx_sm) = packed_unique_uv_box(0.1, 0.1, 0.1);

    // 1. Rigid small box wholly inside big box -> CLEARANCE_INTERPENETRATION
    let mut b_swallow = GlbBuilder::new();
    let m_big = b_swallow.add_mesh("big", 0, &p_big, &n_big, &uv_big, &tan_big, &idx_big);
    let m_sm = b_swallow.add_mesh("small", 0, &p_sm, &n_sm, &uv_sm, &tan_sm, &idx_sm);
    b_swallow.add_node(json!({ "name": "big", "mesh": m_big }), true);
    b_swallow.add_node(json!({ "name": "small", "mesh": m_sm }), true);
    let r_swallow = verify_glb(
        &b_swallow.build(),
        Some(&IntentSpec {
            closed_parts: vec!["big".into(), "small".into()],
            clearance_pairs: vec![ClearancePair {
                a: "big".into(),
                b: "small".into(),
                min_clearance_m: 0.01,
            }],
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_swallow.gate, GateStatus::Fail);
    assert!(r_swallow.has_finding_code("CLEARANCE_INTERPENETRATION"));
    assert!(r_swallow.metrics.interpenetrations > 0);

    // 2. Skinned small box starts outside big box, bone translates it completely inside big box at t=1.0
    let mut b_skin = GlbBuilder::new();
    let m_big2 = b_skin.add_mesh("big", 0, &p_big, &n_big, &uv_big, &tan_big, &idx_big);
    b_skin.add_node(json!({ "name": "big", "mesh": m_big2 }), true);

    let pflat: Vec<f32> = p_sm.iter().flat_map(|v| *v).collect();
    let nflat: Vec<f32> = n_sm.iter().flat_map(|v| *v).collect();
    let uflat: Vec<f32> = uv_sm.iter().flat_map(|v| *v).collect();
    let tflat: Vec<f32> = tan_sm.iter().flat_map(|v| *v).collect();
    let joints = vec![[0u16, 0, 0, 0]; p_sm.len()];
    let weights = vec![[1.0f32, 0.0, 0.0, 0.0]; p_sm.len()];
    let wflat: Vec<f32> = weights.iter().flat_map(|v| *v).collect();
    let pa_acc = b_skin.add_accessor_f32(
        &pflat,
        "VEC3",
        p_sm.len(),
        Some(vec![-0.1, -0.1, -0.1]),
        Some(vec![0.1, 0.1, 0.1]),
    );
    let na_acc = b_skin.add_accessor_f32(&nflat, "VEC3", n_sm.len(), None, None);
    let ua_acc = b_skin.add_accessor_f32(&uflat, "VEC2", uv_sm.len(), None, None);
    let ta_acc = b_skin.add_accessor_f32(&tflat, "VEC4", tan_sm.len(), None, None);
    let ja_acc = b_skin.add_accessor_u16_vec4(&joints);
    let wa_acc = b_skin.add_accessor_f32(&wflat, "VEC4", weights.len(), None, None);
    let ia_acc = b_skin.add_accessor_u32(&idx_sm);
    let m_sm_skin = b_skin.meshes.len();
    b_skin.meshes.push(json!({
        "name": "small_skin",
        "primitives": [{
            "attributes": {
                "POSITION": pa_acc,
                "NORMAL": na_acc,
                "TEXCOORD_0": ua_acc,
                "TANGENT": ta_acc,
                "JOINTS_0": ja_acc,
                "WEIGHTS_0": wa_acc
            },
            "indices": ia_acc,
            "material": 0
        }]
    }));
    let joint_node = b_skin.add_node(
        json!({ "name": "bone0", "translation": [3.0, 0.0, 0.0] }),
        true,
    );
    let ibm: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    let ibm_bytes: Vec<u8> = ibm.iter().flat_map(|f| f.to_le_bytes()).collect();
    let ibm_bv = b_skin.push_bytes_bv(&ibm_bytes);
    let ibm_acc = b_skin.accessors.len();
    b_skin.accessors.push(json!({
        "bufferView": ibm_bv,
        "componentType": 5126,
        "count": 1,
        "type": "MAT4"
    }));
    b_skin.skins.push(json!({
        "joints": [joint_node],
        "inverseBindMatrices": ibm_acc
    }));
    b_skin.add_node(json!({ "name": "small", "mesh": m_sm_skin, "skin": 0 }), true);

    let ts_acc = b_skin.add_accessor_f32(&[0.0, 1.0], "SCALAR", 2, Some(vec![0.0]), Some(vec![1.0]));
    let ps_acc = b_skin.add_accessor_f32(
        &[3.0, 0.0, 0.0, 0.0, 0.0, 0.0],
        "VEC3",
        2,
        None,
        None,
    );
    b_skin.animations.push(json!({
        "name": "swallow",
        "samplers": [{ "input": ts_acc, "interpolation": "STEP", "output": ps_acc }],
        "channels": [{ "sampler": 0, "target": { "node": joint_node, "path": "translation" } }]
    }));
    let r_skin_swallow = verify_glb(
        &b_skin.build(),
        Some(&IntentSpec {
            closed_parts: vec!["big".into(), "small".into()],
            required_clips: vec!["swallow".into()],
            require_skinning: true,
            clearance_pairs: vec![ClearancePair {
                a: "big".into(),
                b: "small".into(),
                min_clearance_m: 0.01,
            }],
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_skin_swallow.gate, GateStatus::Fail);
    assert!(r_skin_swallow.has_finding_code("CLEARANCE_INTERPENETRATION"));

    // 3. Valid separated control passes PassScope
    let mut b_ok = GlbBuilder::new();
    let mb_ok = b_ok.add_mesh("big", 0, &p_big, &n_big, &uv_big, &tan_big, &idx_big);
    let ms_ok = b_ok.add_mesh("small", 0, &p_sm, &n_sm, &uv_sm, &tan_sm, &idx_sm);
    b_ok.add_node(json!({ "name": "big", "mesh": mb_ok }), true);
    b_ok.add_node(json!({ "name": "small", "mesh": ms_ok, "translation": [3.0, 0.0, 0.0] }), true);
    let r_ok = verify_glb(
        &b_ok.build(),
        Some(&IntentSpec {
            closed_parts: vec!["big".into(), "small".into()],
            clearance_pairs: vec![ClearancePair {
                a: "big".into(),
                b: "small".into(),
                min_clearance_m: 0.01,
            }],
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r_ok.gate, GateStatus::PassScope, "findings: {:?}", r_ok.findings);
}

#[test]
fn all_stored_w1_to_w4_receipts_verify_successfully_historical_only() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let artifacts = manifest_dir.join("..").join("..").join("..").join("artifacts");
    let bin = env!("CARGO_BIN_EXE_reze-qa");

    let cases = [
        ("w1_landing_gear", "landing_gear/landing_gear.glb", "landing_gear/intent.json", "landing_gear/qa_receipt.json"),
        ("w1_iris", "unrelated/iris.glb", "unrelated/iris_intent.json", "unrelated/iris_qa_receipt.json"),
        ("w1_lamp", "unrelated/lamp.glb", "unrelated/lamp_intent.json", "unrelated/lamp_qa_receipt.json"),
        ("w2_semi", "wave2_semi/semi_v2.glb", "wave2_semi/intent.json", "wave2_semi/qa_receipt.json"),
        ("w2_iris_v2", "wave2_hero/iris_v2.glb", "wave2_hero/iris_v2/iris_v2_intent.json", "wave2_hero/iris_v2/qa_receipt.json"),
        ("w2_lamp_v2", "wave2_hero/lamp_v2.glb", "wave2_hero/lamp_v2/lamp_v2_intent.json", "wave2_hero/lamp_v2/qa_receipt.json"),
        ("w2_landing_gear_v2", "wave2_hero/landing_gear_v2.glb", "wave2_hero/landing_gear_v2/intent.json", "wave2_hero/landing_gear_v2/qa_receipt.json"),
        ("w3_aircraft", "wave3_aircraft/aircraft_v1.glb", "wave3_aircraft/intent.json", "wave3_aircraft/qa_receipt.json"),
        ("w3_semi", "wave3_semi/semi_v3.glb", "wave3_semi/intent.json", "wave3_semi/qa_receipt.json"),
        ("w3_iris_v3", "wave3_hero/iris_v3.glb", "wave3_hero/iris_v3/iris_v3_intent.json", "wave3_hero/iris_v3/qa_receipt.json"),
        ("w3_lamp_v3", "wave3_hero/lamp_v3.glb", "wave3_hero/lamp_v3/lamp_v3_intent.json", "wave3_hero/lamp_v3/qa_receipt.json"),
        ("w3_landing_gear_v3", "wave3_hero/landing_gear_v3.glb", "wave3_hero/landing_gear_v3/intent.json", "wave3_hero/landing_gear_v3/qa_receipt.json"),
        ("w4_character", "wave4_character/character_v1.glb", "wave4_character/intent.json", "wave4_character/qa_receipt.json"),
        ("w4_env", "wave4_env/hangar_env_v1.glb", "wave4_env/intent.json", "wave4_env/qa_receipt.json"),
        ("w4_5_landing_gear_v4", "wave4_5_hero/landing_gear_v4.glb", "wave4_5_hero/landing_gear_v4/intent.json", "wave4_5_hero/landing_gear_v4/qa_receipt.json"),
        ("w4_5_iris_v4", "wave4_5_hero/iris_v4.glb", "wave4_5_hero/iris_v4/iris_v4_intent.json", "wave4_5_hero/iris_v4/qa_receipt.json"),
    ];

    for (label, glb_rel, intent_rel, receipt_rel) in cases {
        let glb_path = artifacts.join(glb_rel);
        let intent_path = artifacts.join(intent_rel);
        let receipt_path = artifacts.join(receipt_rel);

        let glb_bytes = std::fs::read(&glb_path).expect(label);
        let raw_intent = std::fs::read(&intent_path).expect(label);
        let intent_bytes = raw_intent.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw_intent);
        let raw_receipt = std::fs::read(&receipt_path).expect(label);
        let receipt: QaReceipt = serde_json::from_slice(
            raw_receipt.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&raw_receipt),
        )
        .expect(label);

        assert_eq!(
            verify_receipt_binding(Some(&receipt), &glb_bytes, Some(intent_bytes)),
            GateStatus::Fail,
            "{label} verify_receipt_binding failed"
        );

        let historical = reze_qa::inspect_historical_receipt(Some(&receipt), &glb_bytes, Some(intent_bytes)).expect("valid historical binding");
        assert_eq!(historical.recorded_gate, GateStatus::PassScope);
        assert!(!historical.authorized && historical.current_gate.is_none());
        let out = Command::new(bin)
            .args([
                "--glb",
                glb_path.to_str().unwrap(),
                "--intent",
                intent_path.to_str().unwrap(),
                "--verify-receipt",
                receipt_path.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{label} stale CLI --verify-receipt unexpectedly accepted: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let inspected = Command::new(bin).args(["--glb", glb_path.to_str().unwrap(), "--intent", intent_path.to_str().unwrap(), "--inspect-historical-receipt", receipt_path.to_str().unwrap()]).output().unwrap();
        assert!(inspected.status.success());
        let j: serde_json::Value = serde_json::from_slice(&inspected.stdout).unwrap();
        assert_eq!(j["recorded_gate"], "PassScope");
        assert_eq!(j["authorized"], false);
        assert!(j["current_gate"].is_null() && j.get("verified_gate").is_none());
    }
}

#[test]
fn floating_part_fails_when_exceeding_max_floating_gap_m() {
    let (pc, nc, uvc, tanc, idxc) = packed_unique_uv_box(0.5, 0.5, 0.5);
    let (pb, nb, uvb, tanb, idxb) = packed_unique_uv_box(0.2, 0.2, 0.2);

    let mut b = GlbBuilder::new();
    let mc = b.add_mesh("chassis", 0, &pc, &nc, &uvc, &tanc, &idxc);
    let mb = b.add_mesh("bumper", 0, &pb, &nb, &uvb, &tanb, &idxb);
    b.add_node(json!({ "name": "chassis", "mesh": mc }), true);
    b.add_node(
        json!({ "name": "bumper", "mesh": mb, "translation": [1.03, 0.0, 0.0] }),
        true,
    );

    let r = verify_glb(
        &b.build(),
        Some(&IntentSpec {
            closed_parts: vec!["chassis".into(), "bumper".into()],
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
                && f.subject == "bumper"
                && f.message.contains("330.0 mm")
        }),
        "expected FLOATING_PART on bumper with 330.0 mm, got {:?}",
        r.findings
    );
    assert!(
        r.findings.iter().any(|f| {
            f.code == "FLOATING_PART"
                && f.severity == Severity::Fail
                && f.subject == "chassis"
                && f.message.contains("330.0 mm")
        }),
        "expected FLOATING_PART on chassis with 330.0 mm, got {:?}",
        r.findings
    );
}

#[test]
fn connected_parts_pass_max_floating_gap_m() {
    let (pc, nc, uvc, tanc, idxc) = packed_unique_uv_box(0.5, 0.5, 0.5);
    let (pb, nb, uvb, tanb, idxb) = packed_unique_uv_box(0.25, 0.25, 0.25);

    let mut b = GlbBuilder::new();
    let mc = b.add_mesh("chassis", 0, &pc, &nc, &uvc, &tanc, &idxc);
    let mb = b.add_mesh("bumper", 0, &pb, &nb, &uvb, &tanb, &idxb);
    b.add_node(json!({ "name": "chassis", "mesh": mc }), true);
    b.add_node(
        json!({ "name": "bumper", "mesh": mb, "translation": [0.754, 0.0, 0.0] }),
        true,
    );

    let r = verify_glb(
        &b.build(),
        Some(&IntentSpec {
            closed_parts: vec!["chassis".into(), "bumper".into()],
            max_floating_gap_m: Some(0.015),
            ..Default::default()
        }),
        None,
    );
    assert_eq!(r.gate, GateStatus::PassScope, "findings: {:?}", r.findings);
    assert!(!r.has_finding_code("FLOATING_PART"));
}

fn rigid_islands_fixture(offset: [f32; 3], scaled_parent: bool, instance: bool, outer: f32) -> Vec<u8> {
    rigid_islands_fixture_named(offset, scaled_parent, instance.then_some("other_instance"), outer)
}
fn rigid_islands_fixture_named(offset: [f32; 3], scaled_parent: bool, instance: Option<&str>, outer: f32) -> Vec<u8> {
    rigid_islands_fixture_at(offset, scaled_parent, instance, outer, 0.02)
}
fn rigid_islands_fixture_at(offset: [f32; 3], scaled_parent: bool, instance: Option<&str>, outer: f32, instance_x: f64) -> Vec<u8> {
    let (mut p, mut n, mut uv, mut tan, mut idx) = packed_unique_uv_box(outer, outer, outer);
    let (q, qn, quv, qtan, qi) = packed_unique_uv_box(0.01, 0.01, 0.01);
    let first_count = p.len() as u32;
    p.extend(q.into_iter().map(|v| [v[0] + offset[0], v[1] + offset[1], v[2] + offset[2]]));
    n.extend(qn); uv.extend(quv); tan.extend(qtan);
    idx.extend(qi.into_iter().map(|i| i + first_count));
    let mut b = GlbBuilder::new();
    let m = b.add_mesh("islands", 0, &p, &n, &uv, &tan, &idx);
    let first = b.add_node(json!({"name":"islands", "mesh":m}), !scaled_parent);
    if scaled_parent {
        let s = std::f64::consts::FRAC_1_SQRT_2;
        b.add_node(json!({"name":"parent", "children":[first], "translation":[0.7,0.8,0.9], "rotation":[0.0,0.0,s,s], "scale":[2.0,1.0,1.0]}), true);
    }
    if let Some(name) = instance {
        b.add_node(json!({"name":name, "mesh":m, "translation":[instance_x,0.0,0.0]}), true);
    }
    b.build()
}
fn rigid_islands_floating_findings(glb: &[u8], gap: Option<f64>) -> Vec<String> {
    let intent = IntentSpec { max_floating_gap_m: gap, check_islands_inside_parts: gap.is_some(), ..Default::default() };
    let receipt = verify_glb(glb, Some(&intent), None);
    receipt.findings.into_iter().filter(|f| f.code == "FLOATING_PART" && f.severity == Severity::Fail).map(|f| format!("{}: {}", f.subject, f.message)).collect()
}
#[test]
fn rigid_merged_island_opt_in_catches_gap_and_honors_threshold() {
    let separated = rigid_islands_fixture([0.04,0.0,0.0], false, false, 0.01);
    let legacy = IntentSpec { max_floating_gap_m: Some(0.015), ..Default::default() };
    let legacy_receipt = verify_glb(&separated, Some(&legacy), None);
    assert!(!legacy_receipt.has_finding_code("FLOATING_PART"));
    let f = rigid_islands_floating_findings(&separated, Some(0.015));
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f.iter().all(|f| f.contains("20.0 mm")), "{f:?}");
    assert!(f.iter().all(|f| f.contains("islands#comp")), "{f:?}");
    assert!(rigid_islands_floating_findings(&separated, None).is_empty());
    assert!(rigid_islands_floating_findings(&separated, Some(0.021)).is_empty());
    let intended_gap = rigid_islands_fixture([0.024,0.0,0.0], false, false, 0.01);
    assert!(rigid_islands_floating_findings(&intended_gap, Some(0.015)).is_empty());
    let f = rigid_islands_floating_findings(&intended_gap, Some(0.001));
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f.iter().all(|f| f.contains("4.0 mm")), "{f:?}");
    let corner_contact = rigid_islands_fixture([0.02,0.02,0.02], false, false, 0.01);
    assert!(rigid_islands_floating_findings(&corner_contact, Some(0.0001)).is_empty());
}
#[test]
fn rigid_merged_island_gap_uses_full_parent_world_matrix() {
    let local = rigid_islands_fixture([0.03,0.0,0.0], false, false, 0.01);
    assert!(rigid_islands_floating_findings(&local, Some(0.015)).is_empty());
    let scaled = rigid_islands_fixture([0.03,0.0,0.0], true, false, 0.01);
    let f = rigid_islands_floating_findings(&scaled, Some(0.015));
    assert_eq!(f.len(), 2, "{f:?}");
    assert!(f.iter().all(|f| f.contains("20.0 mm")), "{f:?}");
}
#[test]
fn rigid_merged_island_uses_contacts_with_other_instances_and_containment() {
    let i = rigid_islands_fixture([0.04,0.0,0.0], false, true, 0.01);
    assert!(rigid_islands_floating_findings(&i, Some(0.0001)).is_empty());
    let nested = rigid_islands_fixture([0.0,0.0,0.0], false, false, 0.05);
    assert!(rigid_islands_floating_findings(&nested, Some(0.0001)).is_empty());
}

fn island_policy_receipt(glb: &[u8], v: serde_json::Value) -> QaReceipt {
    let raw = serde_json::to_vec(&v).unwrap();
    let spec: IntentSpec = serde_json::from_slice(&raw).unwrap();
    verify_glb(glb, Some(&spec), Some(&raw))
}
#[test]
fn island_policy_default_preserves_legacy_and_requires_finite_gap() {
    let glb = rigid_islands_fixture([0.04,0.0,0.0], false, false, 0.01);
    let default = island_policy_receipt(&glb, json!({"max_floating_gap_m":0.015}));
    assert!(!default.has_finding_code("FLOATING_PART"));
    let explicit_false = island_policy_receipt(&glb, json!({"max_floating_gap_m":0.015,"check_islands_inside_parts":false}));
    assert_eq!(default.findings, explicit_false.findings);
    let strict = island_policy_receipt(&glb, json!({"max_floating_gap_m":0.015,"check_islands_inside_parts":true}));
    assert_eq!(strict.findings.iter().filter(|f|f.code=="FLOATING_PART"&&f.severity==Severity::Fail).count(),2);
    for v in [json!({"check_islands_inside_parts":true}),json!({"check_islands_inside_parts":true,"max_floating_gap_m":-0.01}),json!({"max_floating_gap_m":0.015,"allow_floating":[{"island":"islands#comp0","reason":"fixture"}]}),json!({"allow_floating":[{"island":"islands#comp0","reason":"fixture"}]})] {
       let r=island_policy_receipt(&glb,v);assert!(r.has_finding_code("INVALID_ISLAND_FLOATING_INTENT"),"{:?}",r.findings);
    }
    let nonfinite=IntentSpec { check_islands_inside_parts:true,max_floating_gap_m:Some(f64::NAN),..Default::default() };
    assert!(verify_glb(&glb,Some(&nonfinite),None).has_finding_code("INVALID_ISLAND_FLOATING_INTENT"));
    let legacy=serde_json::to_value(IntentSpec { max_floating_gap_m:Some(0.015),..Default::default() }).unwrap();
    assert!(legacy.get("check_islands_inside_parts").is_none()); assert!(legacy.get("allow_floating").is_none());
    assert!(serde_json::from_value::<IntentSpec>(json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.01,"allow_floating":[{"island":"islands#comp0","reason":"valid","typo":true}]})).is_err());
    assert!(serde_json::from_value::<IntentSpec>(json!({"check_island_inside_parts":true,"max_floating_gap_m":0.01})).is_err());
    assert!(serde_json::from_value::<IntentSpec>(json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.01,"allow_floating":[{"island":"islands#comp0"}]})).is_err());
    assert!(serde_json::from_value::<IntentSpec>(json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.01,"allow_floating":[{"part":"islands#comp0","reason":"reason"}]})).is_err());
}
#[test]
fn island_policy_allows_only_exact_named_gap_and_keeps_evidence() {
    let glb=rigid_islands_fixture([0.04,0.0,0.0],false,false,0.01);
    let one=island_policy_receipt(&glb,json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.015,"allow_floating":[{"island":"islands#comp0","reason":"intentionally detached reference"}]}));
    assert!(one.findings.iter().any(|f|f.code=="FLOATING_ISLAND_ALLOWED"&&f.subject=="islands#comp0"&&f.severity==Severity::Info&&f.message.contains("intentionally detached reference")&&f.message.contains("20.0 mm")),"{:?}",one.findings);
    assert!(one.findings.iter().any(|f|f.code=="FLOATING_PART"&&f.subject=="islands#comp1"&&f.severity==Severity::Fail));
    assert!(!one.findings.iter().any(|f|f.code=="FLOATING_PART"&&f.subject=="islands#comp0"));
    let both=island_policy_receipt(&glb,json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.015,"allow_floating":[{"island":"islands#comp0","reason":"reference one"},{"island":"islands#comp1","reason":"reference two"}]}));
    assert!(!both.has_finding_code("FLOATING_PART")); assert_eq!(both.findings.iter().filter(|f|f.code=="FLOATING_ISLAND_ALLOWED").count(),2);
    for allow in [json!([{"island":"islands#comp0","reason":"   "}]),json!([{"island":"","reason":"valid"}]),json!([{"island":"islands#comp999","reason":"valid"}]),json!([{"island":"islands","reason":"whole merged node not permitted"}]),json!([{"island":"islands#comp0 ","reason":"typo"}]),json!([{"island":"islands#comp0","reason":"one"},{"island":"islands#comp0","reason":"two"}])] {
       let r=island_policy_receipt(&glb,json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.015,"allow_floating":allow})); assert!(r.findings.iter().any(|f|f.code=="INVALID_FLOATING_ISLAND_ALLOWANCE"&&f.severity==Severity::Fail),"{:?}",r.findings);
       assert!(!r.has_finding_code("FLOATING_ISLAND_ALLOWED"));
    }
    let within=rigid_islands_fixture([0.024,0.0,0.0],false,false,0.01);
    let unused=island_policy_receipt(&within,json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.015,"allow_floating":[{"island":"islands#comp0","reason":"unused waiver"}]}));
    assert!(!unused.has_finding_code("FLOATING_PART")); assert!(!unused.has_finding_code("FLOATING_ISLAND_ALLOWED"));
    assert!(unused.has_finding_code("FLOATING_ISLAND_ALLOWANCE_UNUSED"));
    let ambiguous=rigid_islands_fixture_named([0.04,0.0,0.0],false,Some("islands"),0.01);
    let r=island_policy_receipt(&ambiguous,json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.015,"allow_floating":[{"island":"islands#comp0","reason":"ambiguous"}]}));
    assert!(r.has_finding_code("INVALID_FLOATING_ISLAND_ALLOWANCE"));
    assert!(!r.has_finding_code("FLOATING_ISLAND_ALLOWED"));
}

#[test]
fn island_policy_authored_suffix_cannot_spoof_rigid_island() {
    let (p,n,uv,tan,idx) = packed_unique_uv_box(0.01,0.01,0.01);
    let mut b=GlbBuilder::new();
    let m=b.add_mesh("box",0,&p,&n,&uv,&tan,&idx);
    b.add_node(json!({"name":"islands#comp0","mesh":m}), true);
    b.add_node(json!({"name":"another","mesh":m,"translation":[0.04,0.0,0.0]}), true);
    let r=island_policy_receipt(&b.build(),json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.015,"allow_floating":[{"island":"islands#comp0","reason":"spoof"}]}));
    assert!(r.has_finding_code("INVALID_FLOATING_ISLAND_ALLOWANCE"));
    assert!(!r.has_finding_code("FLOATING_ISLAND_ALLOWED"));
    assert_eq!(r.findings.iter().filter(|f|f.code=="FLOATING_PART" && f.severity==Severity::Fail).count(),2);
}

#[test]
fn island_policy_preserves_legacy_whole_assembly_failures() {
    // Both two-island nodes have a valid 4mm internal gap but stand
    // nearly a meter apart. The additional check must never mask
    // the whole-part floating failure that legacy intent detects.
    let glb=rigid_islands_fixture_at([0.024,0.0,0.0],false,Some("far"),0.01,1.0);
    let legacy=island_policy_receipt(&glb,json!({"max_floating_gap_m":0.015}));
    let strict=island_policy_receipt(&glb,json!({"check_islands_inside_parts":true,"max_floating_gap_m":0.015}));
    let failing=|r: &QaReceipt| {
        r.findings.iter().filter(|f|f.code=="FLOATING_PART"&&f.severity==Severity::Fail)
            .map(|f|(f.subject.clone(),f.message.clone())).collect::<Vec<_>>()
    };
    assert_eq!(failing(&legacy).len(),2);
    assert_eq!(failing(&strict),failing(&legacy),"strict cannot hide whole-part failures");
}
