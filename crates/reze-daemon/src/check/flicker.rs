//! The same visible coincident-face findings as MCP check, separate from the
//! physical check's findings, tolerances, status and exit code.
use reze_eyes::{look, scene};
use reze_mcp::Spot;
use reze_script::diag::Given;
use serde_json::{json, Value};

pub(super) struct Source<'a> {
    pub source: &'a str,
    pub given: Given<'a>,
    pub detail: Option<f64>,
}

const TRACE_LIMIT: usize = 200; // same cap on expensive source tracing as MCP

pub(crate) struct Report {
    issues: Vec<Value>,
    reason: Option<String>,
}

impl Report {
    fn not_checked(reason: String) -> Self {
        Self { issues: Vec::new(), reason: Some(reason) }
    }

    pub(crate) fn summary(&self) -> Value {
        let status = if self.reason.is_some() {
            "not_checked"
        } else if self.issues.is_empty() {
            "clean"
        } else {
            "warning"
        };
        json!({"status":status, "count":self.issues.len(), "reason":self.reason})
    }

    pub(crate) fn json(&self) -> Value {
        let mut out = self.summary();
        out["issues"] = json!(self.issues);
        out
    }

    pub(super) fn text(&self) -> String {
        if let Some(reason) = &self.reason {
            return format!("flicker: not checked: {reason}");
        }
        if self.issues.is_empty() {
            return "flicker: none serious".into();
        }
        let mut lines = vec![format!("flicker: {} warnings (rest pose)", self.issues.len())];
        for i in self.issues.iter().take(40) {
            let source = i["source_names"].as_array().unwrap();
            let prefix = if source.is_empty() {
                String::new()
            } else if source.len() == 1 {
                format!("both in {}: ", source[0].as_str().unwrap())
            } else {
                format!("{}: ", source.iter().map(|s| s.as_str().unwrap()).collect::<Vec<_>>().join(" and "))
            };
            let hint = match i["source_status"].as_str() {
                Some("not_checked") => " (source lines not established; see --json)",
                _ => "",
            };
            lines.push(format!("  warning flicker: {prefix}{}{hint}. Fix: {}.", i["message"].as_str().unwrap(), i["fix"].as_str().unwrap()));
        }
        if self.issues.len() > 40 {
            lines.push(format!("  ... and {} more, see --json", self.issues.len() - 40));
        }
        lines.join("\n")
    }
}

// Eyes reads ordinary nodes, not GPU instance arrays or the physical check's
// alternate-node LOD selection. The physical loader has already validated
// the GLB; only inspect the JSON chunk, never the binary geometry or textures.
// Leave unused extensions harmless; actual node declarations are the issue.
fn raw_supported(bytes: &[u8]) -> Result<(), String> {
    let header = bytes.get(..20).ok_or("missing GLB JSON header")?;
    if &header[..8] != b"glTF\x02\0\0\0" || &header[16..20] != b"JSON" {
        return Err("unrecognized GLB JSON header".into());
    }
    let size = u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize;
    let end = 20usize.checked_add(size).ok_or("GLB JSON length overflow")?;
    let payload = bytes.get(20..end).ok_or("GLB JSON extends past input")?;
    #[derive(serde::Deserialize)]
    struct Node {
        #[serde(default)]
        extensions: Option<serde_json::Map<String, Value>>,
    }
    #[derive(serde::Deserialize)]
    struct Root {
        #[serde(default)]
        nodes: Vec<Node>,
    }
    let root: Root = serde_json::from_slice(payload).map_err(|e| format!("cannot inspect GLB node extensions: {e}"))?;
    for extension in ["EXT_mesh_gpu_instancing", "MSFT_lod"] {
        if root.nodes.iter().any(|n| n.extensions.as_ref().is_some_and(|e| e.contains_key(extension))) {
            return Err(format!("Eyes does not represent {extension} nodes for this check; use a plain full-detail GLB"));
        }
    }
    Ok(())
}

pub(super) fn check(bytes: &[u8], source: Option<Source<'_>>) -> Report {
    // Scripts are already exported without packing/LOD by check::plain.
    if source.is_none() {
        if let Err(reason) = raw_supported(bytes) {
            return Report::not_checked(reason);
        }
    }
    let m = match scene::from_bytes(bytes) {
        Ok(m) => m,
        Err(reason) => return Report::not_checked(reason),
    };
    // Failed base-color decode changes the same-plain-color seriousness
    // decision. Do not silently turn that uncertainty into a clean result.
    if let Some(reason) = m.notes.iter().find(|n| n.starts_with("a color texture could not be read")) {
        return Report::not_checked(reason.clone());
    }
    let found: Vec<_> = look::same_place(&m).into_iter()
        .filter(|i| i.weight >= look::SERIOUS).collect();
    if found.is_empty() {
        return Report { issues: Vec::new(), reason: None };
    }

    let of = |p: u32| {
        let p = &m.pieces[p as usize];
        (m.parts[p.part as usize].name.clone(), m.mats[p.mat as usize].name.clone())
    };
    let trace = source.as_ref().map(|s| {
        let commands = reze_script::marked(s.source, s.given, s.detail);
        let spots: Vec<Spot> = found.iter().take(TRACE_LIMIT)
            .map(|i| Spot { at: i.at, dir: i.dir, of: i.pieces.iter().map(|p| of(*p)).collect() })
            .collect();
        reze_mcp::whose(s.source, &commands, s.given.1, &spots, (m.size * 2e-4).max(2e-4))
    });
    let issues = found.into_iter().enumerate().map(|(k, i)| {
        let names = trace.as_ref().and_then(|t| t.get(k));
        let (source_status, source_reason) = match (source.is_some(), names) {
            (false, _) => ("no_source", Some("GLB has no script source")),
            (true, None) => ("not_checked", Some("source tracing limit reached")),
            (true, Some(n)) if n.is_empty() => ("not_checked", Some("could not establish both source lines at this witness")),
            _ => ("traced", None),
        };
        json!({
            "kind": i.kind,
            "severity": "warning",
            "parts": i.pieces.iter().map(|&p| m.piece_name(p)).collect::<Vec<_>>(),
            "source_names": names.cloned().unwrap_or_default(),
            "source_status": source_status,
            "source_reason": source_reason,
            "message": i.text,
            "at": i.at.to_array(),
            "weight": i.weight,
            "fix": "move one of the two 2 mm, or cut it away where the other one is",
        })
    }).collect();
    Report { issues, reason: None }
}
