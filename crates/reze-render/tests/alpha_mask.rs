use reze_render::{render_preview_with_options, render_shots, RenderMode, Shot};
use reze_types::{AlphaMode, ExportMeshEntry, ExportSceneView, GeneratedTextureMaps, MatId, MaterialDef, MeshData, MeshId, NodeDef, PartId};
use std::path::PathBuf;

fn png_rgba(size:u32, f:impl Fn(u32,u32)->[u8;4])->Vec<u8>{
    let mut data=Vec::new();
    for y in 0..size {for x in 0..size {data.extend_from_slice(&f(x,y));}}
    let mut png=Vec::new();
    {let mut e=png::Encoder::new(&mut png,size,size);e.set_color(png::ColorType::Rgba);e.set_depth(png::BitDepth::Eight);e.write_header().unwrap().write_image_data(&data).unwrap();}
    png
}
fn atlas(kind:&str)->GeneratedTextureMaps{
    let size=32;
    GeneratedTextureMaps{size, albedo_png:png_rgba(size,|x,y| {
        let a=match kind {"zero"=>0,"half"=>128,"ring"=>if (10..22).contains(&x)&&(10..22).contains(&y){0}else{255},_=>255};
        [220,65,40,a]
    }),normal_png:png_rgba(size,|_,_|[128,128,255,255]),orm_png:png_rgba(size,|_,_|[255,190,0,255]),content_hash:format!("reze-mask-tests-{kind}"),stats:Default::default()}
}
fn quad(x0:f32,x1:f32,y0:f32,y1:f32,z:f32)->MeshData{
    MeshData{positions:vec![[x0,y0,z],[x1,y0,z],[x1,y1,z],[x0,y1,z]],indices:vec![[0,1,2],[0,2,3]],normals:vec![[0.,0.,1.];4],uvs:vec![[0.,1.],[1.,1.],[1.,0.],[0.,0.]],mat_slots:vec![0;2],..Default::default()}
}
fn node(id:&str,handle:u64)->NodeDef{
    NodeDef{id:id.into(),handle:PartId(handle),parent:None,pivot:[0.;3],translation:[0.;3],rotation:[0.,0.,0.,1.],scale:[1.;3],mesh_id:Some(id.into()),material_override:None,skin_id:None}
}
fn with_scene<T>(mode:AlphaMode, factor:f32, tex:Option<&str>, show_front:bool, f:impl FnOnce(&ExportSceneView<'_>)->T)->T{
    // Two identical anchor quads ensure auto-framing bounds agree when the card is removed.
    let mut backing=quad(-2.,2.,-1.6,1.6,0.);
    for (x0,x1,y0,y1) in [(-2.,-1.8,-1.6,-1.4),(1.8,2.,1.4,1.6)] {
        let part=quad(x0,x1,y0,y1,0.15);
        let base=backing.positions.len() as u32;
        backing.positions.extend(part.positions);backing.normals.extend(part.normals);backing.uvs.extend(part.uvs);backing.indices.extend(part.indices.iter().map(|t|t.map(|i|i+base)));backing.mat_slots.extend(part.mat_slots);
    }
    let mut front=quad(-1.,1.,-0.8,0.8,0.15); front.normals=vec![[0.,0.6,0.8];4];
    let maps=tex.map(atlas);
    let backmat=MaterialDef{id:"backmat".into(),base_color:[0.07,0.65,0.20,1.],double_sided:true,..Default::default()};
    let frontmat=MaterialDef{id:"frontmat".into(),alpha_mode:mode,base_color:[1.,1.,1.,factor],double_sided:true,texture_id:tex.map(|_|"tex".into()),..Default::default()};
    let a=node("back",1);let b=node("front",2);
    let mut scene=ExportSceneView{materials:vec![(MatId(1),&backmat),(MatId(2),&frontmat)],textures:maps.as_ref().map(|m|vec![("tex",m)]).unwrap_or_default(),meshes:vec![ExportMeshEntry{id:"back",handle:MeshId(1),material_id:Some("backmat"),data:&backing}],nodes:vec![&a],..Default::default()};
    if show_front {scene.meshes.push(ExportMeshEntry{id:"front",handle:MeshId(2),material_id:Some("frontmat"),data:&front});scene.nodes.push(&b);}
    f(&scene)
}
fn dir()->PathBuf{
    let d=std::env::var_os("REZE_MASK_EVIDENCE_DIR").map(PathBuf::from).unwrap_or_else(||std::env::temp_dir().join(format!("reze_alpha_mask_{}",std::process::id())));
    std::fs::create_dir_all(&d).unwrap();d
}
fn save_shot(name:&str,mode:AlphaMode,factor:f32,tex:Option<&str>,front:bool)->Vec<u8>{
    let pixels=with_scene(mode,factor,tex,front,|s|render_shots(s,None,0.,&[Shot{yaw_deg:0.,pitch_deg:0.,focus:Some(([0.,0.,0.25],2.5))}],240,180).unwrap().remove(0));
    let path=dir().join(format!("{name}.png"));let out=std::fs::File::create(path).unwrap();let mut e=png::Encoder::new(out,240,180);e.set_color(png::ColorType::Rgba);e.set_depth(png::BitDepth::Eight);e.write_header().unwrap().write_image_data(&pixels).unwrap();
    pixels
}
fn preview(name:&str,mode:AlphaMode,tex:Option<&str>,front:bool,pass:RenderMode,ssao:bool)->Vec<u8>{
    let path=dir().join(format!("{name}.png"));
    with_scene(mode,1.,tex,front,|s|render_preview_with_options(s,&path,240,180,None,None,pass,ssao).unwrap());
    let mut r=png::Decoder::new(std::io::BufReader::new(std::fs::File::open(path).unwrap())).read_info().unwrap();let mut b=vec![0;r.output_buffer_size().unwrap()];let i=r.next_frame(&mut b).unwrap();b.truncate(i.buffer_size());b
}
fn different(a:&[u8],b:&[u8])->usize{a.chunks_exact(4).zip(b.chunks_exact(4)).filter(|(x,y)|x!=y).count()}
const MASK:AlphaMode=AlphaMode::Mask{cutoff:0.5};
#[test]
fn fully_transparent_does_not_occlude_depth_color_or_ssao(){
    // Actual no-card reference with the same bounds, material, remaining geometry and camera.
    let mut diffs=Vec::new();
    for (pass,label,ssao) in [(RenderMode::Pbr,"pbr_ssao",true),(RenderMode::Pbr,"pbr_no_ssao",false),(RenderMode::Depth,"depth",true),(RenderMode::Normal,"normal",true)] {
        let clear=preview(&format!("clear_{label}"),MASK,Some("zero"),false,pass,ssao);
        let masked=preview(&format!("zero_mask_{label}"),MASK,Some("zero"),true,pass,ssao);
        let opaque=preview(&format!("zero_opaque_{label}"),AlphaMode::Opaque,Some("zero"),true,pass,ssao);
        let d=different(&clear,&masked);let c=different(&clear,&opaque);
        println!("{label}: mask diff {d}, opaque diff {c}");
        assert!(c>100,"opaque control must cover backing");
        diffs.push((label,d));
    }
    assert!(diffs.iter().all(|(_,d)|*d==0),"{diffs:?}");
}
#[test]
fn mixed_cutout_shows_both_foreground_and_backing(){
    let clear=save_shot("removed",MASK,1.,Some("ring"),false);
    let mask=save_shot("ring_mask",MASK,1.,Some("ring"),true);
    let solid=save_shot("ring_opaque",AlphaMode::Opaque,1.,Some("ring"),true);
    let hole_matches=mask.chunks_exact(4).zip(clear.chunks_exact(4)).zip(solid.chunks_exact(4)).filter(|((m,c),o)|m==c && c!=o).count();
    let visible_matches=mask.chunks_exact(4).zip(clear.chunks_exact(4)).zip(solid.chunks_exact(4)).filter(|((m,c),o)| m==o && c!=o).count();
    println!("mixed cutout hole matches {hole_matches}, visible matches {visible_matches}");
    assert!(hole_matches>100 && visible_matches>100,"hole={hole_matches}, solid={visible_matches}");
}
#[test]
fn texture_times_factor_and_cutoff_equality_are_respected(){
    let clear=save_shot("factor_removed",MASK,1.,None,false);
    let solid=save_shot("factor_opaque",AlphaMode::Opaque,1.,None,true);
    let below=save_shot("factor_below",MASK,0.49,None,true);
    let eq=save_shot("factor_equal",MASK,0.5,None,true);
    let half=save_shot("texture_half",MASK,1.,Some("half"),true);
    let product=save_shot("texture_half_factor",MASK,0.9,Some("half"),true);
    let opaque_tex=save_shot("texture_opaque",AlphaMode::Opaque,1.,Some("half"),true);
    let blend=save_shot("factor_blend",AlphaMode::Blend,0.49,None,true);
    let cutoff_one=save_shot("cutoff_one_full",AlphaMode::Mask{cutoff:1.0},1.,Some("full"),true);
    let cutoff_one_opaque=save_shot("cutoff_one_opaque",AlphaMode::Opaque,1.,Some("full"),true);
    let zero_cutoff=save_shot("cutoff_zero",AlphaMode::Mask{cutoff:0.0},1.,Some("zero"),true);
    let zero_opaque=save_shot("cutoff_zero_opaque",AlphaMode::Opaque,1.,Some("zero"),true);
    println!("factor below diff {}, equality control diff {}, half alpha diff {}, product diff {}, blend diffs ({},{})",different(&clear,&below),different(&solid,&eq),different(&opaque_tex,&half),different(&clear,&product),different(&clear,&blend),different(&solid,&blend));
    assert!(different(&clear,&solid)>100);
    assert_eq!(different(&clear,&below),0);
    assert_eq!(different(&solid,&eq),0);
    assert_eq!(different(&opaque_tex,&half),0);
    assert_eq!(different(&clear,&product),0);
    assert!(different(&clear,&blend)>100 && different(&solid,&blend)>100);
    assert_eq!(different(&cutoff_one,&cutoff_one_opaque),0);
    assert_eq!(different(&zero_cutoff,&zero_opaque),0);
}
#[test]
fn masked_card_does_not_cast_false_ssao_contact_darkening() {
    let clear_off=preview("shadow_clear_off",MASK,Some("zero"),false,RenderMode::Pbr,false);
    let clear_on=preview("shadow_clear_on",MASK,Some("zero"),false,RenderMode::Pbr,true);
    let opaque_off=preview("shadow_opaque_off",AlphaMode::Opaque,Some("zero"),true,RenderMode::Pbr,false);
    let opaque_on=preview("shadow_opaque_on",AlphaMode::Opaque,Some("zero"),true,RenderMode::Pbr,true);
    let mask_off=preview("shadow_mask_off",MASK,Some("zero"),true,RenderMode::Pbr,false);
    let mask_on=preview("shadow_mask_on",MASK,Some("zero"),true,RenderMode::Pbr,true);
    // Count backing pixels unaffected by foreground color/depth coverage with SSAO off,
    // but changed by the added card when SSAO is on: an independent contact-shadow control.
    let adjacent=|off:&[u8],on:&[u8]|off.chunks_exact(4).zip(clear_off.chunks_exact(4)).zip(on.chunks_exact(4).zip(clear_on.chunks_exact(4))).filter(|((o,c),(a,b))|o==c && a!=b).count();
    let real=adjacent(&opaque_off,&opaque_on);
    let false_shadow=adjacent(&mask_off,&mask_on);
    println!("opaque contact darkening outside silhouette: {real}; masked false darkening: {false_shadow}");
    assert!(real>100,"fixture must exhibit real SSAO contact darkening");
    assert_eq!(false_shadow,0);
}
