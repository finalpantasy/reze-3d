//! Per-primitive vertex use and shading statistics in local space.
use glam::DVec3 as V;
use serde_json::json;
use std::collections::BTreeSet;

fn main(){
    let path=std::env::args_os().nth(1).expect("normals input.glb");
    let file=gltf::Gltf::open(path).unwrap();
    let mut rows=vec![];
    for node in file.nodes(){
        let Some(mesh)=node.mesh() else{continue};
        for prim in mesh.primitives(){
            let reader=prim.reader(|_|file.blob.as_deref());
            let points:Vec<_>=reader.read_positions().unwrap().map(|a|V::from(a.map(f64::from))).collect();
            let normals:Vec<_>=reader.read_normals().into_iter().flatten().map(|a|V::from(a.map(f64::from))).collect();
            let indices=reader.read_indices().map(|i|i.into_u32().collect::<Vec<_>>())
                .unwrap_or_else(||(0..points.len() as u32).collect());
            let used=indices.iter().copied().collect::<BTreeSet<_>>().len();
            let mut worst:f64=0.;
            let mut off=0;
            let mut corners=0;
            for t in indices.chunks_exact(3){
                let [a,b,c]=[t[0],t[1],t[2]].map(|i|points[i as usize]);
                let face=(b-a).cross(c-a).normalize_or_zero();
                if face==V::ZERO{continue}
                for &j in t{
                    if let Some(n)=normals.get(j as usize){
                        let angle=n.normalize_or_zero().dot(face).clamp(-1.,1.).acos().to_degrees();
                        worst=worst.max(angle);
                        corners+=1;
                        if angle>0.1{off+=1}
                    }
                }
            }
            rows.push(json!({"node":node.index(),"mesh":mesh.index(),"primitive":prim.index(),
                "triangles":indices.len()/3,"unused":points.len()-used,"used":used,"normal_corners":corners,
                "over_point_one_degree":off,"max_angle_degrees":worst}))
        }
    }
    println!("{}",serde_json::to_string_pretty(&rows).unwrap())
}
