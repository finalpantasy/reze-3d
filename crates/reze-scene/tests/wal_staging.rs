use reze_scene::{SceneStore,wal::WalWriter};
use reze_protocol::{Request,parse_wire_request};
use serde_json::json;

fn apply(s:&mut SceneStore,line:&str){assert!(s.apply_wire(parse_wire_request(line).unwrap()).ok);}
#[test] fn abandoned_stage_keeps_live_scene_log_history_revision() {
 let mut live=SceneStore::new();
 apply(&mut live,r#"{"op":"create_material","id":"base"}"#);
 let before=serde_json::to_vec(&live.state.to_snapshot()).unwrap();let log=live.op_log().to_vec();let undo=live.undo_ring.len();
 let mut stage=live.fork_for_wal();
 apply(&mut stage,r#"{"op":"create_material","id":"staged"}"#);
 assert!(stage.state.materials.contains_key("staged"));
 assert_eq!(serde_json::to_vec(&live.state.to_snapshot()).unwrap(),before);assert_eq!(live.op_log(),log);assert_eq!(live.undo_ring.len(),undo);
 drop(stage);
 assert_eq!(serde_json::to_vec(&live.state.to_snapshot()).unwrap(),before);
 let mut stage=live.fork_for_wal();apply(&mut stage,r#"{"op":"create_material","id":"stored"}"#);
 live.publish_wal_stage(stage);assert!(live.state.materials.contains_key("stored"));assert_eq!(live.undo_ring.len(),undo+1);
 assert!(live.apply(Request::Undo).ok);assert!(!live.state.materials.contains_key("stored"));
 assert!(live.apply(Request::Redo).ok);assert!(live.state.materials.contains_key("stored"));
}

#[test] fn pending_frame_exact_and_bounded_before_commit(){
 let mut live=SceneStore::new();assert!(live.apply(Request::BeginBatch).ok);live.wal_begin_pending();
 let one=json!({"op":"create_material","id":"a","base_rev":0});
 assert_eq!(live.wal_pending_frame(Some((&one,false)),1024).unwrap().unwrap(),r#"{"op":"batch","ops":[{"id":"a","op":"create_material"}]}"#);
 assert!(live.wal_pending_frame(Some((&one,false)),20).is_err());
 let mut stage=live.fork_for_wal();stage.wal_push_pending(one,false).unwrap();apply(&mut stage,r#"{"op":"create_material","id":"a"}"#);
 live.publish_wal_stage(stage);
 assert_eq!(live.wal_pending_frame(None,1024).unwrap().unwrap(),r#"{"op":"batch","ops":[{"id":"a","op":"create_material"}]}"#);
 let stored=json!({"op":"import_glb","path":{"$wal_blob_ref":{"sha256":"x","len":1,"kind":"raw_glb"}}});
 let frame:serde_json::Value=serde_json::from_str(&live.wal_pending_frame(Some((&stored,true)),1024).unwrap().unwrap()).unwrap();
 assert_eq!(frame["reze_wal_version"],1);assert_eq!(frame["command"]["ops"].as_array().unwrap().len(),2);
 let before=serde_json::to_vec(&live.state.to_snapshot()).unwrap();
 let mut commit=live.fork_for_wal();assert!(commit.apply(Request::Commit).ok);
 assert!(live.in_batch());assert_eq!(serde_json::to_vec(&live.state.to_snapshot()).unwrap(),before);
 // Simulate append failure: discard staged commit and keep batch available for retry.
 drop(commit);assert!(live.in_batch());assert!(live.wal_pending_frame(None,1024).unwrap().is_some());
 let directory=std::env::temp_dir().join(format!("reze-stage-pending-{}",std::process::id()));std::fs::create_dir_all(&directory).unwrap();
 let path=directory.join("a.wal");let mut wal=WalWriter::open(&path).unwrap();
 let frame=live.wal_pending_frame(None,1024).unwrap().unwrap();let mut commit=live.fork_for_wal();assert!(commit.apply(Request::Commit).ok);wal.append_frame(&frame).unwrap();live.publish_wal_stage(commit);
 assert!(!live.in_batch());assert!(live.state.materials.contains_key("a"));drop(wal);let (_,frames)=WalWriter::open_and_recover(&path).unwrap();assert_eq!(frames,vec![frame]);let _=std::fs::remove_dir_all(directory);
}
