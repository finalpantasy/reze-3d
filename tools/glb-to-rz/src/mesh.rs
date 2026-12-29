use glam::DVec3 as V;
use std::collections::{BTreeMap,HashMap};
use reze_io::Prim;

pub type Face = [usize;3];
pub struct Shell {
    pub points: Vec<V>,
    pub faces: Vec<Face>,
    pub indices: Vec<u32>,
    pub closed: bool,
}

fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i]!=i {
        parent[i]=parent[parent[i]];
        i=parent[i];
    }
    i
}

// Weld position seams for topology only. Keep original UV and normal indices for leftovers.
pub fn shells(p:&Prim) -> Result<Vec<Shell>,String> {
    if p.indices.len()%3!=0 {return Err("incomplete triangles".into())}
    let mut ids=HashMap::new();
    let mut points=Vec::new();
    let mut triangles=Vec::new();
    let mut edges=HashMap::<_,Vec<usize>>::new();
    for (i,t) in p.indices.chunks_exact(3).enumerate() {
        let mut f=[0;3];
        for (j,&k) in t.iter().enumerate() {
            let v=V::from(p.positions.get(k as usize).ok_or("bad index")?.map(f64::from));
            if !v.is_finite(){return Err("nonfinite position".into())}
            let key=v.to_array().map(|a|(a*1e7).round() as i64);
            f[j]=*ids.entry(key).or_insert_with(|| {points.push(v);points.len()-1});
        }
        triangles.push(f);
        for j in 0..3 {
            let (a,b)=(f[j],f[(j+1)%3]);
            edges.entry((a.min(b),a.max(b))).or_default().push(i);
        }
    }
    let mut parent:Vec<_>=(0..triangles.len()).collect();
    for pair in edges.values() {
        if let [a,b]=pair[..] {
            let (a,b)=(root(&mut parent,a),root(&mut parent,b));
            parent[a.max(b)]=a.min(b);
        }
    }
    let mut groups=BTreeMap::<_,Vec<_>>::new();
    for i in 0..triangles.len(){ groups.entry(root(&mut parent,i)).or_default().push(i); }
    let mut out=vec![];
    for group in groups.into_values(){
        let mut s=Shell{points:vec![],faces:vec![],indices:vec![],closed:true};
        let mut remap=HashMap::new();
        let mut boundary=HashMap::new();
        for i in group {
            let f=triangles[i].map(|k| *remap.entry(k).or_insert_with(||{
                s.points.push(points[k]);s.points.len()-1
            }));
            for j in 0..3 {
                let (a,b)=(f[j],f[(j+1)%3]);
                if a==b || boundary.insert((a,b),()).is_some(){s.closed=false}
            }
            s.faces.push(f);
            s.indices.extend_from_slice(&p.indices[i*3..i*3+3]);
        }
        s.closed &= boundary.keys().all(|&(a,b)| boundary.contains_key(&(b,a)));
        out.push(s)
    }
    Ok(out)
}

// Require every side corner to agree with its face. Caps provide no evidence
// about wall shading. Radial normals are intentionally left smooth.
pub fn flat_wall(p:&Prim,s:&Shell,axis:V)->bool{
    if p.normals.is_empty(){return false}
    let mut count=0;
    for (f,tri) in s.faces.iter().zip(s.indices.chunks_exact(3)){
        let [a,b,c]=f.map(|i|s.points[i]);
        let n=(b-a).cross(c-a).normalize_or_zero();
        if n.dot(axis).abs()>1e-5 || n==V::ZERO{continue}
        for &index in tri{
            let normal=V::from(p.normals[index as usize].map(f64::from)).normalize_or_zero();
            if normal.dot(n)<0.99999{return false}
            count+=1
        }
    }
    count>0
}

pub fn compact(p:&Prim,indices:Vec<u32>)->Prim{
    let mut map=HashMap::new();
    let mut out=Prim{material:p.material,..Default::default()};
    for index in indices{
        let k=index as usize;
        let new=*map.entry(index).or_insert_with(||{
            let n=out.positions.len() as u32;
            macro_rules! copy {
                ($($field:ident),+) => {
                    $(if let Some(value)=p.$field.get(k){out.$field.push(*value)})+
                };
            }
            copy!(positions,normals,uvs,uvs1,colors,tangents,joints,weights);
            n
        });
        out.indices.push(new)
    }
    out
}
