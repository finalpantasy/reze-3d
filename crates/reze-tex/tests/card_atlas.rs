use reze_types::{CardKind,TextureDef,TextureRecipe,MeshData};
fn def(kind:CardKind,sz:u32,tiles:u32,seed:u64)->TextureDef{TextureDef{id:"cards".into(),size:sz,recipe:TextureRecipe::CardAtlas{card_kind:kind,tiles,base_color:[0.24,0.48,0.16],seed}}}
fn decode(b:&[u8])->(png::OutputInfo,Vec<u8>){let mut d=png::Decoder::new(std::io::Cursor::new(b)).read_info().unwrap();let mut out=vec![0;d.output_buffer_size().unwrap()];let i=d.next_frame(&mut out).unwrap();d.finish().unwrap();out.truncate(i.buffer_size());(i,out)}
fn check_alpha(bytes:&[u8],size:u32,tiles:u32){let (i,rgba)=decode(bytes);assert_eq!((i.width,i.height,i.color_type,i.bit_depth),(size,size,png::ColorType::Rgba,png::BitDepth::Eight));let s=size as usize;let cell=s/tiles as usize;for ty in 0..tiles as usize{for tx in 0..tiles as usize{let a=|x:usize,y:usize|rgba[((ty*cell+y)*s+tx*cell+x)*4+3];let mut solid=0;let mut edge=0;let mut transparent=0;for y in 0..cell{for x in 0..cell{let v=a(x,y);solid+=(v>=128) as usize;edge+=(v>0&&v<255)as usize;transparent+=(v==0)as usize;}}assert!(solid>cell*cell/20&&solid<cell*cell*3/4,"coverage {} in {}x{}",solid,cell,cell);assert!(edge>0&&transparent>cell*cell/5);for (x,y) in [(0,0),(cell-1,0),(0,cell-1),(cell-1,cell-1)]{assert_eq!(a(x,y),0);}println!("tile {tx},{ty}: alpha coverage {:.4} edge {}",solid as f64/(cell*cell)as f64,edge);}}}
#[test]fn all_card_kinds_are_deterministic_cutouts(){for kind in [CardKind::Leaf,CardKind::Hair,CardKind::Feather]{let d=def(kind,128,2,7);let m=reze_tex::generate_textures(&d).unwrap();check_alpha(&m.albedo_png,128,2);for png in [&m.normal_png,&m.orm_png]{let(i,_)=decode(png);assert_eq!((i.width,i.height,i.color_type),(128,128,png::ColorType::Rgb));}assert_eq!(m.content_hash,reze_tex::recipe_content_hash(&d).unwrap());assert_eq!(m,reze_tex::generate_textures(&d).unwrap());let n=reze_tex::generate_textures(&def(kind,128,2,8)).unwrap();assert_ne!(m.content_hash,n.content_hash);assert_ne!(m.albedo_png,n.albedo_png);let (_,orm)=decode(&m.orm_png);assert!(orm.chunks_exact(3).all(|p|p[2]==0));}}
#[test]fn invalid_atlas_and_rgb_only_paths_reject(){for (sz,tiles) in [(64,0),(64,3),(64,2),(16384,1),(96,1)]{assert!(reze_tex::generate_textures(&def(CardKind::Leaf,sz,tiles,7)).is_err());}let mut d=def(CardKind::Leaf,64,1,7);let base=d.recipe.clone();d.recipe=TextureRecipe::Composite{base:Box::new(base.clone()),decals:vec![],weathering:None};assert!(reze_tex::generate_textures(&d).is_err());let opts=reze_tex::MeshBakeOptions{base_recipe:base,..Default::default()};assert!(reze_tex::bake_mesh_raw_maps(&MeshData::default(),&opts).is_err());}
#[test]#[ignore="expensive native 4K generation proof"]fn native_4096_cutout(){let m=reze_tex::generate_textures(&def(CardKind::Leaf,4096,4,7)).unwrap();check_alpha(&m.albedo_png,4096,4);let(i,_)=decode(&m.normal_png);assert_eq!((i.width,i.height),(4096,4096));let(i,_)=decode(&m.orm_png);assert_eq!((i.width,i.height),(4096,4096));}

#[test]
#[ignore = "generates a full 8192² leaf atlas and checks every alpha tile"]
fn native_8192_cutout() {
    let maps = reze_tex::generate_textures(&def(CardKind::Leaf, 8192, 4, 7)).unwrap();
    check_alpha(&maps.albedo_png, 8192, 4);
    for map in [&maps.normal_png, &maps.orm_png] {
        let (info, _) = decode(map);
        assert_eq!((info.width, info.height, info.color_type), (8192, 8192, png::ColorType::Rgb));
    }
}
