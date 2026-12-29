use reze_qa::{verify_glb, IntentSpec, Severity};
use serde_json::{json, Value};
use std::f32::consts::TAU;

// Independent minimal indexed-triangle GLB construction, no Reze export dependency.
fn ring(inner:f32,outer:f32,y0:f32,y1:f32,shift:f32)->(Vec<[f32;3]>,Vec<u32>) {
    let n=32u32;let mut v=Vec::new();
    for (r,y) in [(outer,y0),(outer,y1),(inner,y0),(inner,y1)]{
        for i in 0..n{let a=TAU*i as f32/n as f32;v.push([shift+r*a.cos(),y,r*a.sin()])}
    }
    let mut t=Vec::new();
    for i in 0..n {let j=(i+1)%n;
        for [a,b,c,d] in [[i,j,j+n,i+n],[2*n+i,3*n+i,3*n+j,2*n+j],[i,2*n+i,2*n+j,j],[n+i,n+j,3*n+j,3*n+i]]{
            t.extend([a,b,c,a,c,d]);
        }
    }
    (v,t)
}
fn pin(y0:f32,y1:f32,shift:f32)->(Vec<[f32;3]>,Vec<u32>){
    let n=32u32;let mut v=Vec::new();
    for y in [y0,y1]{for i in 0..n{let a=TAU*i as f32/n as f32;v.push([shift+0.003*a.cos(),y,0.003*a.sin()])}}
    v.push([shift,y0,0.0]);v.push([shift,y1,0.0]);
    let mut t=Vec::new();for i in 0..n{let j=(i+1)%n;t.extend([i,j,n+j,i,n+j,n+i,2*n,i,j,2*n+1,n+j,n+i]);}
    (v,t)
}
fn build(offset:f32,disengage:bool,split:bool)->Vec<u8>{
    let lower=if disengage{ring(0.0032,0.01,-0.010,-0.006,0.0)}else{ring(0.0032,0.01,-0.002,0.002,0.0)};
    let upper=if disengage{ring(0.0032,0.01,0.008,0.012,0.0)}else{ring(0.0032,0.01,0.003,0.007,0.0)};
    let mut p=pin(-0.003,if split{0.0022}else{0.008},offset);
    if split{let (v,t)=pin(0.0028,0.008,offset);let base=p.0.len() as u32;p.0.extend(v);p.1.extend(t.into_iter().map(|i|base+i));}
    let mut bin=Vec::new();let mut views=Vec::new();let mut acc=Vec::new();let mut meshes=Vec::new();let mut nodes=Vec::new();
    for (name,(v,t)) in [("a",lower),("b",upper),("p",p)]{
        let i=bin.len();for p in &v{for f in p{bin.extend(f.to_le_bytes())}}let m=views.len();views.push(json!({"buffer":0,"byteOffset":i,"byteLength":bin.len()-i,"target":34962}));
        let a=acc.len();let mut mn=[f32::INFINITY;3];let mut mx=[f32::NEG_INFINITY;3];for p in &v{for k in 0..3{mn[k]=mn[k].min(p[k]);mx[k]=mx[k].max(p[k]);}}
        acc.push(json!({"bufferView":m,"componentType":5126,"count":v.len(),"type":"VEC3","min":mn,"max":mx}));
        let i=bin.len();for u in &t{bin.extend(u.to_le_bytes())}let m=views.len();views.push(json!({"buffer":0,"byteOffset":i,"byteLength":bin.len()-i,"target":34963}));
        let b=acc.len();acc.push(json!({"bufferView":m,"componentType":5125,"count":t.len(),"type":"SCALAR"}));
        let mi=meshes.len();meshes.push(json!({"name":name,"primitives":[{"attributes":{"POSITION":a},"indices":b}]}));nodes.push(json!({"name":name,"mesh":mi}));
    }
    let mut j=serde_json::to_vec(&json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,1,2]}],"nodes":nodes,"meshes":meshes,"bufferViews":views,"accessors":acc,"buffers":[{"byteLength":bin.len()}]})).unwrap();while j.len()%4!=0{j.push(b' ')}
    let mut out=Vec::new();out.extend(b"glTF");out.extend(2u32.to_le_bytes());out.extend(((28+j.len()+bin.len()) as u32).to_le_bytes());out.extend((j.len() as u32).to_le_bytes());out.extend(0x4e4f534au32.to_le_bytes());out.extend(j);out.extend((bin.len() as u32).to_le_bytes());out.extend(0x004e4942u32.to_le_bytes());out.extend(bin);out
}
fn spec()->Value{
    json!({"required_axial_joints":[{"id":"test","scope":"static_pose","axis_origin_m":[0,0,0],"axis_direction":[0,1,0],"pin_mesh":"p","pin_shaft_radius_bounds_m":[0.0028,0.0031],"radial_clearance_bounds_m":[0.00010,0.0005],"max_axial_sample_spacing_m":0.0005,"bores":[{"mesh":"a","axial_interval_m":[-0.002,0.002],"end_relief_m":0.0001,"axial_bounds_tolerance_m":0.00005,"bore_radius_bounds_m":[0.0031,0.0033]},{"mesh":"b","axial_interval_m":[0.003,0.007],"end_relief_m":0.0001,"axial_bounds_tolerance_m":0.00005,"bore_radius_bounds_m":[0.0031,0.0033]}]}]})
}
fn check(glb:&[u8],spec:Value)->(Vec<String>,bool){
    let i:IntentSpec=serde_json::from_value(spec).unwrap();let r=verify_glb(glb,Some(&i),None);
    let f=r.findings.iter().filter(|f|f.code.starts_with("AXIAL_JOINT")&&f.severity==Severity::Fail).map(|f|f.code.clone()).collect();
    (f,r.coverage_complete)
}
#[test]
fn named_static_axis_fit_pass_and_radial_fail(){
    let (ok,c)=check(&build(0.0,false,false),spec());assert!(ok.is_empty()&&c,"{ok:?}");
    let (bad,c)=check(&build(0.0004,false,false),spec());assert!(c&&bad.iter().any(|v|v=="AXIAL_JOINT_SHAFT_RADIAL_ENVELOPE"),"{bad:?}");
}
#[test]
fn axial_disengagement_and_split_pin_fail(){
    let (bad,c)=check(&build(0.0,true,false),spec());assert!(c&&bad.iter().any(|v|v=="AXIAL_JOINT_SLEEVE_BOUNDS"),"{bad:?}");
    let (bad,c)=check(&build(0.0,false,true),spec());assert!(c&&bad.iter().any(|v|v=="AXIAL_JOINT_SHAFT_INTERRUPTED"),"{bad:?}");
}
#[test]
fn invalid_scope_missing_name_and_default_serialization(){
    let legacy=serde_json::to_value(IntentSpec::default()).unwrap();assert!(legacy.get("required_axial_joints").is_none());
    let mut i=spec();i["required_axial_joints"][0]["pin_mesh"]=json!("not_exist");let (bad,c)=check(&build(0.0,false,false),i);assert!(!c&&bad.iter().any(|v|v=="AXIAL_JOINT_INVALID"));
    let mut i=spec();i["required_axial_joints"][0]["scope"]=json!("motion");assert!(serde_json::from_value::<IntentSpec>(i).is_err());
}

#[test]
fn axial_explicit_selector_and_duplicate_identity() {
    let g=build(0.0,false,false);
    let mut i=spec();i["required_axial_joints"][0]["pin_mesh"]=json!("@node:2");
    i["required_axial_joints"][0]["bores"][0]["mesh"]=json!("@path:/a");
    let (f,c)=check(&g,i.clone());assert!(f.is_empty()&&c,"{f:?}");
    i["required_axial_joints"][0]["bores"][1]["mesh"]=json!("@node:0");
    let (f,c)=check(&g,i);assert!(!c&&f.iter().any(|x|x=="AXIAL_JOINT_INVALID"));
    let n=u32::from_le_bytes(g[12..16].try_into().unwrap()) as usize;
    let mut root:Value=serde_json::from_slice(&g[20..20+n]).unwrap();
    root["nodes"].as_array_mut().unwrap().push(json!({"name":"p","mesh":2,"translation":[0.02,0,0]}));
    root["scenes"][0]["nodes"].as_array_mut().unwrap().push(json!(3));
    let mut j=serde_json::to_vec(&root).unwrap();while j.len()%4!=0{j.push(b' ')}
    let tail=&g[20+n..];let mut glb=Vec::new();glb.extend(b"glTF");glb.extend(2u32.to_le_bytes());glb.extend(((20+j.len()+tail.len())as u32).to_le_bytes());glb.extend((j.len()as u32).to_le_bytes());glb.extend(0x4e4f534au32.to_le_bytes());glb.extend(j);glb.extend(tail);
    let i:IntentSpec=serde_json::from_value(spec()).unwrap();let q=verify_glb(&glb,Some(&i),None);
    assert!(!q.coverage_complete);assert!(q.findings.iter().any(|f|f.code=="AXIAL_JOINT_INVALID"&&f.message.contains("#2 @path:/p")&&f.message.contains("#3 @path:/p")));
    let mut i=spec();i["required_axial_joints"][0]["pin_mesh"]=json!("@node:2");
    let (f,c)=check(&glb,i);assert!(f.is_empty()&&c,"{f:?}");
}

#[test]
fn axial_inactive_literal_names_node() {
    let g=build(0.0,false,false);let n=u32::from_le_bytes(g[12..16].try_into().unwrap()) as usize;
    let mut root:Value=serde_json::from_slice(&g[20..20+n]).unwrap();
    root["scenes"]=json!([{"nodes":[0,1]},{"nodes":[2]}]);
    let mut j=serde_json::to_vec(&root).unwrap();while j.len()%4!=0{j.push(b' ')}
    let tail=&g[20+n..];let mut glb=Vec::new();glb.extend(b"glTF");glb.extend(2u32.to_le_bytes());glb.extend(((20+j.len()+tail.len())as u32).to_le_bytes());glb.extend((j.len()as u32).to_le_bytes());glb.extend(0x4e4f534au32.to_le_bytes());glb.extend(j);glb.extend(tail);
    let i:IntentSpec=serde_json::from_value(spec()).unwrap();let q=verify_glb(&glb,Some(&i),None);
    assert!(!q.coverage_complete);assert!(q.findings.iter().any(|f|f.code=="AXIAL_JOINT_INVALID"&&f.message.contains("inactive node #2")&&f.message.contains("p")),"{:?}",q.findings);
}
