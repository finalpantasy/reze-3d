//! Test leader segments against the visible surface IDs, independently of line crossings.
use crate::render::Image;
pub type Point=(f64,f64);
type Segment=(Point,Point);

pub fn crosses(a:Point,b:Point,c:Point,d:Point)->bool{
    let side=|a:Point,b:Point,c:Point|(b.0-a.0)*(c.1-a.1)-(b.1-a.1)*(c.0-a.0);
    side(a,b,c)*side(a,b,d)<0. && side(c,d,a)*side(c,d,b)<0.
}

fn obstruction(img:&Image,owner:usize,a:Point,b:Point)->usize{
    let steps=((b.0-a.0).hypot(b.1-a.1)*2.).ceil() as usize;
    (0..steps).filter(|&s|{
        let t=s as f64/steps as f64;
        let x=((a.0+(b.0-a.0)*t-96.)*2.).floor() as isize;
        let y=((a.1+(b.1-a.1)*t-138.)*2.).floor() as isize;
        // Reserve a white halo around the centre stroke.
        [(-3,0),(3,0),(0,-3),(0,3),(0,0)].iter().any(|(dx,dy)|{
            let (u,v)=(x+dx,y+dy);
            if u<0 || v<0 || u>=img.w as isize || v>=img.h as isize{return false}
            let id=img.ids[v as usize*img.w+u as usize];
            id!=usize::MAX && id!=owner
        })
    }).count()
}

fn intersects((a,b):Segment,(c,d):Segment)->bool{
    crosses(a,b,c,d)
}

pub struct Leader {
    pub start:Point,
    pub end:Point,
    pub owner:usize,
    pub bend:Point,
    pub blocked:bool,
}
impl Leader{
    pub fn new(start:Point,end:Point,owner:usize)->Self{
        Self{start,end,owner,bend:end,blocked:false}
    }
    fn segments(&self)->[Segment;2]{[(self.start,self.bend),(self.bend,self.end)]}
    fn intersects(&self,other:&Leader)->bool{
        self.segments().iter().any(|&a|other.segments().iter().any(|&b|intersects(a,b)))
    }
}

pub fn route(img:&Image,lines:&mut [Leader])->usize{
    for i in 0..lines.len(){
        let (a,b,id)=(lines[i].start,lines[i].end,lines[i].owner);
        let mut best=obstruction(img,id,a,b);
        if best==0{continue}
        let mut bend=b;
        // Try short doglegs first. Keep every other line in the cost, including
        // straight leaders whose turn has not yet come.
        'search:for dy in [12.,24.,36.,48.,64.,80.,105.]{
            for sign in [-1.,1.]{
                for fraction in [0.15,0.28,0.45,0.65,0.85]{
                    let q=(b.0+(a.0-b.0)*fraction,b.1+sign*dy);
                    if q.1<139. || q.1>876. || q.0<92. || q.0>960.{continue}
                    let mut trial=Leader::new(a,b,id);
                    trial.bend=q;
                    if lines.iter().enumerate().any(|(j,l)|i!=j && trial.intersects(l)){continue}
                    let hit=obstruction(img,id,a,q)+obstruction(img,id,q,b);
                    if hit<best{best=hit;bend=q}
                    if best==0{break 'search}
                }
            }
        }
        lines[i].blocked=best>0;
        lines[i].bend=bend;
    }
    lines.iter().enumerate().map(|(i,line)|lines[..i].iter().filter(|l|line.intersects(l)).count()).sum()
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn route_around_a_foreign_solid(){
        let mut img=Image{w:320,h:240,ids:vec![usize::MAX;320*240],pixels:vec![],area:vec![],targets:vec![],clipped:false};
        for y in 97..147{for x in 100..155{img.ids[y*320+x]=1}}
        let mut lines=[Leader::new((61.,200.),(220.,200.),0)];
        assert!(obstruction(&img,0,lines[0].start,lines[0].end)>0);
        assert_eq!(route(&img,&mut lines),0);
        assert!(!lines[0].blocked);
        assert_ne!(lines[0].bend,lines[0].end);
    }
}
