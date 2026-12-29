//! The MCP envelope, ordering and units are part of the authoring contract.
use reze_mcp::Server;
use serde_json::{json, Value};

fn call(s: &mut Server, name: &str, args: Value) -> Value {
    let request = json!({"jsonrpc":"2.0", "id":1, "method":"tools/call", "params":{"name":name, "arguments":args}});
    let reply: Value = serde_json::from_str(&s.handle_line(&request.to_string()).unwrap()).unwrap();
    assert!(reply["result"].is_object(), "{reply}");
    reply["result"].clone()
}

#[test]
fn mixed_batch_preserves_order_units_and_single_measurements() {
    let mut s = Server::default();
    let out = std::env::temp_dir().join(format!("reze-batch-{}.glb", std::process::id()));
    let script = "show box(1m,1m,1m)\npart slider at (0m,0m,0m) on body slide x -1m..1m = box(50cm,50cm,50cm) |> move(1m,0m,0m)";
    let made = call(&mut s, "make", json!({"model":"rig","script":script,"out":out,"picture":false}));
    assert_eq!(made["isError"], false, "{made}");
    let queries = json!([
        {"part":"slider"}, {"gap":["body","slider"]}, {"at":[0,0,0]}, {"part":"slider"}
    ]);
    let answer = call(&mut s, "measure", json!({"model":"rig", "queries":queries}));
    assert_eq!(answer["isError"], false, "{answer}");
    let data = &answer["structuredContent"];
    assert_eq!(data["unit"], "m");
    let fallback: Value = serde_json::from_str(answer["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(&fallback, data);
    let rows = data["results"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0], rows[3]);
    assert_eq!(rows[0]["part"], "slider");
    assert_eq!(rows[0]["size"], json!([0.5,0.5,0.5]));
    assert_eq!(rows[1]["relation"], "apart");
    assert!((rows[1]["distance"].as_f64().unwrap() - 0.25).abs() < 1e-6);
    assert!((rows[1]["from"][0].as_f64().unwrap() - 0.5).abs() < 1e-6);
    assert!((rows[1]["to"][0].as_f64().unwrap() - 0.75).abs() < 1e-6);
    assert_eq!(rows[2]["hits"][0]["part"], "body");
    assert_eq!(rows[2]["hits"][0]["inside"], true);
    let single = call(&mut s, "measure", json!({"model":"rig","gap":["body","slider"]}));
    assert!(single["content"][0]["text"].as_str().unwrap().contains("gap 0.25 m"), "{single}");
    assert!(single.get("structuredContent").is_none());
    let bad = call(&mut s, "measure", json!({"model":"rig","queries":[{"part":"body"},{"gap":["body","absent"]}]}));
    assert_eq!(bad["isError"], true, "{bad}");
    assert!(bad["content"][0]["text"].as_str().unwrap().contains("query 2"), "{bad}");
    assert!(bad.get("structuredContent").is_none());
    std::fs::remove_file(out).unwrap();
}

#[test]
fn invalid_batches_fail_before_loading_a_scene() {
    let mut s = Server::default();
    for (args, hint) in [
        (json!({"queries":[]}), "1 to 16"),
        (json!({"queries":vec![json!({"part":"body"}); 17]}), "1 to 16"),
        (json!({"queries":[{"part":"body","gap":["body","lid"]}]}), "query 1"),
        (json!({"queries":[{"part":"body"},{"at":[1,"2",3]}]}), "query 2"),
        (json!({"queries":[{"gap":["a"]}]}), "query 1"),
        (json!({"queries":[{"unknown":42}]}), "query 1"),
        (json!({"queries":[{"at":[0,0,0]}],"picture":"a.png"}), "only be combined"),
        (json!({"queries":[{"part":"lid"}],"part":"body"}), "only be combined"),
    ] {
        let response = call(&mut s, "measure", args);
        assert_eq!(response["isError"], true, "{response}");
        assert!(response["content"][0]["text"].as_str().unwrap().contains(hint), "{response}");
        assert!(response.get("structuredContent").is_none());
    }
}
