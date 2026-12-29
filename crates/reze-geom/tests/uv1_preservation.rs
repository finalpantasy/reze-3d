use reze_geom::{edit,formula,ops,normals_uv,eval_geom_op};
use reze_ops::{Axis,GeomOp,edit::{Act,EditStep,Pick}};
use reze_types::MeshData;

fn tri()->MeshData{
    MeshData{positions:vec![[0.,0.,0.],[2.,0.,0.],[0.,2.,0.]],indices:vec![[0,1,2]],normals:vec![[0.,0.,1.];3],uvs:vec![[0.,0.],[1.,0.],[0.,1.]],uvs1:vec![[0.1,0.2],[0.9,0.2],[0.1,0.8]],mat_slots:vec![0],..Default::default()}
}
#[test]
fn uv1_validation_and_optional_legacy_json() {
    let mut m=tri();m.validate().unwrap();
    let j=serde_json::to_value(&m).unwrap();assert_eq!(serde_json::from_value::<MeshData>(j).unwrap(),m);
    m.uvs1.pop();assert!(m.validate().unwrap_err().message.contains("TEXCOORD_1"));
    m.uvs1=vec![[f32::NAN,0.];3];assert!(m.validate().unwrap_err().message.contains("non-finite TEXCOORD_1"));
    m.uvs1.clear();let j=serde_json::to_value(&m).unwrap();assert!(j.get("uvs1").is_none());assert_eq!(serde_json::from_value::<MeshData>(j).unwrap(),m);
}
#[test]
fn uv1_bend_transform_merge_and_projection() {
    let m=tri();
    let b=ops::bend_mesh(&m,Axis::X,Axis::Y,0.2).unwrap();assert_eq!(b.uvs1,m.uvs1);b.validate().unwrap();
    let moved=ops::transform_raw(&m,glam::DVec3::X,glam::DQuat::IDENTITY,glam::DVec3::ONE);assert_eq!(moved.uvs1,m.uvs1);
    let merged=ops::merge_meshes(&[m.clone(),moved.clone()]).unwrap();assert_eq!(merged.uvs1,[m.uvs1.clone(),m.uvs1.clone()].concat());merged.validate().unwrap();
    let mut empty=tri();empty.uvs1.clear();assert!(ops::merge_meshes(&[m.clone(),empty]).unwrap_err().message.contains("mixed TEXCOORD_1"));
    let mut b=merged.clone();normals_uv::apply_project_uv(&mut b,reze_ops::UvMode::Box,1.).unwrap();assert_eq!(b.uvs1.len(),b.positions.len());
    assert_eq!(b.uvs1,merged.uvs1);
}
#[test]
fn uv1_formula_cut_interpolates_existing_chart() {
    let m=tri();let b=formula::formula_warp_mesh(&m,[None,None,None],Some(0.75),38.).unwrap();
    assert!(b.positions.len()>3);b.validate().unwrap();
    for (p,u) in b.positions.iter().zip(&b.uvs1){assert!((u[0]-(0.1+0.4*p[0])).abs()<1e-6);assert!((u[1]-(0.2+0.3*p[1])).abs()<1e-6);}
}
#[test]
fn uv1_selected_move_and_knife_on_existing_surface() {
    let m=tri();
    let choose=EditStep{line:1,file:None,act:Act::Faces(Pick::All)};
    let cut=EditStep{line:2,file:None,act:Act::CutPlane{at:[0.5,0.,0.],normal:[1.,0.,0.]}};
    let b=edit::apply(&[(m.clone(),None)],&[choose.clone(),cut],None).unwrap();
    assert!(b.indices.len()>m.indices.len());b.validate().unwrap();
    for (p,u) in b.positions.iter().zip(&b.uvs1){assert!((u[0]-(0.1+0.4*p[0])).abs()<1e-6,"{p:?} {u:?}");assert!((u[1]-(0.2+0.3*p[1])).abs()<1e-6);}
    let b=edit::apply(&[(m.clone(),None)],&[choose.clone(),EditStep{line:2,file:None,act:Act::Move{by:[1.,0.,0.],soft:0.}}],None).unwrap();
    for (p,u) in b.positions.iter().zip(&b.uvs1){assert!((u[0]-(0.1+0.4*(p[0]-1.))).abs()<1e-6);assert!((u[1]-(0.2+0.3*p[1])).abs()<1e-6);}
    let e=edit::apply(&[(m.clone(),None)],&[choose,EditStep{line:2,file:None,act:Act::Extrude{by:0.2,taper:None,each:false}}],None).unwrap_err();
    assert!(e.message.contains("extrude")&&e.message.contains("TEXCOORD_1"));
}
#[test]
fn uv1_raw_recipe_and_unsupported_operations_are_explicit() {
    let m=tri();
    let raw=GeomOp::RawMesh{mesh:m.clone()};
    let (out,_)=eval_geom_op(&raw,false).unwrap();assert_eq!(out.uvs1,m.uvs1);
    assert!(reze_geom::subdiv::eval_subdiv(&m,1,&[],true).unwrap_err().message.contains("TEXCOORD_1"));
    assert!(reze_geom::uv_adapter::apply_unwrap_uv(&m,45.,32,2).unwrap_err().message.contains("TEXCOORD_1"));
    let (out,_)=eval_geom_op(&GeomOp::Merge{ops:vec![raw.clone(),raw]},false).unwrap();assert_eq!(out.uvs1,[m.uvs1.clone(),m.uvs1.clone()].concat());
}

#[test]
fn uv1_non_affine_coplanar_seam_survives_local_move() {
    let m=MeshData{positions:vec![[0.,0.,0.],[1.,0.,0.],[0.,1.,0.],[1.,0.,0.],[1.,1.,0.],[0.,1.,0.]],
        indices:vec![[0,1,2],[3,4,5]],normals:vec![[0.,0.,1.];6],
        uvs:vec![[0.,0.],[1.,0.],[0.,1.],[1.,0.],[1.,1.],[0.,1.]],
        uvs1:vec![[0.,0.],[1.,0.],[0.,1.],[10.,10.],[11.,11.],[10.,11.]],mat_slots:vec![0;2],..Default::default()};
    let b=edit::apply(&[(m.clone(),None)],&[EditStep{line:1,file:None,act:Act::Faces(Pick::All)},EditStep{line:2,file:None,act:Act::Move{by:[0.,0.,1.],soft:0.}}],None).unwrap();
    b.validate().unwrap();assert_eq!(b.indices.len(),2);
    let face_uv=|m:&MeshData|{let mut out:Vec<_>=m.indices.iter().map(|t|{let mut u=t.map(|i|m.uvs1[i as usize].map(f32::to_bits));u.sort();u}).collect();out.sort();out};
    assert_eq!(face_uv(&m),face_uv(&b));
    assert!(b.positions.iter().all(|p|p[2]==1.));
    let mut raw=tri(); raw.uvs1.clear();
    let op=GeomOp::Merge{ops:vec![GeomOp::RawMesh{mesh:m},GeomOp::RawMesh{mesh:raw}]};
    assert!(eval_geom_op(&op,false).unwrap_err().message.contains("mixed TEXCOORD_1"));
}

#[test]
fn uv1_reorder_preserves_channel_and_reduction_refuses() {
    let m=tri();let b=reze_geom::detail::optimize(&m).unwrap();b.validate().unwrap();
    for(p,u) in b.positions.iter().zip(&b.uvs1){let i=m.positions.iter().position(|x|x==p).unwrap();assert_eq!(*u,m.uvs1[i]);}
    let config=reze_ops::LodConfig{ratios:vec![0.5],target_error:0.01,lock_borders:false};
    assert!(reze_geom::generate_lod_chain(&m,&config).unwrap_err().message.contains("TEXCOORD_1"));
}
