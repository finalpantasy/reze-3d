//! A penetrating shank does not have a lower bearing face. Carry the
//! original offset only when another shell of the same source fastener
//! provides an unambiguous reference to a moving bearing surface.
use crate::{emit::Piece,fit::Shape,seat::Seat};
use glam::DVec3 as V;

pub fn reference(
    node:usize, center:V, bottom:f64, top:f64,
    pieces:&[Piece], seats:&[Option<Seat>], parents:&[Result<Option<usize>,()>],
)->Option<usize>{
    let mut found=None;
    for p in pieces{
        if p.node!=node || !matches!(p.fit.shape,Shape::Turned{..}|Shape::RolledHex{..}){continue}
        let delta=center-p.fit.center;
        if delta.x.hypot(delta.z)>0.000002{continue}
        let Some(s)=&seats[p.id] else{continue};
        if top.min(s.top)-bottom.max(s.bottom)<0.000002{continue}
        if let Ok(Some(parent))=parents[p.id]{
            if found.is_some_and(|i|i!=parent){return None}
            found=Some(parent)
        }
    }
    found
}

pub fn extent(points:&[[f32;3]],world:glam::DMat4)->(V,V){
    let mut lo=V::INFINITY;
    let mut hi=V::NEG_INFINITY;
    for p in points{
        let q=world.transform_point3(V::from(p.map(f64::from)));
        lo=lo.min(q);
        hi=hi.max(q)
    }
    (lo,hi)
}
