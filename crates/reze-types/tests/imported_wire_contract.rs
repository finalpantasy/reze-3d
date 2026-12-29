use reze_types::{ImportedMaterial,ImportedTextureBinding,ImportedTextureRole as R,ImportedImage,ImportedExtensions,ImportedSampler,ImportedTextureTransform,ImportedSpecular,ImportedSheen,ImportedAnisotropy,MaterialDef,ClearcoatDef};
use serde::Serialize;
use serde_json::{json,Value};
use std::{collections::BTreeMap,sync::Arc};

#[derive(Serialize)] struct Legacy<'a>{textures:&'a BTreeMap<R,ImportedTextureBinding>,extensions:&'a ImportedExtensions}
fn png()->ImportedImage{ImportedImage::new("image/png".into(),include_bytes!("tiny.png").to_vec()).unwrap()}
fn make(image:ImportedImage)->ImportedMaterial{
 let roles=[R::BaseColor,R::MetallicRoughness,R::Normal,R::Occlusion,R::Emissive,R::Clearcoat,R::ClearcoatRoughness,R::ClearcoatNormal,R::Transmission,R::Specular,R::SpecularColor,R::SheenColor,R::SheenRoughness,R::Anisotropy];
 let textures=roles.iter().enumerate().map(|(i,&r)|(r,ImportedTextureBinding{image:image.clone(),sampler:ImportedSampler{wrap_s:if i%2==0{10497}else{33648},wrap_t:33071,min_filter:Some(9987),mag_filter:Some(9729)},tex_coord:(i%2)as u32,transform:Some(ImportedTextureTransform{offset:[i as f32*0.1,-0.25],scale:[1.0,0.9],rotation:0.4,tex_coord:Some(((i+1)%2)as u32)}),strength:match r{R::Normal|R::ClearcoatNormal=>Some(0.42),R::Occlusion=>Some(0.6),_=>None}})).collect();
 ImportedMaterial{textures,extensions:ImportedExtensions{clearcoat:Some(ClearcoatDef{factor:0.7,roughness:0.2}),specular:Some(ImportedSpecular{factor:0.4,color_factor:[0.3,0.5,0.7]}),ior:Some(1.42),transmission:Some(0.7),sheen:Some(ImportedSheen{color_factor:[0.1,0.2,0.3],roughness_factor:0.9}),anisotropy:Some(ImportedAnisotropy{strength:0.2,rotation:0.4}),emissive_strength:Some(4.),unlit:true}}
}
fn assert_shared(m:&ImportedMaterial){
 let first=&m.textures.values().next().unwrap().image.bytes;
 assert!(m.textures.values().all(|b|Arc::ptr_eq(first,&b.image.bytes)));
}
#[test]fn canonical_roundtrip_and_legacy_migration(){
 let m=make(png());m.validate().unwrap();
 let a=serde_json::to_vec(&m).unwrap();let v:Value=serde_json::from_slice(&a).unwrap();
 assert_eq!(v["version"],1);assert_eq!(v["images"].as_array().unwrap().len(),1);assert_eq!(v["textures"].as_object().unwrap().len(),14);
 assert!(v["textures"].as_object().unwrap().values().all(|b|b.get("image").is_none()&&b["image_id"]==v["images"][0]["id"]));
 let round:ImportedMaterial=serde_json::from_slice(&a).unwrap();assert_eq!(m,round);assert_shared(&round);
 assert_eq!(a,serde_json::to_vec(&round).unwrap());
 let old=serde_json::to_vec(&Legacy{textures:&m.textures,extensions:&m.extensions}).unwrap();let migrated:ImportedMaterial=serde_json::from_slice(&old).unwrap();assert_eq!(m,migrated);assert_shared(&migrated);assert_eq!(a,serde_json::to_vec(&migrated).unwrap());
 // Different Arc identity, same exact original contents still deduplicates.
 let mut independent=m.clone();independent.textures.get_mut(&R::Normal).unwrap().image=png();
 assert!(!Arc::ptr_eq(&independent.textures[&R::Normal].image.bytes,&m.textures[&R::Normal].image.bytes));
 assert_eq!(a,serde_json::to_vec(&independent).unwrap());
}
#[test]fn legacy_absent_material_exact_bytes_unchanged(){
 let s=serde_json::to_string(&MaterialDef::default()).unwrap();
 assert_eq!(s,r#"{"id":"default","base_color":[0.8,0.8,0.8,1.0],"metallic":0.0,"roughness":0.5,"emissive":[0.0,0.0,0.0],"alpha_mode":{"mode":"opaque"},"clearcoat":null,"double_sided":false}"#);
}
#[test]fn rejects_malformed_reference_version_duplicates_and_tampering(){
 let m=make(png());let v=serde_json::to_value(&m).unwrap();
 let reject=|x:Value|assert!(serde_json::from_value::<ImportedMaterial>(x).is_err());
 let mut a=v.clone();a["version"]=json!(2);reject(a);
 let mut a=v.clone();a["version"]=Value::Null;reject(a);
 let mut a=v.clone();a.as_object_mut().unwrap().remove("images");reject(a);
 let mut a=v.clone();a["images"]=Value::Null;reject(a);
 let mut a=v.clone();a["textures"]["normal"]["image_id"]=json!("0".repeat(64));reject(a);
 let mut a=v.clone();a["textures"]["normal"]["image"]=a["images"][0].clone();reject(a);
 let mut a=v.clone();a["textures"]["normal"]["image_id"]=Value::Null;reject(a);
 let mut a=v.clone();let b=a["images"][0].clone();a["images"].as_array_mut().unwrap().push(b);reject(a);
 let mut a=v.clone();a["textures"]=json!({});reject(a);
 let mut a=v.clone();a["images"][0]["id"]=json!("0".repeat(64));reject(a);
 let mut a=v.clone();a["images"][0]["mime_type"]=json!("image/jpeg");reject(a);
 let mut a=v.clone();a["images"][0]["bytes"]=json!("!!!!");reject(a);
 let mut a=v.clone();a["images"][0]["path"]=json!("outside.png");reject(a);
 let mut a=v.clone();a["textures"]["normal"]["source_path"]=json!("outside.png");reject(a);
 let mut a=v.clone();a["textures"]["normal"]["sampler"]["wrap_s"]=json!(12);reject(a);
 let mut a=v.clone();a["textures"]["normal"]["tex_coord"]=json!(3);reject(a);
 let mut a=v.clone();a["extensions"]["clearcoat"]=Value::Null;reject(a);
 let b=v["textures"]["normal"].to_string();let raw=format!(r#"{{"version":1,"images":{},"textures":{{"normal":{},"normal":{}}},"extensions":{}}}"#,v["images"],b,b,v["extensions"]);
 assert!(serde_json::from_str::<ImportedMaterial>(&raw).is_err());
 let b=serde_json::to_value(&m.textures[&R::Normal]).unwrap();let raw=format!(r#"{{"textures":{{"normal":{},"normal":{}}},"extensions":{}}}"#,b,b,v["extensions"]);
 assert!(serde_json::from_str::<ImportedMaterial>(&raw).is_err());
 let mut invalid=m.clone();invalid.textures.get_mut(&R::Normal).unwrap().image.id="invalid".into();assert!(serde_json::to_vec(&invalid).is_err());
}
#[test]fn actual_4k_source_map_dedup(){
 let Some(path)=std::env::var_os("REZE_WIRE_TEST_GLB")else{eprintln!("SKIP actual asset: REZE_WIRE_TEST_GLB not set");return;};
 let b=std::fs::read(path).unwrap();assert_eq!(&b[..4],b"glTF");let n=u32::from_le_bytes(b[12..16].try_into().unwrap())as usize;let j:Value=serde_json::from_slice(&b[20..20+n]).unwrap();
 let i=j["images"][2]["bufferView"].as_u64().unwrap()as usize;let x=&j["bufferViews"][i];let offset=28+n+x["byteOffset"].as_u64().unwrap_or(0)as usize;let len=x["byteLength"].as_u64().unwrap()as usize;assert_eq!(len,5669065);let img=&b[offset..offset+len];assert_eq!(&img[..8],b"\x89PNG\r\n\x1a\n");assert_eq!(u32::from_be_bytes(img[16..20].try_into().unwrap()),4096);assert_eq!(u32::from_be_bytes(img[20..24].try_into().unwrap()),4096);
 let image=ImportedImage::new("image/png".into(),img.to_vec()).unwrap();let id=image.id.clone();
 let m=make(image);let old=serde_json::to_vec(&Legacy{textures:&m.textures,extensions:&m.extensions}).unwrap();let old_n=old.len();drop(old);
 let new=serde_json::to_vec(&m).unwrap();let new_n=new.len();let round:ImportedMaterial=serde_json::from_slice(&new).unwrap();assert_eq!(round,m);assert_shared(&round);assert_eq!(id,round.textures.values().next().unwrap().image.id);assert!(old_n>new_n*13);
 eprintln!("actual 4096 source image bytes={} id={} role_refs={} old_json_bytes={} new_json_bytes={} saved_bytes={} ratio={:.6}",len,id,m.textures.len(),old_n,new_n,old_n-new_n,old_n as f64/new_n as f64);
}
#[test]fn multiple_image_table_canonical_order_and_cap(){
 fn color(v:u8)->ImportedImage{let mut b=Vec::new();{let mut enc=png::Encoder::new(&mut b,1,1);enc.set_color(png::ColorType::Rgb);enc.set_depth(png::BitDepth::Eight);let mut w=enc.write_header().unwrap();w.write_image_data(&[v,7,13]).unwrap();w.finish().unwrap();}ImportedImage::new("image/png".into(),b).unwrap()}
 let mut m=make(color(1));m.textures.get_mut(&R::Normal).unwrap().image=color(2);
 let bytes=serde_json::to_vec(&m).unwrap();let mut v:Value=serde_json::from_slice(&bytes).unwrap();let ids=v["images"].as_array().unwrap().iter().map(|x|x["id"].as_str().unwrap()).collect::<Vec<_>>();assert_eq!(ids.len(),2);assert!(ids[0]<ids[1]);v["images"].as_array_mut().unwrap().reverse();
 let restored:ImportedMaterial=serde_json::from_value(v.clone()).unwrap();assert_eq!(m,restored);assert_eq!(bytes,serde_json::to_vec(&restored).unwrap());
 v["images"]=json!((0..15).map(color).collect::<Vec<_>>());assert!(serde_json::from_value::<ImportedMaterial>(v).is_err());
 let mut bad=m.clone();bad.textures.get_mut(&R::Normal).unwrap().image.mime_type="image/jpeg".into();assert!(serde_json::to_vec(&bad).is_err());
 let mut bad=m.clone();bad.textures.get_mut(&R::Normal).unwrap().image.bytes=Arc::from([1u8,2,3]);assert!(serde_json::to_vec(&bad).is_err());
}
#[test]fn actual_material_four_role_wire_length(){
 let Some(path)=std::env::var_os("REZE_WIRE_TEST_GLB")else{eprintln!("SKIP actual asset: REZE_WIRE_TEST_GLB not set");return;};
 let b=std::fs::read(path).unwrap();let n=u32::from_le_bytes(b[12..16].try_into().unwrap())as usize;let j:Value=serde_json::from_slice(&b[20..20+n]).unwrap();
 let materials=reze_types::imported::parse_materials(&j,|_,im|{
 let i=im["bufferView"].as_u64().ok_or("image view")? as usize;let x=&j["bufferViews"][i];
 let o=28+n+x["byteOffset"].as_u64().unwrap_or(0)as usize;let len=x["byteLength"].as_u64().ok_or("image len")? as usize;
 Ok((im["mimeType"].as_str().ok_or("image MIME")?.into(),b[o..o+len].to_vec()))
 }).unwrap();assert_eq!(materials.len(),1);let m=materials[0].imported.as_ref().unwrap();assert_eq!(m.textures.len(),4);let a=&m.textures[&R::MetallicRoughness].image;let o=&m.textures[&R::Occlusion].image;assert_eq!(a.id,o.id);assert!(Arc::ptr_eq(&a.bytes,&o.bytes));
 let old=serde_json::to_vec(&Legacy{textures:&m.textures,extensions:&m.extensions}).unwrap().len();let new=serde_json::to_vec(m).unwrap();let round:ImportedMaterial=serde_json::from_slice(&new).unwrap();assert_eq!(round,*m);assert!(Arc::ptr_eq(&round.textures[&R::MetallicRoughness].image.bytes,&round.textures[&R::Occlusion].image.bytes));assert!(old>new.len());
 eprintln!("actual imported material: roles={} distinct_images={} old_json_bytes={} new_json_bytes={} saved_bytes={} ratio={:.6}",m.textures.len(),3,old,new.len(),old-new.len(),old as f64/new.len()as f64);
}
