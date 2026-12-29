use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum GateStatus {
    PassScope,
    Review,
    Fail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Fail,
    Review,
    Info,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    pub id: String,
    pub code: String,
    pub severity: Severity,
    pub subject: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QaMetrics {
    pub node_count: usize,
    pub unique_meshes: usize,
    pub mesh_instances: usize,
    pub instanced_meshes: usize,
    pub duplicate_mesh_defs: usize,
    pub total_triangles: usize,
    pub material_count: usize,
    pub animation_count: usize,
    pub degenerate_triangles: usize,
    pub duplicate_faces: usize,
    pub raw_boundary_edges: usize,
    pub welded_boundary_edges: usize,
    pub non_manifold_edges: usize,
    pub inconsistent_winding_edges: usize,
    pub min_clearance_m: Option<f64>,
    pub closest_pair: Option<String>,
    pub closest_time_s: Option<f64>,
    pub interpenetrations: usize,
    pub pivot_max_drift_m: f64,
    pub fixed_mount_max_drift_m: f64,
    pub dt_s: f64,
    pub refinement_tol_s: f64,
    pub sweep_samples: usize,
    pub sampling_disclaimer: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Wave2QaMetrics {
    pub image_count: usize,
    pub texture_count: usize,
    pub sampler_count: usize,
    pub skin_count: usize,
    pub joint_count: usize,
    pub textured_material_count: usize,
    pub normal_mapped_primitives: usize,
    pub tangent_validated_primitives: usize,
    pub skinned_primitives: usize,
    pub decoded_png_count: usize,
    pub npot_texture_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Wave3QaMetrics {
    pub max_mesh_uv_overlap: f64,
    pub min_texel_density_px_per_m: f64,
    pub median_texel_density_px_per_m: f64,
    pub padding_bad_count: usize,
    pub shared_material_uv_overlap: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QaReceipt {
    pub tool_name: String,
    pub tool_version: String,
    pub gate: GateStatus,
    pub glb_sha256: String,
    pub intent_sha256: Option<String>,
    pub coverage_complete: bool,
    pub findings: Vec<Finding>,
    pub metrics: QaMetrics,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave2_metrics: Option<Wave2QaMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wave3_metrics: Option<Wave3QaMetrics>,
    #[serde(default)]
    pub receipt_digest: String,
    /// Private verify_glb draft mode. Never persisted; deserialization and public
    /// constructors always create an immediately maintained receipt.
    #[serde(skip)]
    defer_finding_digest: bool,
}

pub fn compute_gate(coverage_complete: bool, findings: &[Finding]) -> GateStatus {
    let mut gate = if coverage_complete {
        GateStatus::PassScope
    } else {
        GateStatus::Review
    };
    for f in findings {
        match f.severity {
            Severity::Fail => {
                gate = GateStatus::Fail;
                break;
            }
            Severity::Review => {
                if gate == GateStatus::PassScope {
                    gate = GateStatus::Review;
                }
            }
            Severity::Info => {}
        }
    }
    gate
}

impl QaReceipt {
    pub fn new(glb_sha256: String, intent_sha256: Option<String>, coverage_complete: bool) -> Self {
        let mut r = Self::blank(glb_sha256, intent_sha256, coverage_complete);
        r.recompute_gate();
        r
    }

    fn blank(glb_sha256: String, intent_sha256: Option<String>, coverage_complete: bool) -> Self {
        Self {
            tool_name: "reze-qa".to_string(),
            tool_version: crate::QA_CONTRACT_VERSION.to_owned(),
            gate: if coverage_complete {
                GateStatus::PassScope
            } else {
                GateStatus::Review
            },
            glb_sha256,
            intent_sha256,
            coverage_complete,
            findings: Vec::new(),
            metrics: QaMetrics::default(),
            wave2_metrics: None,
            wave3_metrics: None,
            receipt_digest: String::new(),
            defer_finding_digest: false,
        }
    }

    /// Only verify_glb may create this draft. Findings and the monotonic gate are
    /// maintained, but digest stays empty until finish_verification consumes it.
    pub(crate) fn new_verification_draft(glb_sha256: String, intent_sha256: Option<String>, coverage_complete: bool) -> Self {
        let mut r = Self::blank(glb_sha256, intent_sha256, coverage_complete);
        r.defer_finding_digest = true;
        r
    }

    /// The single exit operation used for both early parse failure and normal
    /// completion. Recompute from authoritative fields; no incremental SHA state.
    pub(crate) fn finish_verification(mut self) -> Self {
        self.defer_finding_digest = false;
        self.recompute_gate();
        self
    }

    pub fn add_finding(
        &mut self,
        severity: Severity,
        code: impl Into<String>,
        subject: impl Into<String>,
        message: impl Into<String>,
    ) {
        let idx = self.findings.len() + 1;
        let id = format!("F-{idx:03}");
        self.findings.push(Finding {
            id,
            code: code.into(),
            severity,
            subject: subject.into(),
            message: message.into(),
        });
        if self.defer_finding_digest {
            // The private verification pipeline only appends findings and may
            // monotonically lose coverage. Keep gate current in O(1) while
            // refusing to present a stale digest as valid. At the single finish
            // operation gate and digest are recalculated from complete fields.
            let finding_gate = match severity {
                Severity::Fail => GateStatus::Fail,
                Severity::Review => GateStatus::Review,
                Severity::Info => GateStatus::PassScope,
            };
            let coverage_gate = if self.coverage_complete { GateStatus::PassScope } else { GateStatus::Review };
            self.gate = self.gate.max(finding_gate).max(coverage_gate);
            self.receipt_digest.clear();
        } else {
            self.recompute_gate();
        }
    }

    pub fn compute_receipt_digest(&self) -> String {
        self.compute_receipt_digest_with(&self.metrics, self.wave3_metrics.as_ref())
    }

    fn compute_receipt_digest_prefix_bytes(&self, metrics: &QaMetrics) -> Vec<u8> {
        let mut buf = serde_json::to_vec(&(
            &self.tool_name,
            &self.tool_version,
            self.gate,
            &self.glb_sha256,
            &self.intent_sha256,
            self.coverage_complete,
            &self.findings,
            metrics,
            &self.wave2_metrics,
        ))
        .expect("serialize receipt digest prefix");
        // Replace closing `]` with `,` so appending `<w3>]` matches the 10-tuple serialization byte-for-byte.
        debug_assert_eq!(buf.last().copied(), Some(b']'));
        if let Some(last) = buf.last_mut() {
            *last = b',';
        }
        buf
    }

    fn compute_receipt_digest_with(
        &self,
        metrics: &QaMetrics,
        wave3: Option<&Wave3QaMetrics>,
    ) -> String {
        let payload = match (&self.wave2_metrics, wave3) {
            (w2_opt, Some(w3)) => serde_json::to_vec(&(
                &self.tool_name,
                &self.tool_version,
                self.gate,
                &self.glb_sha256,
                &self.intent_sha256,
                self.coverage_complete,
                &self.findings,
                metrics,
                w2_opt,
                w3,
            ))
            .expect("serialize receipt digest payload"),
            (Some(w2), None) => serde_json::to_vec(&(
                &self.tool_name,
                &self.tool_version,
                self.gate,
                &self.glb_sha256,
                &self.intent_sha256,
                self.coverage_complete,
                &self.findings,
                metrics,
                w2,
            ))
            .expect("serialize receipt digest payload"),
            (None, None) => serde_json::to_vec(&(
                &self.tool_name,
                &self.tool_version,
                self.gate,
                &self.glb_sha256,
                &self.intent_sha256,
                self.coverage_complete,
                &self.findings,
                metrics,
            ))
            .expect("serialize receipt digest payload"),
        };
        sha256_hex(&payload)
    }

    /// Checks `receipt_digest`, allowing a +/- 1 ULP deserialization rounding
    /// tolerance on `QaMetrics` and `Wave3QaMetrics` `f64` fields when parsed
    /// via `serde_json` without `float_roundtrip`.
    pub fn verify_digest_matching(&self) -> bool {
        if self.receipt_digest.is_empty() {
            return false;
        }
        if self.compute_receipt_digest() == self.receipt_digest {
            return true;
        }
        fn ulp_cands(v: f64) -> [Option<f64>; 3] {
            if v == 0.0 || !v.is_finite() {
                [Some(v), None, None]
            } else {
                [
                    Some(v),
                    Some(f64::from_bits(v.to_bits().saturating_sub(1))),
                    Some(f64::from_bits(v.to_bits().saturating_add(1))),
                ]
            }
        }
        fn opt_ulp_cands(opt: Option<f64>) -> [Option<Option<f64>>; 3] {
            match opt {
                None => [Some(None), None, None],
                Some(v) => {
                    let c = ulp_cands(v);
                    [c[0].map(Some), c[1].map(Some), c[2].map(Some)]
                }
            }
        }

        let w3_cands: Vec<Wave3QaMetrics> = if let Some(ref w3) = self.wave3_metrics {
            let c_mo = ulp_cands(w3.max_mesh_uv_overlap);
            let c_min = ulp_cands(w3.min_texel_density_px_per_m);
            let c_med = ulp_cands(w3.median_texel_density_px_per_m);
            let c_sh = ulp_cands(w3.shared_material_uv_overlap);
            let mut out = Vec::with_capacity(81);
            let mut w = w3.clone();
            for mo in c_mo.into_iter().flatten() {
                w.max_mesh_uv_overlap = mo;
                for mn in c_min.into_iter().flatten() {
                    w.min_texel_density_px_per_m = mn;
                    for md in c_med.into_iter().flatten() {
                        w.median_texel_density_px_per_m = md;
                        for sh in c_sh.into_iter().flatten() {
                            w.shared_material_uv_overlap = sh;
                            out.push(w.clone());
                        }
                    }
                }
            }
            out
        } else {
            Vec::new()
        };

        // Fast path: Wave3 ULP rounding only (metrics unchanged)
        if !w3_cands.is_empty() {
            for w3 in &w3_cands {
                if self.compute_receipt_digest_with(&self.metrics, Some(w3)) == self.receipt_digest
                {
                    return true;
                }
            }
        }

        let c_mc = opt_ulp_cands(self.metrics.min_clearance_m);
        let c_ct = opt_ulp_cands(self.metrics.closest_time_s);
        let c_pd = ulp_cands(self.metrics.pivot_max_drift_m);
        let c_fd = ulp_cands(self.metrics.fixed_mount_max_drift_m);
        let c_dt = ulp_cands(self.metrics.dt_s);
        let c_rt = ulp_cands(self.metrics.refinement_tol_s);

        let w3_serialized: Vec<Vec<u8>> = w3_cands
            .iter()
            .map(|w3| serde_json::to_vec(w3).expect("serialize wave3 candidate"))
            .collect();
        let expected_digest_bytes: Option<[u8; 32]> = if self.receipt_digest.len() == 64 {
            let mut arr = [0u8; 32];
            let mut ok = true;
            for (i, byte) in arr.iter_mut().enumerate() {
                if let Ok(b) = u8::from_str_radix(&self.receipt_digest[i * 2..i * 2 + 2], 16) {
                    *byte = b;
                } else {
                    ok = false;
                    break;
                }
            }
            if ok {
                Some(arr)
            } else {
                None
            }
        } else {
            None
        };

        let mut m = self.metrics.clone();
        for mc in c_mc.into_iter().flatten() {
            m.min_clearance_m = mc;
            for ct in c_ct.into_iter().flatten() {
                m.closest_time_s = ct;
                for pd in c_pd.into_iter().flatten() {
                    m.pivot_max_drift_m = pd;
                    for fd in c_fd.into_iter().flatten() {
                        m.fixed_mount_max_drift_m = fd;
                        for dt in c_dt.into_iter().flatten() {
                            m.dt_s = dt;
                            for rt in c_rt.into_iter().flatten() {
                                m.refinement_tol_s = rt;
                                if w3_serialized.is_empty() {
                                    if self.compute_receipt_digest_with(&m, None)
                                        == self.receipt_digest
                                    {
                                        return true;
                                    }
                                } else if let Some(exp) = expected_digest_bytes {
                                    let prefix = self.compute_receipt_digest_prefix_bytes(&m);
                                    let mut base = Sha256::new();
                                    base.update(&prefix);
                                    for w3_bytes in &w3_serialized {
                                        let mut h = base.clone();
                                        h.update(w3_bytes);
                                        h.update(b"]");
                                        if h.finalize().as_slice() == exp {
                                            return true;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        false
    }

    pub fn recompute_gate(&mut self) {
        self.gate = compute_gate(self.coverage_complete, &self.findings);
        self.receipt_digest = self.compute_receipt_digest();
    }

    pub fn has_finding_code(&self, code: &str) -> bool {
        self.findings.iter().any(|f| f.code == code)
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Validates a persisted receipt against the current QA contract and exact GLB/Intent bytes.
/// Missing, stale, incomplete, inconsistent, or tampered receipts fail closed.
pub fn verify_receipt_binding(
    receipt: Option<&QaReceipt>,
    glb_bytes: &[u8],
    intent_bytes: Option<&[u8]>,
) -> GateStatus {
    let Some(r) = receipt else { return GateStatus::Fail; };
    if r.tool_name != "reze-qa" || r.tool_version != crate::QA_CONTRACT_VERSION
        || !r.coverage_complete || !binding_contents_match(r, glb_bytes, intent_bytes) {
        return GateStatus::Fail;
    }
    r.gate
}

/// Verify binding without allocating a whole GLB. The reader must supply the
/// exact artifact bytes; an I/O failure cannot authorize an output.
pub fn verify_receipt_binding_reader(
    receipt: Option<&QaReceipt>,
    mut glb: impl std::io::Read,
    intent_bytes: Option<&[u8]>,
) -> std::io::Result<GateStatus> {
    let Some(r) = receipt else { return Ok(GateStatus::Fail); };
    if r.tool_name != "reze-qa" || r.tool_version != crate::QA_CONTRACT_VERSION
        || !r.coverage_complete {
        return Ok(GateStatus::Fail);
    }
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        match glb.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buffer[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    let digest = format!("{:x}", hasher.finalize());
    Ok(if binding_contents_match_sha(r, &digest, intent_bytes) { r.gate } else { GateStatus::Fail })
}

/// Historical integrity/readability is not current QA authorization.
/// Only an explicitly recognized previous contract may be inspected here.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HistoricalReceipt {
    pub recorded_tool_version: String,
    pub recorded_gate: GateStatus,
    pub coverage_complete: bool,
    pub historical_binding_valid: bool,
    pub authorized: bool,
    pub current_gate: Option<GateStatus>,
}

pub fn inspect_historical_receipt(
    receipt: Option<&QaReceipt>,
    glb_bytes: &[u8],
    intent_bytes: Option<&[u8]>,
) -> Option<HistoricalReceipt> {
    let r = receipt?;
    if r.tool_name != "reze-qa" || !matches!(r.tool_version.as_str(), "0.1.0" | "0.1.1" | "0.1.2")
        || !binding_contents_match(r, glb_bytes, intent_bytes) {
        return None;
    }
    Some(HistoricalReceipt {
        recorded_tool_version: r.tool_version.clone(),
        recorded_gate: r.gate,
        coverage_complete: r.coverage_complete,
        historical_binding_valid: true,
        authorized: false,
        current_gate: None,
    })
}

fn binding_contents_match(r: &QaReceipt, glb_bytes: &[u8], intent_bytes: Option<&[u8]>) -> bool {
    binding_contents_match_sha(r, &sha256_hex(glb_bytes), intent_bytes)
}

fn binding_contents_match_sha(r: &QaReceipt, actual_sha: &str, intent_bytes: Option<&[u8]>) -> bool {
    if r.glb_sha256 != actual_sha || r.intent_sha256 != intent_bytes.map(sha256_hex) {
        return false;
    }
    if r.gate != compute_gate(r.coverage_complete, &r.findings) || !r.verify_digest_matching() {
        return false;
    }
    if r.gate == GateStatus::PassScope
        && (r.metrics.interpenetrations > 0
            || r.metrics.degenerate_triangles > 0
            || r.metrics.non_manifold_edges > 0
            || r.metrics.inconsistent_winding_edges > 0
            || r.metrics.duplicate_faces > 0) {
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_integrity_is_not_current_authorization() {
        let glb = b"actual-bound-fixture";
        let intent = b"{}";
        assert_eq!(crate::QA_CONTRACT_VERSION, "0.1.3");
        for version in ["0.1.0", "0.1.1", "0.1.2"] {
            let mut old = QaReceipt::new(sha256_hex(glb), Some(sha256_hex(intent)), true);
            old.tool_version = version.into();
            old.recompute_gate();
            assert_eq!(verify_receipt_binding(Some(&old), glb, Some(intent)), GateStatus::Fail);
            assert_eq!(verify_receipt_binding_reader(Some(&old), &glb[..], Some(intent)).unwrap(), GateStatus::Fail);
            let historical = inspect_historical_receipt(Some(&old), glb, Some(intent)).unwrap();
            assert_eq!(historical.recorded_tool_version,version);
            assert_eq!(historical.recorded_gate, GateStatus::PassScope);
            assert!(historical.historical_binding_valid && !historical.authorized && historical.current_gate.is_none());
            assert!(inspect_historical_receipt(Some(&old), b"changed", Some(intent)).is_none());
            assert!(inspect_historical_receipt(Some(&old), glb, Some(b"changed")).is_none());
            let mut bad = old.clone();
            bad.receipt_digest = "abc".into();
            assert!(inspect_historical_receipt(Some(&bad), glb, Some(intent)).is_none());
            bad = old.clone();
            bad.coverage_complete=false;
            bad.recompute_gate();
            let historical=inspect_historical_receipt(Some(&bad),glb,Some(intent)).unwrap();
            assert!(!historical.coverage_complete && !historical.authorized);
            assert_eq!(historical.recorded_gate,GateStatus::Review);
            for invalid in ["unknown","0.1.4"] {
                bad=old.clone();
                bad.tool_version=invalid.into();
                bad.recompute_gate();
                assert!(inspect_historical_receipt(Some(&bad),glb,Some(intent)).is_none());
            }
        }
        let current = QaReceipt::new(sha256_hex(glb), Some(sha256_hex(intent)), true);
        assert_eq!(current.tool_version, crate::QA_CONTRACT_VERSION);
        assert_eq!(verify_receipt_binding(Some(&current), glb, Some(intent)), GateStatus::PassScope);
        assert!(inspect_historical_receipt(Some(&current), glb, Some(intent)).is_none());
    }

    #[test]
    fn wave3_metrics_1ulp_roundtrip_passes_and_tampering_fails_closed() {
        let glb = b"fake-glb-bytes";
        let intent = b"{}";
        let mut r = QaReceipt::new(sha256_hex(glb), Some(sha256_hex(intent)), true);
        r.metrics.min_clearance_m = Some(0.0006500000000000001);
        r.metrics.dt_s = 0.03;
        r.metrics.refinement_tol_s = 0.001;
        r.wave2_metrics = Some(Wave2QaMetrics {
            image_count: 3,
            texture_count: 3,
            sampler_count: 1,
            ..Default::default()
        });
        r.wave3_metrics = Some(Wave3QaMetrics {
            max_mesh_uv_overlap: 0.0012345678901234567,
            min_texel_density_px_per_m: 312.8472910482719,
            median_texel_density_px_per_m: 1024.1234567890123,
            padding_bad_count: 0,
            shared_material_uv_overlap: 0.0005,
        });
        r.recompute_gate();
        assert!(r.verify_digest_matching());
        assert_eq!(
            verify_receipt_binding(Some(&r), glb, Some(intent)),
            GateStatus::PassScope
        );

        // Simulate +/- 1 ULP deserialization drift on wave3_metrics alone
        let mut r_w3_ulp = r.clone();
        let w3 = r_w3_ulp.wave3_metrics.as_mut().unwrap();
        w3.min_texel_density_px_per_m =
            f64::from_bits(w3.min_texel_density_px_per_m.to_bits() + 1);
        w3.median_texel_density_px_per_m =
            f64::from_bits(w3.median_texel_density_px_per_m.to_bits() - 1);
        assert_ne!(r_w3_ulp.compute_receipt_digest(), r_w3_ulp.receipt_digest);
        assert!(r_w3_ulp.verify_digest_matching());
        assert_eq!(
            verify_receipt_binding(Some(&r_w3_ulp), glb, Some(intent)),
            GateStatus::PassScope
        );

        // Simulate simultaneous +/- 1 ULP drift on BOTH QaMetrics and Wave3QaMetrics
        let mut r_both_ulp = r_w3_ulp.clone();
        r_both_ulp.metrics.min_clearance_m = r_both_ulp
            .metrics
            .min_clearance_m
            .map(|v| f64::from_bits(v.to_bits() - 1));
        r_both_ulp.metrics.dt_s = f64::from_bits(r_both_ulp.metrics.dt_s.to_bits() + 1);
        assert!(r_both_ulp.verify_digest_matching());
        assert_eq!(
            verify_receipt_binding(Some(&r_both_ulp), glb, Some(intent)),
            GateStatus::PassScope
        );

        // Semantic tamper (+0.001 on wave3_metrics) MUST fail closed
        let mut tampered_w3 = r.clone();
        tampered_w3
            .wave3_metrics
            .as_mut()
            .unwrap()
            .min_texel_density_px_per_m += 0.001;
        assert!(!tampered_w3.verify_digest_matching());
        assert_eq!(
            verify_receipt_binding(Some(&tampered_w3), glb, Some(intent)),
            GateStatus::Fail
        );

        // Tampered gate or findings MUST fail closed
        let mut tampered_gate = r.clone();
        tampered_gate.gate = GateStatus::Review;
        assert!(!tampered_gate.verify_digest_matching());
        assert_eq!(
            verify_receipt_binding(Some(&tampered_gate), glb, Some(intent)),
            GateStatus::Fail
        );

        let mut tampered_finding = r.clone();
        tampered_finding.add_finding(Severity::Info, "X", "subj", "msg");
        tampered_finding.receipt_digest = r.receipt_digest.clone();
        assert!(!tampered_finding.verify_digest_matching());
        assert_eq!(
            verify_receipt_binding(Some(&tampered_finding), glb, Some(intent)),
            GateStatus::Fail
        );
    }
}

#[cfg(test)]
mod deferred_verification_digest_tests {
    use super::*;

    #[test]
    fn draft_finalization_is_identical_to_immediate_path() {
        let mut a = QaReceipt::new("glb".into(), Some("intent".into()), true);
        let mut b = QaReceipt::new_verification_draft("glb".into(), Some("intent".into()), true);
        assert!(!a.receipt_digest.is_empty());
        assert!(b.receipt_digest.is_empty());
        for i in 0..200 {
            // Coverage in verify_glb can only decrease.
            if i == 17 { a.coverage_complete=false; b.coverage_complete=false; }
            let s=if i==70{Severity::Fail}else if i==30{Severity::Review}else{Severity::Info};
            let message=format!("finding {i}");
            a.add_finding(s,"code","mesh",message.clone());
            b.add_finding(s,"code","mesh",message);
            assert_eq!(a.gate,b.gate);
            assert!(a.verify_digest_matching());
            assert!(b.receipt_digest.is_empty()&&!b.verify_digest_matching());
        }
        a.metrics.node_count=1000;
        b.metrics.node_count=1000;
        a.wave3_metrics=Some(Wave3QaMetrics{shared_material_uv_overlap:0.75,..Default::default()});
        b.wave3_metrics=a.wave3_metrics.clone();
        a.recompute_gate();
        let mut b=b.finish_verification();
        assert_eq!(a,b);
        assert!(b.verify_digest_matching());
        assert_eq!(serde_json::to_vec(&a).unwrap(),serde_json::to_vec(&b).unwrap());
        // The finalized receipt has the normal public immediate-add semantics.
        b.add_finding(Severity::Review,"after","finish","not deferred");
        assert!(b.verify_digest_matching());
    }
    #[test]
    fn deserialize_and_legacy_empty_digest_still_update_immediately() {
        let r=QaReceipt::new("glb".into(),None,true);
        let mut v=serde_json::to_value(&r).unwrap();
        assert!(v.get("defer_finding_digest").is_none());
        v.as_object_mut().unwrap().remove("receipt_digest");
        let mut r:QaReceipt=serde_json::from_value(v).unwrap();
        assert!(r.receipt_digest.is_empty());
        r.add_finding(Severity::Fail,"new","mesh","immediate");
        assert_eq!(r.gate,GateStatus::Fail);
        assert!(r.verify_digest_matching());
        let mut tampered=r.clone();tampered.findings[0].message+=" altered";
        assert!(!tampered.verify_digest_matching());
    }
    #[test]
    fn malformed_glb_early_exit_is_finalized() {
        let mut r=crate::verify_glb(b"not a GLB",None,None);
        assert_eq!(r.gate,GateStatus::Fail);
        assert!(!r.coverage_complete);
        assert!(!r.defer_finding_digest&&r.verify_digest_matching());
        r.add_finding(Severity::Info,"more","test","immediately valid after early return");
        assert!(r.verify_digest_matching());
    }
}
