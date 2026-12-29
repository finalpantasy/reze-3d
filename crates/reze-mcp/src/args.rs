//! What a tool is given, checked against what it says it takes. A misspelled argument, or a list
//! where words belong, is said at once: passed over in silence, the answer looks right and is not.

use serde_json::{Map, Value};

/// `args` as the tool's own list of arguments describes them. Values in another dress are taken:
/// `"640"` for 640, `["front", "top"]` for "front,top", an object written as text.
pub(crate) fn fitted(tool: &Value, args: &Value) -> Result<Value, String> {
    if !args.is_null() && !args.is_object() {
        return Err(format!("{} arguments must be a JSON object", tool["name"].as_str().unwrap_or("this tool")));
    }
    let takes = &tool["inputSchema"]["properties"];
    let mut out = Map::new();
    for (name, value) in args.as_object().into_iter().flatten().filter(|(_, v)| !v.is_null()) {
        let Some(kind) = takes.get(name) else {
            let names: Vec<&str> = takes.as_object().into_iter().flatten().map(|(n, _)| n.as_str()).collect();
            let near = reze_script::diag::closest(name, names.iter().copied()).map_or_else(String::new, |n| format!("; did you mean '{n}'?"));
            return Err(format!("{} does not take '{name}'{near} (it takes: {})", tool["name"].as_str().unwrap_or("this tool"), names.join(", ")));
        };
        let fit = fit(kind, value).ok_or_else(|| {
            let what = kind["description"].as_str().map_or_else(String::new, |d| format!(": {d}"));
            format!("{name} must be {}{what}. It was {value}", kind["type"].as_str().map_or("something else", word))
        })?;
        out.insert(name.clone(), fit);
    }
    Ok(out.into())
}

fn word(kind: &str) -> &str {
    match kind {
        "string" => "text",
        "array" => "a list",
        "boolean" => "true or false",
        "integer" => "a whole number",
        "number" => "a number",
        other => other,
    }
}

fn fit(kind: &Value, value: &Value) -> Option<Value> {
    let read = |v: &Value| v.as_str().and_then(|s| serde_json::from_str::<Value>(s.trim()).ok());
    match kind["type"].as_str()? {
        "string" => match value {
            Value::String(_) => Some(value.clone()),
            Value::Number(n) => Some(n.to_string().into()),
            Value::Array(all) => {
                let words: Option<Vec<String>> = all.iter().map(|v| v.as_str().map(Into::into).or_else(|| v.as_number().map(ToString::to_string))).collect();
                // points in a picture hold commas themselves, and are told apart by semicolons
                words.map(|w| w.join(if w.iter().any(|s| s.contains(',')) { ";" } else { "," }).into())
            }
            _ => None,
        },
        "array" => {
            let list = match value {
                Value::Array(_) => value.clone(),
                Value::String(s) => read(value).filter(Value::is_array).unwrap_or_else(|| s.split(',').map(|w| w.trim().into()).collect::<Vec<Value>>().into()),
                _ => return None,
            };
            list.as_array()?.iter().map(|v| fit(&kind["items"], v)).collect::<Option<Vec<_>>>().map(Value::from)
        }
        "object" => Some(value.clone()).filter(Value::is_object).or_else(|| read(value).filter(Value::is_object)),
        "boolean" => Some(value.clone()).filter(Value::is_boolean).or_else(|| read(value).filter(Value::is_boolean)),
        "integer" => {
            let v = if value.is_number() { value.clone() } else { read(value)? };
            v.as_f64().filter(|f| f.fract() == 0.0 && *f >= 0.0).map(|f| Value::from(f as u64))
        }
        "number" => if value.is_number() { Some(value.clone()) } else { read(value).filter(Value::is_number) },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::fitted;
    use serde_json::json;

    #[test]
    fn takes_other_dress_and_names_what_is_wrong() {
        let all = crate::tools::list();
        let tool = |n: &str| all.iter().find(|t| t["name"] == n).unwrap();
        let same = |n: &str, given, want| assert_eq!(fitted(tool(n), &given), Ok(want));
        same("look", json!({"views": ["front", "top"], "size": "640", "part": null}), json!({"views": "front,top", "size": 640}));
        same("measure", json!({"gap": "body, lid"}), json!({"gap": ["body", "lid"]}));
        same("measure", json!({"at": "[0, 0.5, 1]"}), json!({"at": [0, 0.5, 1]}));
        same("measure", json!({"at": "0, 0.5, 1"}), json!({"at": [0, 0.5, 1]}));
        same("make", json!({"set": "{\"h\": \"1m\"}", "picture": "false"}), json!({"set": {"h": "1m"}, "picture": false}));
        same("compare", json!({"picture": "a.png", "outline": ["1,2", "3,4", "5,6"]}), json!({"picture": "a.png", "outline": "1,2;3,4;5,6"}));
        let bad = |n: &str, given, want: &str| {
            let e = fitted(tool(n), &given).unwrap_err();
            assert!(e.contains(want), "{e}");
        };
        bad("look", json!({"veiws": "top"}), "did you mean 'views'");
        bad("look", json!({"size": "big"}), "size must be a whole number: pixels per view");
        bad("make", json!({"script": {"a": 1}}), "script must be text");
        bad("measure", json!({"at": "here"}), "at must be a list");
    }

    fn malformed_containers() -> [serde_json::Value; 6] {
        [json!([]), json!([{"find":"wheel"}]), json!("wheel"), json!(r#"{"find":"wheel"}"#), json!(false), json!(42)]
    }

    #[test]
    fn examples_arguments_require_an_object_or_null() {
        let tool = crate::tools::list().iter().find(|t| t["name"] == "examples").unwrap();
        for args in [json!(null), json!({}), json!({"find":null})] {
            assert_eq!(fitted(tool, &args), Ok(json!({})));
        }
        for args in malformed_containers() {
            assert_eq!(fitted(tool, &args).unwrap_err(), "examples arguments must be a JSON object");
        }
        assert_eq!(fitted(tool, &json!({"find":["wheel"]})), Ok(json!({"find":"wheel"})));
    }

    #[test]
    fn examples_wire_distinguishes_bad_arguments_from_defaults() {
        let mut server = crate::Server::default();
        let mut call = |args: Option<serde_json::Value>| {
            let mut req = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"examples"}});
            if let Some(value) = args {
                req["params"]["arguments"] = value;
            }
            let line = server.handle_line(&req.to_string()).unwrap();
            let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(reply["id"], 1);
            assert!(reply.get("error").is_none());
            assert_eq!(reply["result"]["resultType"], "complete");
            reply["result"].clone()
        };
        let listing = call(None);
        assert_eq!(listing["isError"], false);
        for args in [json!(null), json!({}), json!({"find":null})] {
            assert_eq!(call(Some(args)), listing);
        }
        let wheel = call(Some(json!({"find":"wheel"})));
        assert_eq!(wheel["isError"], false);
        assert_ne!(wheel["content"], listing["content"]);
        assert_eq!(call(Some(json!({"find":["wheel"]}))), wheel);
        for args in malformed_containers() {
            let error = call(Some(args));
            assert_eq!(error["isError"], true);
            assert_eq!(error["content"][0]["text"], "examples arguments must be a JSON object");
        }
        for args in [json!({"find":{}}), json!({"findd":"wheel"})] {
            assert_eq!(call(Some(args))["isError"], true);
        }
    }

    #[test]
    fn unknown_tool_still_returns_a_protocol_error() {
        let req = json!({"jsonrpc":"2.0","id":7,"method":"tools/call","params":{"name":"missing_tool","arguments":42}});
        let line = crate::Server::default().handle_line(&req.to_string()).unwrap();
        let reply: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["id"], 7);
        assert_eq!(reply["error"]["code"], -32602);
        assert!(reply.get("result").is_none());
    }
}
