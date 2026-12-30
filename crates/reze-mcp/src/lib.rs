//! `reze mcp`: a Model Context Protocol server over stdio, one JSON-RPC message per line.
//!
//! It answers both ways of starting: the stateless 2026-07-28 revision (version in each request's
//! `_meta`, `server/discover`) and the older `initialize` handshake.

mod args;
pub mod changes;
mod excerpt;
pub mod expect;
mod history;
pub mod library;
pub mod measure;
mod paging;
mod picture;
mod program;
mod publish;
mod session;
mod several;
mod tools;
mod whose;

use std::io::{self, BufRead, Write};

use serde_json::{json, Value};

pub use session::Server;
pub use several::check_ship_outputs;
pub use whose::{name_cuts, whose, Spot};

const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";

fn about() -> Value {
    json!({"name": "reze", "version": env!("CARGO_PKG_VERSION")})
}

const INSTRUCTIONS: &str = "Makes .glb 3D models from short .rz scripts. Meters, y up, +z forward. Call guide once (and examples for a start), then make; fix with edit; inspect with look and measure; compare with a photo; vary to choose sizes; ship makes game files. Working on several models at once, or helpers beside you: pass model, a name of your own, in every call.";

/// Response preferences belong to one request, never to a model or the next client.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reply {
    Full,
    Compact,
    Author,
}

impl Reply {
    fn requested(params: &Value, author: bool) -> Result<Self, &'static str> {
        let flag = |key: &str| match params.get("_meta").and_then(|m| m.get(key)) {
            None => Ok(false),
            Some(Value::Bool(value)) => Ok(*value),
            _ => Err("reze.dev/compact and reze.dev/author must be booleans"),
        };
        let compact = flag("reze.dev/compact")?;
        if flag("reze.dev/author")? || author {
            if compact || params["_meta"].get("reze.dev/tools").is_some() {
                return Err("reze.dev/author selects its own catalog and replies; use it alone");
            }
            return Ok(Self::Author);
        }
        Ok(if compact { Self::Compact } else { Self::Full })
    }

    fn short(self) -> bool { self != Self::Full }
}

impl Server {
    /// The answer to one line, or None when none is due (notifications, blank lines).
    pub fn handle_line(&mut self, line: &str) -> Option<String> {
        self.handle_line_as(line, false)
    }

    fn handle_line_as(&mut self, line: &str, author: bool) -> Option<String> {
        if line.trim().is_empty() {
            return None;
        }
        let answer = match serde_json::from_str::<Value>(line) {
            Ok(m) => self.handle(&m, author)?,
            Err(e) => error(Value::Null, -32700, &format!("not JSON: {e}"), None),
        };
        Some(answer.to_string())
    }

    fn handle(&mut self, m: &Value, author: bool) -> Option<Value> {
        let id = m.get("id").filter(|v| !v.is_null()).cloned();
        let Some(method) = m["method"].as_str() else {
            return id.map(|id| error(id, -32600, "a request needs a method", None));
        };
        // notifications get no answer
        let id = id?;
        let params = &m["params"];
        if let Some(v) = params["_meta"][VERSION_KEY].as_str() {
            if v != MODERN && !LEGACY.contains(&v) {
                let supported: Vec<&str> = std::iter::once(MODERN).chain(LEGACY).collect();
                let data = json!({"supported": supported, "requested": v});
                return Some(error(id, -32022, "Unsupported protocol version", Some(data)));
            }
        }
        // Like tool discovery, the response style is scoped to this one request.
        // Reject malformed options before dispatching a call that could write files.
        let reply = match Reply::requested(params, author) {
            Ok(reply) => reply,
            Err(message) => return Some(error(id, -32602, message, None)),
        };
        let instructions = match reply {
            Reply::Full => INSTRUCTIONS,
            Reply::Compact => "Reze .rz to .glb. XYZ meters, Y up. Compact make/edit are text only unless picture requested. Call check for details.",
            Reply::Author => "Use .rz. XYZ meters. Check findings.",
        };
        let result = match method {
            "initialize" => {
                let asked = params["protocolVersion"].as_str().unwrap_or_default();
                let version = if LEGACY.contains(&asked) { asked } else { LEGACY[0] };
                json!({"protocolVersion": version, "capabilities": {"tools": {}}, "serverInfo": about(), "instructions": instructions})
            }
            "server/discover" => {
                let mut info = json!({
                    "supportedVersions": std::iter::once(MODERN).chain(LEGACY).collect::<Vec<_>>(),
                    "capabilities": {"tools": {}}, "instructions": instructions,
                });
                if !reply.short() {
                    info["ttlMs"] = json!(3_600_000);
                    info["cacheScope"] = json!("public");
                }
                info
            }
            "ping" => json!({}),
            "tools/list" if reply == Reply::Author => json!({"tools": [tools::author_schema()]}),
            "tools/list" => match listed_tools(params, tools::list(), reply.short()) {
                Ok(Some(selected)) => json!({"tools": selected}),
                Ok(None) => json!({"tools": tools::list(), "ttlMs": 3_600_000, "cacheScope": "public"}),
                Err(message) => return Some(error(id, -32602, &message, None)),
            },
            "tools/call" => {
                let name = params["name"].as_str().unwrap_or_default();
                match self.call_with(name, &params["arguments"], reply) {
                    Some(result) => result,
                    None => return Some(error(id, -32602, &format!("Unknown tool: {name}"), None)),
                }
            }
            _ => return Some(error(id, -32601, &format!("unknown method: {method}"), None)),
        };
        let mut result = result;
        result["resultType"] = json!("complete");
        result["_meta"] = json!({"io.modelcontextprotocol/serverInfo": about()});
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }
}

/// Applies the optional namespaced tool selector without changing an ordinary tools/list reply.
/// The source catalog is already in canonical order, so caller order cannot reorder schemas.
fn listed_tools(params: &Value, all: &[Value], compact: bool) -> Result<Option<Vec<Value>>, String> {
    let Some(meta) = params.get("_meta") else {
        return Ok(None);
    };
    let meta = meta
        .as_object()
        .ok_or_else(|| "params._meta must be an object".to_owned())?;
    // Compact replies are request-specific. Keep them out of the public cache
    // and never mutate the authoritative schemas used for argument validation.
    let project = |tool: &Value| {
        let mut tool = tool.clone();
        if compact {
            if let Some(fields) = tool.as_object_mut() {
                fields.remove("description");
            }
            if let Some(properties) = tool["inputSchema"]["properties"].as_object_mut() {
                for property in properties.values_mut().filter_map(Value::as_object_mut) {
                    property.remove("description");
                }
            }
        }
        tool
    };
    let Some(names) = meta.get("reze.dev/tools") else {
        return Ok(compact.then(|| all.iter().map(project).collect()));
    };
    let names = names
        .as_array()
        .ok_or_else(|| "params._meta[\"reze.dev/tools\"] must be an array of exact tool names".to_owned())?;

    let mut requested = Vec::with_capacity(names.len());
    for value in names {
        let Some(name) = value.as_str() else {
            return Err("params._meta[\"reze.dev/tools\"] must contain only strings".to_owned());
        };
        if !all
            .iter()
            .any(|tool| tool.get("name").and_then(Value::as_str) == Some(name))
        {
            return Err(format!("Unknown tool in params._meta[\"reze.dev/tools\"]: {name}"));
        }
        requested.push(name);
    }

    Ok(Some(
        all.iter()
            .filter(|tool| {
                tool.get("name")
                    .and_then(Value::as_str)
                    .map_or(false, |name| requested.contains(&name))
            })
            .map(project)
            .collect(),
    ))
}

fn error(id: Value, code: i64, message: &str, data: Option<Value>) -> Value {
    let mut e = json!({"code": code, "message": message});
    if let Some(d) = data {
        e["data"] = d;
    }
    json!({"jsonrpc": "2.0", "id": id, "error": e})
}

/// Serves stdin to stdout until the input ends.
pub fn serve() -> i32 {
    serve_with(false)
}

/// Serve the single model tool to clients without metadata support.
pub fn serve_author() -> i32 {
    serve_with(true)
}

fn serve_with(author: bool) -> i32 {
    let mut server = Server::default();
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let Ok(line) = line else { return 1 };
        if let Some(answer) = server.handle_line_as(&line, author) {
            if writeln!(out, "{answer}").and_then(|()| out.flush()).is_err() {
                return 1;
            }
        }
    }
    // the program ends here: handing a big scene back piece by piece only costs time
    server.clear_comparisons();
    std::mem::forget(server);
    0
}

#[cfg(test)]
mod flow_wire_tests {
    use super::Server;
    use serde_json::{json, Value};

    #[test]
    fn author_launcher_uses_the_same_catalog_without_injected_fields() {
        let mut server = Server::default();
        let plain = request(json!({}));
        let normal = server.handle_line(&plain);
        let selected = server.handle_line(&request(json!({"_meta":{"reze.dev/author":true}})));
        assert_ne!(normal, selected);
        assert_eq!(server.handle_line_as(&plain, true), selected);
        assert_eq!(server.handle_line(&plain), normal);
    }

    fn request(params: Value) -> String {
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": params}).to_string()
    }

    fn result(server: &mut Server, params: Value) -> Value {
        serde_json::from_str(&server.handle_line(&request(params)).unwrap()).unwrap()
    }

    #[test]
    fn flow_tools_list_filters_complete_schemas_in_canonical_order_without_public_cache() {
        let mut server = Server::default();
        let full = result(&mut server, json!({}));
        let filtered = result(
            &mut server,
            json!({"_meta": {"reze.dev/tools": ["ship", "make", "make"]}}),
        );

        let full_result = &full["result"];
        let filtered_result = &filtered["result"];
        let full_tools = full_result["tools"].as_array().unwrap();
        let filtered_tools = filtered_result["tools"].as_array().unwrap();
        assert_eq!(filtered_tools.len(), 2);
        assert_eq!(filtered_tools[0]["name"], "make");
        assert_eq!(filtered_tools[1]["name"], "ship");
        for filtered_tool in filtered_tools {
            let full_tool = full_tools
                .iter()
                .find(|tool| tool["name"] == filtered_tool["name"])
                .unwrap();
            assert_eq!(filtered_tool, full_tool);
        }
        assert_eq!(full_result["cacheScope"], "public");
        assert_eq!(full_result["ttlMs"], 3_600_000);
        assert!(filtered_result.get("cacheScope").is_none());
        assert!(filtered_result.get("ttlMs").is_none());
        assert!(filtered.to_string().len() < full.to_string().len());
    }

    #[test]
    fn flow_compact_discovery_keeps_contracts_and_leaves_default_cache_alone() {
        let mut server = Server::default();
        let full = result(&mut server, json!({}));
        let compact = result(&mut server, json!({"_meta":{"reze.dev/compact":true}}));
        assert!(compact["result"].get("cacheScope").is_none());
        assert!(compact["result"].get("ttlMs").is_none());
        let mut expected = full["result"]["tools"].clone();
        for tool in expected.as_array_mut().unwrap() {
            tool.as_object_mut().unwrap().remove("description");
            for property in tool["inputSchema"]["properties"].as_object_mut().unwrap().values_mut() {
                property.as_object_mut().unwrap().remove("description");
            }
        }
        assert_eq!(compact["result"]["tools"], expected);
        let single = result(&mut server, json!({"_meta":{
            "reze.dev/tools":["check","check"],"reze.dev/compact":true
        }}));
        let check = expected.as_array().unwrap().iter().find(|v| v["name"]=="check").unwrap();
        assert_eq!(single["result"]["tools"], json!([check]));
        assert_eq!(single["result"]["tools"][0]["inputSchema"]["properties"]["limit"]["maximum"], 100);
        assert_eq!(full, result(&mut server, json!({"_meta":{"reze.dev/compact":false}})));
        assert_eq!(full, result(&mut server, json!({})));
        let bytes = |v: &Value| v.to_string().len();
        println!("tools/list bytes full={} compact={} check_compact={}", bytes(&full), bytes(&compact), bytes(&single));
        assert!(bytes(&compact) * 2 < bytes(&full));
    }

    #[test]
    fn flow_tools_list_rejects_invalid_selector_names_and_types() {
        let mut server = Server::default();
        for params in [
            json!({"_meta": {"reze.dev/tools": "make"}}),
            json!({"_meta": "invalid"}),
            json!({"_meta": {"reze.dev/tools": ["missing"]}}),
            json!({"_meta": {"reze.dev/tools": ["make", 1]}}),
            json!({"_meta": {"reze.dev/compact": "true"}}),
            json!({"_meta": {"reze.dev/compact": null}}),
            json!({"_meta": {"reze.dev/compact": true, "reze.dev/tools": ["missing"]}}),
        ] {
            let response = result(&mut server, params);
            assert_eq!(response["error"]["code"], -32602);
            assert!(response.get("result").is_none());
        }
    }
}
