mod bare;
mod bench;
mod brief;
mod check;
mod io_cmd;
mod creature;
mod expect;
mod fit;
mod help;
mod make;
mod making;
mod mask;
mod one_sheet;
mod photo_cmd;
mod picture;
mod scene_models;
mod ship;
mod round;
mod schema_doctor;
mod validate;
mod vary;
mod wal_frame;

use reze_export::{
    export_glb_bytes_with_format, pack_glb_ktx2_with_options, sha256_hex, Supercompression,
};
use reze_ops::SceneSnapshot;
use reze_protocol::{parse_wire_request, Request, Response};
use reze_scene::glb_import::parse_glb;
use reze_scene::wal::WalWriter;
use reze_scene::{SceneData, SceneStore};
use reze_types::{ErrorCode, TextureFormat};
use serde_json::{json, Value};
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

const USAGE: &str = "reze CLI / headless JSONL daemon\n\
         Usage:\n\
           reze --json <job> ...   (one short result or error, see docs/cli.md)\n\
           reze make <script.rz> -o <out.glb> [--set name=value] [--emit <script.jsonl>] [--textures 512|1k|2k|4k|8k] [--no-check]\n\
                     [--max-triangles <n>] [--share off|auto|all] [--instancing] [--quantize] [--compress] [--optimize]\n\
                     [--lods <n>] [--cache <dir>] [--no-cache] [--times]\n\
                     [--sheet <picture.png> [--views 35:20,...] [--zoom part]]   (one round: draft, check, pictures, what changed)\n\
           reze edit <script.rz> <name> <code> -o <changed.rz>\n\
           reze measure <script.rz> [--part NAME | --gap A B | --at X Y Z]   (meters)\n\
           reze vary <script.rz> --set name=v1,v2,... [--out <dir>] [--pick <ID> --save-as <out.rz>]\n\
           reze check <script.rz | model.glb> [--json | --totals-only | --compact [--offset N] [--limit N]] [--html REPORT.html] [--tol 0.5mm] [--gap 2mm]\n\
           reze making <script.rz | model.glb> [--part NAME] [--density 7850] [--pull y] [--draft 1deg] [--wall 1mm] [--json]   (volume, mass, thinnest wall, draft, undercut)\n\
           reze mask <script.rz> <mask> [-o <out.png>]   (what a paint mask covers, in words and as a picture)\n\
           reze shot <model.rz|.glb> -o <out.png> [--views 35:25,...] [--zoom part] (reze shot --help)\n\
           reze film <model.rz|.glb> --out <out.png> [--env sky|studio|file.hdr] (reze film --help)\n\
           reze view <model.rz|.glb> [--play] (reze view --help)\n\
           reze scans [search words]   (scanned surfaces for scan(\"name\"))\n\
           reze photo-scan <photo.jpg|.png> --name <my_brick> --size 1.2m [--class <name>] [--lib <dir>] [--max 1k|2k|4k] [--replace]   (a photo becomes scan(\"my_brick\"))\n\
           reze bench [--quick|--big] [--keep <dir>]\n\
           reze bench --scoreboard <crossing-signal.rz> --json <report.json> [--keep <new-dir>]\n\
           reze guide [topic]   (words: every word by purpose, motion, placing, parts, surfaces, modifiers, materials, creatures, physics, or any word)\n\
           reze examples [words]   (finished scripts to start from)\n\
           reze compare <model.glb> --ref <picture> [-o <folder>]   (--help lists all options)\n\
           reze fit <model.rz> --spec <fit.json> -o <folder> [--budget N] [--save-as <new.rz>] [--json]\n\
           reze expect <model.rz> [--set name=value]...\n\
           reze measure-ref <picture> --known \"x,y x,y = 7m\" --points \"name: x,y x,y\"\n\
           reze measure-ref <drawing> --axes \"x: x,y x,y; y: ..; z: ..\" --known \"x,y x,y = 7m\" [-o <folder>]   (camera of an angled drawing)\n\
           reze look-check <model.glb> [-o <folder>]\n\
           reze mcp [--author]    (Model Context Protocol server on stdio)\n\
           reze lsp [--check <script.rz> ... [--json]]   (mistakes and fixes in an editor as you type; --check lists them without building)\n\
           reze serve [--save-op-log <path>] [--listen 127.0.0.1:<port>] [--wal <path>] [--max-undo <n>]\n\
           reze run-script <script.jsonl> [--save-op-log <path>] [--wal <path>] [--max-undo <n>] [--quiet]\n\
           reze validate-script <script.jsonl> [--strict-refs] [--json]\n\
           reze replay <op_log.jsonl> [--export <out.glb>] [--save-scene <out.json>]\n\
           reze export <scene.json> <out.glb> [--non-deterministic] [--format png|uastc|etc1s|bc7|rgba8]\n\
           reze pack-ktx2 <in.glb> <out.glb> [--format uastc|etc1s|bc7|rgba8] [--zstd]  (default or --zstd alone: only what gets smaller)\n\
           reze one-sheet <in.glb> <out.glb> [--size 2048] [--density 256]  (pack imported textured materials onto 1 sheet)\n\
           reze info <scene.json | model.glb>\n\
           reze schema [--json]\n\
           reze ship <script.rz | model.glb> --for <profile> -o <dir>   (game files with collision and detail levels)\n\
           reze convert <in> -o <out.glb> [--unit mm|cm|m|in] [--up y|z]\n\
           reze check-creature <model.glb>\n\
           reze doctor\n\
           reze help [command] | reze --version";

fn print_usage() {
    eprintln!("{USAGE}");
}

/// Runs `reze COMMAND --help` for a command that prints its own help.
fn own_help(command: &str) -> i32 {
    let run = env::current_exe().and_then(|exe| process::Command::new(exe).args([command, "--help"]).status());
    run.ok().and_then(|s| s.code()).unwrap_or(1)
}

/// The lines about one command, for `reze COMMAND --help`.
fn usage_of(command: &str) -> Option<String> {
    let mut out: Vec<&str> = Vec::new();
    for line in USAGE.lines().map(str::trim).skip(2) {
        let mine = match line.strip_prefix("reze ") {
            Some(rest) => rest.split(' ').next() == Some(command),
            // a line of options goes on from the one above
            None => !out.is_empty(),
        };
        if mine {
            out.push(line);
        } else if !out.is_empty() {
            break;
        }
    }
    let more = match command {
        "make" => "-o the .glb (or .usda, .stl, .3mf, without --emit) | --textures 1k for drafts, 4k or 8k for masters | --set changes a `let` | --no-check skips the search for crossing and loose parts\nPrints JSON: size (x y z in meters), span (lowest and highest corner: is it centered, does it stand on y 0), total_triangles, heaviest parts, lights, glb_bytes. Next: `reze shot`, `reze guide export`",
        "check" => "Names parts that cross, touch nothing or have broken triangles, at rest and through every clip, with place and fix.\n--tol overlap tolerance | --gap contact distance | --json full report | --totals-only JSON counts and brief | --compact paged JSON (--offset starts at 0, --limit 1-100, default 10) | --html FILE.html offline report | --flicker opt in to separate serious visible coincident-face warnings at rest in text/JSON (no exit-code change)",
        "making" => "Per part, for whoever makes it. A part that is open gets no volume or mass, with the reason (exit 1).\n--density kg/m3, or 2.7g/cm3 | --pull x, y or z, the way a mold opens | --draft the least wanted | --wall adds up the area of thinner walls",
        "scans" => "Without words it lists every scanned surface. First those in `scans` in this folder, then the library: REZE_SCANS, or `scans` beside the program.",
        "photo-scan" => photo_cmd::HELP,
        "fit" => fit::HELP,
        "guide" => "Use `reze guide quick` to start, `reze guide quick paint` for a short script, `reze guide 'wear()'` for arguments, `reze guide wear` for examples or `reze guide materials` for the whole page. `reze guide words` lists every word by purpose.",
        _ => "",
    };
    (!out.is_empty()).then(|| [out.join("\n"), more.to_string()].join("\n").trim_end().to_string())
}

fn emit_json_line<W: Write>(w: &mut W, resp: &Response) {
    if let Ok(line) = serde_json::to_string(resp) {
        let _ = writeln!(w, "{line}");
        let _ = w.flush();
    }
}

fn extract_rev_u64(val: &Value, key: &str) -> Result<Option<u64>, String> {
    match val.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("'{key}' must be a non-negative integer")),
        Some(_) => Err(format!("'{key}' must be a non-negative integer")),
    }
}

fn is_json_op_wal_mutating(val: &Value) -> bool {
    let op = val.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let validate_only = val
        .get("validate_only")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if validate_only {
        return false;
    }
    !matches!(
        op,
        "ping"
            | "stats"
            | "begin_batch"
            | "rollback"
            | "inspect"
            | "inspect_ex"
            | "export_glb"
            | "export_lod_chain"
            | "save_scene"
            | "budget_audit"
            | "render_preview"
            | "query_bbox"
            | "query_clearance"
            | "query_raycast"
            | "inspect_part"
            | "diff_scene"
            | "shutdown"
    )
}

fn execute_wire_line_unlogged(
    store: &mut SceneStore,
    trimmed: &str,
    line_idx: Option<usize>,
    val: Value,
    parsed: reze_types::RezeResult<reze_protocol::ParsedWireRequest>,
) -> Response {
    let was_in_batch = store.in_batch();

    let (resp, _should_wal, _wal_is_commit) = match parsed {
        Ok(parsed) => {
            if let Request::ExportGlb {
                ref path,
                deterministic,
                texture_format,
            } = parsed.request
            {
                if texture_format != TextureFormat::Png {
                    let validate_only = val
                        .get("validate_only")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let resp = if let Some(exp) = parsed.expected_rev {
                        if exp != store.state.rev {
                            let rolled = store.rollback_if_in_batch();
                            Response::err(
                                store.state.rev,
                                line_idx,
                                ErrorCode::StaleRevision,
                                format!("expected_rev {exp} != current rev {}", store.state.rev),
                                rolled,
                            )
                        } else if validate_only {
                            Response::ok(store.state.rev)
                        } else {
                            export_glb_with_format_resp(
                                store,
                                path,
                                deterministic,
                                texture_format,
                                line_idx,
                            )
                        }
                    } else if validate_only {
                        Response::ok(store.state.rev)
                    } else {
                        export_glb_with_format_resp(
                            store,
                            path,
                            deterministic,
                            texture_format,
                            line_idx,
                        )
                    };
                    (resp, false, false)
                } else {
                    let is_commit = matches!(parsed.request, Request::Commit);
                    let is_mut =
                        is_commit || (!was_in_batch && WalWriter::is_mutating_op(&parsed.request));
                    let resp = store.apply_wire(parsed);
                    (resp, is_mut, is_commit)
                }
            } else {
                let is_commit = matches!(parsed.request, Request::Commit);
                let is_mut =
                    is_commit || (!was_in_batch && WalWriter::is_mutating_op(&parsed.request));
                let resp = store.apply_wire(parsed);
                (resp, is_mut, is_commit)
            }
        }
        Err(parse_err) => {
            if trimmed.contains('$') && val.is_object() {
                let exp = match extract_rev_u64(&val, "expected_rev") {
                    Ok(v) => v,
                    Err(msg) => {
                        let rolled = store.rollback_if_in_batch();
                        return Response::err(
                            store.state.rev,
                            line_idx,
                            ErrorCode::ParseError,
                            msg,
                            rolled,
                        );
                    }
                };
                let base = match extract_rev_u64(&val, "base_rev") {
                    Ok(v) => v,
                    Err(msg) => {
                        let rolled = store.rollback_if_in_batch();
                        return Response::err(
                            store.state.rev,
                            line_idx,
                            ErrorCode::ParseError,
                            msg,
                            rolled,
                        );
                    }
                };
                let is_commit = val.get("op").and_then(|v| v.as_str()) == Some("commit");
                let is_mut = is_commit || (!was_in_batch && is_json_op_wal_mutating(&val));
                let resp = store.apply_raw_expr_json(val, exp, base);
                (resp, is_mut, is_commit)
            } else {
                let rolled = store.rollback_if_in_batch();
                return Response::err(
                    store.state.rev,
                    line_idx,
                    parse_err.code,
                    match line_idx {
                        Some(i) => format!("line {}: {}", i + 1, parse_err.message),
                        None => parse_err.message,
                    },
                    rolled,
                );
            }
        }
    };

    resp
}

fn parse_wire_value(store:&mut SceneStore,trimmed:&str,line_idx:Option<usize>)->Result<Value,Response>{
    serde_json::from_str(trimmed).map_err(|e| {
        let rolled=store.rollback_if_in_batch();
        let detail = reze_protocol::format_wire_parse_error(trimmed, "malformed JSON", &e);
        Response::err(store.state.rev,line_idx,ErrorCode::ParseError,match line_idx{
            Some(i)=>format!("line {}: {detail}",i+1),None=>detail
        },rolled)
    })
}

/// Refuse new WAL commands that cannot be executed in a detached scene or
/// whose external source is not captured yet. Legacy recovery uses unlogged
/// execution, keeping existing on-disk frame semantics.
fn wal_unsupported_command(val:&Value, in_batch:bool)->Option<String>{
    let op=val.get("op").and_then(Value::as_str).unwrap_or("");
    if matches!(op,"reload_kernel"|"apply_kernel_sculpt"|"replay_log"|"load_scene"){
        return Some(format!("WAL_TRANSACTION_UNSUPPORTED: {op} cannot be safely staged/replayed yet; run without --wal"));
    }
    if in_batch && matches!(op,"undo"|"redo"|"set_config"|"save_scene"|"export_glb"|"export_lod_chain"|"render_preview"){
        return Some(format!("WAL_TRANSACTION_UNSUPPORTED: {op} is not supported within a WAL batch"));
    }
    if matches!(op,"batch"|"batch_ex"){
        if let Some(ops)=val.get("ops").and_then(Value::as_array){for sub in ops{if let Some(e)=wal_unsupported_command(sub,true){return Some(e);}}}
    }
    None
}

#[cfg(feature="wal-test-barrier")]
fn wal_after_durable_append_barrier(writer:&WalWriter,rev:u64) {
    let target=env::var("REZE_WAL_TEST_AFTER_DURABLE_APPEND_N").ok().and_then(|n|n.parse::<usize>().ok()).unwrap_or(1);
    if writer.successful_appends()!=target{return;}
    let (Some(ready),Some(release))=(env::var_os("REZE_WAL_TEST_AFTER_DURABLE_APPEND_READY"),env::var_os("REZE_WAL_TEST_AFTER_DURABLE_APPEND_RELEASE"))else{return};
    let ready=std::path::PathBuf::from(ready);let release=std::path::PathBuf::from(release);
    let temp=ready.with_extension(format!("tmp-{}",process::id()));
    let meta=match fs::metadata(&writer.path){Ok(m)=>m,Err(e)=>{eprintln!("WAL test barrier metadata failed: {e}");return;}};
    let marker=json!({"rev":rev,"wal_bytes":meta.len()});
    if let Err(e)=fs::write(&temp,marker.to_string()).and_then(|_|fs::rename(&temp,&ready)){
        eprintln!("WAL test barrier marker failed: {e}");let _=fs::remove_file(temp);return;
    }
    while !release.exists(){thread::sleep(Duration::from_millis(10));}
}

/// Stored command/frame may be the legacy raw JSON or the root's verified
/// content-addressed wrapper. Execution strings are not re-encoded into WAL;
/// the actual stored frame is bounded before any staged scene application.
fn execute_wal_prepared(
    store:&mut SceneStore,
    writer:&mut WalWriter,
    execution_line:&str,
    stored_command:Value,
    wrapped:bool,
    direct_frame:&str,
    line_idx:Option<usize>,
    configure_stage:impl FnOnce(&mut SceneStore)->reze_types::RezeResult<()>,
)->Response {
    store.set_wal_import_refusal(true);
    let val=match parse_wire_value(store,execution_line,line_idx){Ok(v)=>v,Err(r)=>return r};
    let parsed=parse_wire_request(execution_line);
    let op=val.get("op").and_then(Value::as_str).unwrap_or("").to_owned();
    let control=matches!(op.as_str(),"begin_batch"|"commit"|"rollback");
    let commit=op=="commit";
    let was_in_batch=store.in_batch();
    let mutating=match &parsed {
        Ok(p)=>WalWriter::is_mutating_op(&p.request),
        Err(_)=>execution_line.contains('$')&&val.is_object()&&is_json_op_wal_mutating(&val),
    };
    let reject=|store:&SceneStore,message:String|Response::err(store.state.rev,line_idx,ErrorCode::InvalidParameter,message,false);
    if let Some(message)=wal_unsupported_command(&val,was_in_batch){return reject(store,message);}
    // Nonmutating output/query operations retain their old live semantics;
    // a prepared validate-only capture instead executes detached and is discarded.
    if !mutating&&!control&&!wrapped {
        return execute_wire_line_unlogged(store,execution_line,line_idx,val,parsed);
    }
    let append_frame = if commit {
        if was_in_batch {match store.wal_pending_frame(None,reze_scene::wal::MAX_FRAME_LEN){
            Ok(frame)=>frame,Err(e)=>return reject(store,e.message),
        }} else {None}
    } else if mutating && !was_in_batch {
        if let Err(e)=WalWriter::validate_payload(direct_frame){return reject(store,e.message);}
        Some(direct_frame.to_owned())
    } else {None};
    // Before applying any new pending operation, project the complete encoded
    // atomic commit frame. Root captures use transformed stored commands, not
    // hydrated image bytes or source path re-reads.
    let pending_append=was_in_batch&&mutating&&!commit;
    if pending_append {
        if let Err(e)=store.wal_pending_frame(Some((&stored_command,wrapped)),reze_scene::wal::MAX_FRAME_LEN){
            return reject(store,e.message);
        }
    }
    let mut staged=store.fork_for_wal();
    if let Err(e)=configure_stage(&mut staged){return reject(store,e.message);}
    let resp=execute_wire_line_unlogged(&mut staged,execution_line,line_idx,val,parsed);
    if !resp.ok {
        // Legacy semantic errors that abort an open batch still abort it. A
        // failed append, in contrast, never publishes any staged change.
        if was_in_batch&&!staged.in_batch(){store.publish_wal_stage(staged);}
        return resp;
    }
    if op=="begin_batch" {
        staged.wal_begin_pending();
    } else if pending_append {
        if let Err(e)=staged.wal_push_pending(stored_command,wrapped){return reject(store,e.message);}
    }
    #[cfg(feature="wal-test-barrier")]
    let appended = append_frame.is_some();
    if let Some(frame)=append_frame {
        if let Err(e)=writer.append_frame(&frame){
            return Response::err(store.state.rev,line_idx,e.code,format!("{}; staged scene not published",e.message),true);
        }
        #[cfg(feature="wal-test-barrier")]
        {
            wal_after_durable_append_barrier(writer,staged.state.rev);
            reze_scene::wal_blob::wal_blob_test_boundary("after_durable_append");
        }
    }
    if mutating||control{store.publish_wal_stage(staged);}
    #[cfg(feature="wal-test-barrier")]
    if appended { reze_scene::wal_blob::wal_blob_test_boundary("after_scene_publish"); }
    resp
}

fn execute_wire_line(
    store: &mut SceneStore,
    wal: &mut Option<WalWriter>,
    trimmed: &str,
    line_idx: Option<usize>,
) -> Response {
    let value=match parse_wire_value(store,trimmed,line_idx){Ok(v)=>v,Err(r)=>return r};
    // Versioned stored references are an internal WAL-only format, never a public request.
    if wal_frame::is_reserved_frame(&value) {
        let rolled=store.rollback_if_in_batch();
        return Response::err(store.state.rev,line_idx,ErrorCode::InvalidParameter,
            "reserved WAL capture frame is not a public command",rolled);
    }
    if let Some(writer)=wal.as_mut(){
        if wal_frame::is_capture_command(&value) {
            // Capture reserializes the request: reject duplicate JSON keys before
            // that conversion can silently discard a conflicting material or path.
            let value=match reze_types::imported::parse_unique_json(trimmed.as_bytes()) {
                Ok(v)=>v,
                Err(e)=>{let rolled=store.rollback_if_in_batch();return Response::err(store.state.rev,line_idx,ErrorCode::ParseError,e,rolled)}
            };
            let validate_only=matches!(value.get("op").and_then(Value::as_str),Some("batch"|"batch_ex"))
                && value.get("validate_only").and_then(Value::as_bool)==Some(true);
            // Validate-only uses the isolated transaction and has no append or blob publication.
            if validate_only {
                return execute_wal_prepared(store,writer,trimmed,value,true,trimmed,line_idx,|stage|{
                    stage.set_wal_import_refusal(false);
                    Ok(())
                });
            }
            let prepared=match wal_frame::prepare_command(&writer.path,value){
                Ok(p)=>p,Err(e)=>{let rolled=store.rollback_if_in_batch();return Response::err(store.state.rev,line_idx,e.code,e.message,rolled)}
            };
            let frame=match prepared.frame(){Ok(s)=>s,Err(e)=>return Response::err(store.state.rev,line_idx,e.code,e.message,false)};
            let execution=match serde_json::to_string(&prepared.execution){Ok(s)=>s,Err(e)=>return Response::err(store.state.rev,line_idx,ErrorCode::ParseError,e.to_string(),false)};
            let captures=prepared.glbs;
            return execute_wal_prepared(store,writer,&execution,prepared.stored,prepared.captured,&frame,line_idx,move|stage|{
                stage.install_wal_captured_imports(captures)?;
                stage.set_wal_import_refusal(false);
                Ok(())
            });
        }
        return execute_wal_prepared(store,writer,trimmed,value,false,trimmed,line_idx,|_|Ok(()));
    }
    execute_wire_line_unlogged(store,trimmed,line_idx,value,parse_wire_request(trimmed))
}

fn recover_wal_into_store(wal_path: &str, store: &mut SceneStore) -> Result<WalWriter, String> {
    let (writer, frames) =
        WalWriter::open_and_recover(wal_path).map_err(|e| format!("WAL open failed: {e}"))?;
    // Legacy frames keep their original replay path contract; new frames hydrate
    // immutable verified blob references before any scene operation.
    store.set_wal_import_refusal(false);
    let mut referenced_blobs = std::collections::BTreeSet::new();
    for (idx, frame) in frames.iter().enumerate() {
        let value:Value=serde_json::from_str(frame).map_err(|e|format!("WAL replay frame {} invalid JSON: {e}",idx+1))?;
        store.reading_old_log = true;
        let resp=if wal_frame::is_reserved_frame(&value){
            let unique=reze_types::imported::parse_unique_json(frame.as_bytes()).map_err(|e|format!("WAL replay frame {}: {e}",idx+1))?;
            let prepared=wal_frame::hydrate_frame(&writer.path,unique).map_err(|e|format!("WAL replay frame {}: {e}",idx+1))?;
            referenced_blobs.extend(prepared.referenced_blobs);
            store.install_wal_captured_imports(prepared.glbs).map_err(|e|format!("WAL replay frame {}: {e}",idx+1))?;
            let execution=serde_json::to_string(&prepared.execution).map_err(|e|e.to_string())?;
            let response=execute_wire_line(store,&mut None,&execution,Some(idx));
            store.clear_wal_captured_imports();
            response
        }else{
            execute_wire_line(store,&mut None,frame.trim(),Some(idx))
        };
        store.reading_old_log = false;
        for w in &resp.warnings {
            if w.contains("the log holds") { eprintln!("WAL replay frame {}: {w}", idx + 1); }
        }
        if !resp.ok {
            return Err(format!("WAL replay frame {} failed: {}",idx+1,resp.message.unwrap_or_else(||"unknown error".into())));
        }
    }
    // Only after all committed frames have replayed successfully, under the writer lock.
    // A dropped record may be all that still names an imported model, so keep both.
    if !reze_scene::wal::has_dropped_tail(&writer.path).map_err(|e| format!("WAL orphan cleanup failed: {e}"))? {
        reze_scene::wal_blob::BlobStore::cleanup_existing(&writer.path, &referenced_blobs)
            .map_err(|e| format!("WAL orphan cleanup failed: {e}"))?;
    }
    if let Some(note) = writer.dropped_tail_note() {
        eprintln!("warning: {note}");
    }
    store.set_wal_import_refusal(true);
    Ok(writer)
}


struct DaemonRuntime {
    store: SceneStore,
    wal: Option<WalWriter>,
    // Each streaming transaction belongs to its TCP handler.
    batch_owner: Option<thread::ThreadId>,
}

impl DaemonRuntime {
    fn execute_client_line(&mut self, client: thread::ThreadId, line: &str) -> Response {
        if self.store.in_batch() && self.batch_owner != Some(client) {
            // Reject before parsing or dispatch: malformed commands may roll back
            // and queries could read uncommitted state.
            return Response::err(
                self.store.state.rev,
                None,
                ErrorCode::BatchNesting,
                "streaming batch is owned by another TCP connection; retry after it closes",
                false,
            );
        }
        let response = execute_wire_line(&mut self.store, &mut self.wal, line, None);
        self.batch_owner = self.store.in_batch().then_some(client);
        response
    }

    fn disconnect_client(&mut self, client: thread::ThreadId) {
        if self.batch_owner == Some(client) {
            let _ = self.store.rollback_if_in_batch();
            self.batch_owner = None;
        }
    }
}

// SAFETY: `DaemonRuntime` is exclusively accessed while holding a `Mutex`, and
// `KernelHost`'s Win32 `HMODULE` / function pointers are process-global handles.
struct SendRuntime(DaemonRuntime);
unsafe impl Send for SendRuntime {}

/// The first answer a client gets says so if opening the log dropped a change.
fn warn_dropped_tail(told: &mut bool, wal: &Option<WalWriter>, resp: &mut Response) {
    if !std::mem::replace(told, true) {
        resp.warnings.extend(wal.as_ref().and_then(WalWriter::dropped_tail_note));
    }
}

fn is_shutdown_response(resp: &Response) -> bool {
    resp.ok
        && resp
            .data
            .as_ref()
            .and_then(|d| d.get("shutdown"))
            .and_then(|v| v.as_bool())
            == Some(true)
}

#[cfg(test)]
fn handle_tcp_client(stream: TcpStream, rt: Arc<Mutex<SendRuntime>>) {
    handle_tcp_client_with_shutdown(stream, rt, None);
}

fn handle_tcp_client_with_shutdown(
    stream: TcpStream,
    rt: Arc<Mutex<SendRuntime>>,
    shutdown: Option<(Arc<AtomicBool>, SocketAddr)>,
) {
    let Ok(read_stream) = stream.try_clone() else {
        return;
    };
    if shutdown.is_some() {
        let _ = read_stream.set_read_timeout(Some(Duration::from_millis(50)));
    }
    let mut reader = BufReader::new(read_stream);
    let mut writer = BufWriter::new(stream);
    let mut line = String::new();
    let client = thread::current().id();
    let mut told = false;

    loop {
        if let Some((ref flag, _)) = shutdown {
            if flag.load(Ordering::Acquire) {
                break;
            }
        }
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = line.trim().to_string();
                line.clear();
                if trimmed.is_empty() {
                    continue;
                }
                let resp = {
                    let mut guard = match rt.lock() {
                        Ok(g) => g,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    let mut resp = guard.0.execute_client_line(client, &trimmed);
                    warn_dropped_tail(&mut told, &guard.0.wal, &mut resp);
                    resp
                };
                let stop = is_shutdown_response(&resp);
                let sent = serde_json::to_writer(&mut writer, &resp).is_ok()
                    && writeln!(writer).is_ok()
                    && writer.flush().is_ok();
                if stop {
                    if let Some((ref flag, wake_addr)) = shutdown {
                        flag.store(true, Ordering::SeqCst);
                        let connect_ip = match wake_addr.ip() {
                            std::net::IpAddr::V4(ip) if ip.is_unspecified() => {
                                std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
                            }
                            std::net::IpAddr::V6(ip) if ip.is_unspecified() => {
                                std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST)
                            }
                            ip => ip,
                        };
                        let connect_addr = SocketAddr::new(connect_ip, wake_addr.port());
                        let _ = TcpStream::connect_timeout(&connect_addr, Duration::from_millis(200));
                    }
                    break;
                }
                if !sent {
                    break;
                }
            }
            Err(ref e)
                if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
    // EOF, socket failure and shutdown release only an owned transaction.
    let mut guard = match rt.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    guard.0.disconnect_client(client);
}

fn cmd_serve(args: &[String]) -> i32 {
    let mut save_op_log: Option<String> = None;
    let mut listen_addr: Option<String> = None;
    let mut wal_path: Option<String> = None;
    let mut max_undo: Option<usize> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--save-op-log" if i + 1 < args.len() => {
                save_op_log = Some(args[i + 1].clone());
                i += 2;
            }
            "--listen" if i + 1 < args.len() => {
                listen_addr = Some(args[i + 1].clone());
                i += 2;
            }
            "--wal" if i + 1 < args.len() => {
                wal_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--max-undo" if i + 1 < args.len() => {
                match args[i + 1].parse::<usize>() {
                    Ok(v) if v >= 1 => max_undo = Some(v),
                    _ => {
                        eprintln!("--max-undo must be a positive integer");
                        return 2;
                    }
                }
                i += 2;
            }
            other => {
                eprintln!("unknown serve option: {other}");
                return 2;
            }
        }
    }

    let mut store = SceneStore::new();
    // Gate op_log retention to --save-op-log so bounded-undo long sessions stay flat in RSS
    store.record_op_log = save_op_log.is_some();
    if let Some(mu) = max_undo {
        store.max_undo = mu;
        store.undo_ring.set_max_len(mu);
    }

    let mut wal = if let Some(ref wp) = wal_path {
        match recover_wal_into_store(wp, &mut store) {
            Ok(w) => Some(w),
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
    } else {
        None
    };

    if let Some(addr) = listen_addr {
        let listener = match TcpListener::bind(&addr) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("failed binding TCP listener '{addr}': {e}");
                return 1;
            }
        };
        let local_addr = match listener.local_addr() {
            Ok(a) => a,
            Err(e) => {
                eprintln!("failed querying local_addr: {e}");
                return 1;
            }
        };
        let port = local_addr.port();
        println!("LISTENING {port}");
        let _ = io::stdout().flush();

        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let rt = Arc::new(Mutex::new(SendRuntime(DaemonRuntime { store, wal, batch_owner: None })));
        let mut handles: Vec<thread::JoinHandle<()>> = Vec::new();
        for incoming in listener.incoming() {
            if shutdown_flag.load(Ordering::Acquire) {
                break;
            }
            match incoming {
                Ok(stream) => {
                    if shutdown_flag.load(Ordering::Acquire) {
                        drop(stream);
                        break;
                    }
                    handles.retain(|h| !h.is_finished());
                    let rt_c = Arc::clone(&rt);
                    let sd_c = (Arc::clone(&shutdown_flag), local_addr);
                    handles.push(thread::spawn(move || {
                        handle_tcp_client_with_shutdown(stream, rt_c, Some(sd_c))
                    }));
                }
                Err(e) => {
                    eprintln!("TCP accept error: {e}");
                    break;
                }
            }
        }
        for h in handles {
            let _ = h.join();
        }
        if let Some(ref p) = save_op_log {
            let guard = match rt.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            let content = if guard.0.store.op_log().is_empty() {
                String::new()
            } else {
                guard.0.store.op_log().join("\n") + "\n"
            };
            if let Err(e) = reze_files::write(p, content) {
                eprintln!("failed writing op log '{p}': {e}");
                return 1;
            }
        }
        drop(rt);
        return 0;
    }

    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());

    let mut told = false;
    for (line_idx, line_res) in stdin.lock().lines().enumerate() {
        let line = match line_res {
            Ok(l) => l,
            Err(e) => {
                let rolled = store.rollback_if_in_batch();
                let resp = Response::err(
                    store.state.rev,
                    Some(line_idx),
                    ErrorCode::IoError,
                    format!("stdin read error: {e}"),
                    rolled,
                );
                emit_json_line(&mut out, &resp);
                return 1;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut resp = execute_wire_line(&mut store, &mut wal, trimmed, Some(line_idx));
        warn_dropped_tail(&mut told, &wal, &mut resp);
        let stop = is_shutdown_response(&resp);
        emit_json_line(&mut out, &resp);
        if stop {
            break;
        }
    }

    // Check unexpected EOF while a batch is still open
    if store.in_batch() {
        let rolled = store.rollback_if_in_batch();
        let resp = Response::err(
            store.state.rev,
            None,
            ErrorCode::ParseError,
            "unexpected EOF inside uncommitted begin_batch; rolled back",
            rolled,
        );
        emit_json_line(&mut out, &resp);
        eprintln!("reze serve: unexpected EOF inside uncommitted begin_batch; rolled back");
        if let Some(ref p) = save_op_log {
            let content = if store.op_log().is_empty() {
                String::new()
            } else {
                store.op_log().join("\n") + "\n"
            };
            let _ = reze_files::write(p, content);
        }
        return 1;
    }

    if let Some(ref p) = save_op_log {
        let content = if store.op_log().is_empty() {
            String::new()
        } else {
            store.op_log().join("\n") + "\n"
        };
        if let Err(e) = reze_files::write(p, content) {
            eprintln!("failed writing op log '{p}': {e}");
            return 1;
        }
    }
    0
}

fn cmd_run_script(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("run-script requires <script.jsonl>");
        return 2;
    }
    let script_path = &args[0];
    let mut save_op_log: Option<String> = None;
    let mut wal_path: Option<String> = None;
    let mut max_undo: Option<usize> = None;
    let mut quiet = false;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--save-op-log" if i + 1 < args.len() => {
                save_op_log = Some(args[i + 1].clone());
                i += 2;
            }
            "--wal" if i + 1 < args.len() => {
                wal_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--max-undo" if i + 1 < args.len() => {
                match args[i + 1].parse::<usize>() {
                    Ok(v) if v >= 1 => max_undo = Some(v),
                    _ => {
                        eprintln!("--max-undo must be a positive integer");
                        return 2;
                    }
                }
                i += 2;
            }
            "--quiet" => {
                quiet = true;
                i += 1;
            }
            other => {
                eprintln!("unknown run-script option: {other}");
                return 2;
            }
        }
    }

    reze_files::used(script_path);
    for p in [&save_op_log, &wal_path].into_iter().flatten() {
        if let Err(e) = reze_files::check(p) {
            eprintln!("{e}");
            return 1;
        }
    }
    let text = match fs::read_to_string(script_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("failed reading '{script_path}': {e}");
            return 1;
        }
    };

    let stdout = io::stdout();
    let mut out = BufWriter::new(stdout.lock());
    let mut store = SceneStore::new();
    store.record_op_log = save_op_log.is_some();
    if let Some(mu) = max_undo {
        store.max_undo = mu;
        store.undo_ring.set_max_len(mu);
    }

    let mut wal = if let Some(ref wp) = wal_path {
        match recover_wal_into_store(wp, &mut store) {
            Ok(w) => Some(w),
            Err(e) => {
                eprintln!("{e}");
                return 1;
            }
        }
    } else {
        None
    };

    let mut had_err = false;
    let mut told = false;
    if wal.is_none() { store.prepare_ahead(&text.lines().collect::<Vec<_>>()); }
    for (line_idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut resp = execute_wire_line(&mut store, &mut wal, trimmed, Some(line_idx));
        warn_dropped_tail(&mut told, &wal, &mut resp);
        if !resp.ok {
            had_err = true;
        }
        if !quiet || !resp.ok {
            emit_json_line(&mut out, &resp);
        }
        if !resp.ok || is_shutdown_response(&resp) {
            break;
        }
    }

    if store.in_batch() {
        let rolled = store.rollback_if_in_batch();
        let resp = Response::err(
            store.state.rev,
            None,
            ErrorCode::ParseError,
            "unexpected EOF inside uncommitted begin_batch; rolled back",
            rolled,
        );
        emit_json_line(&mut out, &resp);
        had_err = true;
    }

    if let Some(ref p) = save_op_log {
        let content = if store.op_log().is_empty() {
            String::new()
        } else {
            store.op_log().join("\n") + "\n"
        };
        if let Err(e) = reze_files::write(p, content) {
            eprintln!("failed writing op log '{p}': {e}");
            return 1;
        }
    }

    if quiet && !had_err {
        println!("{}", serde_json::to_string(&store.stats()).unwrap_or_default());
    }
    if had_err {
        1
    } else {
        0
    }
}

fn cmd_replay(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("replay requires <op_log.jsonl>");
        return 2;
    }
    let log_path = &args[0];
    let mut export_path: Option<String> = None;
    let mut scene_path: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--export" if i + 1 < args.len() => {
                export_path = Some(args[i + 1].clone());
                i += 2;
            }
            "--save-scene" if i + 1 < args.len() => {
                scene_path = Some(args[i + 1].clone());
                i += 2;
            }
            other => {
                eprintln!("unknown replay option: {other}");
                return 2;
            }
        }
    }

    reze_files::used(log_path);
    for p in [&scene_path, &export_path].into_iter().flatten() {
        if let Err(e) = reze_files::check(p) {
            eprintln!("{e}");
            return 1;
        }
    }
    let mut store = SceneStore::new();
    let resp = store.apply(Request::ReplayLog {
        path: log_path.clone(),
    });
    if !resp.ok {
        eprintln!(
            "replay failed: {}",
            resp.message.unwrap_or_else(|| "unknown error".into())
        );
        return 1;
    }
    if let Some(sp) = scene_path {
        let r = store.apply(Request::SaveScene { path: sp });
        if !r.ok {
            eprintln!("save_scene failed: {:?}", r.message);
            return 1;
        }
    }
    if let Some(ep) = export_path {
        let r = store.apply(Request::ExportGlb {
            path: ep,
            deterministic: true,
            texture_format: Default::default(),
        });
        if !r.ok {
            eprintln!("export_glb failed: {:?}", r.message);
            return 1;
        }
        println!("{}", serde_json::to_string(&r).unwrap_or_default());
    } else {
        println!("{}", serde_json::to_string(&resp).unwrap_or_default());
    }
    0
}

fn parse_texture_format(s: &str) -> Result<TextureFormat, String> {
    match s.to_ascii_lowercase().as_str() {
        "png" => Ok(TextureFormat::Png),
        "uastc" | "ktx2_uastc" | "ktx2-uastc" => Ok(TextureFormat::Ktx2Uastc),
        "etc1s" | "ktx2_etc1s" | "ktx2-etc1s" => Ok(TextureFormat::Ktx2Etc1s),
        "bc7" | "ktx2_bc7" | "ktx2-bc7" => Ok(TextureFormat::Ktx2Bc7),
        "rgba8" | "ktx2_rgba8" | "ktx2-rgba8" => Ok(TextureFormat::Ktx2Rgba8),
        other => Err(format!(
            "unknown texture format '{other}' (expected png|uastc|etc1s|bc7|rgba8)"
        )),
    }
}

fn export_glb_with_format_resp(
    store: &mut SceneStore,
    path: &str,
    deterministic: bool,
    texture_format: TextureFormat,
    line_idx: Option<usize>,
) -> Response {
    if let Err(e) = reze_export::reject_usd_glb_target(std::path::Path::new(path)) {
        return Response::err(store.state.rev, line_idx, e.code, e.message, false);
    }
    let laid = store.state.laid();
    let bytes = match export_glb_bytes_with_format(
        &store.state.laid_view(&laid),
        deterministic,
        texture_format,
    )
    .and_then(|b| store.state.finish_glb(b))
    {
        Ok(b) => b,
        Err(e) => {
            return Response::err(store.state.rev, line_idx, e.code, e.message, false);
        }
    };
    if let Some(parent) = std::path::Path::new(path).parent() {
        if !parent.as_os_str().is_empty() {
            if let Err(e) = fs::create_dir_all(parent) {
                return Response::err(
                    store.state.rev,
                    line_idx,
                    ErrorCode::IoError,
                    e.to_string(),
                    false,
                );
            }
        }
    }
    if let Err(e) = reze_files::write(path, &bytes) {
        return Response::err(
            store.state.rev,
            line_idx,
            ErrorCode::IoError,
            e.to_string(),
            false,
        );
    }
    let sha_hex = sha256_hex(&bytes);
    let mut r = Response::ok(store.state.rev);
    r.data = Some(json!({
        "path": path,
        "bytes": bytes.len(),
        "sha256": sha_hex,
    }));
    r.warnings = store.glow_warnings();
    r
}

fn cmd_export(args: &[String]) -> i32 {
    if args.len() < 2 {
        eprintln!("export requires <scene.json> <out.glb>");
        return 2;
    }
    let scene_path = &args[0];
    let out_path = &args[1];
    let mut deterministic = true;
    let mut texture_format = TextureFormat::Png;
    let mut as_usda = reze_export::is_usda_path(std::path::Path::new(out_path));
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--non-deterministic" => {
                deterministic = false;
                i += 1;
            }
            "--format" if i + 1 < args.len() => {
                if args[i + 1].eq_ignore_ascii_case("usda") {
                    as_usda = true;
                } else {
                    match parse_texture_format(&args[i + 1]) {
                        Ok(f) => texture_format = f,
                        Err(e) => {
                            eprintln!("{e}");
                            return 2;
                        }
                    }
                }
                i += 2;
            }
            other => {
                eprintln!("unknown export option: {other}");
                return 2;
            }
        }
    }

    reze_files::used(scene_path);
    if let Err(e) = reze_files::check(out_path) {
        eprintln!("{e}");
        return 1;
    }
    let text = match fs::read_to_string(scene_path) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("failed reading '{scene_path}': {e}");
            return 1;
        }
    };
    let snap: SceneSnapshot = match serde_json::from_str(&text) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("failed parsing scene '{scene_path}': {e}");
            return 1;
        }
    };
    let data = match SceneData::open_snapshot(snap) {
        Ok((d, notes)) => {
            for note in notes {
                eprintln!("warning: {note}");
            }
            d
        }
        Err(e) => {
            eprintln!("invalid scene '{scene_path}': {e}");
            return 1;
        }
    };
    let laid = data.laid();
    let view = data.laid_view(&laid);
    if as_usda {
        let report = match reze_export::export_usda_file(
            &view,
            std::path::Path::new(out_path),
            &reze_export::UsdaExportOptions::default(),
        ) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("USDA export error: {e}");
                return 1;
            }
        };
        println!(
            "{}",
            json!({
                "ok": true,
                "out": out_path,
                "bytes": report.bytes_written,
                "meshes": report.mesh_count,
                "materials": report.material_count,
                "format": "usda",
                "left_out": report.left_out
            })
        );
        return 0;
    }
    if let Err(e) = reze_export::reject_usd_glb_target(std::path::Path::new(out_path)) {
        eprintln!("GLB export error: {e}");
        return 1;
    }
    let bytes = match export_glb_bytes_with_format(&view, deterministic, texture_format) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("GLB export error: {e}");
            return 1;
        }
    };
    if let Some(parent) = std::path::Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    if let Err(e) = reze_files::write(out_path, &bytes) {
        eprintln!("failed writing '{out_path}': {e}");
        return 1;
    }
    for w in reze_export::glow_warnings(view.materials.iter().map(|m| m.1)) {
        eprintln!("warning: {w}");
    }
    println!(
        "{}",
        json!({"ok": true, "out": out_path, "bytes": bytes.len(), "deterministic": deterministic, "format": texture_format})
    );
    0
}

fn cmd_pack_ktx2(args: &[String]) -> i32 {
    match pack(args) {
        Ok(v) => { println!("{v}"); 0 }
        Err((code, e)) => { eprintln!("{e}"); code }
    }
}

fn pack(args: &[String]) -> Result<Value, (i32, String)> {
    if args.len() < 2 {
        return Err((2, "pack-ktx2 requires <in.glb> <out.glb> [--format uastc|etc1s|bc7|rgba8] [--zstd]".into()));
    }
    let in_path = &args[0];
    let out_path = &args[1];
    let mut format = TextureFormat::Ktx2Bc7;
    // The smaller-only path already uses BC7 + Zstandard.
    let auto = !args[2..].iter().any(|a| a == "--format" || a == "--no-supercompression");
    let mut supercompression: Option<Supercompression> = None;
    let mut deterministic = true;
    let mut i = 2;
    while i < args.len() {
        match args[i].as_str() {
            "--format" if i + 1 < args.len() => {
                match parse_texture_format(&args[i + 1]) {
                    Ok(TextureFormat::Png) => {
                        return Err((2, "pack-ktx2 requires a KTX2 format (uastc|etc1s|bc7|rgba8)".into()));
                    }
                    Ok(f) => format = f,
                    Err(e) => return Err((2, e)),
                }
                i += 2;
            }
            "--zstd" => {
                supercompression = Some(Supercompression::Zstd(3));
                i += 1;
            }
            "--no-supercompression" => {
                supercompression = Some(Supercompression::None);
                i += 1;
            }
            "--non-deterministic" => {
                deterministic = false;
                i += 1;
            }
            other => return Err((2, format!("unknown pack-ktx2 option: {other}"))),
        }
    }

    let t0 = std::time::Instant::now();
    reze_files::used(in_path);
    reze_files::check(out_path).map_err(|e| (1, e.to_string()))?;
    let in_bytes = fs::read(in_path).map_err(|e| (1, format!("failed reading '{in_path}': {e}")))?;
    let packed = if auto {
        reze_export::pack_glb_ktx2_smaller(&in_bytes).map(|(b, n)| (b, Some(n)))
    } else {
        pack_glb_ktx2_with_options(&in_bytes, format, supercompression, deterministic).map(|b| (b, None))
    };
    let (out_bytes, note) = packed.map_err(|e| (1, format!("pack-ktx2 error: {e}")))?;
    if let Some(parent) = std::path::Path::new(out_path).parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    reze_files::write(out_path, &out_bytes).map_err(|e| (1, format!("failed writing '{out_path}': {e}")))?;
    let growth = out_bytes.len().saturating_sub(in_bytes.len());
    let warning = (growth > 0).then(|| format!(
        "forced packing grew the file by {growth} bytes. Omit --format and --no-supercompression to keep only savings"
    ));
    if let Some(msg) = &warning {
        eprintln!("warning: {msg}");
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let mb = |n: usize| n as f64 / 1e6;
    let did = match &note {
        Some(n) => format!(
            "BC7+zstd for {} pictures (PSNR worst {:.1} dB, mean {:.1} dB), {} left as they were (packing would grow them)",
            n.packed, n.worst_db, n.mean_db, n.kept
        ),
        None => format!("{format:?} as asked"),
    };
    let grew = if growth > 0 { " (BIGGER than the input)" } else { "" };
    eprintln!("pack-ktx2: {:.1} MB -> {:.1} MB{grew}; {did}", mb(in_bytes.len()), mb(out_bytes.len()));
    Ok(json!({
            "ok": true,
            "in": in_path,
            "out": out_path,
            "format": format,
            "packed": note.map(|n| n.packed),
            "kept": note.map(|n| n.kept),
            "worst_psnr_db": note.map(|n| n.worst_db),
            "bytes_before": in_bytes.len(),
            "bytes_after": out_bytes.len(),
            "grew": growth > 0,
            "growth_bytes": growth,
            "warning": warning,
            "elapsed_ms": elapsed_ms,
            "deterministic": deterministic,
    }))
}

fn cmd_info(args: &[String]) -> i32 {
    if args.is_empty() {
        eprintln!("info requires <scene.json | model.glb>");
        return 2;
    }
    let path = &args[0];
    if path.to_ascii_lowercase().ends_with(".glb") {
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                eprintln!("failed reading '{path}': {e}");
                return 1;
            }
        };
        match parse_glb(&bytes, "") {
            Ok(imp) => {
                let total_tris: usize = imp.meshes.iter().map(|(_, _, m)| m.indices.len()).sum();
                println!(
                    "{}",
                    serde_json::to_string_pretty(&json!({
                        "kind": "glb",
                        "path": path,
                        "bytes": bytes.len(),
                        "materials": imp.materials.len(),
                        "meshes": imp.meshes.len(),
                        "nodes": imp.nodes.len(),
                        "unique_mesh_triangles": total_tris,
                    }))
                    .unwrap_or_default()
                );
                0
            }
            Err(e) => {
                eprintln!("GLB parse error: {e}");
                1
            }
        }
    } else {
        let mut store = SceneStore::new();
        let lr = store.apply(Request::LoadScene { path: path.clone() });
        if !lr.ok {
            eprintln!("load_scene failed: {:?}", lr.message);
            return 1;
        }
        let ir = store.apply(Request::Inspect { target: None });
        println!(
            "{}",
            serde_json::to_string_pretty(&ir.data).unwrap_or_default()
        );
        0
    }
}

fn main() {
    let args = help::spaced(env::args().skip(1));
    if args.is_empty() {
        print_usage();
        process::exit(2);
    }
    // commands that print their own, longer help
    const OWN: [&str; 8] = ["compare", "measure-ref", "look-check", "shot", "view", "film", "bench", "mcp"];
    if args[0] != "--json" && args[1..].iter().any(|a| a == "--help" || a == "-h") && !OWN.contains(&args[0].as_str()) {
        if let Some(text) = usage_of(&args[0]) {
            println!("{text}");
            process::exit(0);
        }
    }
    // these run once, so whatever they read must still be there afterwards
    if args[0] != "serve" && args[0] != "mcp" {
        reze_files::guard();
    }
    scene_models::start();
    let code = match args[0].as_str() {
        "model-for-scene" => scene_models::cmd_build(&args[1..]),
        "--json" => brief::run(&args[1..]),
        "edit" | "measure" => brief::run(&args),
        "make" => make::cmd_make(&args[1..]),
        "vary" => vary::cmd_vary(&args[1..]),
        "fit" => fit::cmd(&args[1..]),
        "check" => check::cmd_check(&args[1..]),
        "making" => making::cmd_making(&args[1..]),
        "expect" => expect::cmd_expect(&args[1..]),
        "compare" => reze_eyes::cli::compare_cmd(&args[1..]),
        "measure-ref" => reze_eyes::cli::measure_cmd(&args[1..]),
        "look-check" => reze_eyes::look::run(&args[1..]),
        "mask" => mask::cmd_mask(&args[1..]),
        "shot" => picture::cmd_shot(&args[1..]),
        "view" => picture::cmd_view(&args[1..]),
        "film" => picture::cmd_film(&args[1..]),
        "bench" => bench::cmd_bench(&args[1..]),
        "ship" => ship::cmd_ship(&args[1..]),
        "check-creature" => creature::cmd_check(&args[1..]),
        "mcp" if args[1..] == ["--author"] => reze_mcp::serve_author(),
        "mcp" => reze_mcp::serve(),
        "guide" => {
            println!("{}", reze_mcp::library::guide(&args[1..].join(" ")).trim_end());
            0
        }
        "examples" => {
            println!("{}", reze_mcp::library::examples(&args[1..].join(" ")).trim_end());
            0
        }
        "lsp" => reze_lsp::cli::run(&args[1..]),
        "photo-scan" => photo_cmd::cmd_photo_scan(&args[1..]),
        "scans" => match reze_tex::scan::listing(std::path::Path::new(""), &args[1..]) {
            Ok(text) => {
                print!("{text}");
                0
            }
            Err(e) => {
                eprintln!("{e}");
                1
            }
        },
        "serve" => cmd_serve(&args[1..]),
        "run-script" => cmd_run_script(&args[1..]),
        "validate-script" => validate::cmd_validate_script(&args[1..]),
        "replay" => cmd_replay(&args[1..]),
        "export" => cmd_export(&args[1..]),
        "export-usd" => {
            let mut forwarded = args[1..].to_vec();
            forwarded.push("--format".to_string());
            forwarded.push("usda".to_string());
            cmd_export(&forwarded)
        }
        "pack-ktx2" => cmd_pack_ktx2(&args[1..]),
        "one-sheet" => one_sheet::cmd_one_sheet(&args[1..]),
        "convert" => io_cmd::cmd_convert(&args[1..]),
        "info" if args.get(1).is_some_and(|p| io_cmd::is_model(p)) => io_cmd::cmd_info(&args[1..]),
        "info" => cmd_info(&args[1..]),
        "schema" => schema_doctor::cmd_schema(&args[1..]),
        "doctor" => schema_doctor::cmd_doctor(&args[1..]),
        "--version" | "-V" | "version" => {
            println!("{}", help::version());
            0
        }
        "help" | "--help" | "-h" => match args.get(1).filter(|_| args[0] == "help").map(|c| (c, usage_of(c))) {
            Some((c, None)) => {
                eprintln!("{}", help::unknown(c, USAGE));
                2
            }
            Some((c, Some(_))) if OWN.contains(&c.as_str()) => own_help(c),
            Some((_, Some(text))) => {
                println!("{text}");
                0
            }
            None => {
                println!("{USAGE}");
                0
            }
        },
        other => {
            eprintln!("{}", help::unknown(other, USAGE));
            2
        }
    };
    process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_command_tells_its_own_usage() {
        let make = usage_of("make").unwrap();
        assert!(make.starts_with("reze make <script.rz>") && make.contains("--lods") && make.contains("heaviest") && !make.contains("reze check"), "{make}");
        assert!(usage_of("check").unwrap().contains("--tol"));
        assert!(usage_of("ship").unwrap().contains("--for"));
        assert_eq!(usage_of("nonsense"), None);
    }

    /// What is on disk now. The writer locks its log, and Windows refuses even reads of it, so the session's log is closed,
    /// read as it was left, and opened again; opening must find nothing to repair.
    fn closed_log(wal: &mut Option<WalWriter>, path: &std::path::Path) -> Vec<u8> {
        drop(wal.take().expect("an open log"));
        let bytes = fs::read(path).unwrap();
        let again = WalWriter::open(path).unwrap();
        assert_eq!(again.truncated_tail_bytes, 0);
        *wal = Some(again);
        bytes
    }

    #[test]
    fn staged_wal_direct_batch_revision_oversize_and_legacy_replay() {
        let d=std::env::temp_dir().join(format!("reze-stage-wal-daemon-{}",std::process::id()));
        let _=fs::remove_dir_all(&d);fs::create_dir_all(&d).unwrap();let path=d.join("stage.wal");
        let mut store=SceneStore::new();let mut wal=Some(WalWriter::open(&path).unwrap());
        let a=r#"{"op":"create_material","id":"a"}"#;
        assert!(execute_wire_line(&mut store,&mut wal,a,None).ok);
        let before=serde_json::to_vec(&store.state.to_snapshot()).unwrap();let before_log=closed_log(&mut wal,&path);let before_ops=store.op_log().to_vec();let rev=store.state.rev;let history=store.undo_ring.len();
        for invalid in [a,r#"{"op":"create_material","id":"stale","expected_rev":0}"#,r#"{"op":"batch","ops":[{"op":"create_material","id":"transient"},{"op":"create_material","id":"a"}]}"#] {
            let r=execute_wire_line(&mut store,&mut wal,invalid,None);assert!(!r.ok);
            assert_eq!(serde_json::to_vec(&store.state.to_snapshot()).unwrap(),before);assert_eq!(closed_log(&mut wal,&path),before_log);
            assert_eq!(store.op_log(),before_ops);assert_eq!(store.state.rev,rev);assert_eq!(store.undo_ring.len(),history);
        }
        // The actual stored encoding, not the hydrated operation's size, gates mutation.
        let oversized="x".repeat(reze_scene::wal::MAX_FRAME_LEN+1);
        let v=json!({"op":"create_material","id":"must_not_publish"});
        let r=execute_wal_prepared(&mut store,wal.as_mut().unwrap(),&v.to_string(),v.clone(),false,&oversized,None,|_|Ok(()));
        assert!(!r.ok);assert_eq!(serde_json::to_vec(&store.state.to_snapshot()).unwrap(),before);assert_eq!(closed_log(&mut wal,&path),before_log);drop(oversized);
        // Explicit begin/commit writes one exact legacy batch frame.
        assert!(execute_wire_line(&mut store,&mut wal,r#"{"op":"begin_batch"}"#,None).ok);
        assert!(execute_wire_line(&mut store,&mut wal,r#"{"op":"create_material","id":"b"}"#,None).ok);
        assert!(execute_wire_line(&mut store,&mut wal,r#"{"op":"create_material","id":"c"}"#,None).ok);
        assert_eq!(closed_log(&mut wal,&path),before_log);
        assert!(execute_wire_line(&mut store,&mut wal,r#"{"op":"commit"}"#,None).ok);
        let expected=serde_json::to_vec(&store.state.to_snapshot()).unwrap();drop(wal);
        let (writer,frames)=WalWriter::open_and_recover(&path).unwrap();assert_eq!(frames,vec![a.to_string(),r#"{"op":"batch","ops":[{"id":"b","op":"create_material"},{"id":"c","op":"create_material"}]}"#.to_string()]);drop(writer);
        let mut recovered=SceneStore::new();let writer=recover_wal_into_store(path.to_str().unwrap(),&mut recovered).unwrap();
        assert_eq!(serde_json::to_vec(&recovered.state.to_snapshot()).unwrap(),expected);drop(writer);let _=fs::remove_dir_all(d);
    }

    #[test]
    fn wal_captured_imports_recover_or_fail_closed_on_unsupported_platform() {
        let tmp = std::env::temp_dir().join(format!("reze_daemon_wal_import_{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let wal_path = tmp.join("daemon.wal");
        let glb_path=tmp.join("source.glb");
        let png=include_bytes!("../../reze-types/tests/tiny.png");
        let mut b=Vec::new();
        for f in [0f32,0.,0.,1.,0.,0.,0.,1.,0.,0.,0.,1.,0.,0.,1.,0.,0.,1.,0.,0.,1.,0.,0.,1.] { b.extend(f.to_le_bytes()); }
        let off=b.len();b.extend(png);
        let doc=json!({"asset":{"version":"2.0"},"buffers":[{"byteLength":b.len()}],
            "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36},{"buffer":0,"byteOffset":72,"byteLength":24},{"buffer":0,"byteOffset":off,"byteLength":png.len()}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":2,"componentType":5126,"count":3,"type":"VEC2"}],
            "images":[{"bufferView":3,"mimeType":"image/png"}],"textures":[{"source":0}],
            "materials":[{"name":"A","pbrMetallicRoughness":{"baseColorTexture":{"index":0}}}],
            "meshes":[{"name":"tri","primitives":[{"material":0,"attributes":{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2}}]}],
            "nodes":[{"name":"tri","mesh":0}],"scenes":[{"nodes":[0]}],"scene":0});
        let write_glb=|doc:&Value| {
            let mut j=serde_json::to_vec(doc).unwrap();while j.len()%4!=0{j.push(b' ');}
            let mut bin=b.clone();while bin.len()%4!=0{bin.push(0);}
            let mut out=Vec::new();out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(((28+j.len()+bin.len())as u32).to_le_bytes());
            out.extend((j.len()as u32).to_le_bytes());out.extend(b"JSON");out.extend(j);out.extend((bin.len()as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);fs::write(&glb_path,out).unwrap();
        };
        write_glb(&doc);
        let mut material=reze_types::imported::parse_materials(&doc,|_,_|Ok(("image/png".to_string(),png.to_vec()))).unwrap().remove(0);
        material.id="strict".into();
        let typed=json!({"op":"create_imported_material","material":material});
        let raw=json!({"op":"import_glb","path":glb_path.to_string_lossy(),"prefix":"raw_"});
        let mut store=SceneStore::new();let mut wal=Some(WalWriter::open(&wal_path).unwrap());
        assert!(execute_wire_line(&mut store,&mut wal,r#"{"op":"create_material","id":"legacy"}"#,None).ok);
        let before=serde_json::to_vec(&store.state.to_snapshot()).unwrap();let before_log=closed_log(&mut wal,&wal_path);
        // The capture path must not normalize away duplicate keys before strict import validation.
        let duplicate=format!(r#"{{"op":"import_glb","path":"ignored","path":{},"prefix":"duplicate_"}}"#,json!(glb_path.to_string_lossy()));
        let response=execute_wire_line(&mut store,&mut wal,&duplicate,None);
        assert!(!response.ok);
        assert!(response.message.unwrap_or_default().to_lowercase().contains("duplicate"));
        assert_eq!(serde_json::to_vec(&store.state.to_snapshot()).unwrap(),before);
        assert_eq!(closed_log(&mut wal,&wal_path),before_log);
        #[cfg(any(unix,all(windows,feature="wal-windows-ntfs-process-kill")))]
        {
            assert!(execute_wire_line(&mut store,&mut wal,&typed.to_string(),None).ok);
            assert!(execute_wire_line(&mut store,&mut wal,&raw.to_string(),None).ok);
            let captured=serde_json::to_vec(&store.state.to_snapshot()).unwrap();
            let captured_log=closed_log(&mut wal,&wal_path);assert!(captured_log.len()>before_log.len());
            assert_ne!(captured,before);
            // Duplicate material/mesh/node IDs fail in a staged atomic batch.
            let fail=json!({"op":"batch","ops":[{"op":"create_material","id":"must_not_publish"},raw.clone()]});
            assert!(!execute_wire_line(&mut store,&mut wal,&fail.to_string(),None).ok);
            assert_eq!(serde_json::to_vec(&store.state.to_snapshot()).unwrap(),captured);
            assert_eq!(closed_log(&mut wal,&wal_path),captured_log);
            drop(wal);
            fs::remove_file(&glb_path).unwrap();
            let mut replay=SceneStore::new();
            let replay_writer=recover_wal_into_store(wal_path.to_str().unwrap(),&mut replay).unwrap();
            assert_eq!(serde_json::to_vec(&replay.state.to_snapshot()).unwrap(),captured);
            drop(replay_writer);
            assert_eq!(fs::read(&wal_path).unwrap(),captured_log);
        }
        #[cfg(not(any(unix,all(windows,feature="wal-windows-ntfs-process-kill"))))]
        {
            // The current sidecar backend fails closed where directory durability
            // has not been established; previous ordinary WAL frames are unchanged.
            for op in [typed.clone(),raw.clone()] {
                let r=execute_wire_line(&mut store,&mut wal,&op.to_string(),None);
                assert!(!r.ok,"unsupported blob backend unexpectedly accepted");
                assert!(r.message.unwrap_or_default().contains("unsupported"));
                assert_eq!(serde_json::to_vec(&store.state.to_snapshot()).unwrap(),before);
                assert_eq!(closed_log(&mut wal,&wal_path),before_log);
            }
            drop(wal);
        }
        // The same imports still work without WAL on all platforms when the source is present.
        write_glb(&doc);
        let mut without=SceneStore::new();
        assert!(execute_wire_line(&mut without,&mut None,&typed.to_string(),None).ok);
        assert!(execute_wire_line(&mut without,&mut None,&raw.to_string(),None).ok);

        let _=fs::remove_dir_all(tmp);
    }

    #[test]
    fn wal_batch_atomicity_and_param_raw_json_work() {
        let tmp = std::env::temp_dir().join(format!("reze_daemon_wal_{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let wal_path = tmp.join("daemon.wal");
        let wal_str = wal_path.to_str().unwrap().to_string();

        {
            let mut store = SceneStore::new();
            let mut wal = Some(WalWriter::open(&wal_path).unwrap());

            let r1 = execute_wire_line(
                &mut store,
                &mut wal,
                r#"{"op":"set_param","name":"m_metal","value":0.85}"#,
                None,
            );
            assert!(r1.ok);

            // Non-ScalarInput $param in create_material
            let r2 = execute_wire_line(
                &mut store,
                &mut wal,
                r#"{"op":"create_material","id":"mat1","metallic":"$m_metal","roughness":0.25}"#,
                None,
            );
            assert!(r2.ok, "create_material with $param failed: {:?}", r2.message);
            assert!((store.state.materials["mat1"].1.metallic - 0.85).abs() < 1e-6);

            // Begin batch, add op, then rollback -> WAL must NOT contain rolled-back op
            assert!(execute_wire_line(&mut store, &mut wal, r#"{"op":"begin_batch"}"#, None).ok);
            assert!(execute_wire_line(
                &mut store,
                &mut wal,
                r#"{"op":"create_material","id":"mat_rolled_back"}"#,
                None,
            )
            .ok);
            assert!(execute_wire_line(&mut store, &mut wal, r#"{"op":"rollback"}"#, None).ok);

            // Commit a real batch -> WAL receives 1 atomic frame
            assert!(execute_wire_line(&mut store, &mut wal, r#"{"op":"begin_batch"}"#, None).ok);
            assert!(execute_wire_line(
                &mut store,
                &mut wal,
                r#"{"op":"create_mesh","id":"b1","recipe":{"op":"box","w":1,"h":1,"d":1}}"#,
                None,
            )
            .ok);
            assert!(execute_wire_line(
                &mut store,
                &mut wal,
                r#"{"op":"create_node","id":"n1","mesh_id":"b1","material_override":"mat1"}"#,
                None,
            )
            .ok);
            assert!(execute_wire_line(&mut store, &mut wal, r#"{"op":"commit"}"#, None).ok);
        }

        // Recover into fresh store
        let mut recovered = SceneStore::new();
        let writer = recover_wal_into_store(&wal_str, &mut recovered).unwrap();
        assert_eq!(writer.recovered_frames, 3); // set_param + create_material + 1 atomic batch
        assert!(recovered.state.materials.contains_key("mat1"));
        assert!(!recovered.state.materials.contains_key("mat_rolled_back"));
        assert!(recovered.state.nodes.contains_key("n1"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tcp_two_clients_optimistic_concurrency() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let mut store = SceneStore::new();
        assert!(store
            .apply(Request::CreateMesh {
                id: "m".into(),
                closed: true,
                recipe: reze_ops::GeomOp::Box {
                    w: 0.2.into(),
                    h: 0.2.into(),
                    d: 0.2.into(),
                    segs: [1, 1, 1],
                },
                material_id: None,
            })
            .ok);
        for id in ["a", "b"] {
            assert!(store
                .apply(Request::CreateNode {
                    id: id.into(),
                    parent: None,
                    pivot: [0.0.into(), 0.0.into(), 0.0.into()],
                    translation: [0.0.into(), 0.0.into(), 0.0.into()],
                    rotation: None,
                    scale: [1.0, 1.0, 1.0],
                    mesh_id: Some("m".into()),
                    material_override: None,
                })
                .ok);
        }
        let base_rev = store.state.rev;
        let rt = Arc::new(Mutex::new(SendRuntime(DaemonRuntime { store, wal: None, batch_owner: None })));
        let rt_srv = Arc::clone(&rt);
        thread::spawn(move || {
            for s in listener.incoming().take(3).flatten() {
                let r = Arc::clone(&rt_srv);
                thread::spawn(move || handle_tcp_client(s, r));
            }
        });

        let send_tcp = |line: &str| -> Value {
            let mut s = TcpStream::connect(addr).unwrap();
            writeln!(s, "{line}").unwrap();
            s.flush().unwrap();
            let mut br = BufReader::new(s);
            let mut resp = String::new();
            br.read_line(&mut resp).unwrap();
            serde_json::from_str(&resp).unwrap()
        };

        let r_a = send_tcp(&format!(
            r#"{{"op":"transform_node","id":"a","mode":"set","translation":[1,0,0],"base_rev":{base_rev}}}"#
        ));
        assert_eq!(r_a["ok"], true);

        // Disjoint client B with same base_rev succeeds
        let r_b = send_tcp(&format!(
            r#"{{"op":"transform_node","id":"b","mode":"set","translation":[-1,0,0],"base_rev":{base_rev}}}"#
        ));
        assert_eq!(r_b["ok"], true);

        // Conflicting client C trying to edit "a" with stale base_rev fails closed over TCP
        let stale = send_tcp(&format!(
            r#"{{"op":"transform_node","id":"a","mode":"set","translation":[2,0,0],"base_rev":{base_rev}}}"#
        ));
        assert_eq!(stale["ok"], false);
        assert_eq!(stale["code"], "STALE_REVISION");
        assert_eq!(stale["rolled_back"], true);
    }

    #[test]
    fn tcp_shutdown_stops_listener_and_runs_drop() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let store = SceneStore::new();
        let rt = Arc::new(Mutex::new(SendRuntime(DaemonRuntime { store, wal: None, batch_owner: None })));
        let rt_srv = Arc::clone(&rt);
        let flag_srv = Arc::clone(&shutdown_flag);

        let srv = thread::spawn(move || {
            let mut handles = Vec::new();
            for incoming in listener.incoming() {
                if flag_srv.load(Ordering::Acquire) {
                    break;
                }
                if let Ok(stream) = incoming {
                    if flag_srv.load(Ordering::Acquire) {
                        drop(stream);
                        break;
                    }
                    let r = Arc::clone(&rt_srv);
                    let f = Arc::clone(&flag_srv);
                    handles.push(thread::spawn(move || {
                        handle_tcp_client_with_shutdown(stream, r, Some((f, addr)))
                    }));
                }
            }
            for h in handles {
                let _ = h.join();
            }
        });

        let mut s = TcpStream::connect(addr).unwrap();
        writeln!(s, r#"{{"op":"shutdown"}}"#).unwrap();
        s.flush().unwrap();
        let mut br = BufReader::new(s);
        let mut resp = String::new();
        br.read_line(&mut resp).unwrap();
        let v: Value = serde_json::from_str(&resp).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["data"]["shutdown"], true);
        srv.join().unwrap();
        assert!(shutdown_flag.load(Ordering::Acquire));
        assert_eq!(Arc::strong_count(&rt), 1);
    }

    #[test]
    fn validate_script_linter_speed_and_edge_cases() {
        // 100-op valid script runs well under 10 ms
        let mut lines = vec![
            r#"{"op":"set_param","name":"sz","value":"0.2 m"}"#.to_string(),
            r#"{"op":"create_texture","id":"tx","size":256,"recipe":{"kind":"brushed_metal"}}"#.to_string(),
            r#"{"op":"create_material","id":"m1","texture_id":"tx"}"#.to_string(),
            r#"{"op":"create_mesh","id":"b1","material_id":"m1","recipe":{"op":"box","w":"$sz","h":0.2,"d":0.2}}"#.to_string(),
            r#"{"op":"hinge_assembly","id_prefix":"hg","pivot":[0,0,0],"width":"40 mm","ear_radius":"14 mm","pin_radius":"5 mm","material_ear":"m1","material_pin":"m1"}"#.to_string(),
        ];
        for i in 0..95 {
            lines.push(format!(
                r#"{{"op":"create_node","id":"n_{i}","mesh_id":"b1","translation":[{i},0,0]}}"#
            ));
        }
        let script = lines.join("\n") + "\n";
        // Best of five: the limit is about our code, not about a busy computer.
        let rep = (0..5)
            .map(|_| validate::validate_script_text(&script, true))
            .min_by(|a, b| a["elapsed_ms"].as_f64().unwrap().total_cmp(&b["elapsed_ms"].as_f64().unwrap()))
            .unwrap();
        assert_eq!(rep["ok"], true, "unexpected errors: {rep}");
        assert_eq!(rep["ops_checked"], 100);
        assert!(
            rep["elapsed_ms"].as_f64().unwrap() < 10.0,
            "100-op validate-script took {} ms (>= 10 ms)",
            rep["elapsed_ms"]
        );

        // Edge cases: undefined $param, pbr_preset warning, delete_node cascade, unclosed begin_batch, bad unit
        let bad_script = [
            r#"{"op":"pbr_preset","id":"flat_m","preset":"steel"}"#,
            r#"{"op":"create_mesh","id":"m_bad_u","recipe":{"op":"box","w":"10 parsecs","h":1,"d":1}}"#,
            r#"{"op":"create_mesh","id":"m_ok","material_id":"flat_m","recipe":{"op":"box","w":1,"h":1,"d":1}}"#,
            r#"{"op":"create_node","id":"parent_n","mesh_id":"m_ok"}"#,
            r#"{"op":"create_node","id":"child_n","parent":"parent_n","mesh_id":"m_ok"}"#,
            r#"{"op":"delete_node","id":"parent_n"}"#,
            r#"{"op":"transform_node","id":"child_n","translation":[1,0,0]}"#,
            r#"{"op":"create_node","id":"u_p","translation":["$missing_p",0,0]}"#,
            r#"{"op":"begin_batch"}"#,
        ]
        .join("\n");
        let bad_rep = validate::validate_script_text(&bad_script, false);
        assert_eq!(bad_rep["ok"], false);
        let errs = bad_rep["errors"].as_array().unwrap();
        assert!(errs.len() >= 4, "expected >= 4 errors, got {errs:?}");
        assert!(!bad_rep["warnings"].as_array().unwrap().is_empty());

        // Dynamic import_glb: warning in default mode, error in --strict-refs
        let dyn_script = [
            r#"{"op":"import_glb","path":"nonexistent.glb"}"#,
            r#"{"op":"transform_node","id":"imported_part","translation":[0,1,0]}"#,
        ]
        .join("\n");
        let dyn_default = validate::validate_script_text(&dyn_script, false);
        assert_eq!(dyn_default["ok"], true);
        assert!(!dyn_default["warnings"].as_array().unwrap().is_empty());
        let dyn_strict = validate::validate_script_text(&dyn_script, true);
        assert_eq!(dyn_strict["ok"], false);
    }

    #[test]
    fn export_glb_wire_supports_ktx2_format_and_pack_ktx2_cli() {
        let tmp = std::env::temp_dir().join(format!("reze_daemon_ktx2_{}", std::process::id()));
        fs::create_dir_all(&tmp).unwrap();
        let png_glb = tmp.join("model_png.glb");
        let ktx_wire_glb = tmp.join("model_wire_ktx2.glb");
        let ktx_packed_glb = tmp.join("model_packed_uastc.glb");

        let mut store = SceneStore::new();
        let mut wal = None;
        for op in [
            r#"{"op":"create_texture","id":"tx","size":64,"recipe":{"kind":"brushed_metal"}}"#.to_string(),
            r#"{"op":"create_material","id":"m1","texture_id":"tx"}"#.to_string(),
            r#"{"op":"create_mesh","id":"b1","material_id":"m1","recipe":{"op":"box","w":0.4,"h":0.4,"d":0.4}}"#.to_string(),
            r#"{"op":"create_node","id":"n1","mesh_id":"b1"}"#.to_string(),
            format!(r#"{{"op":"export_glb","path":{}}}"#, serde_json::to_string(png_glb.to_str().unwrap()).unwrap()),
            format!(r#"{{"op":"export_glb","path":{},"texture_format":"ktx2_bc7"}}"#, serde_json::to_string(ktx_wire_glb.to_str().unwrap()).unwrap()),
        ] {
            let r = execute_wire_line(&mut store, &mut wal, &op, None);
            assert!(r.ok, "op failed: {op} -> {:?}", r.message);
        }

        let rc = cmd_pack_ktx2(&[
            png_glb.to_str().unwrap().to_string(),
            ktx_packed_glb.to_str().unwrap().to_string(),
            "--format".to_string(),
            "uastc".to_string(),
        ]);
        assert_eq!(rc, 0);

        let wire_bytes = fs::read(&ktx_wire_glb).unwrap();
        let packed_bytes = fs::read(&ktx_packed_glb).unwrap();
        for glb in [wire_bytes, packed_bytes] {
            let jlen = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
            let root: Value = serde_json::from_slice(&glb[20..20 + jlen]).unwrap();
            assert_eq!(root["images"][0]["mimeType"], "image/ktx2");
            assert!(root["textures"][0]["extensions"]["KHR_texture_basisu"]["source"].is_u64());
        }

        // Malformed 12-byte magic-only KTX2 GLB must fail closed in both auto and explicit pack-ktx2
        // without creating or modifying the destination file.
        let magic_ktx2 = [0xABu8, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A];
        let mut bad_json = serde_json::to_vec(&json!({
            "asset": {"version": "2.0"},
            "extensionsUsed": ["KHR_texture_basisu"],
            "buffers": [{"byteLength": 12}],
            "bufferViews": [{"buffer": 0, "byteLength": 12}],
            "images": [{"bufferView": 0, "mimeType": "image/ktx2"}],
            "textures": [{"source": 0, "extensions": {"KHR_texture_basisu": {"source": 0}}}],
            "materials": [{"occlusionTexture": {"index": 0}}]
        }))
        .unwrap();
        bad_json.resize(bad_json.len().next_multiple_of(4), b' ');
        let mut bad_glb = Vec::new();
        for w in [0x4654_6C67u32, 2, (28 + bad_json.len() + 12) as u32, bad_json.len() as u32, 0x4E4F_534A] {
            bad_glb.extend_from_slice(&w.to_le_bytes());
        }
        bad_glb.extend_from_slice(&bad_json);
        bad_glb.extend_from_slice(&12u32.to_le_bytes());
        bad_glb.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        bad_glb.extend_from_slice(&magic_ktx2);
        let bad_in = tmp.join("bad_magic_ktx2.glb");
        let sentinel_out = tmp.join("sentinel_out.glb");
        let missing_out = tmp.join("missing_out.glb");
        fs::write(&bad_in, &bad_glb).unwrap();
        fs::write(&sentinel_out, b"KEEP_SENTINEL").unwrap();

        assert_ne!(cmd_pack_ktx2(&[bad_in.to_string_lossy().into(), missing_out.to_string_lossy().into()]), 0);
        assert!(!missing_out.exists());
        assert_ne!(
            cmd_pack_ktx2(&[
                bad_in.to_string_lossy().into(),
                sentinel_out.to_string_lossy().into(),
                "--format".into(),
                "bc7".into(),
            ]),
            0
        );
        assert_eq!(fs::read(&sentinel_out).unwrap(), b"KEEP_SENTINEL");

        let _ = fs::remove_dir_all(&tmp);
    }
}
