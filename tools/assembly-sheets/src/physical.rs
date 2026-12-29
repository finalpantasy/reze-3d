//! A surface marking can be exported as a separate material mesh.
//! Keep thin, registered finish layers with their physical substrate.
use super::*;

fn film(a:&Part,b:&Part)->bool{
    if a.path.is_empty() || a.path!=b.path || a.finish==b.finish{return false}
    let size=a.size();
    let host=b.size();
    let eps=host.max_element()*0.0005;
    (0..3).any(|k|{
        let i=(k+1)%3;
        let j=(k+2)%3;
        let face=(a.lo[k]-b.hi[k]).abs().min((a.hi[k]-b.lo[k]).abs());
        size[k]<=host[k]*0.08 && size[k]<=host.max_element()*0.008
            && size[k]<=size[i].min(size[j])*0.15
            && face<=eps+size[k]*0.5
            && [i,j].iter().all(|&u|a.lo[u]>=b.lo[u]-eps && a.hi[u]<=b.hi[u]+eps)
    })
}

pub fn collect(parts:Vec<Part>)->Vec<Part>{
    let owners:Vec<_>=parts.iter().map(|p|{
        let mut matches=parts.iter().filter(|q|film(p,q));
        let id=matches.next()?.node;
        matches.next().is_none().then_some(id)
    }).collect();
    let mut bases=Vec::new();
    let mut layers=Vec::new();
    for (p,owner) in parts.into_iter().zip(&owners){
        if let Some(id)=owner{layers.push((*id,p))}else{bases.push(p)}
    }
    for (id,layer) in layers{
        if let Some(base)=bases.iter_mut().find(|b|b.node==id){
            base.key.push_str(&format!("/layer:{}",layer.key));
            base.lo=base.lo.min(layer.lo);
            base.hi=base.hi.max(layer.hi);
            base.tris.extend_from_slice(&layer.tris);
            // Retain each source finish separately for GLB readback.
            base.layers.push(layer);
        }else{bases.push(layer)}
    }
    bases.sort_by_key(|p|p.node);
    bases
}

#[cfg(test)]
mod tests{
    use super::*;
    fn block(node:usize,lo:V,hi:V)->Part{
        Part{node,source_name:"layer".into(),name:"layer".into(),path:vec![0],mesh:node,world:glam::DMat4::IDENTITY,
             tris:vec![],lo,hi,key:node.to_string(),finish:vec![Some(node)],number:0,layers:vec![]}
    }
    #[test]
    fn contrasting_film_requires_a_common_parent_and_contact(){
        let host=block(1,V::ZERO,V::new(1.,0.1,0.5));
        let mut mark=block(2,V::new(0.2,0.1,0.1),V::new(0.8,0.102,0.2));
        assert!(film(&mark,&host));
        mark.path=vec![3];
        assert!(!film(&mark,&host));
        mark.path=vec![0];mark.lo.y+=0.02;mark.hi.y+=0.02;
        assert!(!film(&mark,&host));
        mark.lo.y=0.1;
        assert!(!film(&mark,&host));
    }
}
