//! The tools: what they are called, what they take and what they answer.

use std::sync::OnceLock;

use serde_json::{json, Value};

use crate::picture::base64;
use crate::session::Server;
use crate::{library, measure, Reply};

fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    json!({"name": name, "description": description,
        "inputSchema": {"type": "object", "properties": properties, "required": required}})
}

fn build_list() -> Vec<Value> {
    let text = |d: &str| json!({"type": "string", "description": d});
    let set = json!({"type": "object", "description": "parameters: replaces a let, e.g. {\"height\":\"1.2m\"}"});
    // Bare, to keep the list short. `preview_schema` checks what is in it and docs/mcp.md explains it.
    let preview = json!({"type": "object", "description": "look views,part,size,clip,time"});
    let mut all = vec![
        tool("make", "Build an .rz script into a .glb. Returns size, triangles, warnings, problems, a picture. With no script/file, rebuilds the current one.",
            json!({"script": text(".rz source"), "file": text("path of an .rz file"), "set": set,
                "replace_set": {"type": "boolean", "description": "forget earlier set values first"},
                "out": text(".glb path to write"), "small": text("also write a packed copy (~5x smaller) or print file (.stl, .3mf)"), "textures": text("512, 1k, 2k, 4k or 8k for this build only (8k uses ~1 GiB per set)"), "save": text("write the script here and keep it current; `reze view FILE` follows it"),
                "picture": {"type": "boolean"}, "preview": preview}), &[]),
        tool("edit", "Replace one named let/fn/part (or 'show', 'touch:2' for the second) and rebuild only what changed. edits: several at once, all or nothing. undo: go back that many builds.",
            json!({"name": text("the statement's name"), "code": text("new statement, or just what follows '='; empty removes it"),
                "edits": {"type": "array", "items": {"type": "object"}, "description": "[{name, code}]"},
                "undo": {"type": "integer"}, "picture": {"type": "boolean"}, "preview": preview}), &[]),
        tool("look", "Picture of the current model.",
            json!({"views": text("comma list of iso, front, back, right, left, top, bottom, or yaw:pitch in degrees. right is from +x"),
                "part": text("close up on this part, piece or material, by any name an answer used"), "clip": text("animation clip id"),
                "time": {"type": "number", "description": "seconds into the clip"},
                "light": text("quick (default); real: bounced light, true reflections and glass, a few seconds; evening: a dim room lit by the model's own lamps"),
                "size": {"type": "integer", "description": "pixels per view, 128-1280"}, "out": text("also save it as this .png")}), &[]),
        tool("measure", "Sizes of the model and its parts; the gap between two parts; what is at a point. Or real sizes in a photo or drawing, before building. Meters.",
            json!({"part": text("one part"), "gap": {"type": "array", "items": {"type": "string"}, "description": "two part names"},
                "at": {"type": "array", "items": {"type": "number"}, "description": "[x,y,z]"},
                "queries": {"type": "array", "items": {"type": "object"}, "description": "several at once, up to 16: [{part}|{gap}|{at}]"},
                "picture": text("photo or drawing; with known and points, in its pixels"), "known": text("a real length: x,y x,y = 7m"),
                "points": text("what to measure: width: x,y x,y; door: x,y x,y"),
                "plane": text("seen at an angle: 4 corners of any real rectangle, x,y x,y x,y x,y"),
                "axes": text("angled drawing without perspective: an edge along each axis, positive end second, +y up. x: x,y x,y; y: x,y x,y; z: x,y x,y. Finds the camera; known and points are then edges along x, y or z"),
                "view": text("instead of axes: front, back, right, left, top, bottom or yaw:pitch"),
                "origin": text("where the model's 0,0,0 is in the picture, x,y; compare needs it"),
                "seen": text("above or below: refuse if the axes say otherwise"), "out": text("folder")}), &[]),
        tool("check", "Every problem of the current script and model: errors, warnings, crossing or loose parts, surfaces that flicker (with the script names and lines of the two), and `# expect` comments (guide expect).",
            json!({"closer": {"type": "boolean", "description": "also look for ripples, seams, hidden pieces, stretched or repeated textures; shows the worst"},
                "offset": {"type": "integer", "minimum": 0, "description": "First output line, zero-based"},
                "limit": {"type": "integer", "minimum": 1, "maximum": 100, "description": "Lines per page (10 with offset alone)"}}), &[]),
        tool("vary", "One picture of the current script with different values side by side at one scale, each checked. Up to 16 combinations.",
            json!({"set": {"type": "object", "description": "lets and their values, e.g. {\"height\":[\"1m\",\"1.2m\"]}"}, "view": text("as in look; one"), "out": text("folder")}), &["set"]),
        tool("compare", "The model beside a photo or drawing, seen from the same place, and what is off in meters and part names. Again after a change: what got better or worse.",
            json!({"picture": text("path"), "view": text("auto, side, front, top or yaw:pitch"),
                "size": text("one real size, e.g. length 7m"), "lens": text("auto, drawing or photo"),
                "pairs": text("x,y=PART; x,y=X,Y,Z: picture pixel = model point"), "outline": text("busy background? points around the object, x,y; x,y; .. in picture pixels"),
                "mask": text("or a picture, white = the object"),
                "compact": {"type": "boolean", "description": "short JSON, no picture; files only with out"},
                "camera": text("report.json of measure with axes: keeps that camera fixed"),
                "out": text("folder")}), &["picture"]),
        tool("ship", "Game files of the current model: detail levels, collision, packed textures, and which rules fail.",
            json!({"for": text("engine-a, engine-b, a profile's name or a .toml path"), "kind": text("prop, vehicle, building, creature or plant"),
                "name": text("file name"), "out": text("folder")}), &["for"]),
        tool("guide", ".rz guide. Try quick paint for a script, wear() for arguments.",
            json!({"topic": text("materials, motion, placing, parts, physics, modifiers, words")}), &[]),
        tool("examples", "Working scripts, found by words.",
            json!({"find": text("e.g. table, wheel, pipe; empty lists all")}), &[]),
        tool("excerpt", "Read current script lines. start is 1-based, limit 1-100, find matches literal text. A long line is cut: go on with the start and column it returns.",
            json!({"start": {"type": "integer", "minimum": 1}, "limit": {"type": "integer", "minimum": 1}, "find": text("words to find"),
                "column": {"type": "integer", "minimum": 1, "description": "1-based UTF-8 byte column on the first matching line"},
                "byte_budget": {"type": "integer", "minimum": 512, "description": "most bytes of text to return, 512 to 16384"}}), &[]),
    ];
    // all but the two that only read pages
    for t in all.iter_mut().filter(|t| t["name"] != "guide" && t["name"] != "examples") {
        t["inputSchema"]["properties"]["model"] = text("your own name for the model, when several are worked on");
    }
    all
}

static SCHEMAS: OnceLock<Vec<Value>> = OnceLock::new();

fn schemas() -> &'static [Value] {
    SCHEMAS.get_or_init(build_list).as_slice()
}

/// Dispatch and discovery share immutable schemas.
pub fn list() -> &'static [Value] {
    schemas()
}

/// A tool's answer: text, and a PNG when there is one.
pub struct Answer {
    pub text: String,
    pub png: Option<Vec<u8>>,
}

impl From<String> for Answer {
    fn from(text: String) -> Self {
        Answer { text, png: None }
    }
}

/// The pages are written for the command line; the front page says what does the same here.
fn here(page: String) -> String {
    match page.lines().nth(1).filter(|l| l.starts_with("`reze make")) {
        Some(l) => page.replacen(l, "make builds a script, edit changes one statement, look takes pictures. In these pages `reze shot` is look, `reze guide WORD` is guide with topic WORD.", 1),
        None => page,
    }
}

/// What `preview` of make and edit takes. Not advertised.
fn preview_schema() -> Value {
    json!({
        "type": "object", "additionalProperties": false, "properties": {
            "views": {"type": "string"}, "part": {"type": "string"},
            "size": {"type": "integer", "minimum": 128, "maximum": 1280},
            "clip": {"type": "string"}, "time": {"type": "number", "minimum": 0}
        }
    })
}

/// Validate the camera before changing anything. Only the new build can tell
/// whether the named part or animation exists. An inline view cannot write files.
fn requested_preview(args: &mut Value) -> Result<Option<Value>, String> {
    let Some(request) = args.get("preview") else { return Ok(None) };
    if args["picture"] == false {
        return Err("preview asks for a picture. Remove picture:false or omit preview.".into());
    }
    let schema = json!({"name":"preview", "inputSchema":preview_schema()});
    let mut view = crate::args::fitted(&schema, request)?;
    let list = view["views"].as_str().unwrap_or("iso");
    for (index, name) in list.split(',').enumerate() {
        if index >= 6 {
            return Err("preview takes up to 6 views".into());
        }
        let (yaw, pitch) = crate::picture::View::parse(name)?.angles();
        if !yaw.is_finite() || !pitch.is_finite() {
            return Err("preview angles must be finite".into());
        }
    }
    for field in ["part", "clip"] {
        if view[field].as_str().is_some_and(|s| s.trim().is_empty()) {
            return Err(format!("preview {field} needs a name"));
        }
    }
    if let Some(time) = view["time"].as_f64() {
        if view["clip"].is_null() || time < 0.0 || !(time as f32).is_finite() {
            return Err("preview time needs a clip and a nonnegative number of seconds".into());
        }
    }
    let size = view["size"].as_u64().unwrap_or(256);
    if !(128..=1280).contains(&size) {
        return Err("preview size must be 128 to 1280 pixels per view".into());
    }
    view["size"] = json!(size);
    args["picture"] = json!(false);
    Ok(Some(view))
}

/// A small vocabulary for clients that already write .rz. The model tool
/// dispatches to the regular operations, including their guards and history.
pub(super) fn author_schema() -> &'static Value {
    static AUTHOR: OnceLock<Value> = OnceLock::new();
    AUTHOR.get_or_init(|| json!({
        "name":"model",
        "inputSchema":{"type":"object","properties":{
            "script":{"type":"string"}, "set":{"type":"object"}, "out":{"type":"string"},
            "size":{"type":"string"}, "check":{"type":"boolean"}
        }}
    }))
}

fn author_request(args: &Value) -> Result<(&'static str, Value), String> {
    let fields = args.as_object().filter(|m| !m.is_empty() && m.values().all(|v| !v.is_null()))
        .ok_or("model needs script, set, out, size or check:true; omit unused fields")?;
    let mut args = crate::args::fitted(author_schema(), args)?;
    if let Some(name) = args["size"].as_str() {
        if fields.len() != 1 { return Err("send size by itself".into()); }
        return Ok(("measure", if name.is_empty() { json!({}) } else { json!({"part":name}) }));
    }
    if let Some(check) = args["check"].as_bool() {
        if fields.len() != 1 || !check { return Err("send check:true by itself".into()); }
        return Ok(("check", json!({})));
    }
    // A CSS hex color in JSON is already a string. Turn it into an .rz
    // string literal before the parser sees the leading comment character.
    // Leave quoted expressions, numbers and units exactly as written.
    if let Some(settings) = args.get_mut("set").and_then(Value::as_object_mut) {
        for value in settings.values_mut() {
            let hex = value.as_str().and_then(|s| s.strip_prefix('#'));
            if hex.is_some_and(|s| s.len() == 6 && s.bytes().all(|b| b.is_ascii_hexdigit())) {
                *value = Value::String(value.to_string());
            }
        }
    }
    Ok(("make", args))
}

impl Server {
    #[cfg(test)]
    pub(crate) fn call(&mut self, name: &str, args: &Value) -> Option<Value> {
        self.call_with(name, args, Reply::Full)
    }

    /// None when there is no tool of that name. Failures are answers with `isError`.
    pub(crate) fn call_with(&mut self, name: &str, args: &Value, reply: Reply) -> Option<Value> {
        let request;
        let (name, args) = if reply == Reply::Author {
            if name != "model" { return None; }
            request = match author_request(args) {
                Ok(request) => request,
                Err(e) => return Some(json!({"content":[{"type":"text","text":e}],"isError":true})),
            };
            (request.0, &request.1)
        } else {
            (name, args)
        };
        let mut structured = None;
        let protected = if name == "ship" { self.ship_paths() } else { Vec::new() };
        let ship = |s: &mut Server, a: &Value| s.ship(a, &protected);
        let single: &dyn Fn(&mut Server, &Value) -> Result<Answer, String> = match name {
            "make" => &|s, a| s.make_with(a, reply),
            "edit" => &|s, a| s.edit_with(a, reply),
            "look" => &|s, a| { s.warm()?; s.look(a) },
            "measure" => &|s, a| if a["picture"].is_null() { s.warm()?; measure::measure_with(s.scene()?, a, s.built_shapes(), reply).map(Answer::from) } else { s.measure_picture(a) },
            "check" => &Server::paged_check,
            "excerpt" => &Server::excerpt,
            "vary" => &Server::vary,
            "compare" => &Server::compare,
            "ship" => &ship,
            "guide" => &|_, a| Ok(here(library::guide(a["topic"].as_str().unwrap_or_default())).into()),
            "examples" => &|_, a| Ok(library::examples(a["find"].as_str().unwrap_or_default()).into()),
            _ => return None,
        };
        let mut pending = None;
        let mut one = || {
            let Some(tool) = schemas().iter().find(|t| t["name"] == name) else {
                return Err(format!("no schema for tool '{name}'"));
            };
            let mut args = crate::args::fitted(tool, args)?;
            let preview = requested_preview(&mut args)?;
            let batch = if name == "measure" && !args["queries"].is_null() {
                Some(measure::batch::read(&args)?)
            } else {
                None
            };
            let mut run = |s: &mut Server, args: &Value| {
                if let Some(view) = &preview {
                    let mut answer = single(s, args)?;
                    // The build (including save and undo history) has committed.
                    // A missing part must never turn that into a failed edit.
                    let image = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| s.look(view)))
                        .unwrap_or_else(|_| Err("the renderer failed".into()));
                    match image {
                        Ok(shown) => {
                            answer.text += &format!("\n{}\n", shown.text);
                            answer.png = shown.png;
                        }
                        Err(why) => answer.text += &format!("\nBuild succeeded. Preview unavailable: {why}\nTry look with another view.\n"),
                    }
                    return Ok(answer);
                }
                let Some(queries) = &batch else { return single(s, args) };
                s.warm()?;
                let data = measure::batch::answer(s.scene()?, queries, s.built_shapes())?;
                let text = data.to_string();
                structured = Some(data);
                Ok(Answer::from(text))
            };
            self.taken(name, &args)?;
            run(self.select(name, &args, &mut pending)?, &args)
                .map_err(|e| e + &if name == "edit" { self.elsewhere(&args) } else { None }.unwrap_or_default())
        };
        let mut done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(&mut one))
            .unwrap_or_else(|_| Err("the engine failed on this input; simplify the last change".into()));
        if let Some(pick) = pending {
            self.finish_selection(pick, done.as_mut().err());
        }
        let (answer, failed) = match done {
            Ok(a) => (a, false),
            Err(e) => (Answer::from(e), true),
        };
        let mut content = vec![json!({"type": "text", "text": answer.text})];
        if let Some(png) = &answer.png {
            content.push(json!({"type": "image", "data": base64(png), "mimeType": "image/png"}));
        }
        let mut result = json!({"content": content, "isError": failed});
        // Compact comparisons return the CLI JSON as text for older clients too.
        let compact = || (name == "compare" && !failed && answer.png.is_none()).then(|| serde_json::from_str::<Value>(&answer.text).ok()).flatten();
        if let Some(data) = structured.or_else(compact) {
            result["structuredContent"] = data;
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::{build_list, list, schemas};
    use serde_json::json;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    fn flow_schema_cache_is_shared_by_calls_and_listing() {
        let cached = schemas();
        let again = schemas();
        assert!(std::ptr::eq(cached, again));

        let listed = list();

        assert!(std::ptr::eq(listed, cached));

        // Every model-aware tool gets the selector, independent of its position in the list.
        for tool in cached.iter().filter(|tool| tool["name"] != "guide" && tool["name"] != "examples") {
            assert!(tool["inputSchema"]["properties"]["model"].is_object(), "{}", tool["name"]);
        }

        // Look up by name so tool-list ordering cannot change argument fitting.
        let excerpt = cached.iter().find(|tool| tool["name"] == "excerpt").unwrap();
        assert_eq!(excerpt["inputSchema"]["properties"]["start"]["type"], "integer");
        assert_eq!(excerpt["inputSchema"]["properties"]["limit"]["type"], "integer");
        assert_eq!(excerpt["inputSchema"]["properties"]["find"]["type"], "string");
        assert_eq!(excerpt["inputSchema"]["properties"]["column"]["type"], "integer");
        assert_eq!(excerpt["inputSchema"]["properties"]["column"]["minimum"], 1);
        assert_eq!(excerpt["inputSchema"]["properties"]["byte_budget"]["type"], "integer");
        assert_eq!(excerpt["inputSchema"]["properties"]["byte_budget"]["minimum"], 512);
        let check = cached.iter().find(|tool| tool["name"] == "check").unwrap();
        assert_eq!(check["inputSchema"]["properties"]["offset"]["type"], "integer");
        assert_eq!(check["inputSchema"]["properties"]["limit"]["type"], "integer");

        let fitted = crate::args::fitted(excerpt, &json!({"start": "3", "limit": 5, "find": "hinge", "column": "9", "byte_budget": "1024", "model": "cab"})).unwrap();
        assert_eq!(fitted, json!({"start": 3, "limit": 5, "find": "hinge", "column": 9, "byte_budget": 1024, "model": "cab"}));
    }

    #[test]
    #[ignore = "manual timing probe; results are informational"]
    fn flow_tool_schema_fresh_vs_cached_timing_probe() {
        const ITERATIONS: usize = 10_000;

        let started = Instant::now();
        for _ in 0..ITERATIONS {
            black_box(build_list());
        }
        let fresh = started.elapsed();

        black_box(schemas());
        let started = Instant::now();
        for _ in 0..ITERATIONS {
            black_box(schemas());
        }
        let cached_borrow = started.elapsed();

        eprintln!("{ITERATIONS} tool schema reads: fresh build {fresh:?}; cached borrow {cached_borrow:?}");
    }
}
