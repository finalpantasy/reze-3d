//! What was found, as text and as JSON.

use glam::DVec3;
use serde_json::{json, Value};

#[derive(Clone, Default, Debug)]
pub struct Finding {
    /// crossing, floating, gap, joint, limit, loop, loose, mesh, overlap, shading, unproven
    pub kind: &'static str,
    /// Worth knowing, but not a failure.
    pub warning: bool,
    pub a: String,
    pub b: Option<String>,
    /// None: the rest pose.
    pub clip: Option<String>,
    /// Finding time; a confirmed witness rather than proven onset if time_is_witness.
    pub time: Option<f64>,
    /// Earlier motion is unresolved; this crossing time is only a witness.
    pub time_is_witness: bool,
    pub worst: Option<f64>,
    pub depth_mm: f64,
    pub over_deg: f64,
    pub at: DVec3,
    pub what: String,
    pub fix: String,
}

/// An overlap that `within` let through: information, not a finding.
#[derive(Clone, Debug)]
pub struct Depth {
    pub a: String,
    pub b: String,
    pub depth_mm: f64,
    /// None: the rest pose.
    pub clip: Option<String>,
    pub time: Option<f64>,
    pub at: DVec3,
}

impl Depth {
    pub fn text(&self) -> String {
        let when = match (&self.clip, self.time) {
            (Some(c), Some(t)) => format!("in clip {c} at {t:.2} s"),
            _ => "in the rest pose".into(),
        };
        format!(
            "{} and {} are {} mm deep in each other {when}, near ({}) m. Right only for a pin in its hole; otherwise move them apart",
            self.a, self.b, mm(self.depth_mm, 1), coordinates(self.at)
        )
    }
}

#[derive(Default, Debug)]
pub struct Report {
    pub findings: Vec<Finding>,
    pub allowed: Vec<String>,
    /// How deep parts really overlap where `within` lets them.
    pub depths: Vec<Depth>,
    pub skipped: Vec<String>,
    pub triangles: usize,
    pub moving_parts: usize,
    pub bones: usize,
    pub clips: usize,
    pub pairs: usize,
    pub ms: f64,
}

fn round(x: f64, k: f64) -> f64 {
    (x * k).round() / k + 0.0
}

/// Below a millimeter keep tenths of a micron, including witness
/// coordinates on opposite sides of a thin sheet.
fn depth_mm(x: f64) -> f64 {
    round(x, if x.abs() < 1.0 { 1e4 } else { 1e2 })
}

fn coordinate_m(x: f64) -> f64 {
    round(x, if x.abs() < 0.001 { 1e7 } else { 1e4 })
}

pub(crate) fn mm(x: f64, digits: usize) -> String {
    // A near-zero component of a push can be numerical noise. Keep the
    // regular column precision unless it would discard a measured digit.
    let value = if x.abs() < 1.0 { depth_mm(x) } else { x };
    if value.abs() < 1.0 && round(value, 10f64.powi(digits as i32)) != value {
        value.to_string()
    } else {
        format!("{value:.digits$}")
    }
}

pub(crate) fn dimensions(size_mm: DVec3, digits: usize) -> String {
    size_mm.to_array().map(|x| mm(x, digits)).join(" x ")
}

pub(crate) fn coordinates(at: DVec3) -> String {
    let coords = at.to_array().map(|x| {
        if x != 0.0 && x.abs() < 0.001 {
            coordinate_m(x).to_string()
        } else {
            format!("{:.3}", x + 0.0)
        }
    });
    coords.join(", ")
}

impl Finding {
    fn when(&self) -> String {
        let Some(clip) = &self.clip else { return "in the rest pose".into() };
        match (self.time, self.worst) {
            (Some(t), Some(w)) if self.time_is_witness && (w - t).abs() > 0.005 => format!("in clip {clip} witness at {t:.2} s, worst at {w:.2} s"),
            (Some(t), _) if self.time_is_witness => format!("in clip {clip} witness at {t:.2} s"),
            (Some(t), Some(w)) if (w - t).abs() > 0.005 => format!("in clip {clip} from {t:.2} s, worst at {w:.2} s"),
            (Some(t), _) => format!("in clip {clip} at {t:.2} s"),
            _ => format!("in clip {clip}"),
        }
    }
    pub fn text(&self) -> String {
        format!(
            "{} {}: {}, {}, near ({}) m. Fix: {}.",
            if self.warning { "warning" } else { "ERROR" },
            self.kind,
            self.what,
            self.when(),
            coordinates(self.at),
            self.fix
        )
    }
    pub fn json(&self) -> Value {
        let mut value = json!({
            "kind": self.kind,
            "severity": if self.warning { "warning" } else { "error" },
            "a": self.a,
            "b": self.b,
            "clip": self.clip,
            "time_s": self.time.map(|t| round(t, 1e4)),
            "worst_time_s": self.worst.or(self.time).map(|t| round(t, 1e4)),
            "depth_mm": depth_mm(self.depth_mm),
            "over_deg": round(self.over_deg, 1e2),
            "at": self.at.to_array().map(coordinate_m),
            "message": self.what,
            "fix": self.fix,
        });
        if self.time_is_witness {
            value["time_is_witness"] = json!(true);
        }
        value
    }

    fn compact_json(&self) -> Value {
        let parts = match &self.b {
            Some(b) => json!([self.a, b]),
            None => json!([self.a]),
        };
        let mut value = json!({
            "kind": self.kind,
            "severity": if self.warning { "warning" } else { "error" },
            "parts": parts,
            "at": self.at.to_array().map(coordinate_m),
            "message": self.what,
            "fix": self.fix,
        });
        if let Some(clip) = &self.clip {
            value["clip"] = json!(clip);
        }
        if let Some(t) = self.time {
            value["time_s"] = json!(round(t, 1e4));
        }
        if let Some(w) = self.worst.filter(|&w| Some(w) != self.time) {
            value["worst_time_s"] = json!(round(w, 1e4));
        }
        if self.depth_mm != 0.0 {
            value["depth_mm"] = json!(depth_mm(self.depth_mm));
        }
        if self.over_deg != 0.0 {
            value["over_deg"] = json!(round(self.over_deg, 1e2));
        }
        if self.time_is_witness {
            value["time_is_witness"] = json!(true);
        }
        value
    }
}

impl Report {
    pub fn errors(&self) -> usize {
        self.findings.iter().filter(|f| !f.warning).count()
    }
    /// Findings that leave open whether parts cross. A warning among them is no all-clear.
    pub fn not_proven(&self) -> usize {
        self.findings.iter().filter(|f| f.kind == "unproven").count()
    }
    /// Adds that number to what is told in JSON, when there are any.
    pub fn count_not_proven(&self, told: &mut Value) {
        if self.not_proven() > 0 {
            told["not_proven"] = json!(self.not_proven());
        }
    }
    pub fn text(&self) -> String {
        let mut out: Vec<String> = Vec::new();
        const SHOWN: usize = 40;
        out.extend(self.findings.iter().take(SHOWN).map(Finding::text));
        if self.findings.len() > SHOWN {
            out.push(format!("... and {} more, see --json", self.findings.len() - SHOWN));
        }
        if !self.allowed.is_empty() {
            out.push(format!("allowed contacts, not checked: {}", self.allowed.join("; ")));
        }
        out.extend(self.depths.iter().map(|d| format!("allowed overlap: {}", d.text())));
        out.extend(self.skipped.iter().map(|s| format!("not checked: {s}")));
        let (e, open) = (self.errors(), self.not_proven());
        out.push(format!(
            "check: {}{}, {} warnings; {} triangles, {} moving parts{}, {} clips, {:.0} ms",
            if e > 0 { format!("{e} ERRORS") } else if open > 0 { "no errors".into() } else { "clean".into() },
            if open > 0 { format!(", {open} NOT PROVEN") } else { String::new() },
            self.findings.len() - e,
            self.triangles,
            self.moving_parts,
            if self.bones > 0 { format!(", {} bones", self.bones) } else { String::new() },
            self.clips,
            self.ms
        ));
        out.join("\n")
    }
    pub fn json(&self) -> Value {
        let mut value = json!({
            "ok": self.errors() == 0,
            "errors": self.errors(),
            "warnings": self.findings.len() - self.errors(),
            "findings": self.findings.iter().map(Finding::json).collect::<Vec<_>>(),
            "allowed": self.allowed,
            "allowed_overlaps": self.depths.iter().map(Depth::text).collect::<Vec<_>>(),
            "allowed_depths": self.depths.iter().map(|d| json!({"a": d.a, "b": d.b, "depth_mm": depth_mm(d.depth_mm), "clip": d.clip})).collect::<Vec<_>>(),
            "not_checked": self.skipped,
            "triangles": self.triangles,
            "moving_parts": self.moving_parts,
            "bones": self.bones,
            "clips": self.clips,
            "ms": round(self.ms, 10.0),
        });
        self.count_not_proven(&mut value);
        value
    }

    /// A lean, paginated view of findings for callers that want bounded JSON output.
    /// `offset` in the result is clamped to the number of findings; `next` is the
    /// absolute offset of the next page, or null at the end. Zero requests one
    /// finding so following next always advances.
    pub fn compact(&self, offset: usize, limit: usize) -> Value {
        let total = self.findings.len();
        let errors = self.errors();
        let start = offset.min(total);
        let end = start.saturating_add(limit.max(1)).min(total);
        let findings = self.findings[start..end]
            .iter()
            .map(Finding::compact_json)
            .collect::<Vec<_>>();

        let mut value = json!({
            "ok": errors == 0,
            "errors": errors,
            "warnings": total - errors,
            "total": total,
            "offset": start,
            "next": if end < total { Some(end) } else { None },
            "allowed_count": self.allowed.len(),
            "allowed_overlap_count": self.depths.len(),
            "skipped_count": self.skipped.len(),
            "findings": findings,
        });
        self.count_not_proven(&mut value);
        value
    }
}

#[cfg(test)]
mod tests {
    use super::{Finding, Report};
    use glam::DVec3;
    use serde_json::{json, Value};

    fn flow_finding(kind: &'static str, warning: bool) -> Finding {
        Finding {
            kind,
            warning,
            a: "upper housing with a deliberately descriptive part name".into(),
            b: Some("lower housing with a second descriptive part name".into()),
            clip: Some("fold cycle".into()),
            time: Some(1.23456),
            time_is_witness: true,
            worst: Some(2.34567),
            depth_mm: 3.456,
            over_deg: 4.567,
            at: DVec3::new(0.123456, 0.234567, 0.345678),
            what: "the parts intersect during the motion".into(),
            fix: "increase the clearance between the parts".into(),
        }
    }

    #[test]
    fn tiny_residuals_do_not_change_the_precision_of_a_millimetre_move() {
        let by = [1e-9, -0.999999999, -1e-11].map(|x| super::mm(x, 2));
        assert_eq!(by, ["0.00", "-1.00", "0.00"]);
        assert_eq!(super::mm(-0.0025, 2), "-0.0025");
        assert_eq!(super::mm(0.035, 2), "0.035");
    }

    #[test]
    fn loose_piece_sizes_keep_the_sheet_thickness() {
        let sheet = DVec3::new(20., 10., 0.02499999937);
        assert_eq!(super::dimensions(sheet, 0), "20 x 10 x 0.025");
        assert_eq!(super::dimensions(sheet, 1), "20.0 x 10.0 x 0.025");
        assert_eq!(super::mm(-0.0025, 2), "-0.0025");
        assert_eq!(super::coordinates(DVec3::new(-0., 0.25, 0.0000125)), "0.000, 0.250, 0.0000125");
    }

    #[test]
    fn keep_fine_depths_and_witnesses_in_both_report_formats() {
        let mut f = flow_finding("gap", true);
        f.at = DVec3::new(0.125, -0.0000125, 0.000020);
        f.depth_mm = 0.0025;
        assert!(f.text().contains("near (0.125, -0.0000125, 0.00002) m"), "{}", f.text());
        for answer in [f.json(), f.compact_json()] {
            assert_eq!(answer["at"], json!([0.125, -0.0000125, 0.00002]));
            assert_eq!(answer["depth_mm"], 0.0025);
        }
        let overlap = super::Depth {
            a: "film".into(),
            b: "shim".into(),
            depth_mm: 0.0025,
            clip: None,
            time: None,
            at: f.at,
        };
        assert!(overlap.text().contains("0.0025 mm deep"));
        let report = Report { depths: vec![overlap], ..Report::default() };
        assert_eq!(report.json()["allowed_depths"][0]["depth_mm"], 0.0025);
    }

    #[test]
    fn flow_compact_pages_keep_global_failure_and_scope_counts() {
        let mut report = Report::default();
        report.findings = vec![
            flow_finding("overlap", true),
            flow_finding("crossing", false),
            flow_finding("gap", true),
        ];
        report.allowed.push("hinge pin in bearing".into());
        report.depths.push(super::Depth {
            a: "hinge pin".into(),
            b: "bearing".into(),
            depth_mm: 0.5,
            clip: None,
            time: None,
            at: DVec3::ZERO,
        });
        report.skipped.push("hidden surface was not checked".into());

        let first = report.compact(0, 1);
        assert_eq!(first["ok"], false);
        assert_eq!(first["errors"], 1);
        assert_eq!(first["warnings"], 2);
        assert_eq!(first["total"], 3);
        assert_eq!(first["offset"], 0);
        assert_eq!(first["next"], 1);
        assert_eq!(first["allowed_count"], 1);
        assert_eq!(first["allowed_overlap_count"], 1);
        assert_eq!(first["skipped_count"], 1);
        assert_eq!(first["findings"][0]["severity"], "warning");
        assert_eq!(first["findings"][0]["parts"][0], "upper housing with a deliberately descriptive part name");
        assert_eq!(first["findings"][0]["time_is_witness"], true);
        assert_eq!(first["findings"][0]["message"], "the parts intersect during the motion");
        assert_eq!(first["findings"][0]["fix"], "increase the clearance between the parts");
        assert_eq!(first["findings"][0]["depth_mm"], 3.46);
        assert_eq!(first["findings"][0]["at"], json!([0.1235, 0.2346, 0.3457]));

        let failure = report.compact(1, 1);
        assert_eq!(failure["findings"][0]["severity"], "error");
        assert_eq!(failure["findings"][0]["kind"], "crossing");
        let last = report.compact(2, 8);
        assert_eq!(last["next"], Value::Null);
        assert_eq!(last["findings"].as_array().unwrap().len(), 1);
        let all_kinds = (0..report.findings.len())
            .map(|offset| {
                let page = report.compact(offset, 1);
                assert_eq!(page["errors"], 1);
                assert_eq!(page["skipped_count"], 1);
                page["findings"][0]["kind"].clone()
            })
            .collect::<Vec<_>>();
        assert_eq!(json!(all_kinds), json!(["overlap", "crossing", "gap"]));
    }

    #[test]
    fn a_warning_that_nothing_was_proven_is_not_called_clean() {
        let mut report = Report { findings: vec![flow_finding("gap", true)], ..Default::default() };
        assert!(report.text().contains("\ncheck: clean, 1 warnings;"));
        assert!(report.json().get("not_proven").is_none() && report.compact(0, 9).get("not_proven").is_none());
        report.findings.push(flow_finding("unproven", true));
        assert!(report.text().contains("\ncheck: no errors, 1 NOT PROVEN, 2 warnings;"));
        assert_eq!((&report.json()["not_proven"], &report.json()["errors"]), (&json!(1), &json!(0)));
        assert_eq!(report.compact(0, 1)["not_proven"], 1);
        report.findings.push(flow_finding("crossing", false));
        assert!(report.text().contains("\ncheck: 1 ERRORS, 1 NOT PROVEN, 2 warnings;"));
    }

    #[test]
    fn flow_compact_omits_absent_fields_and_always_advances() {
        let mut report = Report::default();
        report.findings = vec![Finding { kind: "mesh", ..Default::default() }; 2];
        let page = report.compact(0, 0);
        assert_eq!(page["next"], 1);
        for k in ["clip", "time_s", "worst_time_s", "depth_mm", "over_deg"] {
            assert!(page["findings"][0].get(k).is_none());
        }
        assert!(report.compact(0, 2).to_string().len() < report.json().to_string().len());
    }

    #[test]
    fn flow_compact_clamps_offsets_and_saturates_limits() {
        let mut report = Report::default();
        report.findings.push(flow_finding("joint", false));

        let beyond_end = report.compact(usize::MAX, usize::MAX);
        assert_eq!(beyond_end["offset"], 1);
        assert_eq!(beyond_end["next"], Value::Null);
        assert_eq!(beyond_end["findings"], json!([]));

        let large_limit = report.compact(0, usize::MAX);
        assert_eq!(large_limit["offset"], 0);
        assert_eq!(large_limit["next"], Value::Null);
        assert_eq!(large_limit["findings"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn flow_compact_page_serializes_smaller_than_full_report() {
        let mut report = Report::default();
        report.findings = (0..12)
            .map(|index| flow_finding(if index % 2 == 0 { "overlap" } else { "crossing" }, index % 2 == 0))
            .collect();
        report.allowed = vec!["pin in hole".into(), "shaft in bushing".into()];
        report.skipped = vec!["opaque submesh".into(), "unresolved clip".into()];

        let compact_bytes = serde_json::to_vec(&report.compact(4, 2)).unwrap();
        let full_bytes = serde_json::to_vec(&report.json()).unwrap();
        assert!(compact_bytes.len() < full_bytes.len(), "compact={} full={}", compact_bytes.len(), full_bytes.len());
    }

    #[test]
    fn flow_compact_keeps_default_json_shape_unchanged() {
        let mut report = Report::default();
        report.findings.push(flow_finding("loop", true));
        assert_eq!(
            report.json(),
            json!({
                "ok": true,
                "errors": 0,
                "warnings": 1,
                "findings": [report.findings[0].json()],
                "allowed": [],
                "allowed_overlaps": [],
                "allowed_depths": [],
                "not_checked": [],
                "triangles": 0,
                "moving_parts": 0,
                "bones": 0,
                "clips": 0,
                "ms": 0.0,
            })
        );
    }
}
