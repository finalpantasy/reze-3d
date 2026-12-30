use reze_export::export_glb_bytes;
use reze_types::*;
use serde_json::Value;
use std::collections::BTreeMap;
fn asset() -> (MaterialDef, GeneratedTextureMaps) {
    let png=reze_ktx::encode_rgba_to_png(&[127u8;16],2,2).unwrap();
    let image=ImportedImage::new("image/png".into(),png.clone()).unwrap();
    let normal=ImportedTextureBinding {image,sampler:ImportedSampler::default(),tex_coord:0,
        transform:Some(ImportedTextureTransform{offset:[0.;2],scale:[1.;2],rotation:0.,tex_coord:Some(1)}),
        strength:Some(0.5)};
    let mat=MaterialDef{id:"typed".into(),imported:Some(ImportedMaterial{textures:BTreeMap::from([(ImportedTextureRole::Normal,normal)]),..Default::default()}),..Default::default()};
    let procedural=GeneratedTextureMaps{size:2,albedo_png:png.clone(),normal_png:png.clone(),orm_png:png,content_hash:"test".into(),stats:TextureStats::default()};
    (mat,procedural)
}
fn triangle()->MeshData {
    MeshData{positions:vec![[0.,0.,0.],[1.,0.,0.],[0.,1.,0.]],normals:vec![[0.,0.,1.];3],indices:vec![[0,1,2]],
        uvs:vec![[0.,0.],[1.,0.],[0.,1.]],uvs1:vec![[0.,0.],[0.,1.],[1.,0.]],mat_slots:vec![0],..Default::default()}
}
fn node(id:&str,h:u64,mat:Option<&str>)->NodeDef{
    NodeDef{id:id.into(),handle:PartId(h),parent:None,pivot:[0.;3],translation:[0.;3],rotation:[0.,0.,0.,1.],scale:[1.;3],mesh_id:Some("shared".into()),material_override:mat.map(str::to_string),skin_id:None}
}
fn go(mesh:&MeshData, mixed:bool)->RezeResult<Vec<u8>> {
    let (typed,tex)=asset();
    let procedural=MaterialDef{id:"generated".into(),texture_id:Some("generated_tex".into()),..Default::default()};
    let a=node("imported",1,None);let b=node("generated",2,Some("generated"));
    let mut view=ExportSceneView{materials:vec![(MatId(1),&typed)],meshes:vec![ExportMeshEntry{id:"shared",handle:MeshId(1),material_id:Some("typed"),data:mesh}],nodes:vec![&a],..Default::default()};
    if mixed {view.materials.push((MatId(2),&procedural));view.textures.push(("generated_tex",&tex));view.nodes.push(&b);}
    export_glb_bytes(&view,true)
}
fn doc(g:&[u8])->Value {let n=u32::from_le_bytes(g[12..16].try_into().unwrap())as usize;serde_json::from_slice(&g[20..20+n]).unwrap()}
#[test]fn effective_override_requires_uv1_and_never_invents_uv0_tangent() {
    let mut mesh=triangle();
    let glb=go(&mesh,false).unwrap();let j=doc(&glb);
    let a=&j["meshes"][0]["primitives"][0]["attributes"];
    assert!(a.get("TEXCOORD_1").is_some());assert!(a.get("TANGENT").is_none());
    let m=&j["materials"][0]["normalTexture"];
    assert_eq!(m["texCoord"],0);assert_eq!(m["extensions"]["KHR_texture_transform"]["texCoord"],1);
    // Shared mesh with a procedural override cannot synthesize UV0 tangents for typed UV1 instance.
    let j=doc(&go(&mesh,true).unwrap());for m in j["meshes"].as_array().unwrap(){assert!(m["primitives"][0]["attributes"].get("TANGENT").is_none());}
    mesh.uvs1.clear();let e=go(&mesh,false).unwrap_err();assert!(e.message.contains("TEXCOORD_1")&&e.message.contains("typed")&&e.message.contains("shared"),"{e}");
}

#[test]
fn file_normal_uses_the_named_uv_basis_and_checks_for_missing_layers() {
    use reze_io::{texture_id, write_glb, Image, Material, Model, TextureSettings};
    let path = std::env::temp_dir().join(format!("reze_file_uv_{}.glb", std::process::id()));
    let source = Model {
        images: vec![Image {
            name: "Normal".into(),
            mime: "image/png",
            data: reze_ktx::encode_rgba_to_png(&[127,127,255,255],1,1).unwrap(),
        }],
        materials: vec![Material {
            normal_texture: Some(0),
            texture_settings: Box::new([TextureSettings {
                role: ImportedTextureRole::Normal,
                tex_coord: 1,
                sampler: None,
                transform: None,
            }]),
            ..Default::default()
        }],
        ..Default::default()
    };
    write_glb(&source, &path).unwrap();
    let paint = MaterialDef {
        id: "file".into(),
        texture_id: Some(texture_id(&path, 0, Default::default())),
        ..Default::default()
    };
    let object = node("named", 1, Some("file"));
    let export = |data: &MeshData| {
        let scene = ExportSceneView {
            materials: vec![(MatId(1), &paint)],
            meshes: vec![ExportMeshEntry { id: "shared", handle: MeshId(1), material_id: None, data }],
            nodes: vec![&object],
            ..Default::default()
        };
        export_glb_bytes(&scene, true)
    };
    let mut mesh = triangle();
    let d = doc(&export(&mesh).unwrap());
    let info = &d["materials"][0]["normalTexture"];
    assert_eq!(info["texCoord"], 1);
    assert!(info.get("extensions").is_none());
    let attrs = &d["meshes"][0]["primitives"][0]["attributes"];
    assert!(attrs.get("TEXCOORD_1").is_some());
    assert!(attrs.get("TANGENT").is_none());
    mesh.uvs1.clear();
    let err = export(&mesh).unwrap_err();
    std::fs::remove_file(path).unwrap();
    assert!(err.message.contains("TEXCOORD_1") && err.message.contains("file") && err.message.contains("shared"), "{err}");
}
