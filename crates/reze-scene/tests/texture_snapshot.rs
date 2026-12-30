use reze_ops::GeomOp;
use reze_protocol::Request;
use reze_scene::{SceneData, SceneStore};
use reze_types::{ScalarInput,TextureRecipe};
use sha2::{Digest,Sha256};
fn recipe()->TextureRecipe { TextureRecipe::WeatheredPaint {base_color:[0.85,0.60,0.12],panel_grid:[4,4],rivet_spacing:16,edge_wear:0.15,seed:10} }
fn fixture()->SceneStore {
 let mut s=SceneStore::new();let r=s.apply(Request::CreateTexture{id:"base".into(),size:64,recipe:recipe()});assert!(r.ok,"{:?}",r.message);
 let r=s.apply(Request::CreateMesh{id:"source".into(),closed:true,recipe:GeomOp::UnwrapUv{inner:Box::new(GeomOp::Box{w:ScalarInput::Number(0.8),h:ScalarInput::Number(0.6),d:ScalarInput::Number(0.5),segs:[1,1,1]}),angle_threshold_deg:45.0,tex_size:128,padding_px:8,hidden:false,marked:false},material_id:None});assert!(r.ok,"{:?}",r.message);
 let r=s.apply(Request::BakeMeshTextures{mesh_id:"source".into(),out_texture_id:"baked".into(),out_material_id:Some("baked_mat".into()),base_texture_id:Some("base".into()),size:Some(64),edge_wear:0.65,cavity_ao:0.55,height_weathering:0.45,ground_y:Some(-0.3),decals:vec![],seed:42});assert!(r.ok,"{:?}",r.message);
 let r=s.apply(Request::CreateNode{id:"part".into(),parent:None,pivot:[ScalarInput::Number(0.0),ScalarInput::Number(0.0),ScalarInput::Number(0.0)],translation:[ScalarInput::Number(0.0),ScalarInput::Number(0.0),ScalarInput::Number(0.0)],rotation:None,scale:[1.0;3],mesh_id:Some("source".into()),material_override:Some("baked_mat".into())});assert!(r.ok,"{:?}",r.message);s
}
fn map_hashes(m:&reze_types::GeneratedTextureMaps)->Vec<String>{[&m.albedo_png,&m.normal_png,&m.orm_png].iter().map(|b|format!("{:x}",Sha256::digest(*b))).collect()}
#[test]
fn material_extensions_survive_procedural_and_baked_snapshots() {
    let mut s = fixture();
    let recipe = serde_json::from_value(serde_json::json!({
        "kind": "mat", "name": "cloth", "repeat": 1.0
    })).unwrap();
    assert!(s.apply(Request::CreateTexture { id: "cloth".into(), size: 64, recipe }).ok);
    assert!(s.apply(Request::BakeMeshTextures {
        mesh_id: "source".into(), out_texture_id: "cloth_bake".into(),
        out_material_id: None, base_texture_id: Some("cloth".into()), size: Some(64),
        edge_wear: 0.0, cavity_ao: 0.0, height_weathering: 0.0, ground_y: None,
        decals: vec![], seed: 1,
    }).ok);
    let mut snap = s.state.to_snapshot();
    assert!(!snap.baked_texture_maps.contains_key("cloth"));
    assert!(snap.baked_texture_maps["cloth_bake"].content_hash.contains(";sheen="));
    let bytes = serde_json::to_vec(&snap).unwrap();
    let loaded = SceneData::from_snapshot(serde_json::from_slice(&bytes).unwrap()).unwrap();
    for id in ["cloth", "cloth_bake"] {
        let before = &s.state.textures[id].2;
        let after = &loaded.textures[id].2;
        assert_eq!(map_hashes(before), map_hashes(after));
        assert_eq!(before.content_hash, after.content_hash);
    }
    snap.baked_texture_maps.insert("cloth".into(), (*s.state.textures["cloth"].2).clone());
    assert!(SceneData::from_snapshot(snap.clone()).is_ok());
    snap.baked_texture_maps.get_mut("cloth_bake").unwrap().content_hash.push_str(";bogus=1");
    assert!(SceneData::from_snapshot(snap).is_err());
}

#[test] fn mesh_bake_survives_real_save_and_load(){
 let mut s=fixture();let base=s.state.textures["base"].2.clone();let baked=s.state.textures["baked"].2.clone();let material=s.state.materials["baked_mat"].1.clone();let before_export=reze_export::export_glb_bytes(&s.state.as_export_view(),true).unwrap();
 let generic=reze_tex::generate_textures(&s.state.textures["baked"].1).unwrap();assert_ne!(map_hashes(&baked),map_hashes(&generic));assert_ne!(baked.content_hash,generic.content_hash);
 let path=std::env::temp_dir().join(format!("reze-texture-save-{}.json",std::process::id()));let filename=path.display().to_string();let r=s.apply(Request::SaveScene{path:filename.clone()});assert!(r.ok,"{:?}",r.message);
 let json_bytes=std::fs::read(&path).unwrap();let mut recipe_only:serde_json::Value=serde_json::from_slice(&json_bytes).unwrap();recipe_only.as_object_mut().unwrap().remove("baked_texture_maps");println!("scene_file={} bytes recipe_only={} bytes baked_pngs={} bytes",json_bytes.len(),serde_json::to_string_pretty(&recipe_only).unwrap().len(),baked.albedo_png.len()+baked.normal_png.len()+baked.orm_png.len());
 let mut loaded=SceneStore::new();let r=loaded.apply(Request::LoadScene{path:filename});let _=std::fs::remove_file(path);assert!(r.ok,"{:?}",r.message);
 assert_eq!(map_hashes(&loaded.state.textures["base"].2),map_hashes(&base));assert_eq!(map_hashes(&loaded.state.textures["baked"].2),map_hashes(&baked));assert_eq!(loaded.state.textures["baked"].2.content_hash,baked.content_hash);assert_eq!(loaded.state.textures["baked"].2.stats,baked.stats);assert_eq!(loaded.state.materials["baked_mat"].1,material);assert_eq!(loaded.state.materials["baked_mat"].1.texture_id.as_deref(),Some("baked"));assert_eq!(loaded.state.nodes["part"].material_override.as_deref(),Some("baked_mat"));let after_export=reze_export::export_glb_bytes(&loaded.state.as_export_view(),true).unwrap();assert_eq!(Sha256::digest(&after_export),Sha256::digest(&before_export));
}
#[test] fn older_snapshot_without_baked_payload_regenerates_normal_procedural_textures(){let mut s=SceneStore::new();assert!(s.apply(Request::CreateTexture{id:"base".into(),size:64,recipe:recipe()}).ok);let mut legacy=serde_json::to_value(s.state.to_snapshot()).unwrap();legacy.as_object_mut().unwrap().remove("baked_texture_maps");let loaded=SceneData::from_snapshot(serde_json::from_value(legacy).unwrap()).unwrap();assert_eq!(map_hashes(&loaded.textures["base"].2),map_hashes(&s.state.textures["base"].2));}
#[test] fn invalid_baked_payload_is_rejected_rather_than_regenerated(){let s=fixture();let pristine=serde_json::to_value(s.state.to_snapshot()).unwrap();for damage in ["size","png","unknown_id"]{let mut v=pristine.clone();let mut payload=pristine["baked_texture_maps"]["baked"].clone();if payload.is_null(){payload=serde_json::to_value(&*s.state.textures["baked"].2).unwrap();}match damage{"size"=>{payload["size"]=serde_json::json!(128);},"png"=>{payload["albedo_png"]=serde_json::json!([1,2,3]);},_=>{}}let id=if damage=="unknown_id"{"unknown"}else{"baked"};v["baked_texture_maps"]=serde_json::json!({(id):payload});assert!(SceneData::from_snapshot(serde_json::from_value(v).unwrap()).is_err(),"damage {damage}");}}

#[test]
fn tintable_grain_round_trips_with_and_without_embedded_maps() {
    let mut store = SceneStore::new();
    let recipe = serde_json::from_value(serde_json::json!({
        "kind": "mat", "name": "tint_leather", "repeat": 0.4
    })).unwrap();
    assert!(store.apply(Request::CreateTexture { id: "grain".into(), size: 64, recipe }).ok);
    let maps = &store.state.textures["grain"].2;
    let mut snapshot = store.state.to_snapshot();
    assert!(!snapshot.baked_texture_maps.contains_key("grain"));
    let restored = SceneData::from_snapshot(snapshot.clone()).unwrap();
    assert_eq!(maps, &restored.textures["grain"].2);

    // Older writers embedded procedural maps carrying an extension.
    snapshot.baked_texture_maps.insert("grain".into(), (**maps).clone());
    let loaded = SceneData::from_snapshot(snapshot.clone()).unwrap();
    assert_eq!(maps, &loaded.textures["grain"].2);
    for normal in [true, false] {
        let mut invalid = snapshot.clone();
        let set = invalid.baked_texture_maps.get_mut("grain").unwrap();
        let data = if normal { &mut set.normal_png } else { &mut set.orm_png };
        data.clone_from(&set.albedo_png);
        assert!(SceneData::from_snapshot(invalid).is_err());
    }
}
