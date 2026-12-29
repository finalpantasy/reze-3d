use reze_export::{export_glb_bytes, export_glb_bytes_with_format};
use reze_types::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn chunks(glb: &[u8]) -> (Value, &[u8]) {
    let n = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let j = serde_json::from_slice(&glb[20..20+n]).unwrap();
    let start = 20+n;
    let m = u32::from_le_bytes(glb[start..start+4].try_into().unwrap()) as usize;
    (j, &glb[start+8..start+8+m])
}
fn encoded<'a>(root: &Value, bin: &'a [u8], info: &Value) -> &'a [u8] {
    let t = &root["textures"][info["index"].as_u64().unwrap() as usize];
    let i = &root["images"][t["source"].as_u64().unwrap() as usize];
    let bv = &root["bufferViews"][i["bufferView"].as_u64().unwrap() as usize];
    let a = bv["byteOffset"].as_u64().unwrap_or(0) as usize;
    let n = bv["byteLength"].as_u64().unwrap() as usize;
    &bin[a..a+n]
}
fn data(n: u32) -> (Vec<u8>, MaterialDef) {
    use ImportedTextureRole as R;
    let raw = vec![87u8; (n as usize)*(n as usize)*4];
    let png = reze_ktx::encode_rgba_to_png(&raw, n, n).unwrap();
    let image = ImportedImage::new("image/png".into(), png.clone()).unwrap();
    let a = ImportedTextureBinding { image, sampler: ImportedSampler { wrap_s:33071, wrap_t:33648, min_filter:None, mag_filter:Some(9728) }, tex_coord:0, transform:None, strength:None };
    let mut b = a.clone(); b.sampler.wrap_s=10497; b.sampler.mag_filter=None;
    b.sampler.min_filter=Some(9987); b.tex_coord=1;
    b.transform=Some(ImportedTextureTransform {offset:[0.125,0.25],scale:[2.,0.5],rotation:0.25,tex_coord:Some(0)});
    let mut normal = b.clone(); normal.strength=Some(0.5);
    let mut ao = a.clone(); ao.strength=Some(0.375);
    let mut textures = BTreeMap::from([(R::BaseColor,a.clone()),(R::MetallicRoughness,b.clone()),(R::Normal,normal.clone()),(R::Occlusion,ao),(R::Emissive,a.clone())]);
    for r in [R::Clearcoat,R::ClearcoatRoughness,R::ClearcoatNormal,R::Transmission,R::Specular,R::SpecularColor,R::SheenColor,R::SheenRoughness,R::Anisotropy] {
        textures.insert(r, if r==R::ClearcoatNormal {normal.clone()} else {a.clone()});
    }
    let mat=MaterialDef{id:"typed".into(),base_color:[0.25,0.5,0.75,0.625],metallic:0.25,roughness:0.5,alpha_mode:AlphaMode::Mask{cutoff:0.375},double_sided:true,emissive:[0.125,0.25,0.5],clearcoat:Some(ClearcoatDef{factor:0.75,roughness:0.125}),imported:Some(ImportedMaterial{textures,extensions:ImportedExtensions{clearcoat:Some(ClearcoatDef{factor:0.75,roughness:0.125}),specular:Some(ImportedSpecular{factor:0.5,color_factor:[0.125,0.5,0.75]}),ior:Some(1.5),transmission:Some(0.25),sheen:Some(ImportedSheen{color_factor:[0.25,0.5,0.75],roughness_factor:0.5}),anisotropy:Some(ImportedAnisotropy{strength:0.25,rotation:0.5}),emissive_strength:Some(2.),unlit:false}}),..Default::default()};
    (png,mat)
}
fn run(n: u32) {
    use ImportedTextureRole as R;
    let (png,mat)=data(n);
    let b=mat.imported.as_ref().unwrap().textures[&R::MetallicRoughness].clone();
    let unlit=MaterialDef{id:"unlit".into(),imported:Some(ImportedMaterial{textures:BTreeMap::from([(R::BaseColor,b)]),extensions:ImportedExtensions{unlit:true,..Default::default()}}),..Default::default()};
    let plain=MaterialDef{id:"plain".into(),..Default::default()};
    let scene=ExportSceneView{materials:vec![(MatId(1),&mat),(MatId(2),&unlit),(MatId(3),&plain)],..Default::default()};
    for fmt in [TextureFormat::Png,TextureFormat::Ktx2Bc7] {
        let glb=export_glb_bytes_with_format(&scene,true,fmt).unwrap();
        let (j,bin)=chunks(&glb);
        assert_eq!(j["images"].as_array().unwrap().len(),1);
        assert_eq!(j["samplers"].as_array().unwrap().len(),2);
        let m=&j["materials"][0];let p=&m["pbrMetallicRoughness"];
        assert_eq!(p["baseColorFactor"],json!([0.25,0.5,0.75,0.625]));
        assert_eq!(p["metallicFactor"],0.25);assert_eq!(p["roughnessFactor"],0.5);
        assert_eq!(m["alphaMode"],"MASK");assert_eq!(m["alphaCutoff"],0.375);
        assert_eq!(m["doubleSided"],true);assert_eq!(m["emissiveFactor"],json!([0.125,0.25,0.5]));
        let (ab,mr)=(&p["baseColorTexture"],&p["metallicRoughnessTexture"]);
        assert_ne!(ab["index"],mr["index"]);
        assert_eq!(mr["texCoord"],1);assert_eq!(mr["extensions"]["KHR_texture_transform"]["texCoord"],0);
        assert_eq!(mr["extensions"]["KHR_texture_transform"]["rotation"],0.25);
        assert_eq!(m["normalTexture"]["scale"],0.5);assert_eq!(m["occlusionTexture"]["strength"],0.375);
        let e=&m["extensions"];
        assert_eq!(e["KHR_materials_clearcoat"]["clearcoatFactor"],0.75);
        assert_eq!(e["KHR_materials_clearcoat"]["clearcoatNormalTexture"]["scale"],0.5);
        assert_eq!(e["KHR_materials_ior"]["ior"],1.5);
        assert_eq!(e["KHR_materials_emissive_strength"]["emissiveStrength"],2.);
        assert_eq!(e["KHR_materials_transmission"]["transmissionFactor"],0.25);
        assert_eq!(e["KHR_materials_specular"]["specularFactor"],0.5);
        assert_eq!(e["KHR_materials_sheen"]["sheenRoughnessFactor"],0.5);
        assert_eq!(e["KHR_materials_anisotropy"]["anisotropyRotation"],0.5);
        assert_eq!(j["materials"][1]["extensions"]["KHR_materials_unlit"],json!({}));
        assert!(j["materials"][2].get("extensions").is_none());
        assert_eq!(j["extensionsUsed"].as_array().unwrap().len(),9);
        assert!(!j["extensionsUsed"].as_array().unwrap().iter().any(|x|x=="KHR_texture_basisu"));
        for info in [ab,mr,&m["normalTexture"],&m["occlusionTexture"],&m["emissiveTexture"],&e["KHR_materials_clearcoat"]["clearcoatTexture"],&e["KHR_materials_clearcoat"]["clearcoatRoughnessTexture"],&e["KHR_materials_clearcoat"]["clearcoatNormalTexture"],&e["KHR_materials_transmission"]["transmissionTexture"],&e["KHR_materials_specular"]["specularTexture"],&e["KHR_materials_specular"]["specularColorTexture"],&e["KHR_materials_sheen"]["sheenColorTexture"],&e["KHR_materials_sheen"]["sheenRoughnessTexture"],&e["KHR_materials_anisotropy"]["anisotropyTexture"]] {
            assert_eq!(encoded(&j,bin,info),png.as_slice());
        }
        let s=|v:&Value|&j["samplers"][j["textures"][v["index"].as_u64().unwrap() as usize]["sampler"].as_u64().unwrap() as usize];
        assert_eq!(s(ab)["wrapS"],33071);assert_eq!(s(ab)["wrapT"],33648);
        assert!(s(ab).get("minFilter").is_none());assert_eq!(s(mr)["minFilter"],9987);assert!(s(mr).get("magFilter").is_none());
    }
}
#[test]fn all_roles_preserve_encoded_bytes_and_samplers(){run(2);}
#[test]#[ignore="native 4096 image encoded-byte fidelity"]fn native_4k_encoded_bytes(){run(4096);}
#[test]fn invalid_programmatic_material_refused() {
    use ImportedTextureRole as R;
    for which in 0..4 {
        let (_,mut mat)=data(2);let imported=mat.imported.as_mut().unwrap();
        let tex=imported.textures.get_mut(&R::BaseColor).unwrap();
        match which{0=>tex.image.id="bad".into(),1=>tex.image.mime_type="image/ktx2".into(),2=>tex.tex_coord=2,3=>tex.sampler.wrap_s=99,_=>unreachable!()}
        let scene=ExportSceneView{materials:vec![(MatId(1),&mat)],..Default::default()};
        assert!(export_glb_bytes(&scene,true).is_err(),"bad material {which} accepted");
    }
}
