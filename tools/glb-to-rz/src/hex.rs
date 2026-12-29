//! Two-segment beveled hexagonal stock. The flats determine the virtual
//! sharp radius; the cap inset determines the edge width.
use crate::{fit::{Fit,Shape},mesh::Shell};
use glam::{DMat3 as M,DVec2 as P,DVec3 as V};
use std::f64::consts::FRAC_PI_3 as STEP;

pub fn rolled(s:&Shell,y:V,area:f64,tol:f64)->Option<Fit>{
    let mean=s.points.iter().copied().sum::<V>()/s.points.len() as f64;
    let half=s.points.iter().map(|p|(*p-mean).dot(y)).fold(0.,f64::max);
    let radial=|p:V|p-mean-y*y.dot(p-mean);
    let mut caps=[vec![],vec![]];
    for &p in &s.points{
        let height=(p-mean).dot(y);
        let r=radial(p);
        if (height.abs()-half).abs()<tol && r.length()>tol{
            caps[(height>0.) as usize].push(r)
        }
    }
    if caps.iter().any(|ring|ring.len()!=6){return None}
    let x=caps[0][0].normalize();
    let frame=M::from_cols(x,y,x.cross(y));
    let cap=caps[0][0].length();
    for ring in &caps{
        for i in 0..6{
            let a=i as f64*STEP;
            let expected=frame*V::new(a.cos(),0.,a.sin())*cap;
            if !ring.iter().any(|p|p.distance(expected)<tol){return None}
        }
    }
    let local=|p:V|{
        let v=frame.transpose()*(p-mean);
        let a=v.z.atan2(v.x).rem_euclid(STEP)-STEP/2.;
        let r=v.x.hypot(v.z);
        V::new(a.cos()*r,v.y.abs(),a.sin().abs()*r)
    };
    let flat=s.points.iter().map(|&p|local(p).x).fold(0.,f64::max);
    let c=(STEP/2.).cos();
    let radius=flat/c;
    let edge=flat-cap*c;
    if edge<tol*4. || edge>=half || edge>=radius/2.{return None}
    // The flat wall must meet both end rounds, with a real intermediate
    // 45 degree strip. Do not promote a hex head with an inset socket.
    let mut bands=[0;2];
    for &p in &s.points{
        let q=local(p);
        let gap=P::new(flat-q.x,half-q.y);
        if gap.distance(P::new(0.,edge))<tol{bands[0]+=1}
        if gap.distance(P::splat(edge*(1.-0.5f64.sqrt())))<tol{bands[1]+=1}
    }
    if bands!=[24,24]{return None}
    let expected=6.*cap*cap*c+6.*radius*(2.*half-2.*edge)
        +6.*(cap+radius)*edge*4.*(std::f64::consts::FRAC_PI_8).sin();
    if (area-expected).abs()>area*0.05{return None}
    let mut error:f64=0.;
    for p in crate::fit::samples(s){
        let v=local(p);
        let side=P::new(v.x-cap*c,(v.z-cap/2.).max(0.));
        let horizontal=if side.y>0.{side.length()}else{side.x};
        let w=P::new(horizontal,v.y-half+edge);
        let d=w.max(P::ZERO).length()+w.max_element().min(0.)-edge;
        error=error.max(d.abs());
        if error>edge*0.25+tol{return None}
    }
    Some(Fit{cuts:vec![],shape:Shape::RolledHex{radius,edge},height:half*2.,center:mean,frame,error})
}
