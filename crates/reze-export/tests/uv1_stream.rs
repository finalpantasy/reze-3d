use reze_export::{layout_glb,Options};
use reze_types::{ExportMeshEntry,ExportSceneView,MeshData,MeshId,NodeDef,PartId,TextureFormat};
use serde_json::Value;
fn make_mesh()->MeshData{
    MeshData{positions:vec![[0.,0.,0.],[2.,0.,0.],[0.,2.,0.]],indices:vec![[0,1,2]],normals:vec![[0.,0.,1.];3],uvs:vec![[0.,0.],[1.,0.],[0.,1.]],mat_slots:vec![0],..Default::default()}
}
fn export(m:&MeshData,o:&Options)->reze_types::RezeResult<Vec<u8>>{
    let node=NodeDef{id:"triangle".into(),handle:PartId(1),parent:None,pivot:[0.;3],translation:[0.;3],rotation:[0.,0.,0.,1.],scale:[1.;3],mesh_id:Some("mesh".into()),material_override:None,skin_id:None};
    let scene=ExportSceneView{meshes:vec![ExportMeshEntry{id:"mesh",handle:MeshId(1),material_id:None,data:m}],nodes:vec![&node],..Default::default()};
    Ok(layout_glb(&scene,true,TextureFormat::Png,None,o)?.to_vec())
}
fn parse(g:&[u8])->(Value,&[u8]){
    let n=u32::from_le_bytes(g[12..16].try_into().unwrap())as usize;(serde_json::from_slice(&g[20..20+n]).unwrap(),&g[28+n..])
}
#[test]
fn uv1_float_accessor_and_packed_stream_exact() {
    let mut m=make_mesh();m.uvs1=vec![[-0.25,0.2],[1.75,0.3],[0.4,2.0]];
    for o in [Options::default(),Options{quantize:true,compress:true,..Default::default()}]{
        let a=export(&m,&o).unwrap();assert_eq!(a,export(&m,&o).unwrap());let(j,bin)=parse(&a);
        let k=j["meshes"][0]["primitives"][0]["attributes"]["TEXCOORD_1"].as_u64().unwrap()as usize;
        let acc=&j["accessors"][k];assert_eq!(acc["componentType"],5126);assert_eq!(acc["count"],3);assert_eq!(acc["type"],"VEC2");
        let view=&j["bufferViews"][acc["bufferView"].as_u64().unwrap()as usize];assert_eq!(view["buffer"],0);
        let off=view["byteOffset"].as_u64().unwrap_or(0)as usize;let expect:Vec<_>=m.uvs1.iter().flatten().flat_map(|v|v.to_le_bytes()).collect();assert_eq!(&bin[off..off+expect.len()],expect);
    }
    let lods=std::collections::BTreeMap::from([("mesh".to_string(),vec![make_mesh()])]);
    assert!(export(&m,&Options{lods:Some(&lods),..Default::default()}).unwrap_err().message.contains("LOD changes TEXCOORD_1"));
    m.uvs1.pop();assert!(export(&m,&Options::default()).unwrap_err().message.contains("TEXCOORD_1"));
}
#[test]
fn absent_uv1_has_no_accessor() {
    let m=make_mesh();for o in [Options::default(),Options{quantize:true,compress:true,..Default::default()}]{
        let a=export(&m,&o).unwrap();let(j,_)=parse(&a);
        assert!(j["meshes"][0]["primitives"][0]["attributes"].get("TEXCOORD_1").is_none());assert_eq!(a,export(&m,&o).unwrap());
        println!("UV1_ABSENT_BYTES {}",a.len());
        if let Ok(p)=std::env::var("REZE_UV1_LEGACY_EXPORT_DIR"){let name=if o.quantize{"packed.glb"}else{"plain.glb"};std::fs::write(std::path::Path::new(&p).join(name),a).unwrap();}
    }
}
