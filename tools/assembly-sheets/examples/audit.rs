//! Ray cast the SVG endpoints against the saved exploded GLB.
//! This reads the exported node graph and does not use the drawing rasterizer.
use std::{fs,path::PathBuf,collections::BTreeMap};
use anyhow::{Result,Context,ensure};
use glam::{DVec3 as V,DMat4};
use serde_json::Value;

fn ray(point:V,dir:V,[a,b,c]:[V;3])->Option<f64>{
    let e1=b-a;
    let e2=c-a;
    let h=dir.cross(e2);
    let det=e1.dot(h);
    if det.abs()<1e-18{return None}
    let s=point-a;
    let u=s.dot(h)/det;
    let q=s.cross(e1);
    let v=dir.dot(q)/det;
    (u>=-1e-8 && v>=-1e-8 && u+v<=1.+1e-8).then_some(e2.dot(q)/det)
}

fn main()->Result<()>{
    for dir in std::env::args_os().skip(1).map(PathBuf::from){
        let plan:Value=serde_json::from_slice(&fs::read(dir.join("plan.json"))?)?;
        let parts:Value=serde_json::from_slice(&fs::read(dir.join("parts.json"))?)?;
        let eye:V=serde_json::from_value(plan["camera"].clone())?;
        let right=V::Y.cross(eye).try_normalize().unwrap_or(V::X);
        let down=right.cross(eye);
        let input=fs::read(dir.join("assembled.glb"))?;
        let output=fs::read(dir.join("exploded.glb"))?;
        let a=gltf::binary::Glb::from_slice(&input)?;
        let b=gltf::binary::Glb::from_slice(&output)?;
        ensure!(a.bin==b.bin,"geometry or embedded image bytes changed");
        let src:Value=serde_json::from_slice(&a.json)?;
        let dst:Value=serde_json::from_slice(&b.json)?;
        for table in ["meshes","materials","images","textures","accessors","bufferViews"]{
            ensure!(src[table]==dst[table],"{table} changed");
        }
        let glb=gltf::Gltf::from_slice(&output)?;
        let mut stack:Vec<_>=glb.default_scene().or_else(||glb.scenes().next()).unwrap().nodes()
            .map(|n|(n,DMat4::IDENTITY,None)).collect();
        let mut bounds=BTreeMap::new();
        let mut triangles=Vec::new();
        let mut max_error=0.0_f64;
        let mut count=0;
        let rows=parts["occurrences"].as_array().unwrap();
        let mut owners=BTreeMap::new();
        for row in rows{
            let id=row["node"].as_u64().unwrap() as usize;
            owners.insert(id,id);
            if let Some(ids)=row["surface_nodes"].as_array(){
                for child in ids{owners.insert(child.as_u64().unwrap() as usize,id);}
            }
        }
        let quantity=parts["designs"].as_array().unwrap().iter().map(|d|d["quantity"].as_u64().unwrap()).sum::<u64>();
        ensure!(quantity==rows.len() as u64,"quantity mismatch");
        while let Some((node,m,parent))=stack.pop(){
            let parent_matrix=m;
            let m=m*glam::Mat4::from_cols_array_2d(&node.transform().matrix()).as_dmat4();
            stack.extend(node.children().map(|child|(child,m,Some(node.index()))));
            let Some(mesh)=node.mesh() else{continue};
            let id=parent.context("expected mesh offset node")?;
            ensure!(src["nodes"][id]["mesh"]==mesh.index(),"mesh reassigned at {id}");
            let owner=owners[&id];
            let step=plan["steps"].as_array().unwrap().iter().find(|s|s["node"]==owner).context("missing plan step")?;
            let delta:V=serde_json::from_value(step["offset"].clone())?;
            let restored=glam::DMat4::from_translation(-delta)*m;
            for (x,y) in restored.to_cols_array().iter().zip(parent_matrix.to_cols_array()){
                max_error=max_error.max((x-y).abs());
            }
            count+=1;
            let mut lo=V::splat(f64::INFINITY);
            let mut hi=-lo;
            for p in mesh.primitives(){
                let read=p.reader(|_|glb.blob.as_deref());
                let vs:Vec<_>=read.read_positions().unwrap().map(|v|m.transform_point3(V::from(v.map(f64::from)))).collect();
                let ids=read.read_indices().map(|i|i.into_u32().collect::<Vec<_>>()).unwrap_or_else(||(0..vs.len() as u32).collect());
                for tri in ids.chunks_exact(3){
                    let t=[0,1,2].map(|i|vs[tri[i] as usize]);
                    for p in t{lo=lo.min(p);hi=hi.max(p)}
                    triangles.push((id,t));
                }
            }
            bounds.insert(id,(lo,hi));
        }
        ensure!(count==owners.len(),"missing placement");
        ensure!(max_error<1e-5,"reverse transform error {max_error}");
        let mut min=V::splat(f64::INFINITY);
        let mut max=-min;
        for (lo,hi) in bounds.values(){
            for bits in 0..8{
                let p=V::new(if bits&1==0{lo.x}else{hi.x},if bits&2==0{lo.y}else{hi.y},if bits&4==0{lo.z}else{hi.z});
                let pt=V::new(p.dot(right),p.dot(down),0.);
                min=min.min(pt);max=max.max(pt);
            }
        }
        let scale=0.956*(860./(max.x-min.x)).min(740./(max.y-min.y));
        let origin=(min+max)*0.5;
        let svg=fs::read_to_string(dir.join("sheet.svg"))?;
        let doc=roxmltree::Document::parse(&svg)?;
        let mut hits=0;
        for dot in doc.descendants().filter(|n|n.has_attribute("data-node")){
            let target:usize=dot.attribute("data-node").unwrap().parse()?;
            let x=dot.attribute("cx").unwrap().parse::<f64>()?;
            let y=dot.attribute("cy").unwrap().parse::<f64>()?;
            let point=right*(origin.x+(x-526.)/scale)+down*(origin.y+(y-508.)/scale);
            let nearest=triangles.iter().filter_map(|&(id,t)|ray(point,eye,t).map(|z|(id,z)))
                .max_by(|a,b|a.1.total_cmp(&b.1)).context("pointer in empty space")?;
            
            let row=parts["occurrences"].as_array().unwrap().iter().find(|r|r["node"]==target).unwrap();
            let same_piece=row["surface_nodes"].as_array().is_some_and(|nodes|nodes.iter().any(|id|id==nearest.0));
            ensure!(nearest.0==target || same_piece,"{}: hit {} instead of {target}",dir.display(),nearest.0);
            let number:usize=dot.parent().unwrap().children().find(|n|n.has_tag_name("text")).unwrap().text().unwrap().parse()?;
            ensure!(row["part"]==number,"balloon number mismatch");
            hits+=1;
        }
        ensure!(hits==parts["pointers"].as_u64().unwrap());
        println!("{}: {count} placements, reversal {max_error:.3e}, {hits} ray hits confirmed against {} triangles",dir.display(),triangles.len());
    }
    Ok(())
}
