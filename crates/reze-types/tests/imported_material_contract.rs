use reze_types::{MaterialDef, ImportedTextureRole, imported::parse_materials};
use serde_json::{json, Value};
fn image(_: usize, _: &Value) -> Result<(String,Vec<u8>),String>{Ok(("image/png".into(),include_bytes!("tiny.png").to_vec()))}
fn doc()->Value{json!({"asset":{"version":"2.0"},"images":[{"mimeType":"image/png"}],"textures":[{"source":0,"sampler":0},{"source":0}],"samplers":[{"wrapS":33648,"wrapT":33071,"magFilter":9728}],"materials":[{"name":"A","pbrMetallicRoughness":{"baseColorTexture":{"index":0}},"normalTexture":{"index":1,"scale":0.25,"extensions":{"KHR_texture_transform":{"texCoord":1,"rotation":0.4}}},"extensions":{"KHR_materials_clearcoat":{"clearcoatFactor":0.7,"clearcoatTexture":{"index":0}},"KHR_materials_specular":{"specularFactor":0.4},"KHR_materials_ior":{"ior":1.42},"KHR_materials_transmission":{"transmissionFactor":0.6},"KHR_materials_sheen":{"sheenColorFactor":[0.1,0.2,0.3]},"KHR_materials_anisotropy":{"anisotropyStrength":0.3},"KHR_materials_emissive_strength":{"emissiveStrength":4.0},"KHR_materials_unlit":{}}}],"meshes":[{"primitives":[{"material":0,"attributes":{"POSITION":0,"NORMAL":3,"TEXCOORD_0":1,"TEXCOORD_1":2}}]}]})}
#[test] fn preserves_per_role_and_original_bytes(){let m=parse_materials(&doc(),image).unwrap().remove(0);let t=m.imported.as_ref().unwrap();let b=&t.textures[&ImportedTextureRole::BaseColor];let n=&t.textures[&ImportedTextureRole::Normal];assert_eq!(b.sampler.wrap_s,33648);assert_eq!(b.sampler.min_filter,None);assert_eq!(n.sampler.wrap_s,10497);assert_eq!(n.strength,Some(0.25));assert_eq!(n.transform.as_ref().unwrap().tex_coord,Some(1));assert_eq!(b.image.id,n.image.id);assert!(std::sync::Arc::ptr_eq(&b.image.bytes,&n.image.bytes));assert_eq!(b.image.bytes.as_ref(),include_bytes!("tiny.png"));assert_eq!(t.extensions.clearcoat.unwrap().factor,0.7);assert_eq!(t.extensions.emissive_strength,Some(4.0));assert!(t.extensions.unlit);let encoded=serde_json::to_string(&m).unwrap();assert_eq!(serde_json::from_str::<MaterialDef>(&encoded).unwrap(),m);}
#[test] fn rejects_unknown_malformed_and_missing_uv(){let mut d=doc();d["materials"][0]["extensions"]["KHR_materials_volume"]=json!({});assert!(parse_materials(&d,image).unwrap_err().contains("KHR_materials_volume"));let mut d=doc();d["samplers"][0]["wrapS"]=json!(12);assert!(parse_materials(&d,image).unwrap_err().contains("wrapS"));let mut d=doc();d["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("TEXCOORD_1");assert!(parse_materials(&d,image).unwrap_err().contains("TEXCOORD_1"));let mut d=doc();d["materials"][0]["normalTexture"]["index"]=json!(99);assert!(parse_materials(&d,image).is_err());}
#[test] fn ordinary_material_serialization_unchanged(){let m=MaterialDef::default();let v=serde_json::to_value(m).unwrap();assert!(v.get("imported").is_none());}
#[test] fn refuses_malformed_image_and_duplicate_json(){
    let mut bytes=include_bytes!("tiny.png").to_vec();bytes[40]^=1;
    assert!(parse_materials(&doc(),|_,_|Ok(("image/png".into(),bytes.clone()))).is_err());
    assert!(reze_types::imported::parse_unique_json(br#"{"a":{"x":1,"x":2}}"#).is_err());
    assert!(reze_types::imported::parse_unique_json(br#"{"a":[{"x":1}],"b":2}"#).is_ok());
    let mut m=parse_materials(&doc(),image).unwrap().remove(0);
    m.imported.as_mut().unwrap().textures.get_mut(&ImportedTextureRole::BaseColor).unwrap().image.id="bad".into();
    assert!(m.validate_imported().is_err());
}
#[test] fn original_jpeg_admitted_and_truncated_refused(){
 let image=reze_types::ImportedImage::new("image/jpeg".into(),include_bytes!("tiny.jpg").to_vec()).unwrap();
 assert_eq!(image.bytes.as_ref(),include_bytes!("tiny.jpg"));
 let mut b=include_bytes!("tiny.jpg").to_vec();b.truncate(b.len()-12);b.extend([0xff,0xd9]);
 assert!(reze_types::ImportedImage::new("image/jpeg".into(),b).is_err());
}
#[test]
#[ignore = "bounded real 4096x4096 PNG decode and immutable role bytes"]
fn original_4096_png_material_roundtrip(){
 let mut png_bytes=Vec::new();
 {let mut enc=png::Encoder::new(&mut png_bytes,4096,4096);enc.set_color(png::ColorType::Rgb);enc.set_depth(png::BitDepth::Eight);let mut wr=enc.write_header().unwrap();let mut src=vec![0u8;4096*4096*3];for (i,p) in src.chunks_exact_mut(3).enumerate(){p.copy_from_slice(&[(i%251)as u8,((i/4096)%253)as u8,((i*7)%255)as u8]);}wr.write_image_data(&src).unwrap();}
 let m=parse_materials(&doc(),|_,_|Ok(("image/png".into(),png_bytes.clone()))).unwrap().remove(0);
 assert_eq!(m.imported.as_ref().unwrap().textures[&ImportedTextureRole::BaseColor].image.bytes.as_ref(),png_bytes);
 let s=serde_json::to_string(&m).unwrap();let r:MaterialDef=serde_json::from_str(&s).unwrap();assert_eq!(r,m);
}
#[test] fn typed_unknown_nested_fields_refused(){
 let m=parse_materials(&doc(),image).unwrap().remove(0);
 let mut v=serde_json::to_value(m).unwrap();v["imported"]["textures"]["base_color"]["sampler"]["unsupported"]=json!(1);
 assert!(serde_json::from_value::<MaterialDef>(v).is_err());
}

#[test] fn typed_material_requires_source_normal(){let mut d=doc();d["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("NORMAL");assert!(parse_materials(&d,image).unwrap_err().contains("NORMAL"));}
