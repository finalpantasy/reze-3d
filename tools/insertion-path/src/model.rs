use super::{V,Tri};
use anyhow::{ensure,Context,Result};
use glam::{DMat4,DQuat};
use std::{collections::{HashMap,HashSet},path::Path};

#[derive(serde::Serialize,Debug)]
pub struct Part {
    pub id:String, pub name:String, pub tris:Vec<Tri>,
    #[serde(skip)] pub shells:Vec<Vec<usize>>,
    pub issue:Option<String>
}
fn key(v:V)->[u64;3]{v.to_array().map(|x|if x==0.{0}else{x.to_bits()})}
impl Part {
    pub fn new(id:String,name:String,tris:Vec<Tri>)->Self {
        let mut part=Part{id,name,tris,shells:vec![],issue:None};
        if let Err(e)=part.topology(){part.issue=Some(e.to_string())}
        part
    }
    fn topology(&mut self)->Result<()> {
        let mut edges=HashMap::new();
        for (i,t) in self.tris.iter().enumerate(){
            ensure!((t[1]-t[0]).cross(t[2]-t[0]).length()>1e-12,"degenerate triangle {i}");
            for k in 0..3 {
                let (a,b)=(key(t[k]),key(t[(k+1)%3]));
                ensure!(edges.insert((a,b),i).is_none(),"non-manifold or inconsistent winding at triangle {i}");
            }
        }
        let mut seen=vec![false;self.tris.len()];
        for i in 0..self.tris.len(){
            if seen[i]{continue}
            let mut stack=vec![i];
            let mut shell=vec![];
            while let Some(j)=stack.pop(){
                if std::mem::replace(&mut seen[j],true){continue}
                shell.push(j);
                let t=self.tris[j];
                for k in 0..3{
                    stack.push(*edges.get(&(key(t[(k+1)%3]),key(t[k]))).with_context(||format!("open mesh at triangle {j}"))?);
                }
            }
            self.shells.push(shell);
        }
        Ok(())
    }
    // One seed per connected component suffices unless boundaries intersect.
    // Sum oriented solid angles per shell, independent of reflected winding.
    pub fn inside(&self,p:V)->Option<bool>{
        let mut winding=0.;
        for shell in &self.shells {
            let mut sum=0.;
            for &i in shell {
                let [a,b,c]=self.tris[i].map(|x|(x-p).normalize());
                sum+=2.*a.dot(b.cross(c)).atan2(1.+a.dot(b)+b.dot(c)+c.dot(a));
            }
            let w=sum/(4.*std::f64::consts::PI);
            if !w.is_finite() || (w-w.round()).abs()>1e-5 {return None}
            winding+=w.round();
        }
        Some(winding!=0.)
    }
}

pub fn read(path:&Path,prefix:&str)->Result<Vec<Part>>{
    let bytes=std::fs::read(path).with_context(||path.display().to_string())?;
    let glb=gltf::Gltf::from_slice(&bytes)?;
    let bin=glb.blob.as_deref().context("embedded GLB required")?;
    ensure!(glb.buffers().len()==1 && matches!(glb.buffers().next().unwrap().source(),gltf::buffer::Source::Bin),"external buffers unsupported");
    ensure!(glb.animations().len()==0,"export a static pose");
    for ext in glb.extensions_used(){
        ensure!(ext.starts_with("KHR_materials_")||matches!(ext,"KHR_texture_transform"|"KHR_lights_punctual"),"unsupported extension {ext}");
    }
    let scene=glb.default_scene().or_else(||glb.scenes().next()).context("no scene")?;
    let mut stack:Vec<_>=scene.nodes().map(|n|(n,DMat4::IDENTITY,prefix.to_string())).collect();
    let mut seen=HashSet::new();
    let mut parts=vec![];
    while let Some((node,parent,base))=stack.pop(){
        ensure!(seen.insert(node.index()),"cyclic or repeated node index");
        let id=format!("{base}/{}",node.index());
        ensure!(node.skin().is_none() && node.extension_value("EXT_mesh_gpu_instancing").is_none(),"bake skins and GPU instances first");
        let local=match node.transform(){
            gltf::scene::Transform::Matrix{matrix}=>DMat4::from_cols_array_2d(&matrix.map(|r|r.map(f64::from))),
            gltf::scene::Transform::Decomposed{translation,rotation,scale}=>{
                let q=DQuat::from_array(rotation.map(f64::from));
                ensure!((q.length()-1.).abs()<1e-4,"invalid quaternion");
                DMat4::from_scale_rotation_translation(V::from_array(scale.map(f64::from)),q.normalize(),V::from_array(translation.map(f64::from)))
            }
        };
        let world=parent*local;
        ensure!(world.is_finite() && world.determinant()!=0. && world.row(3)==glam::DVec4::W,"invalid affine placement");
        stack.extend(node.children().map(|child|(child,world,id.clone())));
        let Some(mesh)=node.mesh() else {continue};
        let mut tris=vec![];
        for prim in mesh.primitives(){
            ensure!(prim.mode()==gltf::mesh::Mode::Triangles && prim.morph_targets().len()==0,"static triangles only");
            let reader=prim.reader(|_|Some(bin));
            let positions:Vec<_>=reader.read_positions().context("missing positions")?
                .map(|p|world.transform_point3(V::from_array(p.map(f64::from)))*1000.).collect();
            ensure!(positions.iter().all(|p|p.is_finite()&&p.abs().max_element()<=1e6),"outside supported +/-1 km");
            let indices:Vec<_>=if prim.indices().is_some(){
                reader.read_indices().context("unreadable indices")?.into_u32().collect()
            }else{(0..positions.len() as u32).collect()};
            ensure!(!indices.is_empty() && indices.len()%3==0 && indices.iter().all(|&i|(i as usize)<positions.len()),"invalid triangles");
            for t in indices.chunks_exact(3){tris.push([t[0],t[1],t[2]].map(|i|positions[i as usize]))}
        }
        ensure!(!tris.is_empty(),"empty mesh");
        parts.push(Part::new(id,node.name().or_else(||mesh.name()).unwrap_or("unnamed").to_owned(),tris));
    }
    parts.sort_by(|a,b|a.id.cmp(&b.id));
    ensure!(!parts.is_empty(),"no mesh occurrences");
    Ok(parts)
}
