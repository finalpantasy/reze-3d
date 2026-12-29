#![cfg(unix)]
use std::{fs,path::PathBuf,collections::BTreeMap,sync::atomic::{AtomicU64,Ordering}};
use serde_json::{json,Value};
use reze_types::*;
use super::{encode_frame,hydrate_frame,prepare_command};
static ID:AtomicU64=AtomicU64::new(0);
struct Fixture{root:PathBuf}
impl Fixture {
 fn new()->Self{let root=std::env::temp_dir().join(format!("reze-wal-frame-{}-{}",std::process::id(),ID.fetch_add(1,Ordering::Relaxed)));fs::create_dir(&root).unwrap();Self{root}}
 fn wal(&self)->PathBuf{self.root.join("scene.wal")}
 fn blobs(&self)->PathBuf{self.root.join("scene.wal.blobs")}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.root);}}
fn mat()->MaterialDef {
 let image=ImportedImage::new("image/png".into(),include_bytes!("../../reze-types/tests/tiny.png").to_vec()).unwrap();
 let b=ImportedTextureBinding{image,sampler:Default::default(),tex_coord:0,transform:None,strength:None};
 let mut o=b.clone();o.strength=Some(0.375);
 MaterialDef{id:"typed".into(),imported:Some(ImportedMaterial{textures:BTreeMap::from([(ImportedTextureRole::BaseColor,b),(ImportedTextureRole::Occlusion,o)]),..Default::default()}),..Default::default()}
}
fn decoded(v:&Value)->MaterialDef{serde_json::from_value(v["material"].clone()).unwrap()}
#[test]fn raw_blob_has_no_original_path_and_survives_source_deletion(){
 let f=Fixture::new();let src=f.root.join("source.glb");let b=b"raw captured bytes";fs::write(&src,b).unwrap();
 let p=prepare_command(&f.wal(),json!({"op":"import_glb","path":src,"prefix":"raw_"})).unwrap();
 assert!(p.captured);let frame=p.frame().unwrap();assert!(frame.contains("reze_wal_version"));assert!(!frame.contains("source.glb"));
 let sentinel=p.execution["path"].as_str().unwrap();assert_eq!(&*p.glbs[sentinel],b);
 fs::remove_file(src).unwrap();let h=hydrate_frame(&f.wal(),serde_json::from_str(&frame).unwrap()).unwrap();
 assert_eq!(h.execution,p.execution);assert_eq!(&*h.glbs[sentinel],b);
}
#[test]fn typed_material_stores_only_original_images_and_dedups_across_frames(){
 let f=Fixture::new();let m=mat();let req=json!({"op":"create_imported_material","material":m});
 let a=prepare_command(&f.wal(),req.clone()).unwrap();let b=prepare_command(&f.wal(),req).unwrap();
 assert_eq!(a.stored,b.stored);assert_eq!(fs::read_dir(f.blobs()).unwrap().count(),1);
 let stored=a.frame().unwrap();assert!(!stored.contains("\"bytes\""));
 let h=hydrate_frame(&f.wal(),serde_json::from_str(&stored).unwrap()).unwrap();
 assert_eq!(decoded(&h.execution),m);
}
#[test]fn tampered_and_missing_blob_refuse_named_hash(){
 let f=Fixture::new();let p=prepare_command(&f.wal(),json!({"op":"create_imported_material","material":mat()})).unwrap();
 let frame=p.frame().unwrap();let v:Value=serde_json::from_str(&frame).unwrap();
 let digest=v["command"]["material"]["imported"]["images"][0]["id"].as_str().unwrap().to_string();
 let file=f.blobs().join(&digest);fs::write(&file,b"bad").unwrap();
 assert!(hydrate_frame(&f.wal(),v.clone()).unwrap_err().to_string().contains(&digest));
 fs::remove_file(file).unwrap();assert!(hydrate_frame(&f.wal(),v).unwrap_err().to_string().contains(&digest));
}
#[test]fn legacy_and_mixed_batch_order_remain_exact(){
 let f=Fixture::new();let old=json!({"op":"create_material","id":"unchanged"});
 let p=prepare_command(&f.wal(),old.clone()).unwrap();assert!(!p.captured);assert_eq!(p.execution,old);assert!(!f.blobs().exists());
 let h=hydrate_frame(&f.wal(),old.clone()).unwrap();assert_eq!(h.execution,old);
 let src=f.root.join("source.glb");fs::write(&src,b"raw").unwrap();
 let p=prepare_command(&f.wal(),json!({"op":"batch","ops":[old,{"op":"import_glb","path":src},{"op":"create_imported_material","material":mat()}]})).unwrap();
 assert_eq!(p.execution["ops"][0]["op"],"create_material");fs::remove_file(src).unwrap();
 let h=hydrate_frame(&f.wal(),serde_json::from_str(&p.frame().unwrap()).unwrap()).unwrap();assert_eq!(p.execution,h.execution);assert_eq!(p.glbs,h.glbs);
}
#[test]fn reserved_marker_and_noncanonical_frame_refused(){
 let f=Fixture::new();
 assert!(prepare_command(&f.wal(),json!({"reze_wal_version":1,"command":{}})).is_err());
 assert!(hydrate_frame(&f.wal(),json!({"reze_wal_version":2,"command":{"op":"create_material","id":"x"}})).is_err());
 assert!(hydrate_frame(&f.wal(),json!({"reze_wal_version":1,"command":{"op":"create_material","id":"x"}})).is_err());
 assert!(hydrate_frame(&f.wal(),json!({"reze_wal_version":1,"command":{"op":"import_glb","path":"unsafe original"}})).is_err());
 assert!(hydrate_frame(&f.wal(),json!({"reze_wal_version":1,"command":{"op":"create_imported_material","material":mat()}})).is_err());
 assert_eq!(encode_frame(&json!({"op":"ping"}),false).unwrap(),"{\"op\":\"ping\"}");
}
#[test]#[ignore="actual native 4K source original encoded content"]
fn native_real_4k_frame(){
 let src=PathBuf::from(std::env::var_os("REZE_WAL_REAL4K").unwrap());let bytes=fs::read(&src).unwrap();
 let jlen=u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;let d:Value=serde_json::from_slice(&bytes[20..20+jlen]).unwrap();let bin=&bytes[28+jlen..];
 let mats=reze_types::imported::parse_materials(&d,|_,image|{
  let bv=&d["bufferViews"][image["bufferView"].as_u64().unwrap()as usize];
  let o=bv["byteOffset"].as_u64().unwrap_or(0) as usize;let n=bv["byteLength"].as_u64().unwrap()as usize;
  Ok((image["mimeType"].as_str().unwrap().into(),bin[o..o+n].to_vec()))
 }).unwrap();
 let f=Fixture::new();let copy=f.root.join("native.glb");fs::write(&copy,&bytes).unwrap();
 let p=prepare_command(&f.wal(),json!({"op":"batch","ops":[{"op":"import_glb","path":copy},{"op":"create_imported_material","material":mats[0]}]})).unwrap();
 assert_eq!(fs::read_dir(f.blobs()).unwrap().count(),4);fs::remove_file(copy).unwrap();
 let frame=p.frame().unwrap();assert!(frame.len()<10_000);let h=hydrate_frame(&f.wal(),serde_json::from_str(&frame).unwrap()).unwrap();
 assert_eq!(&*h.glbs[h.execution["ops"][0]["path"].as_str().unwrap()],bytes.as_slice());assert_eq!(decoded(&h.execution["ops"][1]),mats[0]);
 println!("native raw bytes={} WAL reference frame bytes={} stored physical files=4",bytes.len(),frame.len());
}
