//! Reuse the exact diagnostics printed by make, including failures. The
//! standalone check command remains an independent check of the delivered file.
use reze_check::Options;
use reze_scene::disk_cache::results::{Fingerprint, Record};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Instant;

#[derive(Deserialize, Serialize)]
struct Diagnostics {
    text: String,
    errors: usize,
    warnings: usize,
    not_proven: usize,
    first: Option<Value>,
}

fn key(plain: &[u8], options: &Options) -> Option<Record> {
    let mut hash = Fingerprint::new("make/check/3")?;
    let (header, binary) = reze_check::check_inputs(plain)?;
    let Options {
        tol,
        gap,
        fixed_gap,
        all,
    } = options;
    hash.json(&(tol.to_bits(), gap.to_bits(), fixed_gap.to_bits(), all, header))?;
    hash.bytes(binary);
    Some(hash.finish())
}

pub(super) fn run(plain: &[u8], options: &Options, stats: &mut Value) -> Result<bool, String> {
    let start = Instant::now();
    let record = key(plain, options);
    let found = record.as_ref().and_then(Record::read::<Diagnostics>);
    let reused = found.is_some();
    let (result, ms) = if let Some(result) = found {
        (result, start.elapsed().as_secs_f64() * 1000.0)
    } else {
        let report = reze_check::check(plain, options)?;
        let errors = report.errors();
        let result = Diagnostics {
            text: report.text(),
            errors,
            warnings: report.findings.len() - errors,
            not_proven: report.not_proven(),
            first: report.findings.iter().min_by_key(|f| f.warning).map(|f| f.json()),
        };
        if let Some(record) = &record {
            record.write(&result);
        }
        (result, report.ms)
    };
    if reused {
        // Only the last field in the summary is a duration. Do not replay a
        // previous invocation's time or rewrite timings inside diagnostics.
        let summary = result
            .text
            .rsplit_once(", ")
            .map_or(result.text.as_str(), |(prefix, _)| prefix);
        eprintln!("{summary}, {ms:.0} ms");
    } else {
        eprintln!("{}", result.text);
    }
    stats["check"] = json!({"errors": result.errors, "warnings": result.warnings, "ms": ms.round()});
    if result.not_proven > 0 {
        stats["check"]["not_proven"] = json!(result.not_proven);
    }
    if let Some(first) = result.first {
        stats["check"]["first"] = first;
    }
    stats["check_reused"] = json!(reused);
    Ok(result.errors == 0)
}
