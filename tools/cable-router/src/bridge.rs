//! Additional pose-preserving bridges for edits near non-axial connectors.
use crate::{route::Cable,V};

pub fn bridges(c:&Cable)->Vec<Vec<V>> {
    let (a,b)=(&c.start,&c.end);
    let mut paths=Vec::new();
    // Bias toward the shorter tangent extensions. Longer extensions permit
    // steeper turns without relying on Reze's radius clamp.
    for ka in [0.5,1.2,2.1,3.5,5.] {
        let x=a.at+a.out*(a.lead+ka*c.bend);
        for kb in [0.5,1.2,2.1,3.5,5.] {
            let y=b.at+b.out*(b.lead+kb*c.bend);
            paths.push(vec![a.at,x,y,b.at]);
            let chord=y-x;
            if chord.length()<4.*c.bend {continue}
            for axis in [V::X,V::Y,V::Z] {
                let Some(normal)=chord.cross(axis).try_normalize() else {continue};
                for scale in [-4.,-2.1,2.1,4.] {
                    let shift=normal*scale*c.bend;
                    paths.push(vec![a.at,x,x+0.22*chord+shift,x+0.78*chord+shift,y,b.at]);
                }
            }
        }
    }
    paths
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{route::Port,search::World};
    #[test]
    fn transverse_and_angular_edits() {
        let mut seed=7228u32;
        let mut random=||{
            seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
            2.*(seed as f64/u32::MAX as f64)-1.
        };
        let world=World{parts:&[],placed:vec![]};
        for _ in 0..32 {
            let c=Cable{
                start:Port{at:V::ZERO,out:V::X,lead:12.,seat:None},
                end:Port{at:V::new(164.+40.*random(),44.*random(),50.*random()),
                    out:V::new(-1.,0.7*random(),0.7*random()).normalize(),lead:16.,seat:None},
                radius:2.4,clearance:1.8,bend:11.,guides:vec![],limits:None,
                max_bends:None,max_length:None,name:"test".into(),color:"#394843".into()
            };
            let r=world.solve(&c,None).unwrap();
            let s=&r.spine;
            let end=s[s.len()-2]-c.end.at;
            assert!(end.length()>=16. && end.normalize().distance(c.end.out)<1e-7);
            assert!(s[1].x>=12. && s[1].cross(V::X).length()<1e-7);
        }
    }
}

// When a fillet collides inside a corner and both leads are long, a
// rectangular relief loop in the plane of the two axes can restore the
// approaching tangents. Work in port coordinates, independent of world axes.
pub fn relief(c:&Cable)->Vec<Vec<V>> {
    let (a,b)=(&c.start,&c.end);
    let (u,v)=(a.out,b.out);
    let d=b.at-a.at;
    let cos=u.dot(v);
    let denom=1.-cos*cos;
    if denom<0.1 {return vec![]}
    let ta=(u.dot(d)-cos*v.dot(d))/denom;
    let tb=(cos*u.dot(d)-v.dot(d))/denom;
    if ta<=a.lead || tb<=b.lead {return vec![]}
    let mut paths=vec![];
    let r=c.bend;
    for back in [0.,0.25,0.5,1.,1.5,2.] {
        let x=a.at+u*(ta-r*back);
        let y=b.at+v*(tb-r*back);
        // The opposite sides must each accommodate two full tangent trims.
        for width in [2.05,2.4,3.,4.,6.] {
            for height in [2.05,2.4,3.,4.,6.] {
                let on_a=x+v*height*r;
                let on_b=y+u*width*r;
                let corner=a.at+u*(ta+width*r)+v*height*r;
                paths.push(vec![a.at,x,on_a,corner,on_b,y,b.at]);
            }
        }
    }
    paths
}
