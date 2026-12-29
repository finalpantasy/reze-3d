//! Each triangle pair has a convex Minkowski difference. For a translation,
//! the nearest feature is vertex/face, vertex/edge, edge/edge or vertex/vertex.
//! Clip its affine coordinates to the feature, then minimize a quadratic.
//! A second, independent support-plane bound guards every clear decision.
use super::{V,Tri};
pub const EPS:f64=1e-8;

#[derive(Clone,Copy,Debug)]
pub struct Near {
    pub distance:f64, pub lower:f64, pub t:f64, pub a:V, pub b:V
}
impl Near {
    fn offer(&mut self,a:V,b:V,t:f64){
        let d=a.distance(b);
        if d<self.distance { *self=Self{distance:d,lower:0.,t,a,b}; }
    }
}
#[derive(Clone,Copy)]
struct Range(f64,f64);
impl Range {
    // Keep times for which u + t*v >= 0.
    fn cut(&mut self,u:f64,v:f64){
        if v>0. {self.0=self.0.max(-u/v)}
        else if v<0. {self.1=self.1.min(-u/v)}
        else if u<0. {self.1=-1.}
    }
    fn best(self,p:V,v:V)->f64{
        if v.length_squared()==0. {self.0}
        else {(-p.dot(v)/v.length_squared()).clamp(self.0,self.1)}
    }
}

// Closest point on one feature of A-B. Edges e,f are signed in A-B.
// The split determines how to reconstruct the two surface points.
#[derive(PartialEq,Clone,Copy)]
enum Kind { Point, EdgeA, EdgeB, FaceA, FaceB, Cross }
fn feature(best:&mut Near,a:V,b:V,v:V,e:V,f:V,kind:Kind){
    use Kind::*;
    let p=a-b;
    let mut span=Range(0.,1.);
    let (x,dx,y,dy)=match kind {
        Point=>(0.,0.,0.,0.),
        EdgeA|EdgeB=>{
            let r=e/e.length_squared();
            (-p.dot(r),-v.dot(r),0.,0.)
        },
        _=>{
            let n=e.cross(f);
            if n.length_squared()==0. {return}
            let r=f.cross(n)/n.length_squared();
            let s=n.cross(e)/n.length_squared();
            (-p.dot(r),-v.dot(r),-p.dot(s),-v.dot(s))
        }
    };
    span.cut(x,dx);
    span.cut(y,dy);
    if kind==Cross {
        span.cut(1.-x,-dx);
        span.cut(1.-y,-dy);
    } else {span.cut(1.-x-y,-dx-dy)}
    if span.0>span.1 {return}
    let t=span.best(p+x*e+y*f,v+dx*e+dy*f);
    let u=(x+dx*t).clamp(0.,1.);
    let w=(y+dy*t).clamp(0.,if kind==Cross {1.}else{1.-u});
    let (a,b)=match kind {
        FaceB|EdgeB=>(a,b-u*e-w*f),
        Cross=>(a+u*e,b-w*f),
        _=>(a+u*e+w*f,b)
    };
    best.offer(a+t*v,b,t)
}
fn pierce(a:V,d:V,[b,c,e]:Tri)->Option<V>{
    let (u,w)=(c-b,e-b);
    let n=u.cross(w);
    let t=(b-a).dot(n)/d.dot(n);
    if !(0.0..=1.).contains(&t){return None}
    let p=a+t*d;
    let x=(p-b).cross(w).dot(n);
    let y=u.cross(p-b).dot(n);
    (x>=0. && y>=0. && x+y<=n.length_squared()).then_some(p)
}
pub fn nearest(a:Tri,b:Tri,v:V)->Near {
    use Kind::*;
    let z=V::ZERO;
    let mut best=Near{distance:f64::INFINITY,lower:0.,t:0.,a:z,b:z};
    for i in 0..3 {
        let e=a[(i+1)%3]-a[i];
        let f=b[(i+1)%3]-b[i];
        if let Some(p)=pierce(a[i],e,b).or_else(||pierce(b[i],f,a)){
            best.offer(p,p,0.);
            return best
        }
        feature(&mut best,a[i],b[0],v,b[0]-b[1],b[0]-b[2],FaceB);
        feature(&mut best,a[0],b[i],v,a[1]-a[0],a[2]-a[0],FaceA);
        for j in 0..3 {
            let g=b[j]-b[(j+1)%3];
            feature(&mut best,a[i],b[j],v,z,z,Point);
            feature(&mut best,a[i],b[j],v,e,z,EdgeA);
            feature(&mut best,a[i],b[j],v,g,z,EdgeB);
            feature(&mut best,a[i],b[j],v,e,g,Cross);
        }
    }
    if best.distance>0. {
        let n=(best.a-best.b)/best.distance;
        let low=a.map(|p|n.dot(p)).into_iter().fold(f64::INFINITY,f64::min)+v.dot(n).min(0.);
        let high=b.map(|p|n.dot(p)).into_iter().fold(f64::NEG_INFINITY,f64::max);
        best.lower=(low-high-EPS).max(0.);
    }
    best
}

// The violation set is convex in time. Refine the left edge with certified
// clear prefixes and witnessed hits. Keep ambiguity rather than skipping it.
pub fn first(a:Tri,b:Tri,v:V,limit:f64,hit:Near,tol:f64)->(f64,Near){
    let start=nearest(a,b,V::ZERO);
    if start.distance<=limit+EPS {return (0.,start)}
    let mut lo=0.;
    let mut hi=hit;
    for _ in 0..60 {
        if (hi.t-lo)*v.length()<=tol {break}
        let t=(lo+hi.t)*0.5;
        let mut q=nearest(a,b,v*t);
        if q.lower>limit {lo=t}
        else if q.distance<=limit+EPS {
            q.t*=t;
            hi=q;
        } else {break}
    }
    (lo,hi)
}
