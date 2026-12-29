//! Deliberately independent reader and tessellation checks. All distances in mm.
#[allow(dead_code)]
#[path="../../../crates/reze-judge/src/mesh.rs"]
mod judge;
use judge::Mesh;
use glam::{DVec3 as V,DMat4};
use serde_json::{Value,json};
use std::{env,path::Path};

struct Part {
    mesh:Mesh,
    finish:[f32;6],
    textures:[bool;5],
}
fn visit(node:gltf::Node,parent:DMat4,data:&[u8],out:&mut Vec<Part>){
    let matrix=node.transform().matrix().map(|r|r.map(f64::from));
    let world=parent*DMat4::from_cols_array_2d(&matrix);
    if let Some(mesh)=node.mesh(){
        for p in mesh.primitives(){
            let reader=p.reader(|_|Some(data));
            let points:Vec<_>=reader.read_positions().unwrap()
                .map(|v|world.transform_point3(V::from(v.map(f64::from)))*1000.).collect();
            let idx=reader.read_indices().map(|i|i.into_u32().collect::<Vec<_>>())
                .unwrap_or_else(||(0..points.len() as u32).collect());
            let mesh=Mesh::new(points,idx.chunks_exact(3).map(|t|[t[0],t[1],t[2]]).collect());
            let mat=p.material();
            let pbr=mat.pbr_metallic_roughness();
            let [r,g,b,a]=pbr.base_color_factor();
            let finish=[r,g,b,a,pbr.metallic_factor(),pbr.roughness_factor()];
            let textures=[pbr.base_color_texture().is_some(),pbr.metallic_roughness_texture().is_some(),
                mat.normal_texture().is_some(),mat.occlusion_texture().is_some(),mat.emissive_texture().is_some()];
            for component in by_edges(&mesh){
                out.push(Part{mesh:mesh.submesh(&component),finish,textures})
            }
        }
    }
    for child in node.children(){visit(child,world,data,out)}
}
fn read(path:&Path)->Vec<Part>{
    let file=gltf::Gltf::open(path).unwrap();
    let mut parts=vec![];
    for node in file.default_scene().or_else(||file.scenes().next()).unwrap().nodes(){
        visit(node,DMat4::IDENTITY,file.blob.as_ref().unwrap(),&mut parts)
    }
    parts
}
fn directed(a:&Mesh,b:&Mesh)->f64{
    let mut worst:f64=0.;
    for i in 0..a.t.len(){
        let [x,y,z]=a.tri(i as u32);
        for p in [x,y,z,(x+y+z)/3.,(x+y)*0.5,(x+z)*0.5,(y+z)*0.5]{
            worst=worst.max(b.distance_to_point(p,f64::INFINITY))
        }
    }
    worst
}
fn color(a:&Part,b:&Part)->f32{
    a.finish.iter().zip(b.finish).map(|(x,y)|(x-y).abs()).fold(0.,f32::max)
}
fn contacts(parts:&[Part])->Vec<(usize,usize)>{
    let mut out=vec![];
    for (i,p) in parts.iter().enumerate(){
        for (j,q) in parts.iter().enumerate().take(i){
            if p.mesh.distance(&q.mesh,0.005,0.01).0<=0.005{out.push((j,i))}
        }
    }
    out
}
fn audit(a:Vec<Part>,mut b:Vec<Part>)->Value{
    if a.len()!=b.len(){return json!({"before":a.len(),"after":b.len(),"error":"part count changed"})}
    let mut rows=vec![];
    let mut maximum:f64=0.;
    let mut extent:f64=0.;
    let mut paint:f32=0.;
    for (i,p) in a.iter().enumerate(){
        let start=p.mesh.bb();
        let cost=|q:&Part|{
            let end=q.mesh.bb();
            start.center().distance(end.center())+start.size().distance(end.size())+color(p,q) as f64*0.01
        };
        let best=(i..b.len()).min_by(|&j,&k|cost(&b[j]).total_cmp(&cost(&b[k]))).unwrap();
        b.swap(i,best);
        let q=&b[i];
        let end=q.mesh.bb();
        let forward=directed(&p.mesh,&q.mesh);
        let reverse=directed(&q.mesh,&p.mesh);
        let drift=(start.min-end.min).abs().max((start.max-end.max).abs()).max_element();
        maximum=maximum.max(forward.max(reverse));
        extent=extent.max(drift);
        paint=paint.max(color(p,q));
        rows.push(json!({"part":i,"before_center":start.center().to_array(),"after_center":end.center().to_array(),
            "before_size":start.size().to_array(),"after_size":end.size().to_array(),
            "before_finish":p.finish,"after_finish":q.finish,"textures_match":p.textures==q.textures,
            "forward":forward,"reverse":reverse,"bounds_drift":drift,"finish_delta":color(p,q)}))
    }
    let before=contacts(&a);
    let after=contacts(&b);
    json!({"parts":rows,"max_symmetric_mm":maximum,"max_bounds_mm":extent,"max_finish_delta":paint,
        "contacts_before":before,"contacts_after":after,"contacts_match":before==after})
}
fn main(){
    let args:Vec<_>=env::args_os().skip(1).collect();
    assert!(args.len()==2 || args.len()==5,"audit source.glb rebuilt.glb [x_mm z_mm y_start_mm]");
    let a=read(Path::new(&args[0]));
    let b=read(Path::new(&args[1]));
    let ray=|p:&[Part]|{
        let value=|i:usize|args[i].to_str().unwrap().parse::<f64>().unwrap();
        let start=V::new(value(2),value(4),value(3));
        p.iter().filter_map(|p|p.mesh.ray(start,-V::Y).map(|(t,_)|start.y-t)).max_by(f64::total_cmp)
    };
    let hits=if args.len()==5{Some([ray(&a),ray(&b)])}else{None};
    let mut report=audit(a,b);
    if let Some(pair)=hits{report["first_hit_y_mm"]=json!(pair)}
    println!("{}",serde_json::to_string_pretty(&report).unwrap())
}


// Two separately closed bodies can share a cap center. Mere vertex contact
// must not turn them into a single component when a writer groups materials.
fn by_edges(mesh:&Mesh)->Vec<Vec<u32>>{
    let mut edges=std::collections::BTreeMap::<_,Vec<_>>::new();
    for (i,t) in mesh.t.iter().enumerate(){
        let v=t.map(|j|mesh.weld()[j as usize]);
        for k in 0..3{
            let (a,b)=(v[k],v[(k+1)%3]);
            edges.entry((a.min(b),a.max(b))).or_default().push(i);
        }
    }
    let mut adjacency=vec![vec![];mesh.t.len()];
    for pair in edges.values(){
        if let [a,b]=pair[..]{adjacency[a].push(b);adjacency[b].push(a)}
    }
    let mut seen=vec![false;mesh.t.len()];
    let mut out=vec![];
    for i in 0..mesh.t.len(){
        if seen[i]{continue}
        let mut group=vec![];
        let mut todo=vec![i];
        while let Some(j)=todo.pop(){
            if !std::mem::replace(&mut seen[j],true){
                group.push(j as u32);
                todo.extend_from_slice(&adjacency[j]);
            }
        }
        out.push(group)
    }
    out
}
