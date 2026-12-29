//! World-space distances in millimetres. All tests include triangle interiors.
use super::*;
use glam::DMat4;
pub type Tri = [V;3];

pub struct Part {
    pub name: String,
    pub faces: Vec<Tri>,
}

pub fn read(path: &Path) -> Result<Vec<Part>> {
    let file = gltf::Gltf::open(path)?;
    ensure!(file.extensions_used().all(|s| matches!(s,"KHR_materials_clearcoat"|"KHR_materials_unlit"|"KHR_texture_transform"|"KHR_materials_emissive_strength"|"KHR_lights_punctual")), "unsupported GLB extension");
    ensure!(file.animations().count()==0 && file.buffers().count()==1 && file.scenes().count()==1, "need one static embedded scene");
    ensure!(file.buffers().all(|b|matches!(b.source(),gltf::buffer::Source::Bin))
        && file.images().all(|im|matches!(im.source(),gltf::image::Source::View{..})),
        "external resources are unsupported");
    let bin = file.blob.as_deref().context("missing BIN")?;
    ensure!(file.buffers().next().unwrap().length()<=bin.len(),"short BIN");
    let mut parts = vec![];
    let mut stack:Vec<_> = file.scenes().next().unwrap().nodes().map(|n|(n,DMat4::IDENTITY)).collect();
    let mut seen = std::collections::HashSet::new();
    while let Some((node,parent))=stack.pop() {
        ensure!(seen.insert(node.index()) && node.skin().is_none(),"cycle, repeated node or skin");
        let mat=parent*glam::Mat4::from_cols_array_2d(&node.transform().matrix()).as_dmat4();
        ensure!(mat.is_finite() && mat.determinant()!=0.,"invalid transform");
        stack.extend(node.children().map(|n|(n,mat)));
        let Some(mesh)=node.mesh() else {continue};
        let mut faces=vec![];
        for p in mesh.primitives() {
            ensure!(p.mode()==gltf::mesh::Mode::Triangles && p.morph_targets().count()==0,"only rigid triangles");
            let data=p.reader(|_|Some(bin));
            let verts:Vec<_>=data.read_positions().context("no positions")?
                .map(|v|mat.transform_point3(glam::Vec3::from(v).as_dvec3())*1000.).collect();
            ensure!(verts.iter().all(|v|v.is_finite() && v.abs().max_element()<1e6),"invalid or out-of-range position");
            let idx:Vec<_>=match data.read_indices(){
                Some(i)=>i.into_u32().collect(), None=>(0..verts.len() as u32).collect()
            };
            ensure!(idx.len()%3==0 && idx.iter().all(|&i|(i as usize)<verts.len()),"invalid triangle indices");
            for f in idx.chunks_exact(3) {
                let t=[0,1,2].map(|i|verts[f[i] as usize]);
                ensure!((t[1]-t[0]).cross(t[2]-t[0]).length()>1e-12,"degenerate triangle");
                faces.push(t);
            }
        }
        ensure!(!faces.is_empty(),"empty mesh");
        parts.push(Part{name:node.name().or(mesh.name()).unwrap_or("unnamed").into(),faces});
    }
    ensure!(!parts.is_empty(),"empty scene");
    Ok(parts)
}

fn project(x:V,a:V,b:V)->V {
    let d=b-a;
    a+d*((x-a).dot(d)/d.length_squared().max(1e-30)).clamp(0.,1.)
}

pub fn segments(a:V,b:V,c:V,d:V)->f64 {
    let (u,v,w)=(b-a,d-c,c-a);
    let n=u.cross(v);
    let det=n.length_squared();
    if det>0. {
        let s=w.cross(v).dot(n)/det;
        let t=w.cross(u).dot(n)/det;
        if (0.0..=1.).contains(&s) && (0.0..=1.).contains(&t) {
            return (a+u*s).distance(c+v*t)
        }
    }
    a.distance(project(a,c,d)).min(b.distance(project(b,c,d)))
        .min(c.distance(project(c,a,b))).min(d.distance(project(d,a,b)))
}

fn edges([a,b,c]:Tri)->[(V,V);3] {[(a,b),(b,c),(c,a)]}

fn in_face(p:V,t:Tri,n:V)->bool {
    edges(t).iter().all(|&(a,b)|(b-a).cross(p-a).dot(n)>=-1e-10)
}

pub fn gap(a:V,b:V,t:Tri)->f64 {
    let n=(t[1]-t[0]).cross(t[2]-t[0]).normalize();
    let (x,y)=((a-t[0]).dot(n),(b-t[0]).dot(n));
    if x*y<=0. && x!=y && in_face(a+(b-a)*(x/(x-y)),t,n) {return 0.}
    let mut best=f64::INFINITY;
    if in_face(a,t,n) {best=x.abs()}
    if in_face(b,t,n) {best=best.min(y.abs())}
    for (c,d) in edges(t) {best=best.min(segments(a,b,c,d))}
    best
}

pub fn triangles(a:Tri,b:Tri)->f64 {
    let mut best=f64::INFINITY;
    for (t,u) in [(a,b),(b,a)] {
        for (p,q) in edges(t) {best=best.min(gap(p,q,u))}
    }
    best
}

pub fn bounds(t:Tri)->(V,V) {
    (t[0].min(t[1]).min(t[2]),t[0].max(t[1]).max(t[2]))
}
pub fn lower((a,b):(V,V),(c,d):(V,V))->f64 {
    (a-d).max(c-b).max(V::ZERO).length()
}

// Closed shells: use signed crossings and deduplicate hits on shared edges.
pub fn inside(p:V,faces:&[Tri])->bool {
    let ray=V::new(1.,0.38196601125,0.713931);
    let mut hits=Vec::new();
    for &t in faces {
        let n=(t[1]-t[0]).cross(t[2]-t[0]).normalize();
        let k=n.dot(ray);
        if k.abs()<1e-13 {continue}
        let s=n.dot(t[0]-p)/k;
        if s>1e-7 && in_face(p+ray*s,t,n) {hits.push((s,k.signum() as i32))}
    }
    hits.sort_by(|a,b|a.0.total_cmp(&b.0));
    hits.dedup_by(|a,b|(a.0-b.0).abs()<1e-7 && a.1==b.1);
    hits.iter().map(|h|h.1).sum::<i32>()!=0
}
