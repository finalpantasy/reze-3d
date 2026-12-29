use reze_qa::{verify_glb, GateStatus, IntentSpec};
use serde_json::{json, Value};

fn build_glb(root: Value, bin: &[u8]) -> Vec<u8> {
    let mut j = serde_json::to_vec(&root).unwrap();
    while j.len() % 4 != 0 {
        j.push(b' ');
    }
    let mut b = bin.to_vec();
    while b.len() % 4 != 0 {
        b.push(0);
    }
    let has_bin = !b.is_empty();
    let total = 12 + 8 + j.len() + if has_bin { 8 + b.len() } else { 0 };
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(&0x4654_6C67u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total as u32).to_le_bytes());
    out.extend_from_slice(&(j.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&j);
    if has_bin {
        out.extend_from_slice(&(b.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(&b);
    }
    out
}

fn minimal_tri_with_image(img_bytes: &[u8], mime: &str, basisu: bool) -> Vec<u8> {
    let mut bin = Vec::new();
    let push = |bytes: &[u8], bin: &mut Vec<u8>| -> (usize, usize) {
        while bin.len() % 4 != 0 {
            bin.push(0);
        }
        let off = bin.len();
        bin.extend_from_slice(bytes);
        (off, bytes.len())
    };
    let pos: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let nrm: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
    let uv: [[f32; 2]; 3] = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let idx: [u32; 3] = [0, 1, 2];

    let pos_b: Vec<u8> = pos.iter().flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes())).collect();
    let nrm_b: Vec<u8> = nrm.iter().flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes())).collect();
    let uv_b: Vec<u8> = uv.iter().flat_map(|v| v.iter().flat_map(|f| f.to_le_bytes())).collect();
    let idx_b: Vec<u8> = idx.iter().flat_map(|i| i.to_le_bytes()).collect();

    let (p_off, p_len) = push(&pos_b, &mut bin);
    let (n_off, n_len) = push(&nrm_b, &mut bin);
    let (u_off, u_len) = push(&uv_b, &mut bin);
    let (i_off, i_len) = push(&idx_b, &mut bin);
    let (img_off, img_len) = push(img_bytes, &mut bin);

    let tex = if basisu {
        json!({ "extensions": { "KHR_texture_basisu": { "source": 0 } } })
    } else {
        json!({ "source": 0 })
    };
    let mut root = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "tri", "mesh": 0 }],
        "meshes": [{
            "name": "tri",
            "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2 },
                "indices": 3,
                "material": 0
            }]
        }],
        "materials": [{
            "name": "m",
            "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } }
        }],
        "textures": [tex],
        "images": [{ "name": "img", "bufferView": 4, "mimeType": mime }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0,0.0,0.0], "max": [1.0,1.0,0.0] },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": 3, "type": "VEC2" },
            { "bufferView": 3, "componentType": 5125, "count": 3, "type": "SCALAR" }
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": p_off, "byteLength": p_len },
            { "buffer": 0, "byteOffset": n_off, "byteLength": n_len },
            { "buffer": 0, "byteOffset": u_off, "byteLength": u_len },
            { "buffer": 0, "byteOffset": i_off, "byteLength": i_len },
            { "buffer": 0, "byteOffset": img_off, "byteLength": img_len }
        ],
        "buffers": [{ "byteLength": bin.len() }]
    });
    if basisu {
        root["extensionsUsed"] = json!(["KHR_texture_basisu"]);
    }
    build_glb(root, &bin)
}

#[test]
fn probe_qa_corrupted_ktx2_headers_dfd_and_truncated_mip_levels() {
    let intent = IntentSpec {
        open_parts: vec!["tri".into()],
        require_textures: true,
        require_ktx2: true,
        ..Default::default()
    };

    // 1. Truncated KTX2 (< 80 bytes)
    let ktx_sig = [0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A];
    let mut trunc = ktx_sig.to_vec();
    trunc.extend_from_slice(&[0u8; 20]);
    let r1 = verify_glb(&minimal_tri_with_image(&trunc, "image/ktx2", true), Some(&intent), None);
    assert_eq!(r1.gate, GateStatus::Fail);

    // 2. Huge levelCount (overflow/OOM guard) & out-of-bounds DFD
    let mut huge_levels = vec![0u8; 160];
    huge_levels[0..12].copy_from_slice(&ktx_sig);
    huge_levels[12..16].copy_from_slice(&146u32.to_le_bytes()); // BC7_SRGB
    huge_levels[20..24].copy_from_slice(&16u32.to_le_bytes());
    huge_levels[24..28].copy_from_slice(&16u32.to_le_bytes());
    huge_levels[36..40].copy_from_slice(&1u32.to_le_bytes());
    huge_levels[40..44].copy_from_slice(&0x1000_0000u32.to_le_bytes()); // insane levelCount
    huge_levels[48..52].copy_from_slice(&9999u32.to_le_bytes()); // DFD offset OOB
    huge_levels[52..56].copy_from_slice(&44u32.to_le_bytes());
    let r2 = verify_glb(&minimal_tri_with_image(&huge_levels, "image/ktx2", true), Some(&intent), None);
    assert_eq!(r2.gate, GateStatus::Fail);

    // 3. Valid header + DFD, but truncated mip level payload (byteOffset + byteLength > ktx.len())
    let mut trunc_mip = vec![0u8; 160];
    trunc_mip[0..12].copy_from_slice(&ktx_sig);
    trunc_mip[12..16].copy_from_slice(&146u32.to_le_bytes());
    trunc_mip[20..24].copy_from_slice(&16u32.to_le_bytes());
    trunc_mip[24..28].copy_from_slice(&16u32.to_le_bytes());
    trunc_mip[36..40].copy_from_slice(&1u32.to_le_bytes());
    trunc_mip[40..44].copy_from_slice(&2u32.to_le_bytes()); // 2 levels
    let dfd_off = 80 + 24 * 2;
    trunc_mip[48..52].copy_from_slice(&(dfd_off as u32).to_le_bytes());
    trunc_mip[52..56].copy_from_slice(&28u32.to_le_bytes());
    // level 0 points beyond EOF
    trunc_mip[80..88].copy_from_slice(&140u64.to_le_bytes());
    trunc_mip[88..96].copy_from_slice(&512u64.to_le_bytes());
    trunc_mip[96..104].copy_from_slice(&512u64.to_le_bytes());
    // DFD totalSize=28, basic block ver=2, transfer=2 (sRGB)
    trunc_mip[dfd_off..dfd_off + 4].copy_from_slice(&28u32.to_le_bytes());
    trunc_mip[dfd_off + 8..dfd_off + 10].copy_from_slice(&2u16.to_le_bytes());
    trunc_mip[dfd_off + 10..dfd_off + 12].copy_from_slice(&24u16.to_le_bytes());
    trunc_mip[dfd_off + 14] = 2;
    let r3 = verify_glb(&minimal_tri_with_image(&trunc_mip, "image/ktx2", true), Some(&intent), None);
    assert_eq!(r3.gate, GateStatus::Fail);

    // 4. DFD with totalSize=0 or descriptorBlockSize=0 (infinite-loop / divide-by-zero hazard)
    let mut bad_dfd = trunc_mip;
    bad_dfd[80..88].copy_from_slice(&156u64.to_le_bytes());
    bad_dfd[88..96].copy_from_slice(&4u64.to_le_bytes());
    bad_dfd[96..104].copy_from_slice(&4u64.to_le_bytes());
    bad_dfd[dfd_off..dfd_off + 4].copy_from_slice(&0u32.to_le_bytes());
    bad_dfd[dfd_off + 10..dfd_off + 12].copy_from_slice(&0u16.to_le_bytes());
    let r4 = verify_glb(&minimal_tri_with_image(&bad_dfd, "image/ktx2", true), Some(&intent), None);
    assert_eq!(r4.gate, GateStatus::Fail);

    // 5. vkFormat=0 (Basis Universal UASTC/ETC1S) with supercompressionScheme=0 or truncated sgd
    let mut vk0 = vec![0u8; 160];
    vk0[0..12].copy_from_slice(&ktx_sig);
    vk0[12..16].copy_from_slice(&0u32.to_le_bytes()); // VK_FORMAT_UNDEFINED
    vk0[20..24].copy_from_slice(&16u32.to_le_bytes());
    vk0[24..28].copy_from_slice(&16u32.to_le_bytes());
    vk0[36..40].copy_from_slice(&1u32.to_le_bytes());
    vk0[40..44].copy_from_slice(&5u32.to_le_bytes());
    vk0[44..48].copy_from_slice(&1u32.to_le_bytes()); // BasisLZ supercompression
    let r5 = verify_glb(&minimal_tri_with_image(&vk0, "image/ktx2", true), Some(&intent), None);
    assert_eq!(r5.gate, GateStatus::Fail);
}

#[test]
fn probe_qa_oob_node_skin_and_zero_quat_node_xform() {
    let mut bin = Vec::new();
    let pos: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let nrm: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
    let idx: [u32; 3] = [0, 1, 2];
    for p in pos {
        for f in p {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let n_off = bin.len();
    for n in nrm {
        for f in n {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let i_off = bin.len();
    for i in idx {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let root_oob_skin = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{
            "name": "bad_skin_node",
            "mesh": 0,
            "skin": 99,
            "rotation": [0.0, 0.0, 0.0, 0.0],
            "scale": [0.0, 0.0, 0.0]
        }],
        "meshes": [{
            "name": "m0",
            "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1 },
                "indices": 2
            }]
        }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0,0.0,0.0], "max": [1.0,1.0,0.0] },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5125, "count": 3, "type": "SCALAR" }
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": n_off },
            { "buffer": 0, "byteOffset": n_off, "byteLength": i_off - n_off },
            { "buffer": 0, "byteOffset": i_off, "byteLength": bin.len() - i_off }
        ],
        "buffers": [{ "byteLength": bin.len() }]
    });
    let glb = build_glb(root_oob_skin, &bin);
    let intent = IntentSpec {
        open_parts: vec!["bad_skin_node".into()],
        max_floating_gap_m: Some(0.1),
        ..Default::default()
    };
    let receipt = verify_glb(&glb, Some(&intent), None);
    assert_eq!(receipt.gate, GateStatus::Fail);
}

#[test]
fn probe_qa_oob_node_mesh_nan_weights_and_nan_joint_xforms() {
    // 1. Node referencing an out-of-bounds mesh index must return GateStatus::Fail, NOT panic in motion.rs!
    let mut bin = Vec::new();
    let pos: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let nrm: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
    let idx: [u32; 3] = [0, 1, 2];
    for p in pos {
        for f in p {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let n_off = bin.len();
    for n in nrm {
        for f in n {
            bin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let i_off = bin.len();
    for i in idx {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let root_oob_mesh = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "broken_node", "mesh": 99 }],
        "meshes": [{
            "name": "m0",
            "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1 },
                "indices": 2
            }]
        }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5125, "count": 3, "type": "SCALAR" }
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": n_off },
            { "buffer": 0, "byteOffset": n_off, "byteLength": i_off - n_off },
            { "buffer": 0, "byteOffset": i_off, "byteLength": bin.len() - i_off }
        ],
        "buffers": [{ "byteLength": bin.len() }]
    });
    let glb_oob_mesh = build_glb(root_oob_mesh, &bin);
    let intent_oob = IntentSpec {
        open_parts: vec!["broken_node".into()],
        max_floating_gap_m: Some(0.1),
        ..Default::default()
    };
    let receipt_oob = verify_glb(&glb_oob_mesh, Some(&intent_oob), None);
    assert_eq!(
        receipt_oob.gate,
        GateStatus::Fail,
        "BUG BH-QA-1: OOB node.mesh should yield Fail receipt, not panic"
    );
}

#[test]
fn probe_qa_extreme_weights_and_nan_joint_xforms() {
    // 2. Extreme bone weights (>1.0 sum, negative, OOB joint) & NaN joint translation/rotation
    let mut sbin = Vec::new();
    let spos: [[f32; 3]; 3] = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let snrm: [[f32; 3]; 3] = [[0.0, 0.0, 1.0]; 3];
    let sjoints: [[u16; 4]; 3] = [[0, 0, 0, 0], [5, 0, 0, 0], [0, 0, 0, 0]]; // joint 5 is OOB!
    let swts: [[f32; 4]; 3] = [
        [1.0, 0.0, 0.0, 0.0],
        [5.0, -4.0, 0.0, 0.0], // extreme negative & >1 weight (sum=1.0!)
        [0.0, 0.0, 0.0, 0.0],  // zero weight sum
    ];
    let sidx: [u32; 3] = [0, 1, 2];
    for p in spos {
        for f in p {
            sbin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let sn_off = sbin.len();
    for n in snrm {
        for f in n {
            sbin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let sj_off = sbin.len();
    for j in sjoints {
        for c in j {
            sbin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let sw_off = sbin.len();
    for w in swts {
        for f in w {
            sbin.extend_from_slice(&f.to_le_bytes());
        }
    }
    let si_off = sbin.len();
    for i in sidx {
        sbin.extend_from_slice(&i.to_le_bytes());
    }
    let ibm_off = sbin.len();
    let ident: [f32; 16] = [
        1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
    ];
    for f in ident {
        sbin.extend_from_slice(&f.to_le_bytes());
    }
    let anim_t_off = sbin.len();
    for f in [0.0f32, 1.0f32] {
        sbin.extend_from_slice(&f.to_le_bytes());
    }
    let anim_v_off = sbin.len();
    // NaN/huge translation in animation or zero-quat rotation
    for f in [0.0f32, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0] {
        sbin.extend_from_slice(&f.to_le_bytes());
    }

    let root_skin = json!({
        "asset": { "version": "2.0" },
        "scene": 0,
        "scenes": [{ "nodes": [0, 1] }],
        "nodes": [
            { "name": "skinned", "mesh": 0, "skin": 0 },
            { "name": "j0", "translation": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0, 0.0] }
        ],
        "skins": [{ "joints": [1], "inverseBindMatrices": 5 }],
        "meshes": [{
            "name": "skinned",
            "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1, "JOINTS_0": 2, "WEIGHTS_0": 3 },
                "indices": 4
            }]
        }],
        "animations": [{
            "name": "bad_anim",
            "samplers": [{ "input": 6, "output": 7, "interpolation": "LINEAR" }],
            "channels": [{ "sampler": 0, "target": { "node": 1, "path": "rotation" } }]
        }],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0.0,0.0,0.0], "max": [1.0,1.0,0.0] },
            { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC3" },
            { "bufferView": 2, "componentType": 5123, "count": 3, "type": "VEC4" },
            { "bufferView": 3, "componentType": 5126, "count": 3, "type": "VEC4" },
            { "bufferView": 4, "componentType": 5125, "count": 3, "type": "SCALAR" },
            { "bufferView": 5, "componentType": 5126, "count": 1, "type": "MAT4" },
            { "bufferView": 6, "componentType": 5126, "count": 2, "type": "SCALAR", "min": [0.0], "max": [1.0] },
            { "bufferView": 7, "componentType": 5126, "count": 2, "type": "VEC4" }
        ],
        "bufferViews": [
            { "buffer": 0, "byteOffset": 0, "byteLength": sn_off },
            { "buffer": 0, "byteOffset": sn_off, "byteLength": sj_off - sn_off },
            { "buffer": 0, "byteOffset": sj_off, "byteLength": sw_off - sj_off },
            { "buffer": 0, "byteOffset": sw_off, "byteLength": si_off - sw_off },
            { "buffer": 0, "byteOffset": si_off, "byteLength": ibm_off - si_off },
            { "buffer": 0, "byteOffset": ibm_off, "byteLength": anim_t_off - ibm_off },
            { "buffer": 0, "byteOffset": anim_t_off, "byteLength": anim_v_off - anim_t_off },
            { "buffer": 0, "byteOffset": anim_v_off, "byteLength": sbin.len() - anim_v_off }
        ],
        "buffers": [{ "byteLength": sbin.len() }]
    });
    let glb_skin = build_glb(root_skin, &sbin);
    let intent_skin = IntentSpec {
        open_parts: vec!["skinned".into()],
        require_skinning: true,
        ..Default::default()
    };
    let receipt_skin = verify_glb(&glb_skin, Some(&intent_skin), None);
    assert_eq!(receipt_skin.gate, GateStatus::Fail);
    assert!(receipt_skin.has_finding_code("SKIN_NEGATIVE_WEIGHT"));
    assert!(receipt_skin.has_finding_code("SKIN_UNNORMALIZED_WEIGHTS"));
    assert!(receipt_skin.has_finding_code("SKIN_JOINT_INDEX_OOB"));
}
