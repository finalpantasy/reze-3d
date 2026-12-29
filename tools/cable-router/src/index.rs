//! Median-split bounds over original triangles. Bounds only prune when
//! even their distance cannot improve the current minimum.
use crate::geometry::{bounds,gap,lower,triangles,Tri};
use glam::DVec3 as V;

type Box3=(V,V);
enum Children {
    Leaf(Vec<Tri>),
    Inner(Box<[Index;2]>),
}
pub struct Index {
    bbox:Box3,
    children:Children,
}

impl Index {
    pub fn new(tris:&[Tri])->Self {
        let mut result=Self::build(&mut tris.to_vec());
        // A single unsplit leaf provides a reproducible linear baseline.
        if std::env::var_os("CABLE_ROUTER_LINEAR").is_some() {
            result.children=Children::Leaf(tris.to_vec());
        }
        result
    }
    fn build(ts:&mut [Tri])->Self {
        let bbox=ts.iter().map(|&t|bounds(t)).reduce(|(a,b),(c,d)|(a.min(c),b.max(d))).unwrap();
        let children=if ts.len()<=6 {
            Children::Leaf(ts.to_vec())
        } else {
            let axis=(bbox.1-bbox.0).max_position();
            let middle=ts.len()/2;
            let center=|t:&Tri|t[0][axis]+t[1][axis]+t[2][axis];
            ts.select_nth_unstable_by(middle,|a,b|center(a).total_cmp(&center(b)));
            let (a,b)=ts.split_at_mut(middle);
            Children::Inner(Box::new([Self::build(a),Self::build(b)]))
        };
        Self{bbox,children}
    }

    fn query(&self,region:Box3,mut best:f64,dist:&impl Fn(Tri)->f64)->f64 {
        if lower(region,self.bbox)>=best {return best}
        match &self.children {
            Children::Leaf(ts)=>{
                for &t in ts {
                    if lower(region,bounds(t))<best {best=best.min(dist(t))}
                }
                best
            }
            Children::Inner(nodes)=>{
                let first=usize::from(lower(region,nodes[1].bbox)<lower(region,nodes[0].bbox));
                let best=nodes[first].query(region,best,dist);
                nodes[1-first].query(region,best,dist)
            }
        }
    }
    pub fn segment(&self,a:V,b:V,best:f64)->f64 {
        self.query((a.min(b),a.max(b)),best,&|t|gap(a,b,t))
    }
    pub fn surface(&self,a:Tri,best:f64)->f64 {
        self.query(bounds(a),best,&|b|triangles(a,b))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhaustive_agreement(){
        let mut seed=108_u32;
        let mut point=||V::from([0;3].map(|_|{
            seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed%10000) as f64/100.
        }));
        let tris:Vec<_>=(0..250).map(|_|{
            let x=point();
            [x,x+0.05*point(),x+0.07*point()]
        }).collect();
        let tree=Index::new(&tris);
        for _ in 0..100 {
            let a=[point(),point(),point()];
            let linear=tris.iter().map(|&t|triangles(a,t)).fold(f64::INFINITY,f64::min);
            let edge=tris.iter().map(|&t|gap(a[0],a[1],t)).fold(f64::INFINITY,f64::min);
            assert_eq!(linear,tree.surface(a,f64::INFINITY));
            assert_eq!(edge,tree.segment(a[0],a[1],f64::INFINITY));
        }
    }
}
