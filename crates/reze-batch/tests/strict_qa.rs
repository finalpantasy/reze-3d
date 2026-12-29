#![cfg(unix)]
use serde_json::{json,Value};
use std::{fs,os::unix::fs::PermissionsExt,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicUsize,Ordering}};
const PASS:&[u8]=include_bytes!("fixtures/strict-qa/pass.glb");
const REVIEW:&[u8]=include_bytes!("fixtures/strict-qa/review.glb");
const INTENT:&[u8]=include_bytes!("fixtures/strict-qa/intent.json");
static SEQ:AtomicUsize=AtomicUsize::new(0);

struct Fixture{root:PathBuf, worker:PathBuf, qa:PathBuf}
impl Fixture{
 fn new(glb:&[u8], receipt:&[u8], with_intent:bool)->Self{
  let root=std::env::temp_dir().join(format!("reze-strict-{}-{}",std::process::id(),SEQ.fetch_add(1,Ordering::SeqCst)));
  fs::create_dir_all(&root).unwrap();
  fs::write(root.join("artifact.glb"),glb).unwrap();
  fs::write(root.join("receipt.json"),receipt).unwrap();
  fs::write(root.join("intent.json"),INTENT).unwrap();
  fs::write(root.join("work.jsonl"),"{}\n").unwrap();
  let mut task=json!({"id":"p","script_jsonl":"work.jsonl","output_glb":"result.glb","run_qa":true});
  if with_intent {task["intent_json"]=json!("intent.json");}
  fs::write(root.join("dag.json"),json!({"tasks":[task]}).to_string()).unwrap();
  let worker=Self::script(&root,"worker",&format!("cp '{}' result.glb",root.join("artifact.glb").display()));
  let qa=Self::script(&root,"qa",&format!("cp '{}' \"$6\"",root.join("receipt.json").display()));
  Self{root,worker,qa}
 }
 fn script(root:&Path,name:&str,body:&str)->PathBuf{
  let p=root.join(name);fs::write(&p,format!("#!/bin/sh\n{body}\n")).unwrap();fs::set_permissions(&p,fs::Permissions::from_mode(0o700)).unwrap();p
 }
 fn run(&self)->std::process::Output{
  Command::new(env!("CARGO_BIN_EXE_reze-batch")).arg("run").arg("--manifest").arg(self.root.join("dag.json")).arg("--workers").arg("1").arg("--cache-dir").arg(self.root.join("cache")).arg("--reze-exe").arg(&self.worker).arg("--reze-qa-exe").arg(&self.qa).output().unwrap()
 }
 fn assert_rejected(&self){
  fs::write(self.root.join("result.glb"),b"prior-output").unwrap();
  let out=self.run();assert!(!out.status.success(),"{}",String::from_utf8_lossy(&out.stdout));
  assert_eq!(fs::read(self.root.join("result.glb")).unwrap(),b"prior-output");
 }
 fn cache_key(report:&std::process::Output)->String{
  assert!(report.status.success(),"{}",String::from_utf8_lossy(&report.stderr));let j:Value=serde_json::from_slice(&report.stdout).unwrap();
  assert_eq!(j["tasks"][0]["qa_passed"],true);j["tasks"][0]["cache_key"].as_str().unwrap().to_string()
 }
 fn receipt_bytes(glb:&[u8])->Vec<u8>{
  let spec:reze_qa::IntentSpec=serde_json::from_slice(INTENT).unwrap();
  serde_json::to_vec(&reze_qa::verify_glb(glb,Some(&spec),Some(INTENT))).unwrap()
 }
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.root);}}

#[test]
fn review_cold_warm_and_fake_receipts_do_not_promote(){
 let review=Fixture::receipt_bytes(REVIEW);
 let r:reze_qa::QaReceipt=serde_json::from_slice(&review).unwrap();assert_eq!(r.gate,reze_qa::GateStatus::Review);
 let f=Fixture::new(REVIEW,&review,true);f.assert_rejected();f.assert_rejected();
 for bytes in [&b"{}"[..],&b"invalid JSON"[..],&Fixture::receipt_bytes(PASS)] {let f=Fixture::new(REVIEW,bytes,true);f.assert_rejected();}
 let f=Fixture::new(PASS,&Fixture::receipt_bytes(PASS),false);f.assert_rejected();
 let f=Fixture::new(PASS,b"",true);fs::write(&f.qa,"#!/bin/sh\nexit 0\n").unwrap();f.assert_rejected();
}
#[test]
fn valid_pass_hits_and_rehashed_bad_cache_rebuilds(){
 let receipt=Fixture::receipt_bytes(PASS);
 let f=Fixture::new(PASS,&receipt,true);let cold=f.run();let key=Fixture::cache_key(&cold);
 let warm=f.run();assert_eq!(Fixture::cache_key(&warm),key);let j:Value=serde_json::from_slice(&warm.stdout).unwrap();assert_eq!(j["tasks"][0]["cache_hit"],true);
 // Rehash a structurally complete but invalid receipt. Structural cache integrity alone is insufficient.
 let entry=f.root.join("cache").join(&key);let cached_receipt=entry.join("qa_receipt.json");let marker=entry.join(".complete.sha256");
 fs::write(&cached_receipt,b"{}").unwrap();
 let mut m:Value=serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
 for file in m["files"].as_array_mut().unwrap(){if file["role"]=="qa"{file["sha256"]=json!(reze_qa::sha256_hex(b"{}"));}}
 fs::write(&marker,serde_json::to_vec(&m).unwrap()).unwrap();
 let hit=f.run();assert_eq!(Fixture::cache_key(&hit),key);let j:Value=serde_json::from_slice(&hit.stdout).unwrap();assert_eq!(j["tasks"][0]["cache_hit"],false);
 assert_eq!(fs::read(cached_receipt).unwrap(),receipt);
 let warm=f.run();assert_eq!(Fixture::cache_key(&warm),key);let j:Value=serde_json::from_slice(&warm.stdout).unwrap();assert_eq!(j["tasks"][0]["cache_hit"],true);
}

#[test]
fn strict_binding_rejects_incomplete_wrong_version_intent_and_digest(){
 let mut receipt:reze_qa::QaReceipt=serde_json::from_slice(&Fixture::receipt_bytes(PASS)).unwrap();
 receipt.coverage_complete=false;receipt.recompute_gate();
 Fixture::new(PASS,&serde_json::to_vec(&receipt).unwrap(),true).assert_rejected();
 let mut receipt:reze_qa::QaReceipt=serde_json::from_slice(&Fixture::receipt_bytes(PASS)).unwrap();
 receipt.tool_version="999.999.999".into();receipt.recompute_gate();
 Fixture::new(PASS,&serde_json::to_vec(&receipt).unwrap(),true).assert_rejected();
 let f=Fixture::new(PASS,&Fixture::receipt_bytes(PASS),true);
 fs::write(f.root.join("intent.json"),b"{\"closed_parts\":[\"a\"],\"clearance_pairs\":[{\"a\":\"a\",\"b\":\"b\",\"min_clearance_m\":0.01}]}").unwrap();
 f.assert_rejected();
 let mut receipt:reze_qa::QaReceipt=serde_json::from_slice(&Fixture::receipt_bytes(PASS)).unwrap();
 receipt.receipt_digest="bad".into();
 Fixture::new(PASS,&serde_json::to_vec(&receipt).unwrap(),true).assert_rejected();
}

#[test]
fn structurally_rehashed_review_glb_and_receipt_are_rebuilt_not_promoted(){
 let good=Fixture::receipt_bytes(PASS);
 let f=Fixture::new(PASS,&good,true); let key=Fixture::cache_key(&f.run());
 let entry=f.root.join("cache").join(&key);let receipt=Fixture::receipt_bytes(REVIEW);
 // Replace both payloads with internally consistent Review evidence and update marker hashes.
 fs::write(entry.join("output.glb"),REVIEW).unwrap();fs::write(entry.join("qa_receipt.json"),&receipt).unwrap();
 let marker=entry.join(".complete.sha256");let mut m:Value=serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
 for row in m["files"].as_array_mut().unwrap(){match row["role"].as_str(){
   Some("qa")=>row["sha256"]=json!(reze_qa::sha256_hex(&receipt)),
   Some("glb")=>row["sha256"]=json!(reze_qa::sha256_hex(REVIEW)),_=>{}
 }}
 fs::write(&marker,serde_json::to_vec(&m).unwrap()).unwrap();
 let r=f.run();Fixture::cache_key(&r);let j:Value=serde_json::from_slice(&r.stdout).unwrap();assert_eq!(j["tasks"][0]["cache_hit"],false);
 assert_eq!(fs::read(f.root.join("result.glb")).unwrap(),PASS);
 assert_eq!(fs::read(entry.join("output.glb")).unwrap(),PASS);
 assert_eq!(fs::read(entry.join("qa_receipt.json")).unwrap(),good);
 // A subsequent valid hit proves the repaired entry, not a permanent bypass.
 let r=f.run();Fixture::cache_key(&r);let j:Value=serde_json::from_slice(&r.stdout).unwrap();assert_eq!(j["tasks"][0]["cache_hit"],true);
}

#[test]
fn worker_preplaced_pass_receipt_cannot_cover_checker_that_emits_nothing(){
 let f=Fixture::new(PASS,&Fixture::receipt_bytes(PASS),true);
 fs::write(&f.worker,format!("#!/bin/sh\ncp '{}' result.glb\ncp '{}' ../qa_receipt.json\n",f.root.join("artifact.glb").display(),f.root.join("receipt.json").display())).unwrap();
 fs::write(&f.qa,"#!/bin/sh\nexit 0\n").unwrap();
 f.assert_rejected();
}

#[test]
fn qa_child_mutating_private_intent_cannot_authorize() {
 let f=Fixture::new(PASS,&Fixture::receipt_bytes(PASS),true);
 let mut changed=INTENT.to_vec();changed.extend_from_slice(b" \n");
 let spec:reze_qa::IntentSpec=serde_json::from_slice(&changed).unwrap();
 let receipt=reze_qa::verify_glb(PASS,Some(&spec),Some(&changed));assert_eq!(receipt.gate,reze_qa::GateStatus::PassScope);
 fs::write(f.root.join("changed.intent"),changed).unwrap();fs::write(f.root.join("changed.receipt"),serde_json::to_vec(&receipt).unwrap()).unwrap();
 fs::write(&f.qa,format!("#!/bin/sh\nset -eu\ncp '{}' \"$4\"\ncp '{}' \"$6\"\n",f.root.join("changed.intent").display(),f.root.join("changed.receipt").display())).unwrap();
 f.assert_rejected();
 assert_eq!(fs::read(f.root.join("intent.json")).unwrap(),INTENT);
}
#[test]
fn historical_qa_receipt_cannot_authorize() {
 assert_eq!(reze_qa::QA_CONTRACT_VERSION,"0.1.3");
 for version in ["0.1.0","0.1.1","0.1.2"] {
  let mut receipt:reze_qa::QaReceipt=serde_json::from_slice(&Fixture::receipt_bytes(PASS)).unwrap();
  receipt.tool_version=version.into();receipt.recompute_gate();
  Fixture::new(PASS,&serde_json::to_vec(&receipt).unwrap(),true).assert_rejected();
 }

}
#[test]
fn private_checker_receipt_cannot_replace_nested_scene_basename_fallback() {
 let f=Fixture::new(PASS,&Fixture::receipt_bytes(PASS),true);
 let mut manifest:Value=serde_json::from_slice(&fs::read(f.root.join("dag.json")).unwrap()).unwrap();
 manifest["tasks"][0]["output_scene"]=json!("nested/qa_receipt.json");
 fs::write(f.root.join("dag.json"),serde_json::to_vec(&manifest).unwrap()).unwrap();
 fs::write(&f.worker,format!("#!/bin/sh\ncp '{}' result.glb\nprintf 'actual-scene' > qa_receipt.json\n",f.root.join("artifact.glb").display())).unwrap();
 let first=f.run();let key=Fixture::cache_key(&first);
 assert_eq!(fs::read(f.root.join("nested/qa_receipt.json")).unwrap(),b"actual-scene");
 assert_eq!(fs::read(f.root.join("cache").join(&key).join("qa_receipt.json")).unwrap(),Fixture::receipt_bytes(PASS));
 let warm=f.run();assert_eq!(Fixture::cache_key(&warm),key);
 assert_eq!(serde_json::from_slice::<Value>(&warm.stdout).unwrap()["tasks"][0]["cache_hit"],true);
 assert_eq!(fs::read(f.root.join("nested/qa_receipt.json")).unwrap(),b"actual-scene");
}


#[test]
fn preceding_qa_epoch_receipt_at_current_cache_key_cannot_promote(){
 let current=Fixture::receipt_bytes(PASS);
 let f=Fixture::new(PASS,&current,true);
 let key=Fixture::cache_key(&f.run());
 let entry=f.root.join("cache").join(&key);
 let mut old:reze_qa::QaReceipt=serde_json::from_slice(&current).unwrap();
 old.tool_version="0.1.1".into();old.recompute_gate();
 let prior=serde_json::to_vec(&old).unwrap();
 fs::write(entry.join("qa_receipt.json"),&prior).unwrap();
 let marker=entry.join(".complete.sha256");
 let mut m:Value=serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
 for row in m["files"].as_array_mut().unwrap(){
  if row["role"]=="qa"{row["sha256"]=json!(reze_qa::sha256_hex(&prior));}
 }
 fs::write(marker,serde_json::to_vec(&m).unwrap()).unwrap();
 let rebuilt=f.run();assert_eq!(Fixture::cache_key(&rebuilt),key);
 assert_eq!(serde_json::from_slice::<Value>(&rebuilt.stdout).unwrap()["tasks"][0]["cache_hit"],false);
 assert_eq!(fs::read(entry.join("qa_receipt.json")).unwrap(),current);
 let warm=f.run();assert_eq!(Fixture::cache_key(&warm),key);
 assert_eq!(serde_json::from_slice::<Value>(&warm.stdout).unwrap()["tasks"][0]["cache_hit"],true);
}
