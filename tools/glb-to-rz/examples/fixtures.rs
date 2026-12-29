//! A separate triangle producer. The converter never sees this module or a design file.
use glam::{DVec3 as V,DQuat};
use reze_io::{Material,Mesh,Model,Node,Prim};
use std::f64::consts::{TAU,FRAC_PI_2};

fn circle(n:usize,r:f64)->Vec<(f64,f64)>{
    (0..n).map(|i|{let a=TAU*i as f64/n as f64;(r*a.cos(),r*a.sin())}).collect()
}
fn plate(w:f64,d:f64,r:f64)->Vec<(f64,f64)>{
    let mut points=vec![];
    let steps=if r==0.{0}else{6};
    for (i,(x,z)) in [(1.,1.),(-1.,1.),(-1.,-1.),(1.,-1.)].into_iter().enumerate(){
        for j in 0..=steps{
            let a=FRAC_PI_2*(i as f64+j as f64/6.);
            points.push((x*(w/2.-r)+r*a.cos(),z*(d/2.-r)+r*a.sin()))
        }
    }
    points
}

fn solid(path:Vec<(f64,f64)>,h:f64,bore:f64,mat:usize)->Prim{
    let n=path.len() as u32;
    let mut p=Prim{material:Some(mat),..Default::default()};
    for contour in [path,circle(n as usize,bore)]{
        for y in [0.,h]{
            for &(x,z) in &contour{p.positions.push([x as f32,y as f32,z as f32])}
        }
        if bore==0.{break}
    }
    for i in 0..n{
        let j=(i+1)%n;
        p.indices.extend([i,n+i,j,j,n+i,n+j]);
        if bore==0.{
            if i>0 && j>0{p.indices.extend([0,i,j,n,n+j,n+i])}
        }else{
            let a=i+n*2;
            let b=j+n*2;
            p.indices.extend([a,b,n+a,b,n+b,n+a,a,i,j,a,j,b,n+a,n+j,n+i,n+a,n+b,n+j]);
        }
    }
    p
}
fn add(m:&mut Model,p:Prim)->usize{
    m.meshes.push(Mesh{name:String::new(),prims:vec![p]});
    m.meshes.len()-1
}
fn place(m:&mut Model,id:usize,v:[f64;3]){
    m.nodes.push(Node{mesh:Some(id),translation:v,parent:Some(0),..Default::default()});
}
fn bake(p:&mut Prim,other:&Prim,v:V,q:DQuat){
    let start=p.positions.len() as u32;
    p.positions.extend(other.positions.iter().map(|a|(q*V::from(a.map(f64::from))+v).as_vec3().to_array()));
    p.indices.extend(other.indices.iter().map(|i|i+start))
}
pub fn assembly(case:usize)->Model{
    let mut m=Model::default();
    for base_color in [[0.06,0.21,0.35,1.],[0.75,0.28,0.04,1.],[0.41,0.49,0.53,1.]]{
        m.materials.push(Material{base_color,metallic:0.35,roughness:0.43,..Default::default()})
    }
    m.nodes.push(Node::default());
    let mut base=solid(plate(0.152,0.083,if case==1{0.012}else{0.}),0.009,0.,0);
    let hub=solid(circle(32,0.021),0.029,if case==1{0.009}else{0.},1);
    let mut nut=solid(circle(6,0.0065),0.008,0.,2);
    if case==6{
        let pin=solid(circle(20,0.002),0.012,0.,2);
        bake(&mut nut,&pin,V::new(0.,-0.006,0.),DQuat::IDENTITY);
        let mut taper=solid(circle(12,0.004),0.004,0.,2);
        for p in &mut taper.positions{if p[1]>0.{p[0]*=0.75}}
        bake(&mut nut,&taper,V::new(0.,0.005,0.),DQuat::IDENTITY)
    }
    if case==2{
        m.nodes[0].rotation=DQuat::from_rotation_z(0.21).to_array();
        m.nodes[0].scale=[-1.2,1.,0.92];
        let mut joined=Prim{material:Some(2),..Default::default()};
        for i in -1..=1{
            bake(&mut joined,&nut,V::new(i as f64*0.042,0.009,0.026),DQuat::from_rotation_y(0.19))
        }
        let id=add(&mut m,joined);
        place(&mut m,id,[0.;3]);
    }else{
        let id=add(&mut m,nut);
        for i in -1..=1{
            if case==7 && i==0{continue}
            place(&mut m,id,[i as f64*0.042,0.009,0.026])
        }
    }
    if case==5{
        let spacer=add(&mut m,solid(circle(24,0.005),0.003,0.,1));
        let other=add(&mut m,solid(circle(24,0.004),0.006,0.,0));
        for i in -1..=1{
            place(&mut m,spacer,[i as f64*0.042,0.017,0.026]);
            place(&mut m,other,[i as f64*0.042,0.009,-0.032])
        }
    }
    if case==3{
        // Coincident finishes and a deliberately unsupported tapered part.
        let mut tint=base.clone();let id=add(&mut m,base.clone());place(&mut m,id,[0.;3]);
        tint.material=Some(1);
        let id=add(&mut m,tint);
        place(&mut m,id,[0.;3]);
        for p in &mut base.positions{if p[1]>0.{p[0]*=0.81}}
    }
    let id=add(&mut m,base);
    place(&mut m,id,[0.,if case==3{0.05}else{0.},0.]);
    let id=add(&mut m,hub);
    place(&mut m,id,[0.,0.009,-0.009]);
    if case==1{m.nodes[0].rotation=DQuat::from_rotation_y(0.43).to_array()}
    m
}
#[cfg(not(test))]
fn main(){
    use std::{env,path::Path};let dir=env::args_os().nth(1).unwrap();
    std::fs::create_dir(&dir).unwrap();
    for (i,name) in ["rail","washer","joined","limited"].iter().enumerate(){
        reze_io::write_glb(&assembly(i),&Path::new(&dir).join(format!("{name}.glb"))).unwrap()
    }
}
