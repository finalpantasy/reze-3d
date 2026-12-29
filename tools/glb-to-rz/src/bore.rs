//! Prove through holes from complete inner side strips, never from cap dots.
use crate::mesh::Face;
use glam::{DVec2 as P,DVec3 as V};
use std::{collections::{BTreeMap,BTreeSet},f64::consts::TAU};

#[derive(Clone,Debug)]
pub struct Bore{
    pub center:P, pub radius:f64, pub sides:usize, pub phase:f64,
}
impl Bore{
    pub fn area_change(&self,height:f64)->f64{
        let a=TAU/self.sides as f64;
        self.sides as f64*self.radius*(2.*height*(a/2.).sin()-self.radius*a.sin())
    }
    pub fn inside_distance(&self,p:P)->f64{
        let v=p-self.center;
        let a=TAU/self.sides as f64;
        self.radius*(a/2.).cos()-v.length()*((v.y.atan2(v.x)-self.phase).rem_euclid(a)-a/2.).cos()
    }
    pub fn matches(&self,other:&Self)->bool{
        self.center.distance(other.center)<5e-7 && (self.radius-other.radius).abs()<5e-7 &&
            self.sides==other.sides && (self.phase-other.phase).abs()<1e-6
    }
}

// Local plate coordinates with Y normal. Require triangular walls spanning
// both faces, two triangles per edge and a separate closed polygon per bore.
pub fn through(points:&[V],faces:&[Face],half:V,tol:f64)->Option<Vec<Bore>>{
    let mut graph=BTreeMap::<usize,BTreeSet<usize>>::new();
    let mut walls=vec![];
    for f in faces{
        let top:Vec<_>=f.iter().copied().filter(|&i|points[i].y>0.).collect();
        if top.is_empty() || top.len()==3{continue}
        if f.iter().any(|&i|(points[i].y.abs()-half.y).abs()>tol){continue}
        if f.iter().any(|&i|{
            let d=half-points[i].abs();
            d.x<tol || d.z<tol
        }){continue}
        walls.push(f);
        if let [a,b]=top[..]{
            graph.entry(a).or_default().insert(b);
            graph.entry(b).or_default().insert(a);
        }
    }
    if graph.len()*2!=walls.len() || graph.values().any(|v|v.len()!=2){return None}
    let mut holes=vec![];
    let project=|i:usize|P::new(points[i].x,points[i].z);
    while let Some((&start,_))=graph.first_key_value(){
        let mut at=start;
        let mut ring=vec![];
        loop{
            let next=graph.remove(&at)?;
            ring.push(project(at));
            if ring.len()>2 && next.contains(&start){break}
            at=*next.iter().find(|&k|graph.contains_key(k))?;
        }
        // Boolean cuts can introduce collinear vertices along a facet.
        let n=ring.len();
        ring=(0..n).filter(|&i|{
            let a=ring[(i+n-1)%n];
            let b=ring[(i+1)%n];
            (ring[i]-a).perp_dot((b-a).normalize_or_zero()).abs()>tol
        }).map(|i|ring[i]).collect();
        let sides=ring.len();
        if !(8..=1024).contains(&sides){return None}
        let center=ring.iter().copied().sum::<P>()/sides as f64;
        let v=ring[0]-center;
        let radius=v.length();
        let phase=v.y.atan2(v.x);
        if radius<tol || center.x.abs()+radius>=half.x-tol || center.y.abs()+radius>=half.z-tol{return None}
        let step=(ring[1]-center).perp_dot(v).signum()*(-TAU/sides as f64);
        for (j,p) in ring.iter().enumerate(){
            let a=phase+step*j as f64;
            if p.distance(center+P::from_angle(a)*radius)>tol{return None}
        }
        holes.push(Bore{center,radius,sides,phase})
    }
    for f in walls{
        if !holes.iter().any(|b|f.iter().all(|&i|b.inside_distance(project(i)).abs()<tol)){
            return None
        }
    }
    Some(holes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn needs_all_wall_strips(){
        let half=V::new(0.04,0.003,0.03);
        let mut points=vec![];
        let mut faces=vec![];
        for i in 0..16{
            let a=TAU*i as f64/16.;
            for y in [-half.y,half.y]{
                points.push(V::new(0.01+0.005*a.cos(),y,0.005*a.sin()))
            }
            let (p,q)=(i*2,(i*2+2)%32);
            faces.extend([[p,q,p+1],[q,q+1,p+1]]);
        }
        let b=through(&points,&faces,half,2e-6).unwrap();
        assert_eq!(b.len(),1);
        assert!((b[0].radius-0.005).abs()<1e-9);
        assert!(b[0].inside_distance(P::new(0.01,0.))>0.);
        faces.pop();
        assert!(through(&points,&faces,half,2e-6).is_none());
    }
}
