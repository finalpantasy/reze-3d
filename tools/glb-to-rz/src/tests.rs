use super::*;
use std::path::PathBuf;

struct Folder(PathBuf);
impl Drop for Folder {
    fn drop(&mut self){fs::remove_dir_all(&self.0).unwrap()}
}
fn trial(case:usize)->(String,Value){
    let dir=env::temp_dir().join(format!("glb-to-rz-{}-{case}",std::process::id()));
    fs::create_dir(&dir).unwrap();
    let _cleanup=Folder(dir.clone());
    let input=dir.join("test.glb");
    let out=dir.join("new");
    let model=fixtures::assembly(case);
    reze_io::write_glb(&model,&input).unwrap();
    let original=fs::read(&input).unwrap();
    convert(&input,&out).unwrap();
    let script=fs::read_to_string(out.join("model.rz")).unwrap();
    assert!(convert(&input,&out).is_err());
    assert_eq!(original,fs::read(&input).unwrap());
    let second=dir.join("again");
    convert(&input,&second).unwrap();
    for file in ["model.rz","fit.json"]{
        assert_eq!(fs::read(out.join(file)).unwrap(),fs::read(second.join(file)).unwrap())
    }
    let report:Value=serde_json::from_slice(&fs::read(out.join("fit.json")).unwrap()).unwrap();
    assert_eq!(report["recovered_triangles"].as_u64().unwrap()+report["residual_triangles"].as_u64().unwrap(),model.triangles() as u64);
    if report["residual_triangles"]!=0{
        let glb=gltf::Gltf::open(out.join("residual.glb")).unwrap();
        assert!(glb.meshes().count()>0);
        let rest=reze_io::load(&out.join("residual.glb"),Default::default()).unwrap();
        assert_eq!(rest.triangles() as u64,report["residual_triangles"]);
    }
    (script,report)
}

#[test]
fn rail(){
    let (s,r)=trial(0);
    assert_eq!(r["solids"],5,"{r}");
    assert!(s.contains("_pitch1 = 42mm") && s.contains("_diameter = 42mm"),"{s}");
    assert_eq!(s.matches("cylinder(").count(),2);
    assert!(!s.contains("import("))
}
#[test]
fn annulus_and_rounded_plate(){
    let (s,r)=trial(1);
    assert_eq!(r["solids"],5,"{r}");
    assert!(s.contains("_bore_radius") && s.contains("_corner") && s.contains("rotate_y"),"{s}")
}
#[test]
fn joined_and_mirrored(){
    let (s,r)=trial(2);
    assert_eq!(r["solids"],5,"{r}");
    assert!(s.contains("_pitch") && s.contains("scale(-1.2") && s.contains("rotate_z"),"{s}")
}
#[test]
fn fallback_is_not_a_solid(){
    let (s,r)=trial(3);
    assert_eq!(r["solids"],6,"{r}");
    assert_eq!(r["residual_triangles"],12);
    assert!(s.contains("import("));
    assert_eq!(s.matches("box(").count(),2)
}
#[test]
fn missing_cap_and_dented_wall_fail(){
    let model=fixtures::assembly(0);
    let mut p=model.meshes.last().unwrap().prims[0].clone();
    p.positions[0][0]*=0.8;
    let shells=mesh::shells(&p).unwrap();
    assert!(fit::recover(&shells[0]).is_none());
    p.indices.truncate(p.indices.len()-3);
    assert!(!mesh::shells(&p).unwrap()[0].closed)
}

#[test]
fn plain_stock_has_separate_nodes_and_bearing_expressions(){
    let (s,_)=trial(4);
    assert_eq!(s.lines().filter(|l|l.starts_with("part ")).count(),5);

    assert_eq!(s.lines().filter(|l|l.starts_with("part ") && l.contains("plate2_piece1_top + ")).count(),4,"{s}");
    assert!(s.contains("0mm + plate2_thickness/2"));
}

#[test]
fn flat_or_radial_wall_and_compact_streams(){
    let mut p=fixtures::assembly(0).meshes[0].prims[0].clone();
    let orig=p.positions.clone();
    p.positions.clear();
    for tri in p.indices.chunks_exact_mut(3){
        let a=V::from(orig[tri[0] as usize].map(f64::from));
        let b=V::from(orig[tri[1] as usize].map(f64::from));
        let c=V::from(orig[tri[2] as usize].map(f64::from));
        let n=(b-a).cross(c-a).normalize();
        for k in tri{
            p.positions.push(orig[*k as usize]);
            p.normals.push(n.as_vec3().to_array());
            p.uvs.push([*k as f32,1.]);
            *k=p.normals.len() as u32-1
        }
    }
    let s=mesh::shells(&p).unwrap().remove(0);
    assert!(mesh::flat_wall(&p,&s,V::Y));
    let q=mesh::compact(&p,vec![3,1,3]);
    assert_eq!(q.positions.len(),2);
    assert_eq!(q.indices,[0,1,0]);
    assert_eq!(q.normals[0],p.normals[3]);
    assert_eq!(q.uvs[1],p.uvs[1]);
    for (n,v) in p.normals.iter_mut().zip(&p.positions){
        *n=glam::Vec3::new(v[0],0.,v[2]).normalize().to_array()
    }
    assert!(!mesh::flat_wall(&p,&s,V::Y))
}

#[test]
fn shoulders_with_observed_inner_wall(){
    let mut p=reze_io::Prim::default();
    let path=[(12.,0.),(12.,3.),(10.,3.),(10.,9.),(5.,9.),(5.,0.)];
    for (k,(r,y)) in path.into_iter().enumerate(){
        for i in 0..24{
            let a=i as f32*std::f32::consts::TAU/24.;
            p.positions.push([r*a.cos()/1000.,y/1000.,r*a.sin()/1000.]);
            let j=(i+1)%24;
            let (u,v)=(24*k as u32,24*((k as u32+1)%6));
            p.indices.extend([u+i,v+i,u+j,u+j,v+i,v+j])
        }
    }
    let f=fit::recover(&mesh::shells(&p).unwrap()[0]).unwrap();
    assert_eq!(f.cuts.len(),1);
    assert!((f.cuts[0].radius-0.005).abs()<1e-7)
}

#[test]
fn coaxial_pitch_alias_requires_real_station_contact(){
    let (s,_)=trial(5);
    assert!(s.contains("let cylinder2_pitch1 = hex1_pitch1"),"{s}");
    assert!(s.contains("let cylinder3_pitch1 = 42mm"),"{s}");
}

#[test]
fn overlapping_members_follow_the_bearing_face(){
    let scene=fixtures::assembly(6);
    let dir=env::temp_dir().join(format!("rz-stack-{}",std::process::id()));
    fs::create_dir(&dir).unwrap();
    let _cleanup=Folder(dir.clone());
    let input=dir.join("test.glb");
    let out=dir.join("recovered");
    reze_io::write_glb(&scene,&input).unwrap();
    convert(&input,&out).unwrap();
    let script=fs::read_to_string(out.join("model.rz")).unwrap();
    let parts:Vec<_>=script.lines().filter(|s|s.starts_with("part ")).collect();
    assert_eq!(parts.iter().filter(|s|s.contains("piece1_top - 9mm")).count(),6,"{script}");
    assert_eq!(parts.iter().filter(|s|s.contains("import(")).count(),3);
    for line in script.lines().filter(|s|s.starts_with("let ") && s.contains("_top = ")){
        let name=line.split_whitespace().nth(1).unwrap();
        assert!(script.matches(name).count()>1,"unused elevation {name}");
    }
}

#[test]
fn pair_does_not_advertise_a_row(){
    let (s,r)=trial(7);
    assert_eq!(r["solids"],4);
    assert!(s.contains("No uniform row inferred") && !s.contains("_pitch") && !s.contains("Pitch aliases"));
}
