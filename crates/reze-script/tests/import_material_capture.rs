//! Regression contracts for .rz strict imported material capture.
use reze_script::{compile_shared_in,Share};
use reze_scene::SceneStore;
use reze_protocol::parse_wire_request;
use serde_json::{json,Value};
use std::{fs,path::{Path,PathBuf},sync::atomic::{AtomicUsize,Ordering}};
static SEQ:AtomicUsize=AtomicUsize::new(0);
struct Temp(PathBuf);impl Temp{fn new()->Self{let p=std::env::temp_dir().join(format!("reze-rz-import-capture-{}-{}",std::process::id(),SEQ.fetch_add(1,Ordering::Relaxed)));fs::create_dir(&p).unwrap();Self(p)}}impl Drop for Temp{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const CORE:&[u8]=include_bytes!("fixtures/core.glb");
const ADV:&[u8]=include_bytes!("fixtures/advanced.glb");
const PLAIN:&[u8]=include_bytes!("fixtures/plain.glb");
const UNSUPPORTED:&[u8]=include_bytes!("fixtures/unsupported.glb");
fn compiled(root:&Path)->reze_script::Compiled{compile_shared_in("show import(\"input.glb\")\n",&[],root,Share::Off,false).unwrap()}
fn inspect_glb(b:&[u8])->(Value,&[u8]){
    assert_eq!(&b[..4],b"glTF");let n=u32::from_le_bytes(b[12..16].try_into().unwrap())as usize;
    (serde_json::from_slice(&b[20..20+n]).unwrap(),&b[28+n..])
}
fn image_bytes<'a>(doc:&Value,b:&'a[u8],idx:usize)->&'a[u8]{
 let bv=doc["images"][idx]["bufferView"].as_u64().unwrap()as usize;
 let view=&doc["bufferViews"][bv];let from=view["byteOffset"].as_u64().unwrap_or(0)as usize;let n=view["byteLength"].as_u64().unwrap()as usize;
 &b[from..from+n]
}
fn approx(a:&Value,b:&Value)->bool{
 match(a,b){
  (Value::Number(a),Value::Number(b))=>a.as_f64().zip(b.as_f64()).is_some_and(|(a,b)|(a-b).abs()<1e-6*a.abs().max(b.abs()).max(1.)),
  (Value::Array(a),Value::Array(b))=>a.len()==b.len()&&a.iter().zip(b).all(|(x,y)|approx(x,y)),
  (Value::Object(a),Value::Object(b))=>a.len()==b.len()&&a.iter().all(|(k,v)|b.get(k).is_some_and(|w|approx(v,w))),
  _=>a==b
 }
}
fn val(v:&Value,key:&str,default:Value)->Value{v.get(key).cloned().unwrap_or(default)}
fn normalized_binding<'a>(doc:&Value,bin:&'a[u8],info:&Value,role:&str)->(Value,&'a[u8]){
 let ti=info["index"].as_u64().unwrap()as usize;let t=&doc["textures"][ti];
 let image=image_bytes(doc,bin,t["source"].as_u64().unwrap()as usize);
 let null=Value::Null;let sampler=t["sampler"].as_u64().map(|i|&doc["samplers"][i as usize]).unwrap_or(&null);
 let tex_coord=val(info,"texCoord",json!(0));let tr=&info["extensions"]["KHR_texture_transform"];
 let mut out=json!({"wrapS":val(sampler,"wrapS",json!(10497)),"wrapT":val(sampler,"wrapT",json!(10497)),
   "magFilter":val(sampler,"magFilter",Value::Null),"minFilter":val(sampler,"minFilter",Value::Null),
   "texCoord":tex_coord,"transform":{"offset":val(tr,"offset",json!([0.,0.])),"scale":val(tr,"scale",json!([1.,1.])),
   "rotation":val(tr,"rotation",json!(0.)),"texCoord":val(tr,"texCoord",tex_coord.clone())}});
 if role=="normalTexture"{out["strength"]=val(info,"scale",json!(1.));}
 if role=="occlusionTexture"{out["strength"]=val(info,"strength",json!(1.));}
 (out,image)
}
fn assert_tiny_role_parity(src:&Value,sbin:&[u8],dst:&Value,dbin:&[u8]){
 for m in src["materials"].as_array().unwrap(){
  let name=m["name"].as_str().unwrap();let d=dst["materials"].as_array().unwrap().iter().find(|d|d["name"].as_str().is_some_and(|n|n.contains(name))).unwrap();
  for (key,default) in [("baseColorFactor",json!([1.,1.,1.,1.])),("metallicFactor",json!(1.)),("roughnessFactor",json!(1.))]{
   assert!(approx(&val(&m["pbrMetallicRoughness"],key,default.clone()),&val(&d["pbrMetallicRoughness"],key,default)),"{name}/{key}");
  }
  for (key,default) in [("emissiveFactor",json!([0.,0.,0.])),("alphaMode",json!("OPAQUE")),("doubleSided",json!(false))]{
   assert!(approx(&val(m,key,default.clone()),&val(d,key,default)),"{name}/{key}");
  }
  for (role,pbr) in [("baseColorTexture",true),("metallicRoughnessTexture",true),("normalTexture",false),("occlusionTexture",false),("emissiveTexture",false)]{
   let a=if pbr{&m["pbrMetallicRoughness"][role]}else{&m[role]};
   let b=if pbr{&d["pbrMetallicRoughness"][role]}else{&d[role]};
   if a.is_null()||b.is_null(){assert!(a.is_null()&&b.is_null(),"{name}/{role}: presence mismatch");continue}
   let (am,ab)=normalized_binding(src,sbin,a,role);let (bm,bb)=normalized_binding(dst,dbin,b,role);
   assert!(approx(&am,&bm),"{name}/{role}: {am} != {bm}");assert_eq!(ab,bb,"{name}/{role}: original encoded bytes");
  }
 }
}
#[test]fn captured_textured_compile_and_scene_export_after_source_deleted(){
 for (fixture,advanced) in [(CORE,false),(ADV,true)]{
  let t=Temp::new();let path=t.0.join("input.glb");fs::write(&path,fixture).unwrap();let made=compiled(&t.0);
  let mats:Vec<_>=made.commands.iter().filter(|c|c["op"]=="create_imported_material").map(|c|&c["material"]).collect();
  assert_eq!(mats.len(),2);assert_eq!(mats[0]["double_sided"],false);assert_eq!(mats[1]["double_sided"],true);
  assert!(mats.iter().all(|m|m["imported"]["textures"].as_object().is_some_and(|x|x.len()==5)));
  assert!(mats.iter().all(|m|m.get("texture_id").is_none()||m["texture_id"].is_null()));
  let meshes:Vec<_>=made.commands.iter().filter(|c|c["op"]=="create_mesh").collect();
  assert_eq!(meshes.len(),2);
  for m in meshes{assert_eq!(m["recipe"]["op"],"raw_mesh");assert!(m["recipe"]["mesh"].get("imported").is_none());assert!(m["recipe"].get("path").is_none());
    assert_eq!(m["recipe"]["mesh"].get("uvs1").is_some(),advanced);
  }
  let commands:Vec<String>=made.commands.iter().map(Value::to_string).collect();
  eprintln!("fixture_advanced={advanced} input_bytes={} emitted_jsonl_bytes={}",fixture.len(),commands.iter().map(|s|s.len()+1).sum::<usize>());
  fs::write(&path,b"replaced after compile").unwrap();fs::remove_file(&path).unwrap();
  let mut store=SceneStore::new();
  for line in &commands{let r=store.apply_wire(parse_wire_request(line).unwrap());assert!(r.ok,"{:?}",r.message);}
  let out=t.0.join("output.glb");let r=store.apply_wire(parse_wire_request(&json!({"op":"export_glb","path":out,"deterministic":true,"texture_format":"png"}).to_string()).unwrap());assert!(r.ok,"{:?}",r.message);
  let b=fs::read(&out).unwrap();let (src,sbin)=inspect_glb(fixture);let(dst,dbin)=inspect_glb(&b);
  let si=src["images"].as_array().unwrap();let di=dst["images"].as_array().unwrap();
  assert!(si.iter().enumerate().all(|(i,_)|di.iter().enumerate().any(|(j,_)|image_bytes(&src,sbin,i)==image_bytes(&dst,dbin,j))));
  assert_eq!(dst["materials"].as_array().unwrap().len(),2);
  let mut sided:Vec<_>=dst["materials"].as_array().unwrap().iter().map(|m|m["doubleSided"].as_bool().unwrap_or(false)).collect();sided.sort();
  assert_eq!(sided,[false,true]);assert_tiny_role_parity(&src,sbin,&dst,dbin);
  assert!(dst["meshes"].as_array().unwrap().iter().flat_map(|m|m["primitives"].as_array().unwrap()).all(|p|p["attributes"].get("TEXCOORD_1").is_some()==advanced));
  let snapshot=t.0.join("scene.json");let log=t.0.join("capture.jsonl");fs::write(&log,commands.join("\n")+"\n").unwrap();
  assert!(store.apply_wire(parse_wire_request(&json!({"op":"save_scene","path":snapshot}).to_string()).unwrap()).ok);
  for cmd in [json!({"op":"load_scene","path":snapshot}),json!({"op":"replay_log","path":log})]{
   let mut fresh=SceneStore::new();let r=fresh.apply_wire(parse_wire_request(&cmd.to_string()).unwrap());assert!(r.ok,"{:?}",r.message);
   let again=t.0.join("again.glb");assert!(fresh.apply_wire(parse_wire_request(&json!({"op":"export_glb","path":again,"deterministic":true,"texture_format":"png"}).to_string()).unwrap()).ok);
   let a=fs::read(&again).unwrap();let (aj,ab)=inspect_glb(&a);
   assert!(si.iter().enumerate().all(|(i,_)|aj["images"].as_array().unwrap().iter().enumerate().any(|(j,_)|image_bytes(&src,sbin,i)==image_bytes(&aj,ab,j))));
  }
 }
}
#[test]fn plain_core_legacy_file_recipe_unchanged_and_unsupported_named_error(){
 let t=Temp::new();let p=t.0.join("input.glb");fs::write(&p,PLAIN).unwrap();let made=compiled(&t.0);
 for m in made.commands.iter().filter(|c|c["op"]=="create_mesh"){
  assert_eq!(m["recipe"]["op"],"file");assert_eq!(m["recipe"]["path"],p.to_string_lossy().as_ref());assert!(m["recipe"]["stamp"].is_string());
 }
 assert!(made.commands.iter().filter(|c|c["op"]=="create_material").all(|c|c.get("imported").is_none()));
 fs::write(&p,UNSUPPORTED).unwrap();
 let e=compile_shared_in("show import(\"input.glb\")\n",&[],&t.0,Share::Off,false).err().expect("unsupported material extension must fail");
 assert!(e.contains("CopperPanel")&&e.contains("KHR_materials_volume"),"{e}");
}
#[test]fn external_gltf_original_images_and_buffer_captured_before_deletion(){
 let t=Temp::new();let (mut doc,bin)=inspect_glb(ADV);
 // Same original material/image indices; now external image URIs plus external geometry buffer.
 let original=doc.clone();
 for i in 0..doc["images"].as_array().unwrap().len(){
    let name=format!("image_{i}.png");fs::write(t.0.join(&name),image_bytes(&original,bin,i)).unwrap();
    let o=doc["images"][i].as_object_mut().unwrap();o.remove("bufferView");o.insert("uri".into(),json!(name));
 }
 doc["buffers"][0]["uri"]=json!("geometry.bin");
 let n=doc["buffers"][0]["byteLength"].as_u64().unwrap()as usize;fs::write(t.0.join("geometry.bin"),&bin[..n]).unwrap();
 let p=t.0.join("input.gltf");fs::write(&p,serde_json::to_vec(&doc).unwrap()).unwrap();
 let made=compile_shared_in("show import(\"input.gltf\")\n",&[],&t.0,Share::Off,false).unwrap();
 assert_eq!(made.commands.iter().filter(|v|v["op"]=="create_imported_material").count(),2);
 assert!(made.commands.iter().filter(|v|v["op"]=="create_mesh").all(|v|v["recipe"]["op"]=="raw_mesh"));
 // External geometry and all images can disappear after compile.
 for e in fs::read_dir(&t.0).unwrap(){fs::remove_file(e.unwrap().path()).unwrap();}
 let mut store=SceneStore::new();for c in made.commands{let r=store.apply_wire(parse_wire_request(&c.to_string()).unwrap());assert!(r.ok,"{:?}",r.message);}
 let out=t.0.join("output.glb");
 assert!(store.apply_wire(parse_wire_request(&json!({"op":"export_glb","path":out,"deterministic":true,"texture_format":"png"}).to_string()).unwrap()).ok);
 let b=fs::read(out).unwrap();let (d,db)=inspect_glb(&b);
 for i in 0..original["images"].as_array().unwrap().len(){
  assert!(d["images"].as_array().unwrap().iter().enumerate().any(|(j,_)|image_bytes(&original,bin,i)==image_bytes(&d,db,j)));
 }
}
#[test]
#[ignore="set REZE_RZ_IMPORT_4K_FIXTURE to actual multi-role 4096 PNG GLB"]
fn actual_4k_capture_original_encoded_images_after_source_removed(){
 let bytes=fs::read(std::env::var("REZE_RZ_IMPORT_4K_FIXTURE").unwrap()).unwrap();
 let (src,sbin)=inspect_glb(&bytes);
 let t=Temp::new();let p=t.0.join("input.glb");fs::write(&p,&bytes).unwrap();
 let started=std::time::Instant::now();let made=compiled(&t.0);
 let emitted:Vec<_>=made.commands.iter().map(Value::to_string).collect();
 eprintln!("real4k input_bytes={} emitted_jsonl_bytes={} compile_emit_ms={:.2}",bytes.len(),emitted.iter().map(|s|s.len()+1).sum::<usize>(),started.elapsed().as_secs_f64()*1000.);
 fs::remove_file(p).unwrap();
 let mut store=SceneStore::new();for line in emitted{let r=store.apply_wire(parse_wire_request(&line).unwrap());assert!(r.ok,"{:?}",r.message);}
 let out=t.0.join("output.glb");assert!(store.apply_wire(parse_wire_request(&json!({"op":"export_glb","path":out,"deterministic":true,"texture_format":"png"}).to_string()).unwrap()).ok);
 let b=fs::read(out).unwrap();let (d,db)=inspect_glb(&b);let mut large=0;
 for i in 0..src["images"].as_array().unwrap().len(){
  let original=image_bytes(&src,sbin,i);
  if original.starts_with(b"\x89PNG\r\n\x1a\n")&&u32::from_be_bytes(original[16..20].try_into().unwrap())==4096&&u32::from_be_bytes(original[20..24].try_into().unwrap())==4096{large+=1;}
  assert!(d["images"].as_array().unwrap().iter().enumerate().any(|(j,_)|original==image_bytes(&d,db,j)));
 }
 assert!(large>0,"fixture contains no actual 4096 maps");assert_tiny_role_parity(&src,sbin,&d,db);
 eprintln!("actual_4096_images={large}; exact_encoded_and_role_metadata=true");
}
fn write_glb(path:&Path,doc:&Value,bin:&[u8]){
 let mut j=serde_json::to_vec(doc).unwrap();while j.len()%4!=0{j.push(b' ')}
 let mut b=bin.to_vec();while b.len()%4!=0{b.push(0)}
 let mut out=Vec::new();out.extend_from_slice(b"glTF");out.extend_from_slice(&2u32.to_le_bytes());
 out.extend_from_slice(&((28+j.len()+b.len())as u32).to_le_bytes());out.extend_from_slice(&(j.len()as u32).to_le_bytes());
 out.extend_from_slice(b"JSON");out.extend_from_slice(&j);out.extend_from_slice(&(b.len()as u32).to_le_bytes());out.extend_from_slice(b"BIN\0");out.extend_from_slice(&b);
 fs::write(path,out).unwrap();
}
#[test]fn missing_effective_uv_and_external_uri_escape_named_refusal(){
 let t=Temp::new();let (mut doc,bin)=inspect_glb(ADV);
 doc["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("TEXCOORD_1");
 write_glb(&t.0.join("input.glb"),&doc,bin);
 let e=compile_shared_in("show import(\"input.glb\")\n",&[],&t.0,Share::Off,false).err().unwrap();
 assert!(e.contains("CopperPanel")&&e.contains("TEXCOORD_1"),"{e}");
 let (mut doc,bin)=inspect_glb(CORE);let n=doc["buffers"][0]["byteLength"].as_u64().unwrap()as usize;
 fs::write(t.0.join("geometry.bin"),&bin[..n]).unwrap();doc["buffers"][0]["uri"]=json!("geometry.bin");
 let im=doc["images"][0].as_object_mut().unwrap();im.remove("bufferView");im.insert("uri".into(),json!("../outside.png"));
 fs::write(t.0.join("input.gltf"),serde_json::to_vec(&doc).unwrap()).unwrap();
 let e=compile_shared_in("show import(\"input.gltf\")\n",&[],&t.0,Share::Off,false).err().unwrap();
 assert!(e.contains("CopperPanel")&&e.contains("escapes model directory"),"{e}");
}
#[test]fn no_texture_but_material_extension_or_mask_requires_typed_capture(){
 let t=Temp::new();let (mut doc,bin)=inspect_glb(PLAIN);
 doc["materials"][0]["extensions"]=json!({"KHR_materials_unlit":{}});
 doc["extensionsUsed"]=json!(["KHR_materials_unlit"]);
 doc["materials"][1]["alphaMode"]=json!("MASK");doc["materials"][1]["alphaCutoff"]=json!(0.37);
 let p=t.0.join("input.glb");write_glb(&p,&doc,bin);
 let made=compiled(&t.0);
 let m:Vec<_>=made.commands.iter().filter(|v|v["op"]=="create_imported_material").map(|v|&v["material"]).collect();
 assert_eq!(m.len(),2);
 assert_eq!(m[0]["imported"]["extensions"]["unlit"],true);
 assert_eq!(m[1]["alpha_mode"]["mode"],"mask");
 assert!((m[1]["alpha_mode"]["cutoff"].as_f64().unwrap()-0.37).abs()<1e-6);
 assert!(made.commands.iter().filter(|v|v["op"]=="create_mesh").all(|v|v["recipe"]["op"]=="raw_mesh"));
 fs::remove_file(p).unwrap();let mut store=SceneStore::new();
 for c in made.commands{let r=store.apply_wire(parse_wire_request(&c.to_string()).unwrap());assert!(r.ok,"{:?}",r.message);}
}
#[test]fn same_material_authored_tangents_append_and_mirror_handedness_mixed_refuses(){
 let t=Temp::new();let (mut doc,bin)=inspect_glb(CORE);let mut data=bin.to_vec();while data.len()%4!=0{data.push(0)}
 let offset=data.len();for _ in 0..3{for x in [1f32,0.,0.,1.]{data.extend_from_slice(&x.to_le_bytes())}}
 let view=doc["bufferViews"].as_array().unwrap().len();doc["bufferViews"].as_array_mut().unwrap().push(json!({"buffer":0,"byteOffset":offset,"byteLength":48,"target":34962}));
 let acc=doc["accessors"].as_array().unwrap().len();doc["accessors"].as_array_mut().unwrap().push(json!({"bufferView":view,"componentType":5126,"count":3,"type":"VEC4"}));
 doc["buffers"][0]["byteLength"]=json!(data.len());
 for p in doc["meshes"][0]["primitives"].as_array_mut().unwrap(){p["material"]=json!(0);p["attributes"]["TANGENT"]=json!(acc);}
 doc["nodes"][0]["scale"]=json!([-1.,1.,1.]);
 let p=t.0.join("input.glb");write_glb(&p,&doc,&data);let made=compiled(&t.0);
 let meshes:Vec<_>=made.commands.iter().filter(|c|c["op"]=="create_mesh").collect();assert_eq!(meshes.len(),1);
 let m=&meshes[0]["recipe"]["mesh"];assert_eq!(m["positions"].as_array().unwrap().len(),6);
 assert_eq!(m["tangents"],json!(vec![[-1.,0.,0.,-1.];6]));
 assert_eq!(m["indices"],json!([[0,2,1],[3,5,4]]));
 doc["meshes"][0]["primitives"][1]["attributes"].as_object_mut().unwrap().remove("TANGENT");
 write_glb(&p,&doc,&data);
 let e=compile_shared_in("show import(\"input.glb\")\n",&[],&t.0,Share::Off,false).err().unwrap();
 assert!(e.contains("CopperPanel")&&e.contains("mixed source")&&e.contains("tangent"),"{e}");
}

#[test]fn missing_source_normal_for_textured_capture_refused_but_plain_legacy_retains_default(){
 let t=Temp::new();let (mut doc,bin)=inspect_glb(CORE);
 doc["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("NORMAL");
 let p=t.0.join("input.glb");write_glb(&p,&doc,bin);
 let e=compile_shared_in("show import(\"input.glb\")\n",&[],&t.0,Share::Off,false).err().unwrap();
 assert!(e.contains("CopperPanel")&&e.contains("NORMAL"),"{e}");
 let (mut doc,bin)=inspect_glb(PLAIN);doc["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("NORMAL");write_glb(&p,&doc,bin);
 assert!(compiled(&t.0).commands.iter().filter(|c|c["op"]=="create_mesh").all(|m|m["recipe"]["op"]=="file"));
}
