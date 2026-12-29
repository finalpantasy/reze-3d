//! Use only measured plane contact. An AABB alone would seat parts over a bore.
use crate::{mesh::Shell,fit::Fit};
use glam::{DMat4,DVec2 as P,DVec3 as V};

const TOL:f64=0.000002;
type Face=[P;3];

pub struct Seat {
    pub bottom:f64,
    pub top:f64,
    pub scale:f64,
    down:Vec<Face>,
    up:Vec<Face>,
}

pub fn caps(s:&Shell,local:&Fit,world:DMat4)->Option<Seat>{
    let axis=world.transform_vector3(local.frame.y_axis);
    let scale=axis.y.abs();
    if scale<1e-6 || axis.x.hypot(axis.z)>scale*1e-6{return None}
    for x in [local.frame.x_axis,local.frame.z_axis]{
        let v=world.transform_vector3(x);
        if v.y.abs()>v.length()*1e-6{return None}
    }
    let mid=world.transform_point3(local.center).y;
    let half=local.height*scale/2.;
    let mut seat=Seat{bottom:mid-half,top:mid+half,scale,down:vec![],up:vec![]};
    for f in &s.faces{
        let t=f.map(|i|world.transform_point3(s.points[i]));
        let plane=t.map(|p|P::new(p.x,p.z));
        if t.iter().all(|p|(p.y-seat.bottom).abs()<TOL){seat.down.push(plane)}
        if t.iter().all(|p|(p.y-seat.top).abs()<TOL){seat.up.push(plane)}
    }
    (!seat.down.is_empty() && !seat.up.is_empty()).then_some(seat)
}

// Strict overlap on each separating axis excludes edges and point contacts.
fn overlap(a:&Face,b:&Face)->bool{
    for t in [a,b]{
        for i in 0..3{
            let n=(t[i]-t[(i+1)%3]).perp().normalize_or_zero();
            let span=|v:&Face|{
                let x=V::from(v.map(|p|p.dot(n)));
                (x.min_element(),x.max_element())
            };
            let (l,h)=span(a);
            let (x,y)=span(b);
            if h.min(y)-l.max(x)<TOL{return false}
        }
    }
    true
}

pub fn support(seats:&[Option<Seat>],child:usize)->Result<Option<usize>,()>{
    let Some(c)=&seats[child] else{return Ok(None)};
    let mut found=None;
    for (i,parent) in seats.iter().enumerate(){
        let Some(p)=parent else{continue};
        if p.bottom>=c.bottom || (p.top-c.bottom).abs()>TOL{continue}
        if p.up.iter().any(|a|c.down.iter().any(|b|overlap(a,b))){
            if found.is_some(){return Err(())}
            found=Some(i)
        }
    }
    Ok(found)
}
#[cfg(test)]
mod tests{
    use super::*;
    fn stack(y:f64,x:f64)->Option<Seat>{
        let tri=[P::new(x,0.),P::new(x+1.,0.),P::new(x,1.)];
        Some(Seat{bottom:y,top:y+1.,scale:1.,up:vec![tri],down:vec![tri]})
    }
    #[test]
    fn unique_stack_not_edge_or_multiple_supports(){
        let mut s=vec![stack(0.,0.),stack(1.,0.),stack(2.,0.),stack(0.,1.)];
        assert_eq!(support(&s,1),Ok(Some(0)));
        assert_eq!(support(&s,2),Ok(Some(1)));
        s.push(stack(0.,0.5));
        assert!(support(&s,1).is_err())
    }
}
