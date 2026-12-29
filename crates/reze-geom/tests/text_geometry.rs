use reze_geom::eval_geom_op;
use reze_ops::GeomOp;
use reze_types::MeshData;
use serde_json::{json,Value};
use std::path::PathBuf;

fn op(v:Value)->GeomOp{serde_json::from_value(v).unwrap()}
fn text(s:&str)->Value {json!({"op":"text","text":s,"height":"40 mm","depth":"3 mm","align":"center"})}
fn transform(inner:Value,xyz:[f64;3])->Value{json!({"op":"transform","inner":inner,"translation":xyz,"rotation":[0,0,0],"scale":[1,1,1]})}
fn make(v:&Value)->MeshData{let (m,w)=eval_geom_op(&op(v.clone()),true).unwrap();assert!(w.is_empty(),"{w:?}");m}
fn top_z(m:&MeshData,p:[f64;2])->Option<f64>{
 let mut max=f64::NEG_INFINITY;
 for t in &m.indices{
  let [a,b,c]=t.map(|i|m.positions[i as usize].map(f64::from));
  let dx=b[0]-a[0];let dy=b[1]-a[1];let ex=c[0]-a[0];let ey=c[1]-a[1];
  let det=dx*ey-dy*ex;
  if det.abs()<1e-14{continue}
  let px=p[0]-a[0];let py=p[1]-a[1];let u=(px*ey-py*ex)/det;let v=(dx*py-dy*px)/det;
  if u>=-1e-9 && v>=-1e-9 && u+v<=1.+1e-9 {max=max.max(a[2]+u*(b[2]-a[2])+v*(c[2]-a[2]));}
 }
 max.is_finite().then_some(max)
}
fn save(name:&str,v:&Value,m:&MeshData){
 if let Some(dir)=std::env::var_os("REZE_GLYPH_PROOF_DIR"){
  let d=PathBuf::from(dir);std::fs::create_dir_all(&d).unwrap();
  std::fs::write(d.join(format!("{name}.recipe.json")),serde_json::to_vec_pretty(v).unwrap()).unwrap();
  let ops=[json!({"op":"create_material","id":"mat","base_color":[0.65,0.5,0.18,1],"roughness":0.38,"metallic":0.5}),json!({"op":"create_mesh","id":"solid","closed":true,"material_id":"mat","recipe":{"op":"raw_mesh","mesh":m}}),json!({"op":"create_node","id":"body","mesh_id":"solid"}),json!({"op":"export_glb","path":format!("{name}.glb"),"deterministic":true})];
  let lines=ops.iter().map(|x|x.to_string()).collect::<Vec<_>>().join("\n")+"\n";
  std::fs::write(d.join(format!("{name}.raw-handoff.jsonl")),lines).unwrap();
  // Native typed recipe JSONL for new CLI once full owner toolchain is available.
  let ops=[ops[0].clone(),json!({"op":"create_mesh","id":"solid","closed":true,"material_id":"mat","recipe":v}),ops[2].clone(),ops[3].clone()];
  std::fs::write(d.join(format!("{name}.typed.jsonl")),ops.iter().map(|x|x.to_string()).collect::<Vec<_>>().join("\n")+"\n").unwrap();
 }
}
#[test]
fn text_wire_validation_and_mesh_bounds(){
 let h=text("H");let m=make(&h);let (mn,mx)=m.bounds();assert!((mx[1]-0.04).abs()<1e-7);assert!(mn[1].abs()<1e-7);
 assert!((mx[2]-mn[2]-0.003).abs()<1e-7);
 for (key,value) in [("height",json!("0 mm")),("height",json!("40 deg")),("depth",json!("-1 mm")),("spacing",json!("-1 mm")),("spacing",json!("2 deg")),("text",json!("\n"))] {
  let mut v=text("H");v[key]=value;assert!(eval_geom_op(&op(v),true).is_err(),"{key}");
 }
 for (key,value) in [("font",json!("custom.ttf")),("align",json!("diagonal"))]{
  let mut v=text("H");v[key]=value;assert!(serde_json::from_value::<GeomOp>(v).is_err(),"{key}");
 }
 let mut v=text("H");v["font"]=json!("ibm_plex_sans_bold");assert_eq!(make(&v),m);
}
#[test]
fn counters_preserved_in_plain_raised_engraved_geometry(){
 let v=text("AOR");let plain=make(&v);assert!(plain.signed_volume()>0.);
 let layout=reze_glyph::native_text_geometry("AOR",0.04,0.003,0.,reze_glyph::Align::Center).unwrap();
 let mut holes=vec![];
 for o in layout.recipe["ops"].as_array().unwrap(){
  for h in o["holes"].as_array().unwrap(){
   let ar=h.as_array().unwrap();let n=ar.len() as f64;
   holes.push([ar.iter().map(|p|p[0].as_f64().unwrap()).sum::<f64>()/n,ar.iter().map(|p|p[1].as_f64().unwrap()).sum::<f64>()/n]);
  }
 }
 assert_eq!(holes.len(),3);for &p in &holes {assert_eq!(top_z(&plain,p),None,"plain counter {p:?}");}
 let top=plain.indices.iter().find_map(|t|{
  let ps=t.map(|i|plain.positions[i as usize].map(f64::from));
  if ps.iter().all(|p|(p[2]-0.0015).abs()<1e-8){
   Some([(ps[0][0]+ps[1][0]+ps[2][0])/3.,(ps[0][1]+ps[1][1]+ps[2][1])/3.])
  }else{None}
 }).unwrap();
 let plate=transform(json!({"op":"box","w":0.20,"h":0.08,"d":0.006}),[0.,0.02,0.]);
 let raised=json!({"op":"boolean","kind":"union","lhs":plate,"rhs":transform(v.clone(),[0.,0.,0.0042])});
 let engraved=json!({"op":"boolean","kind":"difference","lhs":plate,"rhs":transform(v.clone(),[0.,0.,0.003])});
 let r=make(&raised);let e=make(&engraved);
 if let Some(dir)=std::env::var_os("REZE_GLYPH_PROOF_DIR") {
  let d=PathBuf::from(dir);std::fs::create_dir_all(&d).unwrap();
  std::fs::write(d.join("ray-samples.json"),serde_json::to_vec_pretty(&json!({"aor_counters":holes,"aor_stroke":top})).unwrap()).unwrap();
 }
 for p in holes{assert!((top_z(&r,p).unwrap()-0.003).abs()<2e-6,"raised counter");assert!((top_z(&e,p).unwrap()-0.003).abs()<2e-6,"engraved counter");}
 assert!((top_z(&r,top).unwrap()-0.0057).abs()<2e-6,"raised stroke");
 assert!((top_z(&e,top).unwrap()-0.0015).abs()<2e-6,"engraved stroke");
 assert!(r.signed_volume()>0.20*0.08*0.006);
 assert!(e.signed_volume()<0.20*0.08*0.006);
 save("AOR",&v,&plain); save("AOR-raised",&raised,&r); save("AOR-engraved",&engraved,&e);
 let b=text("B8");let bm=make(&b);
 let layout=reze_glyph::native_text_geometry("B8",0.04,0.003,0.,reze_glyph::Align::Center).unwrap();
 let mut n_holes=0;
 let mut b8_samples=vec![];
 for o in layout.recipe["ops"].as_array().unwrap(){for h in o["holes"].as_array().unwrap(){
  let ar=h.as_array().unwrap();let n=ar.len() as f64;
  let p=[ar.iter().map(|p|p[0].as_f64().unwrap()).sum::<f64>()/n,ar.iter().map(|p|p[1].as_f64().unwrap()).sum::<f64>()/n];
  assert_eq!(top_z(&bm,p),None,"B8 counter {p:?}");n_holes+=1;b8_samples.push(p);
 }}
 assert_eq!(n_holes,4);
 if let Some(dir)=std::env::var_os("REZE_GLYPH_PROOF_DIR") {
  let d=PathBuf::from(dir);std::fs::create_dir_all(&d).unwrap();
  std::fs::write(d.join("b8-ray-samples.json"),serde_json::to_vec_pretty(&json!(b8_samples)).unwrap()).unwrap();
 }
 save("B8",&b,&bm);
}
