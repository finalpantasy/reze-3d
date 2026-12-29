use reze_qa::{
    verify_glb, verify_receipt_binding, GateStatus, IntentSpec, QaReceipt, Wave2QaMetrics,
};
use reze_types::ClearancePair;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::Command;

struct Glb2Builder {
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

impl Glb2Builder {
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
        let root = json!({
            "asset": { "version": "2.0", "generator": "reze-qa-wave2-test" },
            "scene": 0,
            "scenes": [{ "nodes": self.scenes_nodes }],
            "nodes": self.nodes,
            "meshes": self.meshes,
            "materials": self.materials,
            "images": self.images,
            "textures": self.textures,
            "samplers": self.samplers,
            "skins": self.skins,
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

fn encode_solid_rgb_png(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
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

#[allow(clippy::type_complexity)]
fn box_with_tangents(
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
        pos.extend_from_slice(&[a, b, c, d]);
        nrm.extend_from_slice(&[n, n, n, n]);
        uvs.extend_from_slice(&[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        tan.extend_from_slice(&[t, t, t, t]);
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    (pos, nrm, uvs, tan, idx)
}

#[allow(clippy::too_many_arguments)]
fn add_prim_mesh(
    b: &mut Glb2Builder,
    name: &str,
    mat_idx: usize,
    pos: &[[f32; 3]],
    nrm: &[[f32; 3]],
    uvs: Option<&[[f32; 2]]>,
    tans: Option<&[[f32; 4]]>,
    joints: Option<&[[u16; 4]]>,
    weights: Option<&[[f32; 4]]>,
    idx: &[u32],
) -> usize {
    let pflat: Vec<f32> = pos.iter().flat_map(|v| *v).collect();
    let nflat: Vec<f32> = nrm.iter().flat_map(|v| *v).collect();
    let mut mn = [f32::INFINITY; 3];
    let mut mx = [f32::NEG_INFINITY; 3];
    for p in pos {
        for i in 0..3 {
            mn[i] = mn[i].min(p[i]);
            mx[i] = mx[i].max(p[i]);
        }
    }
    let p_acc = b.add_accessor_f32(&pflat, "VEC3", pos.len(), Some(mn.to_vec()), Some(mx.to_vec()));
    let n_acc = b.add_accessor_f32(&nflat, "VEC3", nrm.len(), None, None);
    let i_acc = b.add_accessor_u32(idx);
    let mut attrs = serde_json::Map::new();
    attrs.insert("POSITION".into(), json!(p_acc));
    attrs.insert("NORMAL".into(), json!(n_acc));
    if let Some(u) = uvs {
        let uflat: Vec<f32> = u.iter().flat_map(|v| *v).collect();
        let u_acc = b.add_accessor_f32(&uflat, "VEC2", u.len(), None, None);
        attrs.insert("TEXCOORD_0".into(), json!(u_acc));
    }
    if let Some(t) = tans {
        let tflat: Vec<f32> = t.iter().flat_map(|v| *v).collect();
        let t_acc = b.add_accessor_f32(&tflat, "VEC4", t.len(), None, None);
        attrs.insert("TANGENT".into(), json!(t_acc));
    }
    if let Some(j) = joints {
        let j_acc = b.add_accessor_u16_vec4(j);
        attrs.insert("JOINTS_0".into(), json!(j_acc));
    }
    if let Some(w) = weights {
        let wflat: Vec<f32> = w.iter().flat_map(|v| *v).collect();
        let w_acc = b.add_accessor_f32(&wflat, "VEC4", w.len(), None, None);
        attrs.insert("WEIGHTS_0".into(), json!(w_acc));
    }
    let mesh_idx = b.meshes.len();
    b.meshes.push(json!({
        "name": name,
        "primitives": [{
            "attributes": Value::Object(attrs),
            "indices": i_acc,
            "material": mat_idx
        }]
    }));
    mesh_idx
}

#[test]
fn wave1_landing_gear_receipt_passes_verify_receipt_historical_only() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let lg_dir = manifest_dir
        .join("..")
        .join("..")
        .join("..")
        .join("artifacts")
        .join("landing_gear");
    let glb_path = lg_dir.join("landing_gear.glb");
    let intent_path = lg_dir.join("intent.json");
    let receipt_path = lg_dir.join("qa_receipt.json");

    let glb_bytes = std::fs::read(&glb_path).expect("read Wave 1 landing_gear.glb");
    let intent_bytes = std::fs::read(&intent_path).expect("read Wave 1 intent.json");
    let receipt_bytes = std::fs::read(&receipt_path).expect("read Wave 1 qa_receipt.json");
    let receipt: QaReceipt =
        serde_json::from_slice(&receipt_bytes).expect("parse Wave 1 qa_receipt.json");

    assert!(receipt.wave2_metrics.is_none());
    assert_eq!(
        verify_receipt_binding(Some(&receipt), &glb_bytes, Some(&intent_bytes)),
        GateStatus::Fail,
        "Wave 1 receipt stale binding must reject"
    );

    let bin = env!("CARGO_BIN_EXE_reze-qa");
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
        "stale CLI --verify-receipt unexpectedly accepted: stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let inspected = Command::new(bin).args(["--glb", glb_path.to_str().unwrap(), "--intent", intent_path.to_str().unwrap(), "--inspect-historical-receipt", receipt_path.to_str().unwrap()]).output().unwrap();
    assert!(inspected.status.success());
    let j: serde_json::Value = serde_json::from_slice(&inspected.stdout).unwrap();
    assert_eq!(j["recorded_gate"], "PassScope");
    assert_eq!(j["authorized"], false);
    assert!(j["current_gate"].is_null() && j.get("verified_gate").is_none());

}

#[test]
fn utf8_bom_intent_stripped_in_qa_and_verify_receipt() {
    let (p, n, uv, tan, idx) = box_with_tangents(0.5, 0.5, 0.5);
    let mut b = Glb2Builder::new();
    let m = add_prim_mesh(&mut b, "box", 0, &p, &n, Some(&uv), Some(&tan), None, None, &idx);
    b.add_node(json!({ "name": "box", "mesh": m }), true);
    let glb = b.build();

    let intent_json = br#"{"closed_parts":["box"]}"#;
    let mut bom_intent = vec![0xEF, 0xBB, 0xBF];
    bom_intent.extend_from_slice(intent_json);

    let tmp = std::env::temp_dir().join(format!("reze_qa_bom_{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let glb_path = tmp.join("box.glb");
    let bom_intent_path = tmp.join("intent_bom.json");
    let nobom_intent_path = tmp.join("intent_nobom.json");
    let receipt_path = tmp.join("receipt.json");
    std::fs::write(&glb_path, &glb).unwrap();
    std::fs::write(&bom_intent_path, &bom_intent).unwrap();
    std::fs::write(&nobom_intent_path, intent_json).unwrap();

    let bin = env!("CARGO_BIN_EXE_reze-qa");
    let gen = Command::new(bin)
        .args([
            "--glb",
            glb_path.to_str().unwrap(),
            "--intent",
            bom_intent_path.to_str().unwrap(),
            "--out",
            receipt_path.to_str().unwrap(),
        ])
        .status()
        .unwrap();
    assert!(gen.success());

    // Verify receipt against BOTH BOM and non-BOM intent files
    for ip in [&bom_intent_path, &nobom_intent_path] {
        let vr = Command::new(bin)
            .args([
                "--glb",
                glb_path.to_str().unwrap(),
                "--intent",
                ip.to_str().unwrap(),
                "--verify-receipt",
                receipt_path.to_str().unwrap(),
            ])
            .status()
            .unwrap();
        assert!(vr.success(), "BOM/no-BOM verify-receipt mismatch for {:?}", ip);
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn wave2_metrics_tamper_rejected() {
    let mut r = QaReceipt::new("a".repeat(64), None, true);
    let d1 = r.compute_receipt_digest();
    r.wave2_metrics = Some(Wave2QaMetrics {
        image_count: 3,
        ..Default::default()
    });
    r.recompute_gate();
    let d2 = r.receipt_digest.clone();
    assert_ne!(d1, d2);

    // Mutate wave2_metrics without recomputing digest
    r.wave2_metrics.as_mut().unwrap().image_count = 99;
    assert_ne!(r.compute_receipt_digest(), r.receipt_digest);
}

#[test]
fn uv_nan_missing_and_degenerate_coverage_rejected() {
    let (p, n, uv, tan, idx) = box_with_tangents(0.5, 0.5, 0.5);
    let intent = IntentSpec {
        closed_parts: vec!["box".into()],
        ..Default::default()
    };

    // 1. NaN UV rejected
    let mut b_nan = Glb2Builder::new();
    let mut uv_nan = uv.clone();
    uv_nan[0] = [f32::NAN, 0.0];
    let m = add_prim_mesh(&mut b_nan, "box", 0, &p, &n, Some(&uv_nan), Some(&tan), None, None, &idx);
    b_nan.add_node(json!({ "name": "box", "mesh": m }), true);
    let r_nan = verify_glb(&b_nan.build(), Some(&intent), None);
    assert_eq!(r_nan.gate, GateStatus::Fail);
    assert!(r_nan.has_finding_code("INVALID_UV_BUFFER"));

    // Helper for textured material
    let make_textured_builder = || {
        let mut b = Glb2Builder::new();
        b.samplers.push(json!({ "magFilter": 9729, "minFilter": 9987, "wrapS": 10497, "wrapT": 10497 }));
        let img_c = b.add_png_image("color", &encode_solid_rgb_png(8, 8, [180, 180, 180]));
        let tex_c = b.add_texture(img_c, 0);
        b.materials[0] = json!({
            "name": "tex_mat",
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": tex_c },
                "metallicFactor": 0.0,
                "roughnessFactor": 0.6
            }
        });
        b
    };

    // 2. Missing UV on textured prim
    let mut b_no_uv = make_textured_builder();
    let m2 = add_prim_mesh(&mut b_no_uv, "box", 0, &p, &n, None, None, None, None, &idx);
    b_no_uv.add_node(json!({ "name": "box", "mesh": m2 }), true);
    let r_no_uv = verify_glb(&b_no_uv.build(), Some(&intent), None);
    assert_eq!(r_no_uv.gate, GateStatus::Fail);
    assert!(r_no_uv.has_finding_code("MISSING_UV_FOR_TEXTURED_PRIM"));

    // 3. Collapsed UV span on textured prim
    let mut b_col_uv = make_textured_builder();
    let uv_collapsed = vec![[0.5f32, 0.5f32]; p.len()];
    let m3 = add_prim_mesh(&mut b_col_uv, "box", 0, &p, &n, Some(&uv_collapsed), None, None, None, &idx);
    b_col_uv.add_node(json!({ "name": "box", "mesh": m3 }), true);
    let r_col_uv = verify_glb(&b_col_uv.build(), Some(&intent), None);
    assert_eq!(r_col_uv.gate, GateStatus::Fail);
    assert!(r_col_uv.has_finding_code("UV_DEGENERATE_COVERAGE"));
}

#[test]
fn tangent_validation_and_missing_tangent_for_normal_map() {
    let (p, n, uv, tan, idx) = box_with_tangents(0.5, 0.5, 0.5);
    let intent = IntentSpec {
        closed_parts: vec!["box".into()],
        ..Default::default()
    };

    let make_normal_builder = || {
        let mut b = Glb2Builder::new();
        b.samplers.push(json!({ "magFilter": 9729, "minFilter": 9987 }));
        let img_c = b.add_png_image("albedo", &encode_solid_rgb_png(8, 8, [160, 160, 160]));
        let img_n = b.add_png_image("normal", &encode_solid_rgb_png(8, 8, [128, 128, 255]));
        let img_o = b.add_png_image("orm", &encode_solid_rgb_png(8, 8, [230, 140, 0]));
        let tc = b.add_texture(img_c, 0);
        let tn = b.add_texture(img_n, 0);
        let to = b.add_texture(img_o, 0);
        b.materials[0] = json!({
            "name": "pbr_mat",
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": tc },
                "metallicRoughnessTexture": { "index": to }
            },
            "normalTexture": { "index": tn }
        });
        b
    };

    // Missing TANGENT when normalTexture present
    let mut b_miss = make_normal_builder();
    let m0 = add_prim_mesh(&mut b_miss, "box", 0, &p, &n, Some(&uv), None, None, None, &idx);
    b_miss.add_node(json!({ "name": "box", "mesh": m0 }), true);
    let r_miss = verify_glb(&b_miss.build(), Some(&intent), None);
    assert_eq!(r_miss.gate, GateStatus::Fail);
    assert!(r_miss.has_finding_code("MISSING_TANGENT_FOR_NORMAL_MAP"));

    // Non-unit tangent, bad W, and non-orthogonal tangent
    let mut b_bad = make_normal_builder();
    let mut bad_tan = tan.clone();
    bad_tan[0] = [2.0, 0.0, 0.0, 1.0]; // non-unit
    bad_tan[1] = [1.0, 0.0, 0.0, 0.0]; // |w| != 1
    bad_tan[2] = n[2].to_vec().try_into().map(|a: [f32; 3]| [a[0], a[1], a[2], 1.0]).unwrap(); // parallel to N
    let m1 = add_prim_mesh(&mut b_bad, "box", 0, &p, &n, Some(&uv), Some(&bad_tan), None, None, &idx);
    b_bad.add_node(json!({ "name": "box", "mesh": m1 }), true);
    let r_bad = verify_glb(&b_bad.build(), Some(&intent), None);
    assert_eq!(r_bad.gate, GateStatus::Fail);
    assert!(r_bad.has_finding_code("NON_UNIT_TANGENT"));
    assert!(r_bad.has_finding_code("INVALID_TANGENT_W"));
    assert!(r_bad.has_finding_code("NON_ORTHOGONAL_TANGENT"));
}

#[test]
fn embedded_png_validation_and_valid_textured_control() {
    let (p, n, uv, tan, idx) = box_with_tangents(0.5, 0.5, 0.5);
    let intent = IntentSpec {
        closed_parts: vec!["box".into()],
        require_textures: true,
        ..Default::default()
    };

    // Valid control
    let mut b_ok = Glb2Builder::new();
    b_ok.samplers.push(json!({ "magFilter": 9729, "minFilter": 9987 }));
    let ic = b_ok.add_png_image("albedo", &encode_solid_rgb_png(8, 8, [180, 180, 180]));
    let inrm = b_ok.add_png_image("normal", &encode_solid_rgb_png(8, 8, [128, 128, 255]));
    let iorm = b_ok.add_png_image("orm", &encode_solid_rgb_png(8, 8, [230, 140, 255]));
    let tc = b_ok.add_texture(ic, 0);
    let tn = b_ok.add_texture(inrm, 0);
    let to = b_ok.add_texture(iorm, 0);
    b_ok.materials[0] = json!({
        "name": "pbr",
        "pbrMetallicRoughness": {
            "baseColorTexture": { "index": tc },
            "metallicRoughnessTexture": { "index": to }
        },
        "normalTexture": { "index": tn },
        "occlusionTexture": { "index": to }
    });
    let m_ok = add_prim_mesh(&mut b_ok, "box", 0, &p, &n, Some(&uv), Some(&tan), None, None, &idx);
    b_ok.add_node(json!({ "name": "box", "mesh": m_ok }), true);
    let r_ok = verify_glb(&b_ok.build(), Some(&intent), None);
    assert_eq!(r_ok.gate, GateStatus::PassScope, "findings: {:?}", r_ok.findings);
    let w2 = r_ok.wave2_metrics.expect("wave2_metrics should be populated");
    assert_eq!(w2.decoded_png_count, 3);
    assert_eq!(w2.npot_texture_count, 0);
    assert_eq!(w2.tangent_validated_primitives, 1);

    // Corrupt PNG + bad normal map (mean_B == 0.0) + NPOT + aliased color/ORM
    let mut b_bad = Glb2Builder::new();
    b_bad.samplers.push(json!({ "magFilter": 9729, "minFilter": 9987 }));
    let ic_bad = b_bad.add_png_image("corrupt", b"NOT_A_PNG");
    let in_bad = b_bad.add_png_image("bad_norm", &encode_solid_rgb_png(12, 12, [255, 0, 0])); // NPOT + B=0
    let tc2 = b_bad.add_texture(ic_bad, 0);
    let tn2 = b_bad.add_texture(in_bad, 0);
    b_bad.materials[0] = json!({
        "name": "bad_pbr",
        "pbrMetallicRoughness": {
            "baseColorTexture": { "index": tc2 },
            "metallicRoughnessTexture": { "index": tc2 }
        },
        "normalTexture": { "index": tn2 }
    });
    let m_bad = add_prim_mesh(&mut b_bad, "box", 0, &p, &n, Some(&uv), Some(&tan), None, None, &idx);
    b_bad.add_node(json!({ "name": "box", "mesh": m_bad }), true);
    let r_bad = verify_glb(&b_bad.build(), Some(&intent), None);
    assert_eq!(r_bad.gate, GateStatus::Fail);
    assert!(r_bad.has_finding_code("PNG_DECODE_ERROR"));
    assert!(r_bad.has_finding_code("NPOT_TEXTURE"));
    assert!(r_bad.has_finding_code("INVALID_NORMAL_MAP"));
    assert!(r_bad.has_finding_code("ALIASED_COLOR_ORM_IMAGE"));
}

/// Builds a 2-joint skinned vertical bar spanning y in [0, 1.0], x/z in [-0.1, 0.1].
/// Bottom 4 verts bound to joint 0 (base), top 4 verts bound to joint 1 (tip at y=0.5).
fn make_skinned_bar(
    joint_rot_at_mid: [f32; 4],
    joint_scale_at_mid: Option<[f32; 3]>,
    override_joints: Option<Vec<[u16; 4]>>,
    override_weights: Option<Vec<[f32; 4]>>,
    singular_ibm: bool,
    obstacle_x: Option<f32>,
) -> Vec<u8> {
    let (p, n, uv, tan, idx) = box_with_tangents(0.1, 0.5, 0.1);
    // Shift y from [-0.5, 0.5] to [0.0, 1.0]
    let p: Vec<[f32; 3]> = p.into_iter().map(|[x, y, z]| [x, y + 0.5, z]).collect();
    let default_joints: Vec<[u16; 4]> = p
        .iter()
        .map(|&[_x, y, _z]| if y > 0.5 { [1, 0, 0, 0] } else { [0, 0, 0, 0] })
        .collect();
    let default_weights: Vec<[f32; 4]> = vec![[1.0, 0.0, 0.0, 0.0]; p.len()];
    let joints = override_joints.unwrap_or(default_joints);
    let weights = override_weights.unwrap_or(default_weights);

    let mut b = Glb2Builder::new();
    let m_bar = add_prim_mesh(
        &mut b,
        "hose",
        0,
        &p,
        &n,
        Some(&uv),
        Some(&tan),
        Some(&joints),
        Some(&weights),
        &idx,
    );

    // Joint 0 at [0,0,0], Joint 1 child at [0,0.5,0]
    let j1 = b.add_node(json!({ "name": "j1", "translation": [0.0, 0.5, 0.0] }), false);
    let j0 = b.add_node(json!({ "name": "j0", "children": [j1] }), true);

    // IBM for j0 is identity; IBM for j1 translates by [0, -0.5, 0] (unless singular)
    #[rustfmt::skip]
    let ibm0: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0,
        0.0, 1.0, 0.0, 0.0,
        0.0, 0.0, 1.0, 0.0,
        0.0, 0.0, 0.0, 1.0,
    ];
    #[rustfmt::skip]
    let ibm1: [f32; 16] = if singular_ibm {
        [0.0; 16]
    } else {
        [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, -0.5, 0.0, 1.0,
        ]
    };
    let mut ibm_data = Vec::with_capacity(32);
    ibm_data.extend_from_slice(&ibm0);
    ibm_data.extend_from_slice(&ibm1);
    let ibm_acc = b.add_accessor_f32(&ibm_data, "MAT4", 2, None, None);

    b.skins.push(json!({
        "name": "hose_skin",
        "inverseBindMatrices": ibm_acc,
        "skeleton": j0,
        "joints": [j0, j1]
    }));

    b.add_node(json!({ "name": "hose", "mesh": m_bar, "skin": 0 }), true);

    if let Some(ox) = obstacle_x {
        let (po, no, uvo, tano, idxo) = box_with_tangents(0.15, 0.25, 0.15);
        let m_obs = add_prim_mesh(&mut b, "obstacle", 0, &po, &no, Some(&uvo), Some(&tano), None, None, &idxo);
        b.add_node(json!({ "name": "obstacle", "mesh": m_obs, "translation": [ox, 0.5, 0.0] }), true);
    }

    let t_acc = b.add_accessor_f32(&[0.0, 0.5, 1.0], "SCALAR", 3, Some(vec![0.0]), Some(vec![1.0]));
    let r_data = [
        0.0, 0.0, 0.0, 1.0,
        joint_rot_at_mid[0], joint_rot_at_mid[1], joint_rot_at_mid[2], joint_rot_at_mid[3],
        0.0, 0.0, 0.0, 1.0,
    ];
    let r_acc = b.add_accessor_f32(&r_data, "VEC4", 3, None, None);
    let mut samplers = vec![json!({ "input": t_acc, "interpolation": "LINEAR", "output": r_acc })];
    let mut channels = vec![json!({ "sampler": 0, "target": { "node": j1, "path": "rotation" } })];
    if let Some(sc) = joint_scale_at_mid {
        let s_data = [1.0, 1.0, 1.0, sc[0], sc[1], sc[2], 1.0, 1.0, 1.0];
        let s_acc = b.add_accessor_f32(&s_data, "VEC3", 3, None, None);
        samplers.push(json!({ "input": t_acc, "interpolation": "LINEAR", "output": s_acc }));
        channels.push(json!({ "sampler": 1, "target": { "node": j1, "path": "scale" } }));
    }
    b.animations.push(json!({
        "name": "flex",
        "samplers": samplers,
        "channels": channels
    }));

    b.build()
}

#[test]
fn skinning_validation_and_lbs_motion_sweep() {
    // Rotate j1 around Z by -90 deg at t=0.5 so upper tip swings toward +X (0..0.5, y=0.5)
    let half = -std::f32::consts::FRAC_PI_4; // -45 deg => -90 deg rotation
    let rot_neg90z = [0.0, 0.0, half.sin(), half.cos()];

    // 1. Clear LBS swing -> PassScope
    let glb_clear = make_skinned_bar(rot_neg90z, None, None, None, false, Some(1.0));
    let intent_pair = IntentSpec {
        closed_parts: vec!["hose".into(), "obstacle".into()],
        clearance_pairs: vec![ClearancePair {
            a: "hose".into(),
            b: "obstacle".into(),
            min_clearance_m: 0.1,
        }],
        require_skinning: true,
        ..Default::default()
    };
    let r_clear = verify_glb(&glb_clear, Some(&intent_pair), None);
    assert_eq!(r_clear.gate, GateStatus::PassScope, "findings: {:?}", r_clear.findings);
    let w2 = r_clear.wave2_metrics.expect("wave2_metrics");
    assert_eq!(w2.skin_count, 1);
    assert_eq!(w2.joint_count, 2);
    assert_eq!(w2.skinned_primitives, 1);

    // 2. Colliding LBS swing (obstacle at x=0.35, hit as hose swings to x=0.5 at t=0.5)
    let glb_hit = make_skinned_bar(rot_neg90z, None, None, None, false, Some(0.35));
    let r_hit = verify_glb(&glb_hit, Some(&intent_pair), None);
    assert_eq!(r_hit.gate, GateStatus::Fail);
    assert!(
        r_hit.has_finding_code("CLEARANCE_INTERPENETRATION"),
        "LBS sweep must detect deformed collision; got {:?}",
        r_hit.findings
    );

    // 3. Singular IBM rejected
    let glb_ibm = make_skinned_bar([0.0, 0.0, 0.0, 1.0], None, None, None, true, None);
    let intent_hose = IntentSpec {
        closed_parts: vec!["hose".into()],
        require_skinning: true,
        ..Default::default()
    };
    let r_ibm = verify_glb(&glb_ibm, Some(&intent_hose), None);
    assert_eq!(r_ibm.gate, GateStatus::Fail);
    assert!(r_ibm.has_finding_code("SKIN_SINGULAR_IBM"));

    // 4. OOB joint index + unnormalized + negative weights rejected
    let mut bad_j = vec![[0, 0, 0, 0]; 24];
    bad_j[0] = [5, 0, 0, 0];
    let mut bad_w = vec![[1.0, 0.0, 0.0, 0.0]; 24];
    bad_w[1] = [0.2, 0.2, 0.0, 0.0];
    bad_w[2] = [-0.5, 1.5, 0.0, 0.0];
    let glb_bad_attr = make_skinned_bar(
        [0.0, 0.0, 0.0, 1.0],
        None,
        Some(bad_j),
        Some(bad_w),
        false,
        None,
    );
    let r_bad_attr = verify_glb(&glb_bad_attr, Some(&intent_hose), None);
    assert_eq!(r_bad_attr.gate, GateStatus::Fail);
    assert!(r_bad_attr.has_finding_code("SKIN_JOINT_INDEX_OOB"));
    assert!(r_bad_attr.has_finding_code("SKIN_UNNORMALIZED_WEIGHTS"));
    assert!(r_bad_attr.has_finding_code("SKIN_NEGATIVE_WEIGHT"));

    // 5. Collapsed joint scale causes SKIN_DEFORMED_DEGENERATE_TRIANGLES
    let glb_collapse = make_skinned_bar(
        [0.0, 0.0, 0.0, 1.0],
        Some([1e-8, 1e-8, 1e-8]),
        None,
        None,
        false,
        None,
    );
    let r_collapse = verify_glb(&glb_collapse, Some(&intent_hose), None);
    assert_eq!(r_collapse.gate, GateStatus::Fail);
    assert!(r_collapse.has_finding_code("SKIN_DEFORMED_DEGENERATE_TRIANGLES"));
}
