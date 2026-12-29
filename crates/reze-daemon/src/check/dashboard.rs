//! A single local file. Nothing is fetched, served or executed from the model.
use reze_check::Report;
use std::path::Path;

const HEAD: &str = concat!(
    r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
<title>Reze · Model check</title><style>"#,
    include_str!("style.css"), "\n", include_str!("summary.css"), "\n",
    include_str!("list.css"), "\n", include_str!("detail.css"),
    "</style></head><body><noscript>Enable JavaScript for the local report, or run reze check in a terminal.</noscript>",
    include_str!("layout.html"),
    r#"<script type="application/json" id="data">"#,
);
const END: &str = concat!(
    "</script><script>\n",
    include_str!("summary.js"), "\n;\n", include_str!("list.js"), "\n;\n",
    include_str!("detail.js"), "\n;\n", include_str!("nav.js"),
    "\n</script></body></html>\n",
);

fn page(file: &str, report: &Report, measured: Option<&reze_mcp::expect::Report>) -> String {
    let mut data = report.json();
    super::expectations(&mut data, measured, super::Details::All);
    // Keep paths local to the caller. Escaping '<' prevents any input from
    // ending the JSON script block, including mixed-case closing tags.
    let name = Path::new(file).file_name().and_then(|n| n.to_str()).unwrap_or("Model");
    let mut out = String::with_capacity(HEAD.len() + END.len() + 1024);
    out.push_str(HEAD);
    out.push_str(r#"{"file":"#);
    out.push_str(&serde_json::Value::from(name).to_string().replace('<', "\\u003c"));
    out.push_str(r#","report":"#);
    out.push_str(&data.to_string().replace('<', "\\u003c"));
    out.push('}');
    out.push_str(END);
    out
}

pub(super) fn write(path: &str, file: &str, report: &Report, measured: Option<&reze_mcp::expect::Report>) -> Result<(), String> {
    reze_files::write(path, page(file, report, measured))
        .map_err(|e| format!("could not write check report '{path}': {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flow_report_round_trips_unicode_and_markup_as_text() {
        let literal = "α </ScRiPt><b>raw</b> & \"quoted\"";
        let mut report = Report::default();
        report.skipped.push(literal.into());
        let failed = reze_mcp::expect::Report { total: 1, failed: 1, text: literal.into() };
        let html = page("private/folder/模型.rz", &report, Some(&failed));
        let data = html.strip_prefix(HEAD).unwrap().strip_suffix(END).unwrap();
        assert!(!data.contains('<'));
        let parsed: serde_json::Value = serde_json::from_str(data).unwrap();
        assert_eq!(parsed["file"], "模型.rz");
        assert_eq!(parsed["report"]["brief"], "0/1 expect pass");
        assert_eq!(parsed["report"]["expect"]["text"], literal);
        assert_eq!(parsed["report"]["not_checked"][0], literal);
    }
}
