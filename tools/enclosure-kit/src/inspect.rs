//! Read the saved static Reze assembly independently of the script evaluator.
use crate::{layout::{Spec,Cut},Result};
use std::{path::Path,fmt::Write};

pub type Point=[f64;3];
pub struct Mesh {
    pub name:String, pub color:Point, pub faces:Vec<[Point;3]>,
}
pub fn sub(a:Point,b:Point)->Point{std::array::from_fn(|i|a[i]-b[i])}
pub fn dot(a:Point,b:Point)->f64{a[0]*b[0]+a[1]*b[1]+a[2]*b[2]}
pub fn cross(a:Point,b:Point)->Point{
    [a[1]*b[2]-a[2]*b[1],a[2]*b[0]-a[0]*b[2],a[0]*b[1]-a[1]*b[0]]
}
type Matrix=[[f32;4];4];
const IDENTITY:Matrix=[[1.,0.,0.,0.],[0.,1.,0.,0.],[0.,0.,1.,0.],[0.,0.,0.,1.]];

// glTF matrices are column-major and store translations in meters.
fn compose(parent:Matrix,local:Matrix)->Matrix{
    local.map(|col|std::array::from_fn(|row|
        (0..4).map(|i|parent[i][row]*col[i]).sum()))
}
fn position(m:Matrix,p:[f32;3])->Point{
    std::array::from_fn(|i|1000.*(m[3][i] as f64+
        (0..3).map(|j|m[j][i] as f64*p[j] as f64).sum::<f64>()))
}
#[test]
fn repeated_mesh_uses_each_parent_pose(){
    let mut child=IDENTITY;
    child[3][0]=0.015;
    let mut parent=IDENTITY;
    parent[0]=[0.,0.,-1.,0.];
    parent[2]=[1.,0.,0.,0.];
    parent[3][2]=0.025;
    let p=[0.003,0.,0.];
    check("original",&position(child,p),&[18.,0.,0.]).unwrap();
    check("instance",&position(compose(parent,child),p),&[0.,0.,7.]).unwrap();
}

pub fn read(path:&Path)->Result<Vec<Mesh>>{
    let g=gltf::Gltf::open(path)?;
    let bytes=g.blob.as_deref().ok_or("embedded GLB required")?;
    let mut all=vec![];
    fn visit(n:gltf::Node, name:&str, bytes:&[u8], all:&mut Vec<Mesh>, parent:Matrix)->Result<()>{
        let world=compose(parent,n.transform().matrix());
        if let Some(m)=n.mesh(){
            for p in m.primitives(){
                if p.mode()!=gltf::mesh::Mode::Triangles {return Err("expected triangles".into())}
                let a=p.reader(|_|Some(bytes));
                let v:Vec<_>=a.read_positions().ok_or("no positions")?.map(|p|position(world,p)).collect();
                let ix:Vec<_>=a.read_indices().ok_or("no indices")?.into_u32().collect();
                let c=p.material().pbr_metallic_roughness().base_color_factor();
                let color=std::array::from_fn(|i|(c[i] as f64).powf(1./2.2));
                let mut faces=vec![];
                for ids in ix.chunks_exact(3){
                    let mut tri=[[0.;3];3];
                    for i in 0..3 {tri[i]=*v.get(ids[i] as usize).ok_or("bad index")?}
                    faces.push(tri);
                }
                all.push(Mesh{name:name.into(),color,faces});
            }
        }
        for child in n.children(){visit(child,name,bytes,all,world)?}
        Ok(())
    }
    for n in g.default_scene().ok_or("no default scene")?.nodes(){
        visit(n.clone(),n.name().ok_or("missing part name")?,bytes,&mut all,IDENTITY)?;
    }
    Ok(all)
}

impl Mesh {
    pub fn bounds(&self)->[Point;2]{
        let mut lo=[f64::INFINITY;3];
        let mut hi=[f64::NEG_INFINITY;3];
        for v in self.faces.iter().flatten(){for i in 0..3{
            lo[i]=lo[i].min(v[i]); hi[i]=hi[i].max(v[i]);
        }}
        [lo,hi]
    }
    // Orthographic line through p, parallel to axis k. Merge shared-edge hits.
    pub fn hits(&self,k:usize,p:Point)->Vec<f64>{
        let mut hits=vec![];
        let (i,j)=((k+1)%3,(k+2)%3);
        let det=|a:Point,b:Point|a[i]*b[j]-a[j]*b[i];
        for &[a,b,c] in &self.faces {
            let (u,v,q)=(sub(b,a),sub(c,a),sub(p,a));
            let d=det(u,v);
            if d.abs()<1e-10 {continue}
            let (s,t)=(det(q,v)/d,det(u,q)/d);
            if s>=-1e-8 && t>=-1e-8 && s+t<=1.00000001 {hits.push(a[k]+s*u[k]+t*v[k])}
        }
        hits.sort_by(f64::total_cmp);
        hits.dedup_by(|x,y|(*x-*y).abs()<0.001);
        hits
    }
    fn intersects(&self,center:Point,half:Point)->bool {
        self.faces.iter().any(|tri|{
            let v=tri.map(|p|sub(p,center));
            let axes=[[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]];
            let edges=[sub(v[1],v[0]),sub(v[2],v[1]),sub(v[0],v[2])];
            let separates=|n:Point|{
                let extent=dot(n.map(f64::abs),half);
                v.iter().all(|&p|dot(p,n)>extent) || v.iter().all(|&p|dot(p,n)< -extent)
            };
            !axes.into_iter().any(separates) && !separates(cross(edges[0],edges[1])) &&
                !edges.iter().any(|&e|axes.into_iter().any(|a|separates(cross(e,a))))
        })
    }
}

fn check(name:&str,actual:&[f64],expected:&[f64])->Result<()> {
    if actual.len()!=expected.len() || actual.iter().zip(expected).any(|(a,b)|!a.is_finite() || (a-b).abs()>0.035){
        return Err(format!("{name}: measured {actual:.4?}, expected {expected:.4?} mm").into())
    }
    Ok(())
}

pub fn audit(s:&Spec,cuts:&[Cut],all:&[Mesh])->Result<String>{
    let get=|name:&str|all.iter().find(|m|m.name==name).ok_or_else(||format!("missing {name}"));
    let [w,d,h]=s.body;
    let seat=h+s.seal;
    let top=seat+s.lid;
    let shell=get("Shell")?;
    let lid=get("Lid")?;
    let mut report=format!("{} primitives, {} triangles. Millimeters. Line tolerance 0.035.\n",all.len(),all.iter().map(|m|m.faces.len()).sum::<usize>());
    for (axis,size) in [(0,w),(2,d)]{
        let r=size/2.;
        let i=r-s.wall;
        let o=i-s.gap;
        for y in [s.wall+1.,h/2.,h-0.8]{
            let hits=shell.hits(axis,[0.013,y,0.017]);
            check("side walls",&hits,&[-r,-i,i,r])?;
            writeln!(report,"axis {axis} y {y:.2} shell {hits:.4?}")?;
        }
        let lip=get("Lip")?.hits(axis,[0.013,seat-s.lip/2.,0.017]);
        check("lip",&lip,&[-o,1.5-o,o-1.5,o])?;
        writeln!(report,"lip {lip:.4?}, radial play {:.4}",i-lip[3])?;
        check("seal",&get("Seal")?.hits(axis,[0.013,h+s.seal/2.,0.017]),&[0.45-r,-i,i,r-0.45])?;
    }
    let levels=|name:&str,y:f64,end:f64|->Result<()>{
        let [a,b]=get(name)?.bounds();
        check(name,&[a[1],b[1]],&[y,end])
    };
    levels("Lid",seat,top)?;
    levels("Lip",seat-s.lip,seat)?;
    levels("Seal",h,seat)?;
    check("floor",&shell.hits(1,[w/2.-s.wall-0.3,0.,0.019]),&[0.,s.wall])?;
    for c in cuts {
        let part=if c.floor {shell}else{lid};
        let (x,z)=(c.x,c.z);
        let mid=if c.floor {s.wall/2.}else{seat+s.lid/2.};
        check(&c.id,&part.hits(1,[x,0.,z]),&[])?;
        for (k,diameter) in [(0,c.w),(2,c.h)] {
            let origin=if k==0{x}else{z};
            for y in [mid,mid-0.72,mid+0.72]{
                let hits=part.hits(k,[x,y,z]);
                let lo=hits.iter().copied().filter(|&a|a<origin).next_back().ok_or("missing lower bore edge")?;
                let hi=hits.iter().copied().find(|&a|a>origin).ok_or("missing upper bore edge")?;
                check(&c.id,&[lo,hi],&[origin-diameter/2.,origin+diameter/2.])?;
            }
            for side in [-1.,1.]{
                let mut p=[x,0.,z]; p[k]+=side*(diameter/2.-0.05);
                check(&c.id,&part.hits(1,p),&[])?;
            }
        }
        writeln!(report,"{} ({x:.3},{z:.3}) {:.3} x {:.3} clear in {}",c.id,c.w,c.h,part.name)?;
        if c.id.starts_with("fix_"){
            let boss=get(&format!("Boss_{}",c.id))?;
            let screw=get(&format!("Screw_{}",c.id))?;
            let r=s.bolt*1.18;
            let b=s.bolt/2.+0.08;
            check("boss axial",&boss.hits(1,[x,0.,z]),&[s.wall,s.wall+2.])?;
            check("boss support",&boss.hits(1,[x+s.bolt,0.,z]),&[s.wall,seat])?;
            check("lid contact",&lid.hits(1,[x+s.bolt*0.68,0.,z]),&[seat,top])?;
            for k in [0,2]{
                let a=if k==0{x}else{z};
                check("pilot",&boss.hits(k,[x,seat-3.,z]),&[a-r,a-b,a+b,a+r])?;
                let span=screw.hits(k,[x,seat-3.,z]);
                if span.len()!=2 || span[0]<=a-b || span[1]>=a+b{return Err("shank interferes with pilot".into())}
                check("coaxial",&[(span[0]+span[1])/2.],&[a])?;
            }
            let contact=screw.hits(1,[x+s.bolt*0.66,0.,z]);
            check("head bearing",contact.get(..1).unwrap_or_default(),&[top])?;
        }
    }
    for f in &s.devices{
        levels(&format!("Barrel_{}",f.id),seat-f.depth,top)?;
        levels(&format!("Bezel_{}",f.id),top,top+2.2)?;
        levels(&format!("Boot_{}",f.id),top+2.2,top+3.2)?;
        levels(&format!("Button_{}",f.id),top+3.2,top+if f.dial{13.2}else{6.7})?;
        if !f.label.is_empty(){levels(&format!("Legend_{}",f.id),top,top+0.18)?}
    }
    for &[x,z,a,b,y] in &s.keep{
        for m in all {
            let center=[x,s.wall+y/2.,z];
            if m.intersects(center,[a/2.,y/2.-0.001,b/2.]) ||
                m.hits(1,center).iter().filter(|&&v|v<center[1]).count()%2!=0 {
                return Err(format!("{} intersects keep volume {x},{z}",m.name).into())
            }
        }
        writeln!(report,"keep {x},{z} {a} x {b} x {y} clear")?;
    }
    report.push_str(&crate::fit::verify(s,cuts,all)?);
    Ok(report)
}
