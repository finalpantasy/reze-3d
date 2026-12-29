use reze_render::{render_preview,render_shots,RenderMode,Shot};
use reze_types::*;
use std::collections::BTreeMap;
fn png()->Vec<u8>{
 let mut b=Vec::new();{let mut e=png::Encoder::new(&mut b,2,2);e.set_color(png::ColorType::Rgba);e.set_depth(png::BitDepth::Eight);e.write_header().unwrap().write_image_data(&[128;16]).unwrap();}b
}
#[test]fn used_imported_material_refuses_pbr_and_mask_diagnostics_without_flat_picture(){
 let image=ImportedImage::new("image/png".into(),png()).unwrap();
 let binding=ImportedTextureBinding{image,sampler:Default::default(),tex_coord:0,transform:None,strength:None};
 let mat=MaterialDef{id:"textured_card".into(),alpha_mode:AlphaMode::Mask{cutoff:0.5},imported:Some(ImportedMaterial{textures:BTreeMap::from([(ImportedTextureRole::BaseColor,binding)]),..Default::default()}),..Default::default()};
 let mesh=MeshData{positions:vec![[0.,0.,0.],[1.,0.,0.],[0.,1.,0.]],indices:vec![[0,1,2]],normals:vec![[0.,0.,1.];3],uvs:vec![[0.,0.],[1.,0.],[0.,1.]],mat_slots:vec![0],..Default::default()};
 let node=NodeDef{id:"node".into(),handle:PartId(1),parent:None,pivot:[0.;3],translation:[0.;3],rotation:[0.,0.,0.,1.],scale:[1.;3],mesh_id:Some("mesh".into()),material_override:None,skin_id:None};
 let scene=ExportSceneView{materials:vec![(MatId(1),&mat)],meshes:vec![ExportMeshEntry{id:"mesh",handle:MeshId(1),material_id:Some("textured_card"),data:&mesh}],nodes:vec![&node],..Default::default()};
 let path=std::env::temp_dir().join(format!("reze_typed_preview_refusal_{}.png",std::process::id()));
 let _=std::fs::remove_file(&path);
 for mode in [RenderMode::Pbr,RenderMode::Sheet2x2,RenderMode::Depth]{
  let e=render_preview(&scene,&path,32,32,None,None,mode).unwrap_err();
  assert!(e.message.contains("textured_card")&&e.message.contains("BaseColor"),"{e}");assert!(!path.exists());
 }
 let e=render_shots(&scene,None,0.,&[Shot{yaw_deg:0.,pitch_deg:0.,focus:None}],32,32).unwrap_err();assert!(e.message.contains("textured_card")&&e.message.contains("BaseColor"));
}
