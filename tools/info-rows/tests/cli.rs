//! Runs the executable over stdin and inspects the emitted JSON.
use std::io::Write;
use std::process::{Command, Stdio};
use serde_json::{Value, json};

fn filter(input: &[u8], args: &[&str], pass: bool) -> Vec<u8> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_reze-info-rows"))
        .args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().unwrap();
    cmd.stdin.take().unwrap().write_all(input).unwrap();
    let result = cmd.wait_with_output().unwrap();
    assert_eq!(result.status.success(), pass, "{}", String::from_utf8_lossy(&result.stderr));
    assert_eq!(result.stdout.is_empty(), !pass);
    assert_eq!(result.stderr.is_empty(), pass);
    result.stdout
}

#[test]
fn malformed_and_count_only_fail_without_output() {
    for input in ["", "{", r#"{"parts":23}"#, r#"{"job":"info","ok":true,"result":{"parts":23}}"#] {
        filter(input.as_bytes(), &[], false);
    }
    filter(b"{}", &["--expand"], false);
    filter(b"{}", &["--other"], false);
}

#[test]
fn arbitrary_order_names_and_metadata() {
    let data = json!({"parts":[
        {"name":"right\tlid", "parent":"body","triangles":200,"skinned":true},
        {"name":"body", "parent":null,"triangles":0,"skinned":false},
        {"name":"body", "parent":"", "triangles":5,"skinned":false}],
        "not_checked":["seat 3", "case"],"warnings":["a","b","c","d"],"textures":3,
        "clips":[{"name":"turn","seconds":1.2345678901234567,"channels":2}], "future":{"ok":true}});
    let bytes = data.to_string();
    let table = filter(bytes.as_bytes(), &[], true);
    assert_eq!(serde_json::from_slice::<Value>(&filter(&table, &["--expand"], true)).unwrap(), data);
}

#[test]
fn the_published_column_order_and_null_parent_are_unambiguous() {
    let full = json!({"parts":[{"skinned":false,"name":"head","triangles":24,"parent":null}]});
    let bytes = filter(full.to_string().as_bytes(), &[], true);
    let got: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(got, json!({"parts":{
        "version":1, "count":1, "columns":["name","parent","triangles","skinned"],
        "rows":[["head",null,24,false]]
    }}));
}

#[test]
fn repeated_hardware_saves_text_and_keeps_every_occurrence() {
    let parts: Vec<_> = (0..40).map(|i| json!({
        "name":format!("bolt {i}"), "parent":"lid", "triangles":24, "skinned":false
    })).collect();
    let source = format!("{}\n", json!({"parts":parts, "warnings":[]}));
    let table = filter(source.as_bytes(), &[], true);
    assert!(table.len() * 3 <= source.len() * 2);
    assert_eq!(filter(&table, &["--expand"], true), source.as_bytes());
}

#[test]
fn rejects_partial_input_even_with_a_valid_first_record() {
    let clean = br#"{"parts":[]}"#;
    let mut two = clean.to_vec();
    two.extend_from_slice(b"\n{");
    filter(&two, &[], false);
    let mut bom = vec![0xef, 0xbb, 0xbf];
    bom.extend_from_slice(clean);
    assert_eq!(filter(&bom, &[], true), filter(clean, &[], true));
}

#[test]
fn help_shows_pipelines_for_both_directions() {
    let out = filter(b"", &["--help"], true);
    let lines = String::from_utf8(out).unwrap();
    assert_eq!(lines.lines().collect::<Vec<_>>(), [
        "reze info MODEL.glb | reze-info-rows",
        "reze info MODEL.glb | reze-info-rows | reze-info-rows --expand",
    ]);
}

#[test]
fn three_nodes_are_enough_to_cover_the_minified_header() {
    for n in [0usize, 1, 2, 3, 9, 10, 99, 100] {
        let part = json!({"name":"hub μ", "parent":null, "triangles":0, "skinned":false});
        let source = format!("{}\n", json!({"parts":vec![part; n], "clips":[]}));
        let packed = filter(source.as_bytes(), &[], true);
        let full = source.chars().count();
        let short = std::str::from_utf8(&packed).unwrap().chars().count();
        assert_eq!(short + 38 * n, full + 80 + n.to_string().len());
        assert_eq!(short < full, n >= 3);
        assert_eq!(filter(&packed, &["--expand"], true), source.as_bytes());
    }
}
