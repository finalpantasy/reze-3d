use super::*;
use glam::DMat4;
use gltf::{Gltf,binary::Glb};
use std::collections::HashSet;

pub struct Part {
    pub node: usize,
    pub layers:Vec<Part>,
    pub name: String, pub source_name:String,
    pub path: Vec<usize>,
    pub mesh: usize,
    pub world: DMat4,
    pub tris: Vec<([V;3],V)>,
    pub lo: V,
    pub hi: V,
    pub key: String,
    pub finish: Vec<Option<usize>>,
    pub number: usize,
}
impl Part {
    pub fn center(&self)->V { (self.lo+self.hi)*0.5 }
    pub fn size(&self)->V { self.hi-self.lo }
}

// Use a representative diffuse swatch for textured parts. Keep encoded
// images untouched in both GLBs and limit decoder work for large atlases.
fn swatch(image:gltf::Image<'_>,bin:&[u8])->Option<V>{
    let gltf::image::Source::View{view,..}=image.source() else{return None};
    let src=bin.get(view.offset()..view.offset().checked_add(view.length())?)?;
    let mut decoder=png::Decoder::new(src);
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader=decoder.read_info().ok()?;
    if reader.output_buffer_size()>32*1024*1024{return None}
    let mut bytes=vec![0;reader.output_buffer_size()];
    let info=reader.next_frame(&mut bytes).ok()?;
    let channels=info.color_type.samples();
    if channels<3{return None}
    let mut sum=V::ZERO;
    let mut count=0;
    for px in bytes[..info.buffer_size()].chunks_exact(channels).step_by(37){
        if channels==4 && px[3]==0{continue}
        sum+=V::new(px[0] as _,px[1] as _,px[2] as _);count+=1;
    }
    (count>0).then(||sum/(count as f64*255.))
}

pub fn read(bytes:&[u8])->Result<Vec<Part>> {
    let doc=Gltf::from_slice(bytes)?;
    let bin=doc.blob.as_deref().context("expected embedded GLB buffer")?;
    ensure!(doc.buffers().count()==1 && doc.buffers().all(|b| b.length()<=bin.len() && matches!(b.source(),gltf::buffer::Source::Bin)), "expected one complete embedded buffer");
    ensure!(doc.images().all(|i|matches!(i.source(),gltf::image::Source::View{..})), "external images are unsupported");
    // Read authored rest transforms. The exploded copy is a static snapshot.
    for ext in doc.extensions_used(){
        ensure!(!matches!(ext,"EXT_mesh_gpu_instancing"|"MSFT_lod"|"KHR_draco_mesh_compression"|"EXT_meshopt_compression"|"KHR_mesh_quantization"),"expand or decode {ext} first");
    }
    let scene=doc.default_scene().or_else(||doc.scenes().next()).context("missing scene")?;
    let mut stack:Vec<_>=scene.nodes().map(|n|(n,DMat4::IDENTITY,Vec::new())).collect();
    let mut seen=HashSet::new();
    let mut parts=Vec::new();
    let mut colors=std::collections::HashMap::new();
    while let Some((node,parent,path))=stack.pop(){
        let id=node.index();
        ensure!(seen.insert(id),"cycle or shared node {id}");
        let world=parent*glam::Mat4::from_cols_array_2d(&node.transform().matrix()).as_dmat4();
        ensure!(world.inverse().is_finite(),"singular transform at node {id}");
        let mut sub=path.clone();
        sub.push(id);
        stack.extend(node.children().map(|c|(c,world,sub.clone())));
        let Some(mesh)=node.mesh() else {continue};
        ensure!(node.skin().is_none() && node.weights().is_none(),"rigged node {id}");
        let mut tris=Vec::new();
        let mut lo=V::splat(f64::INFINITY);
        let mut hi=-lo;
        let mut finish=Vec::new();
        let mut shape=Vec::new();
        for p in mesh.primitives(){
            ensure!(p.mode()==gltf::mesh::Mode::Triangles && p.morph_targets().next().is_none(),"expected rigid triangles at node {id}");
            let mat=p.material();
            finish.push(mat.index());
            let pbr=mat.pbr_metallic_roughness();
            let [r,g,b,_]=pbr.base_color_factor();
            let tint=V::new(r as _,g as _,b as _).max(V::ZERO).powf(1./2.2);
            let color=if let Some(tex)=pbr.base_color_texture(){
                let img=tex.texture().source();
                tint * *colors.entry(img.index()).or_insert_with(||swatch(img,bin).unwrap_or(V::splat(0.38)))
            }else{tint};
            let reader=p.reader(|_|Some(bin));
            let vs:Vec<_>=reader.read_positions().context("missing positions")?
                .map(|v|V::from(v.map(f64::from))).collect();
            let ix:Vec<_>=reader.read_indices().map(|i|i.into_u32().collect()).unwrap_or_else(||(0..vs.len() as u32).collect());
            ensure!(ix.len()%3==0,"partial triangle");
            let mut local=Vec::new();
            for chunk in ix.chunks_exact(3){
                let mut tri=[V::ZERO;3];
                for (k,&i) in chunk.iter().enumerate(){
                    let v=*vs.get(i as usize).context("invalid vertex index")?;
                    local.push(v);
                    let w=world.transform_point3(v);
                    ensure!(w.is_finite(),"invalid vertex");
                    lo=lo.min(w); hi=hi.max(w); tri[k]=w;
                }
                tris.push((tri,color));
            }
            // Compare indexed geometry relative to its local minimum. Preserve winding.
            let min=local.iter().copied().fold(V::splat(f64::INFINITY),V::min);
            let mut hash=0xcbf29ce484222325u64;
            for v in local {
                for x in ((v-min)*1e6).round().to_array() {
                    hash=(hash^(x as i64 as u64)).wrapping_mul(1099511628211);
                }
            }
            shape.push(hash);
        }
        ensure!(!tris.is_empty() && hi!=lo,"empty part at {id}");
        let axes=[world.x_axis,world.y_axis,world.z_axis];
        let metric=axes.map(|a|axes.map(|b|(a.dot(b)*1e5).round() as i64));
        let key=format!("{shape:?}/{metric:?}/{}/{finish:?}",world.determinant()<0.);
        let source_name=node.name().or(mesh.name()).unwrap_or("Component").to_owned(); let name=source_name.trim_end_matches("_paint").to_owned();
        parts.push(Part{source_name,layers:vec![],node:id,name,path,mesh:mesh.index(),world,tris,lo,hi,key,finish,number:0});
    }
    parts.sort_by_key(|p|p.node);
    ensure!((2..=256).contains(&parts.len()),"expected 2–256 rigid mesh nodes, got {}",parts.len());
    Ok(parts)
}

pub fn explode(bytes:&[u8],parts:&[Part],moves:&[Step])->Result<Vec<u8>>{
    let mut glb=Glb::from_slice(bytes)?;
    let mut data:Value=serde_json::from_slice(&glb.json)?;
    data.as_object_mut().unwrap().remove("animations");
    let nodes=data["nodes"].as_array_mut().context("missing nodes")?;
    for (piece,m) in parts.iter().zip(moves){
      for p in std::iter::once(piece).chain(&piece.layers){
        let delta=p.world.inverse().transform_vector3(m.offset).as_vec3();
        ensure!(delta.is_finite(),"offset out of range");
        let new_id=nodes.len();
        let n=&mut nodes[p.node];
        n.as_object_mut().unwrap().remove("mesh");
        if n["children"].is_null(){n["children"]=json!([])}
        n["children"].as_array_mut().unwrap().push(json!(new_id));
        nodes.push(json!({"mesh":p.mesh,"name":p.source_name,"translation":delta.to_array()}));
    }
    }
    glb.json=serde_json::to_vec(&data)?.into();
    Ok(glb.to_vec()?)
}
