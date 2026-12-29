//! KHR_texture_transform independent positive/negative rotation and UV1 controls.
use reze_view::model::{Limits,Model,UV0,UV1};
use serde_json::{json,Value};
use std::path::Path;
const LIMITS: Limits=Limits{texture_pixels:1024,texture_bytes:64<<20,model_bytes:u64::MAX};
fn file(samplers:Vec<Value>,textures:Vec<Value>,material:Value)->Vec<u8>{
    file_with(samplers, textures, material, |_| {})
}
fn file_with(samplers: Vec<Value>, textures: Vec<Value>, material: Value, edit: impl FnOnce(&mut Value)) -> Vec<u8> {
    let mut bin=Vec::new();let mut views=Vec::new();let mut accessors=Vec::new();
    let mut add=|kind:&str,parts:usize,values:&[f32]| {let bytes:Vec<_>=values.iter().flat_map(|v|v.to_le_bytes()).collect();let i=views.len();views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":bytes.len()}));bin.extend(bytes);let j=accessors.len();accessors.push(json!({"bufferView":i,"componentType":5126,"count":values.len()/parts,"type":kind}));j};
    let p=add("VEC3",3,&[0.,0.,0.,1.,0.,0.,0.,1.,0.]);let n=add("VEC3",3,&[0.,0.,1.,0.,0.,1.,0.,0.,1.]);let uv0=add("VEC2",2,&[0.15,0.25,0.85,0.3,0.2,0.9]);let uv1=add("VEC2",2,&[0.72,0.11,0.13,0.81,0.93,0.64]);
    let mut pixels=Vec::new();for y in 0..4 {for x in 0..4 {pixels.extend([19+51*x+7*y,13+11*x+43*y,3+17*x+29*y,255]);}}
    let mut png=Vec::new();{let mut enc=png::Encoder::new(&mut png,4,4);enc.set_color(png::ColorType::Rgba);enc.set_depth(png::BitDepth::Eight);enc.write_header().unwrap().write_image_data(&pixels).unwrap();}
    let image=views.len();views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":png.len()}));bin.extend(png);bin.resize(bin.len().next_multiple_of(4),0);
    let doc=json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"extensionsUsed":["KHR_texture_transform"],"meshes":[{"primitives":[{"attributes":{"POSITION":p,"NORMAL":n,"TEXCOORD_0":uv0,"TEXCOORD_1":uv1},"material":0}]}],"materials":[material],"images":[{"bufferView":image,"mimeType":"image/png"}],"textures":textures,"samplers":samplers,"accessors":accessors,"bufferViews":views,"buffers":[{"byteLength":bin.len()}]});
    let mut doc = doc;
    edit(&mut doc);
    let mut text=serde_json::to_vec(&doc).unwrap();text.resize(text.len().next_multiple_of(4),b' ');let mut out=b"glTF\x02\0\0\0".to_vec();out.extend(((28+text.len()+bin.len()) as u32).to_le_bytes());out.extend((text.len() as u32).to_le_bytes());out.extend(b"JSON");out.extend(text);out.extend((bin.len() as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);out
}
fn load(samplers:Vec<Value>,textures:Vec<Value>,material:Value)->Result<Model,String>{Model::load(file(samplers,textures,material),Path::new(""),LIMITS)}
fn transformed_model()->Model {
    let tex=|uv,offset:[f32;2],scale:[f32;2],rotation:f32,override_uv:Option<u32>| {let mut t=json!({"offset":offset,"scale":scale,"rotation":rotation});if let Some(k)=override_uv{t["texCoord"]=json!(k);}json!({"index":0,"texCoord":uv,"extensions":{"KHR_texture_transform":t}})};
    let mat=json!({"pbrMetallicRoughness":{"baseColorTexture":tex(0,[0.2,0.3],[0.7,1.3],std::f32::consts::FRAC_PI_2,Some(1)),"metallicRoughnessTexture":tex(1,[0.7,0.2],[-0.5,0.9],-0.41,Some(0))},"normalTexture":tex(1,[0.1,-0.2],[0.9,0.4],0.0,None)});
    load(vec![],vec![json!({"source":0})],mat).unwrap()
}
fn evaluate(m:&Model,role:usize,uv:[f32;2])->[f32;2]{let a=m.materials[0].moves[2*role];let b=m.materials[0].moves[2*role+1];[a[0]*uv[0]+a[1]*uv[1]+a[2],b[0]*uv[0]+b[1]*uv[1]+b[2]]}
fn spec(uv:[f32;2],offset:[f32;2],scale:[f32;2],r:f32)->[f32;2]{let (s,c)=r.sin_cos();[offset[0]+c*scale[0]*uv[0]-s*scale[1]*uv[1],offset[1]+s*scale[0]*uv[0]+c*scale[1]*uv[1]]}
fn near(a:[f32;2],b:[f32;2]){assert!((a[0]-b[0]).abs()<2e-5&&(a[1]-b[1]).abs()<2e-5,"actual {a:?}, expected {b:?}");}
#[test]fn asymmetric_positive_and_negative_rotation_with_nonuniform_scale(){let m=transformed_model();near(evaluate(&m,0,[0.72,0.11]),spec([0.72,0.11],[0.2,0.3],[0.7,1.3],std::f32::consts::FRAC_PI_2));near(evaluate(&m,1,[0.15,0.25]),spec([0.15,0.25],[0.7,0.2],[-0.5,0.9],-0.41));near(evaluate(&m,2,[0.72,0.11]),spec([0.72,0.11],[0.1,-0.2],[0.9,0.4],0.0));}
#[test]fn effective_uv_override_and_packed_uv1_survive(){let m=transformed_model();assert_eq!(m.materials[0].second_uv&7,0b101);let shape=&m.prims[0].shape;assert_eq!(shape.flags&(UV0|UV1),UV0|UV1);let decode=|w:u32,r:[f32;4]|[r[0]+r[2]*(w&0xffff) as f32,r[1]+r[3]*(w>>16) as f32];let actual:Vec<_>=(0..3).map(|n|{let at=shape.base as usize+n*shape.stride as usize;(decode(m.words[at+3],shape.uv0),decode(m.words[at+4],shape.uv1))}).collect();for (a,b) in [([0.15,0.25],[0.72,0.11]),([0.85,0.3],[0.13,0.81]),([0.2,0.9],[0.93,0.64])]{assert!(actual.iter().any(|(u,v)|(u[0]-a[0]).abs()<2e-5&&(u[1]-a[1]).abs()<2e-5&&(v[0]-b[0]).abs()<2e-5&&(v[1]-b[1]).abs()<2e-5),"missing paired UV sets");}}

fn uv0_only(material: Value, edit: impl FnOnce(&mut Value)) -> Result<Model, String> {
    let glb = file_with(vec![], vec![json!({"source":0})], material, |doc| {
        doc["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("TEXCOORD_1");
        edit(doc);
    });
    Model::load(glb, Path::new(""), LIMITS)
}

#[test]
fn missing_uv1_names_the_material_and_primitive_even_for_shared_geometry() {
    let result = uv0_only(json!({}), |doc| {
        let mut second = doc["meshes"][0]["primitives"][0].clone();
        second["material"] = json!(1);
        doc["meshes"][0]["primitives"].as_array_mut().unwrap().push(second);
        doc["materials"].as_array_mut().unwrap().push(json!({
            "name":"Cargo stencil", "normalTexture":{"index":0,"texCoord":1}
        }));
    });
    let error = result.err().expect("UV1 must not silently sample UV0");
    for text in ["mesh 0", "primitive 1", "material 1", "Cargo stencil", "TEXCOORD_1"] {
        assert!(error.contains(text), "{error}");
    }
}

#[test]
fn missing_uv1_honors_the_effective_texture_transform_set() {
    let mat = |base, effective| json!({"pbrMetallicRoughness":{"baseColorTexture":{
        "index":0, "texCoord":base, "extensions":{"KHR_texture_transform":{"texCoord":effective}}
    }}});
    let error = uv0_only(mat(0, 1), |_| {}).err().expect("transform selects missing UV1");
    assert!(error.contains("material 0") && error.contains("TEXCOORD_1"), "{error}");
    let valid = uv0_only(mat(1, 0), |_| {}).unwrap();
    assert_eq!(valid.materials[0].second_uv, 0);
}

#[test]
fn unused_uv1_material_does_not_reject_uv0_geometry() {
    let m = uv0_only(json!({}), |doc| {
        doc["materials"].as_array_mut().unwrap().push(json!({
            "occlusionTexture":{"index":0,"texCoord":1}
        }));
    }).unwrap();
    assert_eq!(m.prims[0].shape.flags & (UV0 | UV1), UV0);
}
