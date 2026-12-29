use super::*;
use glam::{DQuat, Mat4};
use gltf::{accessor::Iter, Node};

pub type Tri = [V;3];
pub struct Part {
    pub meta: Value,
    pub name: String,
    pub tris: Vec<Tri>,
    pub center: V,
    pub size: V,
    pub color: [u8;3],
    pub matrix: M,
    pub local: Vec<Tri>,
    pub normals:Option<Vec<Tri>>,
}

fn rgb(x:f32)->u8 {
    (255.0 * if x<=0.0031308 {12.92*x} else {1.055*x.powf(1.0/2.4)-0.055}).round() as u8
}

struct Scene<'a> {
    doc:&'a gltf::Document,
    bin:&'a [u8],
    materials:Vec<Value>,
    parts:Vec<Part>,
}

impl Scene<'_> {
    fn instances(&self,n:&Node)->Result<Vec<M>> {
        let Some(ext)=n.extension_value("EXT_mesh_gpu_instancing") else {return Ok(vec![M::IDENTITY])};
        let attrs=ext["attributes"].as_object().context("missing instance attributes")?;
        let mut count=None;
        let (mut t,mut r,mut s)=(vec![],vec![],vec![]);
        for (key,index) in attrs {
            let a=self.doc.accessors().nth(index.as_u64().context("instance index")? as usize).context("instance accessor")?;
            ensure!(a.count()>0 && count.unwrap_or(a.count())==a.count(),"invalid instance count");
            count=Some(a.count());
            match key.as_str(){
                "TRANSLATION"|"SCALE"=>{
                    ensure!(a.data_type()==gltf::accessor::DataType::F32 && a.dimensions()==gltf::accessor::Dimensions::Vec3,"expected float VEC3");
                    let v=Iter::<[f32;3]>::new(a, |_|Some(self.bin)).context("instance data")?.map(|p|V::from(p.map(f64::from))).collect();
                    if key=="SCALE"{s=v}else{t=v}
                }
                "ROTATION"=>{
                    ensure!(a.data_type()==gltf::accessor::DataType::F32 && a.dimensions()==gltf::accessor::Dimensions::Vec4,"expected float quaternion");
                    r=Iter::<[f32;4]>::new(a, |_|Some(self.bin)).context("rotation data")?.map(|p|DQuat::from_array(p.map(f64::from)).normalize()).collect();
                }
                _=>bail!("unsupported instance attribute {key}"),
            }
        }
        Ok((0..count.context("empty instances")?).map(|i|M::from_scale_rotation_translation(
            *s.get(i).unwrap_or(&V::ONE),*r.get(i).unwrap_or(&DQuat::IDENTITY),*t.get(i).unwrap_or(&V::ZERO))).collect())
    }

    fn visit(&mut self,n:Node,parent:M,path:&mut Vec<usize>)->Result<()> {
        ensure!(!path.contains(&n.index()) && path.len()<256,"cycle or excessive depth");
        path.push(n.index());
        let world=parent*Mat4::from_cols_array_2d(&n.transform().matrix()).as_dmat4();
        ensure!(n.skin().is_none(),"skins unsupported");
        if let Some(mesh)=n.mesh(){
            let instances=self.instances(&n)?;
            for p in mesh.primitives(){
                ensure!(p.mode()==gltf::mesh::Mode::Triangles && p.morph_targets().next().is_none(),"need static triangle primitives");
                let rd=p.reader(|_|Some(self.bin));
                let pts:Vec<_>=rd.read_positions().context("positions")?.map(|p|V::from(p.map(f64::from))*1000.).collect();
                let idx:Vec<_>=match rd.read_indices(){
                    Some(i)=>i.into_u32().collect(),
                    None=>{ensure!(p.indices().is_none(),"bad indices");(0..pts.len() as u32).collect()}
                };
                ensure!(!idx.is_empty() && idx.len()%3==0 && idx.iter().all(|&i|(i as usize)<pts.len()),"invalid triangles");
                let local:Vec<Tri>=idx.chunks_exact(3).map(|i|[pts[i[0] as usize],pts[i[1] as usize],pts[i[2] as usize]]).collect();
                let mat=p.material();
                let color=mat.pbr_metallic_roughness().base_color_factor();
                let color=[rgb(color[0]),rgb(color[1]),rgb(color[2])];
                let finish=mat.index().map(|i|self.materials[i].clone()).unwrap_or_else(||json!({"emissiveFactor":[0.,0.,0.],"pbrMetallicRoughness":{"baseColorFactor":[1.,1.,1.,1.],"roughnessFactor":1.,"metallicFactor":1.}}));
                // Hash only appearance channels that can participate in
                // shading. Sort by centered position to survive reindexing.
                let mut normals:Option<Vec<Tri>>=None;
                let mut channels=serde_json::Map::new();
                let mut lo=V::splat(f64::INFINITY);
                for v in local.iter().flatten(){lo=lo.min(*v)}
                let textured=finish.to_string().contains("Texture");
                for (attr,_) in p.attributes(){
                    let (key,values):(String,Vec<[f32;4]>)=match attr{
                        gltf::Semantic::Normals=>("normals".into(),rd.read_normals().context("vertex normals")?.map(|[x,y,z]|[x,y,z,0.]).collect()),
                        gltf::Semantic::Tangents if finish.get("normalTexture").is_some() || finish.to_string().contains("anisotropy")=>("tangents".into(),rd.read_tangents().context("tangents")?.collect()),
                        gltf::Semantic::Colors(0)=>("color0".into(),rd.read_colors(0).context("vertex colors")?.into_rgba_f32().collect()),
                        gltf::Semantic::TexCoords(i) if textured=>(format!("uv{i}"),rd.read_tex_coords(i).context("texture coordinates")?.into_f32().map(|[u,v]|[u,v,0.,0.]).collect()),
                        _=>continue,
                    };
                    ensure!(values.len()==pts.len(),"attribute count mismatch");
                    if key=="normals"{
                        let get=|i:u32|{
                            let [x,y,z,_]=values[i as usize];
                            V::new(x as f64,y as f64,z as f64).normalize_or_zero()
                        };
                        normals=Some(idx.chunks_exact(3).map(|t|[get(t[0]),get(t[1]),get(t[2])]).collect());
                    }
                    let mut corners=vec![];
                    for &index in &idx{
                        let i=index as usize;
                        let k=((pts[i]-lo)*1000.).round().as_i64vec3().to_array();
                        corners.push((k,values[i].map(|v|(v*100000.).round() as i64)));
                    }
                    corners.sort_unstable();
                    let mut hash=blake3::Hasher::new();
                    for (_,sample) in corners{for v in sample{hash.update(&v.to_le_bytes());}}
                    channels.insert(key,json!(hash.finalize().to_hex().to_string()));
                }
                let shading=json!({"normals":channels.remove("normals"),"tangents":channels.remove("tangents")});
                let name=n.name().or(mesh.name()).unwrap_or("");
                for (instance,x) in instances.iter().enumerate(){
                    let mut matrix=world * *x;
                    matrix.w_axis=(matrix.w_axis.truncate()*1000.).extend(1.);
                    let tris:Vec<_>=local.iter().map(|t|t.map(|v|matrix.transform_point3(v))).collect();
                    let (mut lo,mut hi)=(V::splat(f64::INFINITY),V::splat(f64::NEG_INFINITY));
                    for &v in tris.iter().flatten(){
                        ensure!(v.is_finite(),"nonfinite vertex");
                        lo=lo.min(v);hi=hi.max(v);
                    }
                    let (center,size)=((lo+hi)*0.5,hi-lo);
                    let meta=json!({"path":path,"instance":instance,"mesh":mesh.index(),"primitive":p.index(),
                        "material":mat.index(),"name":name,"world_mm":matrix,"center_mm":center,"size_mm":size,
                        "shading":shading,"channels":channels,"finish":finish,"rgb":format!("#{:02X}{:02X}{:02X}",color[0],color[1],color[2]),"triangles":tris.len()});
                    self.parts.push(Part{normals:normals.clone(),meta,name:name.into(),tris,center,size,color,matrix,local:local.clone()});
                }
            }
        }
        for child in n.children(){self.visit(child,world,path)?}
        path.pop();
        Ok(())
    }
}

pub fn read(bytes:&[u8])->Result<Vec<Part>>{
    let raw=gltf::Glb::from_slice(bytes)?;
    let j:Value=serde_json::from_slice(&raw.json)?;
    let mut root:gltf::json::Root=serde_json::from_slice(&raw.json)?;
    for ext in &root.extensions_required{
        ensure!(ext=="EXT_mesh_gpu_instancing" || ext=="KHR_materials_unlit","unsupported required extension {ext}");
    }
    root.extensions_required.clear(); // handled above, keep normal reference validation
    let glb=gltf::Document::from_json(root)?;
    let bin=raw.bin.as_deref().unwrap_or_default();
    for a in glb.accessors(){
        ensure!(a.count()>0,"zero-length accessor");
    }
    for view in glb.views(){
        ensure!(view.offset().checked_add(view.length()).is_some_and(|x|x<=bin.len()),"view outside BIN");
    }
    ensure!(glb.buffers().all(|b|b.index()==0 && b.length()<=bin.len() && matches!(b.source(),gltf::buffer::Source::Bin)),"expected embedded BIN");
    let mut textures=vec![];
    for tex in glb.textures(){
        let gltf::image::Source::View{view,..}=tex.source().source() else {bail!("external image")};
        let data=bin.get(view.offset()..view.offset()+view.length()).context("image bounds")?;
        let sampler=tex.sampler().index().map(|i|&j["samplers"][i]);
        textures.push(json!({"image":blake3::hash(data).to_hex().to_string(),"sampler":sampler}));
    }
    fn bind(v:&mut Value,tex:&[Value])->Result<()>{
        if let Some(obj)=v.as_object_mut(){
            for (k,x) in obj{
                if k.ends_with("Texture"){
                    let i=x["index"].as_u64().context("missing texture index")?;
                    x["index"]=tex.get(i as usize).context("bad texture")?.clone();
                }else{bind(x,tex)?}
            }
        }
        Ok(())
    }
    let mut materials=vec![];
    for m in glb.materials(){
        let mut v=j["materials"][m.index().unwrap()].clone();
        let obj=v.as_object_mut().context("material")?;
        obj.remove("name");obj.remove("extras");
        // Normalize core defaults before comparing binding values.
        let pbr=m.pbr_metallic_roughness();
        let mut p=obj.remove("pbrMetallicRoughness").unwrap_or(json!({}));
        p["baseColorFactor"]=json!(pbr.base_color_factor());
        p["roughnessFactor"]=json!(pbr.roughness_factor());
        p["metallicFactor"]=json!(pbr.metallic_factor());
        obj.insert("pbrMetallicRoughness".into(),p);
        obj.insert("emissiveFactor".into(),json!(m.emissive_factor()));
        if !m.double_sided(){obj.remove("doubleSided");}
        if m.alpha_mode()==gltf::material::AlphaMode::Opaque{obj.remove("alphaMode");}
        bind(&mut v,&textures)?;
        materials.push(v);
    }
    let mut state=Scene{doc:&glb,bin,materials,parts:vec![]};
    for n in glb.default_scene().or_else(||glb.scenes().next()).context("no scene")?.nodes(){
        state.visit(n,M::IDENTITY,&mut vec![])?;
    }
    Ok(state.parts)
}
