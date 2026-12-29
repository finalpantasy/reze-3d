//! glTF sampler enums and per-role loaded state; no GPU required.
use reze_view::model::{Limits,Model,MipFilter,SampleFilter,SamplerKey,WrapMode};
use serde_json::{json,Value};
use std::path::Path;
const LIMITS: Limits=Limits{texture_pixels:1024,texture_bytes:64<<20,model_bytes:u64::MAX};
fn file(samplers:Vec<Value>,textures:Vec<Value>,material:Value)->Vec<u8>{
    let mut bin=Vec::new();let mut views=Vec::new();let mut accessors=Vec::new();
    let mut add=|kind:&str,parts:usize,values:&[f32]| {let bytes:Vec<_>=values.iter().flat_map(|v|v.to_le_bytes()).collect();let i=views.len();views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":bytes.len()}));bin.extend(bytes);let j=accessors.len();accessors.push(json!({"bufferView":i,"componentType":5126,"count":values.len()/parts,"type":kind}));j};
    let p=add("VEC3",3,&[0.,0.,0.,1.,0.,0.,0.,1.,0.]);let n=add("VEC3",3,&[0.,0.,1.,0.,0.,1.,0.,0.,1.]);let uv0=add("VEC2",2,&[0.15,0.25,0.85,0.3,0.2,0.9]);let uv1=add("VEC2",2,&[0.72,0.11,0.13,0.81,0.93,0.64]);
    let mut pixels=Vec::new();for y in 0..4 {for x in 0..4 {pixels.extend([19+51*x+7*y,13+11*x+43*y,3+17*x+29*y,255]);}}
    let mut png=Vec::new();{let mut enc=png::Encoder::new(&mut png,4,4);enc.set_color(png::ColorType::Rgba);enc.set_depth(png::BitDepth::Eight);enc.write_header().unwrap().write_image_data(&pixels).unwrap();}
    let image=views.len();views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":png.len()}));bin.extend_from_slice(&png);bin.resize(bin.len().next_multiple_of(4),0);
    // A second image, stored separately, with exactly the same encoded bytes.
    views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":png.len()}));
    bin.extend(png);bin.resize(bin.len().next_multiple_of(4),0);
    let doc=json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"extensionsUsed":["KHR_materials_clearcoat","KHR_materials_transmission"],"meshes":[{"primitives":[{"attributes":{"POSITION":p,"NORMAL":n,"TEXCOORD_0":uv0,"TEXCOORD_1":uv1},"material":0}]}],"materials":[material],"images":[{"bufferView":image,"mimeType":"image/png"},{"bufferView":image+1,"mimeType":"image/png"}],"textures":textures,"samplers":samplers,"accessors":accessors,"bufferViews":views,"buffers":[{"byteLength":bin.len()}]});
    let mut text=serde_json::to_vec(&doc).unwrap();text.resize(text.len().next_multiple_of(4),b' ');let mut out=b"glTF\x02\0\0\0".to_vec();out.extend(((28+text.len()+bin.len()) as u32).to_le_bytes());out.extend((text.len() as u32).to_le_bytes());out.extend(b"JSON");out.extend(text);out.extend((bin.len() as u32).to_le_bytes());out.extend(b"BIN\0");out.extend(bin);out
}
fn load(samplers:Vec<Value>,textures:Vec<Value>,material:Value)->Result<Model,String>{Model::load(file(samplers,textures,material),Path::new(""),LIMITS)}
fn one(s:Value)->SamplerKey{load(vec![s],vec![json!({"source":0,"sampler":0})],json!({"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}})).unwrap().looks[0].samplers[0]}
#[test]fn every_gltf_min_filter_and_explicit_mag_preserved(){
    use SampleFilter::{Nearest,Linear};use MipFilter::{None,Nearest as MipNearest,Linear as MipLinear};
    for (min,expected) in [(9728,(Nearest,None)),(9729,(Linear,None)),(9984,(Nearest,MipNearest)),(9985,(Linear,MipNearest)),(9986,(Nearest,MipLinear)),(9987,(Linear,MipLinear))]{
        for (mag,mag_expected) in [(9728,Nearest),(9729,Linear)]{let k=one(json!({"minFilter":min,"magFilter":mag}));assert_eq!((k.min,k.mip),expected);assert_eq!(k.mag,mag_expected);assert_eq!(k.anisotropy,1);}
    }
}
#[test]fn addressing_and_omitted_defaults(){
    use WrapMode::{Repeat,Clamp,Mirror};
    for (wrap,expect) in [(10497,Repeat),(33071,Clamp),(33648,Mirror)]{assert_eq!(one(json!({"wrapS":wrap})).wrap,[expect,Repeat]);assert_eq!(one(json!({"wrapT":wrap})).wrap,[Repeat,expect]);}
    assert_eq!(one(json!({})),SamplerKey::default());let m=load(vec![],vec![json!({"source":0})],json!({"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}})).unwrap();assert_eq!(m.looks[0].samplers[0],SamplerKey::default());assert_eq!(SamplerKey::default().anisotropy,8);
}
#[test]fn all_eight_picture_roles_keep_sampler_even_when_decodes_share(){
    let samplers=vec![json!({"wrapS":10497,"wrapT":33071,"magFilter":9728,"minFilter":9728}),json!({"wrapS":33648,"wrapT":10497,"magFilter":9729,"minFilter":9729}),json!({"wrapS":33071,"wrapT":33648,"magFilter":9728,"minFilter":9984}),json!({"wrapS":10497,"wrapT":33648,"magFilter":9729,"minFilter":9985}),json!({"wrapS":33648,"wrapT":33071,"magFilter":9728,"minFilter":9986}),json!({"wrapS":33071,"wrapT":10497,"magFilter":9729,"minFilter":9987}),json!({}),json!({"wrapS":33648,"wrapT":33648})];
    let textures=(0..8).map(|i|json!({"source":0,"sampler":i})).collect();let mat=json!({"pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicRoughnessTexture":{"index":1,"texCoord":1}},"normalTexture":{"index":2,"texCoord":1},"occlusionTexture":{"index":3},"emissiveTexture":{"index":4,"texCoord":1},"emissiveFactor":[1.,1.,1.],"extensions":{"KHR_materials_clearcoat":{"clearcoatFactor":1.,"clearcoatTexture":{"index":5},"clearcoatRoughnessFactor":1.,"clearcoatRoughnessTexture":{"index":6,"texCoord":1}},"KHR_materials_transmission":{"transmissionFactor":1.,"transmissionTexture":{"index":7}}}});
    let model=load(samplers.clone(),textures,mat).unwrap();let expected:Vec<_>=samplers.into_iter().map(one).collect();assert_eq!(&model.looks[0].samplers[..],&expected[..]);assert_eq!(model.materials[0].flags&255,255);assert_eq!(model.materials[0].second_uv&255,0b01010110);assert_eq!(model.textures.len(),3);assert_eq!(model.looks[0].pictures,[Some(0),Some(1),Some(2),Some(1),Some(0),Some(1),Some(1),Some(1)]);assert_eq!(expected.iter().collect::<std::collections::HashSet<_>>().len(),8);
}
#[test]fn invalid_sampler_errors_not_guesses(){let mat=json!({"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}});for (s,tex,needle) in [(vec![json!({"wrapS":999})],json!({"source":0,"sampler":0}),"invalid wrapS 999"),(vec![json!({"magFilter":9984})],json!({"source":0,"sampler":0}),"invalid magFilter 9984"),(vec![json!({"minFilter":"nearest"})],json!({"source":0,"sampler":0}),"minFilter is not an unsigned integer"),(vec![],json!({"source":0,"sampler":1}),"sampler index 1 is missing")]{let e=load(s,vec![tex],mat.clone()).err().expect("malformed sampler must be refused");assert!(e.contains(needle),"{e}");}}

#[test]
fn duplicate_embedded_images_share_budget_but_keep_slot_state() {
    let bytes = file(
        vec![json!({"wrapS":33071}), json!({"wrapS":33648})],
        vec![json!({"source":0,"sampler":0}), json!({"source":1,"sampler":1})],
        json!({
            "pbrMetallicRoughness":{"baseColorTexture":{"index":0}},
            "emissiveTexture":{"index":1,"texCoord":1},
            "emissiveFactor":[1.,1.,1.],
            "occlusionTexture":{"index":1}
        }),
    );
    // Two RGBA mip chains (4x4 + 2x2 + 1x1), with no room for a third.
    let m = Model::load(bytes, Path::new(""), Limits { texture_bytes: 168, ..LIMITS }).unwrap();
    let look = &m.looks[0];
    assert_eq!(m.textures.len(), 2);
    assert_eq!(m.textures.iter().map(|t| t.bytes()).sum::<u64>(), 168);
    assert_eq!(look.pictures[0], Some(0));
    assert_eq!(look.pictures[4], Some(0));
    assert_eq!(look.pictures[3], Some(1));
    assert_eq!(look.samplers[0].wrap[0], WrapMode::Clamp);
    assert_eq!(look.samplers[4].wrap[0], WrapMode::Mirror);
    assert_eq!(m.materials[0].second_uv, 1 << 4);
}

#[test]
fn equal_size_corrupt_copy_still_reports_its_own_error() {
    let mut bytes = file(
        vec![], vec![json!({"source":0}), json!({"source":1})],
        json!({"pbrMetallicRoughness":{"baseColorTexture":{"index":0}},
               "emissiveTexture":{"index":1},"emissiveFactor":[1.,1.,1.]}),
    );
    let second = bytes.windows(8).rposition(|w| w == b"\x89PNG\r\n\x1a\n").unwrap();
    bytes[second] = 0;
    let m = Model::load(bytes, Path::new(""), LIMITS).unwrap();
    assert_eq!(m.textures.len(), 2);
    assert_eq!(m.textures[0].width, 4);
    assert_eq!(m.textures[1].width, 1);
    assert!(m.notes.iter().any(|n| n.starts_with("picture 1 Color:") && n.contains("substitution")));
}

#[test]
fn cutout_and_color_keep_separate_mip_chains() {
    let m = load(
        vec![], vec![json!({"source":0}), json!({"source":1})],
        json!({"alphaMode":"MASK","alphaCutoff":0.5,
               "pbrMetallicRoughness":{"baseColorTexture":{"index":0}},
               "emissiveTexture":{"index":1},"emissiveFactor":[1.,1.,1.]}),
    ).unwrap();
    assert_eq!(m.textures.len(), 2);
    assert_ne!(m.looks[0].pictures[0], m.looks[0].pictures[4]);
}

#[test]
fn later_picture_moves_into_the_vacated_slot() {
    let m = load(
        vec![], vec![json!({"source":0}), json!({"source":1})],
        json!({"pbrMetallicRoughness":{"baseColorTexture":{"index":1}},
               "emissiveTexture":{"index":0},"emissiveFactor":[1.,1.,1.],
               "extensions":{"KHR_materials_clearcoat":{
                   "clearcoatFactor":1.0,"clearcoatTexture":{"index":0}
               }}}),
    ).unwrap();
    let pictures = &m.looks[0].pictures;
    assert_eq!(pictures[0], Some(0));
    assert_eq!(pictures[4], Some(0));
    assert_eq!(pictures[5], Some(1));
    assert_eq!(m.textures.len(), 2);
    assert!(m.notes.iter().any(|n| n.starts_with("picture 1 Color:")));
    assert!(m.notes.iter().any(|n| n.starts_with("picture 0 Data:")));
}
