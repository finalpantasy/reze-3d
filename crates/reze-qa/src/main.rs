use reze_qa::{verify_glb, GateStatus, IntentSpec, QaReceipt, Severity};
use std::env;
use std::fs;
use std::process;

fn strip_utf8_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes)
}

fn print_usage() {
    eprintln!(
        "Usage: reze-qa --glb FILE [--intent FILE] [--out RECEIPT.json] [--verify-receipt RECEIPT.json | --inspect-historical-receipt RECEIPT.json]"
    );
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        print_usage();
        process::exit(2);
    }

    let mut glb_path: Option<String> = None;
    let mut intent_path: Option<String> = None;
    let mut out_path: Option<String> = None;
    let mut verify_receipt_path: Option<String> = None;
    let mut historical_path: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--glb" => {
                i += 1;
                glb_path = args.get(i).cloned();
            }
            "--intent" => {
                i += 1;
                intent_path = args.get(i).cloned();
            }
            "--out" => {
                i += 1;
                out_path = args.get(i).cloned();
            }
            "--verify-receipt" => {
                i += 1;
                verify_receipt_path = args.get(i).cloned();
            }
            "--inspect-historical-receipt" => {
                i += 1;
                historical_path = args.get(i).cloned();
                if historical_path.is_none() { eprintln!("historical receipt path required"); process::exit(2); }
            }
            "-h" | "--help" => {
                print_usage();
                process::exit(0);
            }
            other => {
                eprintln!("unknown argument: {other}");
                print_usage();
                process::exit(2);
            }
        }
        i += 1;
    }

    if historical_path.is_some() && (verify_receipt_path.is_some() || out_path.is_some()) {
        eprintln!("historical inspection cannot be combined with receipt verification/export"); process::exit(2);
    }
    let Some(glb_file) = glb_path else {
        eprintln!("--glb FILE is required");
        print_usage();
        process::exit(2);
    };

    // Verification of a saved receipt needs only a streaming digest, not
    // the potentially gigabyte-sized geometry allocation used by full QA.
    let mut glb_reader = if verify_receipt_path.is_some() {
        match fs::File::open(&glb_file) {
            Ok(f) => {
                if !f.metadata().is_ok_and(|m| m.is_file()) {
                    eprintln!("GLB '{glb_file}' is not a regular file"); process::exit(2);
                }
                Some(f)
            },
            Err(e) => { eprintln!("failed to read GLB '{glb_file}': {e}"); process::exit(2); }
        }
    } else { None };
    let glb_bytes = if glb_reader.is_some() { Vec::new() } else {
        match fs::read(&glb_file) {
            Ok(b) => b,
            Err(e) => { eprintln!("failed to read GLB '{glb_file}': {e}"); process::exit(2); }
        }
    };

    let (intent_spec, intent_bytes): (Option<IntentSpec>, Option<Vec<u8>>) =
        if let Some(ref ip) = intent_path {
            let raw_bytes = match fs::read(ip) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("failed to read intent '{ip}': {e}");
                    process::exit(2);
                }
            };
            let bytes = strip_utf8_bom(&raw_bytes).to_vec();
            let spec: IntentSpec = match serde_json::from_slice(&bytes) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("invalid intent JSON '{ip}': {e}");
                    process::exit(2);
                }
            };
            (Some(spec), Some(bytes))
        } else {
            (None, None)
        };

    if let Some(ref history) = historical_path {
        let old: Option<QaReceipt> = fs::read(history).ok().and_then(|b| serde_json::from_slice(strip_utf8_bom(&b)).ok());
        let record = reze_qa::inspect_historical_receipt(old.as_ref(), &glb_bytes, intent_bytes.as_deref());
        if let Some(record) = record {
            println!("{}", serde_json::to_string_pretty(&record).unwrap());
            process::exit(0); // successful historical read; authorized is always false
        }
        println!("{}", serde_json::json!({"historical_binding_valid":false,"authorized":false,"current_gate":null}));
        process::exit(1);
    }
    if let Some(ref vr_path) = verify_receipt_path {
        let receipt_opt: Option<QaReceipt> = fs::read(vr_path)
            .ok()
            .and_then(|b| serde_json::from_slice(strip_utf8_bom(&b)).ok());
        let status = match reze_qa::verify_receipt_binding_reader(
            receipt_opt.as_ref(),
            glb_reader.take().expect("receipt verifier opened GLB"),
            intent_bytes.as_deref(),
        ) {
            Ok(gate) => gate,
            Err(e) => { eprintln!("failed to read GLB '{glb_file}': {e}"); process::exit(2); }
        };
        let msg = serde_json::json!({
            "receipt_path": vr_path,
            "verified_gate": status,
            "authorized": status == GateStatus::PassScope,
            "qa_contract_version": reze_qa::QA_CONTRACT_VERSION,
        });
        println!("{}", serde_json::to_string_pretty(&msg).unwrap());
        if status == GateStatus::Fail {
            process::exit(1);
        }
        process::exit(0);
    }

    let mut receipt = verify_glb(
        &glb_bytes,
        intent_spec.as_ref(),
        intent_bytes.as_deref(),
    );

    if receipt.has_finding_code("GLB_HEADER_TOO_SHORT")
        || receipt.has_finding_code("GLB_INVALID_MAGIC")
        || receipt.has_finding_code("GLTF_INVALID_JSON")
    {
        receipt.recompute_gate();
    }

    let json = serde_json::to_string_pretty(&receipt).expect("serialize receipt");
    if let Some(ref op) = out_path {
        if let Err(e) = fs::write(op, &json) {
            eprintln!("failed to write receipt '{op}': {e}");
            process::exit(2);
        }
    }
    println!("{json}");

    let has_fail = receipt.gate == GateStatus::Fail
        || receipt
            .findings
            .iter()
            .any(|f| f.severity == Severity::Fail);
    if has_fail {
        process::exit(1);
    }
}
