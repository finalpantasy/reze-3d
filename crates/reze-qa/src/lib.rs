mod axial_joint;
pub mod geom;
pub mod glb;
pub mod motion;
pub mod receipt;
pub mod xform;

pub use receipt::{
    sha256_hex, verify_receipt_binding, verify_receipt_binding_reader, inspect_historical_receipt, HistoricalReceipt, Finding, GateStatus, QaMetrics, QaReceipt, Severity,
    Wave2QaMetrics, Wave3QaMetrics,
};
pub use reze_types::IntentSpec;

/// Current QA semantic contract, included in receipts and dependent caches.
pub const QA_CONTRACT_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Independent raw GLB v2 + glTF 2.0 + geometry + transform + motion QA verifier.
/// Has zero dependency on `reze-export`, `reze-geom`, or `reze-scene`.
pub fn verify_glb(
    glb_bytes: &[u8],
    intent: Option<&IntentSpec>,
    intent_raw_bytes: Option<&[u8]>,
) -> QaReceipt {
    verify(glb_bytes, intent, intent_raw_bytes, true)
}

/// The same checks without an intent and without the pass over texture space, which takes
/// minutes on a large model with tiled textures.
pub fn verify_glb_without_uv(glb_bytes: &[u8]) -> QaReceipt {
    verify(glb_bytes, None, None, false)
}

fn verify(
    glb_bytes: &[u8],
    intent: Option<&IntentSpec>,
    intent_raw_bytes: Option<&[u8]>,
    uv: bool,
) -> QaReceipt {
    let glb_hash = sha256_hex(glb_bytes);
    let stripped_intent = intent_raw_bytes.map(|b| b.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(b));
    let intent_hash = match (intent, stripped_intent) {
        (_, Some(bytes)) => Some(sha256_hex(bytes)),
        (Some(spec), None) => serde_json::to_vec(spec).ok().map(|b| sha256_hex(&b)),
        (None, None) => None,
    };
    let coverage_complete = intent.is_some();

    let mut receipt = QaReceipt::new_verification_draft(glb_hash, intent_hash, coverage_complete);

    if intent.is_some_and(|i| *i == IntentSpec::default()) {
        receipt.add_finding(
            Severity::Review,
            "INTENT_EMPTY",
            "intent",
            "IntentSpec declares nothing, so no part, pivot, clearance or clip was checked",
        );
    }
    if intent.is_none() {
        receipt.add_finding(
            Severity::Review,
            "NO_INTENT_SPEC",
            "intent",
            "no IntentSpec provided; closed/open part declarations and clearance pairs not verified",
        );
    }

    let Some(parsed) = glb::parse_glb(glb_bytes, &mut receipt) else {
        receipt.coverage_complete = false;
        return receipt.finish_verification();
    };

    let mut w2 = Wave2QaMetrics::default();
    let decoded_images = geom::inspect_images(&parsed, intent, &mut receipt, &mut w2, uv);
    let meshes = geom::analyze_geometry(&parsed, intent, &mut receipt, &mut w2);
    let mut w3 = Wave3QaMetrics::default();
    let wave3_active = uv && geom::analyze_uv_overlap_and_density(
        &parsed,
        intent,
        &decoded_images,
        &mut receipt,
        &mut w3,
    );
    let xform = xform::analyze_transforms_and_instances(&parsed, intent, &mut receipt);
    if xform::validate_world_numeric(&parsed,&meshes,&xform.rest_world_mats,"rest",&mut receipt) {
        motion::analyze_motion_and_clearance(&parsed, &meshes, &xform, intent, &mut receipt);
        if let Some(i) = intent { axial_joint::analyze_axial_joints(glb_bytes, &parsed, &meshes, &xform, &i.required_axial_joints, &mut receipt); }
    } else {
        receipt.metrics.sampling_disclaimer="rest world numeric validation failed; spatial checks skipped, coverage incomplete".to_string();
    }

    let wave2_active = w2 != Wave2QaMetrics::default()
        || intent.is_some_and(|i| i.require_textures || i.require_skinning);
    if wave2_active {
        receipt.wave2_metrics = Some(w2);
    }
    if wave3_active {
        receipt.wave3_metrics = Some(w3);
    }

    receipt.finish_verification()
}
