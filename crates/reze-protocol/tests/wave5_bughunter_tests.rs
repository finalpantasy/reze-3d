use reze_protocol::{parse_wire_request, Request};

#[test]
fn wire_request_round_trips_request_and_revision_metadata() {
    let parsed =
        parse_wire_request(r#"{"op":"ping","expected_rev":18446744073709551615,"base_rev":42}"#)
            .expect("valid JSONL request should parse");

    assert_eq!(parsed.request, Request::Ping);
    assert_eq!(parsed.expected_rev, Some(u64::MAX));
    assert_eq!(parsed.base_rev, Some(42));

    let encoded = serde_json::to_string(&parsed.request).expect("request should serialize");
    let reparsed = parse_wire_request(&encoded).expect("serialized request should parse again");
    assert_eq!(reparsed.request, Request::Ping);
    assert_eq!(reparsed.expected_rev, None);
    assert_eq!(reparsed.base_rev, None);
}

#[test]
fn wire_request_rejects_malformed_envelopes_and_revision_values() {
    let invalid_lines = [
        "",
        "{",
        "null",
        "[]",
        r#"{"op":"unknown_operation"}"#,
        r#"{"op":"ping","expected_rev":-1}"#,
        r#"{"op":"ping","base_rev":1.5}"#,
        r#"{"op":"ping","expected_rev":"42"}"#,
    ];

    for line in invalid_lines {
        assert!(
            parse_wire_request(line).is_err(),
            "invalid JSONL request should return an error: {line:?}"
        );
    }
}
