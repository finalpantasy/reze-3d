use super::*;
use geometry::*;
use crate::index::Index;
use route::*;

#[derive(Serialize,Clone,Debug)]
pub struct Witness {
    pub obstacle:String,
    pub segment:[V;2],
    pub margin:f64,
}
pub struct World<'a> {
    pub parts:&'a [Part],
    pub placed:Vec<(&'a Cable,Route)>,
}

pub fn seat(c:&Cable,name:&str,i:usize,n:usize)->bool {
    (i==0 && c.start.seat.as_deref()==Some(name)) ||
    (i+2==n && c.end.seat.as_deref()==Some(name))
}

impl World<'_> {
    // Conservative capsule envelope of every pair of exported rings.
    pub fn worst(&self,c:&Cable,s:&[V])->Witness {
        self.screen(c,s,&self.index())
    }

    fn index(&self)->Vec<Index> {
        self.parts.iter().map(|p|Index::new(&p.faces)).collect()
    }

    fn screen(&self,c:&Cable,s:&[V],trees:&[Index])->Witness {
        let mut w=Witness{obstacle:"none".into(),segment:[s[0],s[1]],margin:f64::INFINITY};
        for (i,line) in s.windows(2).enumerate() {
            let (a,b)=(line[0],line[1]);
            let mut bound=w.margin+c.radius+c.clearance;
            let mut record=|name:&str,margin:f64| {
                if margin<w.margin { w=Witness{obstacle:name.to_owned(),segment:[a,b],margin} }
            };
            for (p,tree) in self.parts.iter().zip(trees) {
                if seat(c,&p.name,i,s.len()){continue}
                let best=tree.segment(a,b,bound);
                if best<bound {
                    bound=best;
                    record(&p.name,best-c.radius-c.clearance);
                }
            }
            for (other,r) in &self.placed {
                for l in r.spine.windows(2) {
                    record(&other.name,segments(a,b,l[0],l[1])-c.radius-other.radius-c.clearance.max(other.clearance));
                }
            }
            // Ignore local neighbours on a continuous arc, never a returning limb.
            let mut travel=0.;
            for k in (0..i).rev() {
                if travel>std::f64::consts::PI*c.radius {
                    record("self",segments(a,b,s[k],s[k+1])-2.*c.radius);
                }
                travel+=s[k].distance(s[k+1]);
            }
        }
        w
    }

    fn candidates(&self,c:&Cable)->Vec<Vec<V>> {
        let (a,b)=(&c.start,&c.end);
        let d=c.bend*2.05;
        let (x,y)=(a.at+a.out*d.max(a.lead+c.bend+0.05), b.at+b.out*d.max(b.lead+c.bend+0.05));
        let mut paths=vec![vec![a.at,b.at],vec![a.at,x,y,b.at]];
        for order in [[0,1,2],[0,2,1],[1,0,2],[1,2,0],[2,0,1],[2,1,0]] {
            let mut m=x;
            let mut path=vec![a.at,x];
            for i in order {m[i]=y[i];path.push(m)}
            path.push(b.at);
            paths.push(path);
        }
        // Visibility lanes at inflated obstacle faces, plus staggered transitions
        // halfway between successive baffles. Keep the enumeration bounded.
        let boxes:Vec<_>=self.parts.iter().map(|p|p.faces.iter().flatten().fold(
            (V::splat(f64::INFINITY),V::splat(f64::NEG_INFINITY)),
            |(l,h),&v|(l.min(v),h.max(v)))).collect();
        let axis=(y-x).abs().max_position();
        let inflate=c.radius+c.clearance+0.1;
        for j in 0..3 {
            let mut lanes=vec![];

            for &(lo,hi) in &boxes {
                lanes.extend([lo[j]-inflate,hi[j]+inflate,lo[j]-inflate-c.bend,hi[j]+inflate+c.bend]);
            }
            // Merge equal coordinates before ordering by distance. A tray
            // with many small fasteners must not crowd out viable doglegs.
            lanes.sort_by(f64::total_cmp);
            lanes.dedup_by(|a,b|(*a-*b).abs()<1e-6);
            lanes.sort_by(|a,b|(a-x[j]).abs().total_cmp(&(b-x[j]).abs()));
            lanes.truncate(32);
            // Keep scale-based escape lanes even on dense assemblies.
            for sign in [-1.,1.] {
                for k in [1.,2.,4.,8.] {
                    let l=x[j]+sign*d*k;
                    if !lanes.contains(&l) {lanes.push(l)}
                }
            }
            for &l in &lanes {
                let (mut u,mut v)=(x,y);
                u[j]=l;v[j]=l;
                paths.push(vec![a.at,x,u,v,y,b.at]);
                if j==axis || (y-x)[axis].abs()<2.*d {continue}
                let mut midpoints=vec![(x[axis]+y[axis])*0.5];
                for &(lo,hi) in boxes.iter().take(8) {
                    midpoints.extend([lo[axis]-inflate-c.bend,hi[axis]+inflate+c.bend]);
                }
                for &m in &lanes {
                    if (m-y[j]).abs()<2.*c.bend && (m-y[j]).abs()>1e-8 {continue}
                    if (m-l).abs()<d*0.98 {continue}
                    for &mid in &midpoints {
                        if mid<=x[axis].min(y[axis])+2.*c.bend || mid>=x[axis].max(y[axis])-2.*c.bend {continue}
                        let mut h=u;h[axis]=mid;
                        let mut k=h;k[j]=m;
                        v[j]=m;
                        paths.push(vec![a.at,x,u,h,k,v,y,b.at]);
                    }
                }
            }
        }
        paths
    }

    fn leg(&self,c:&Cable,trees:&[Index])->Result<Route> {
        // A straight solution is globally shortest and has zero bends.
        if let Some(r)=c.smooth(&[c.start.at,c.end.at]) {
            if self.screen(c,&r.spine,trees).margin>0.001 {return Ok(r)}
        }
        // Every candidate contains these leads. A crossing on either
        // gives an unavoidable upper bound even before enumerating paths.
        for port in [&c.start,&c.end] {
            let a=port.at;
            let b=a+port.out*port.lead;
            for (p,index) in self.parts.iter().zip(trees) {
                if port.seat.as_ref()==Some(&p.name) {continue}
                let margin=index.segment(a,b,f64::INFINITY)-c.radius-c.clearance;
                if margin<=0.001 {
                    let w=Witness{obstacle:p.name.clone(),segment:[a,b],margin};
                    bail!("blocked lead, unavoidable capsule margin bound (mm): {}",serde_json::to_string(&w)?)
                }
            }
        }
        let mut best:Option<Witness>=None;
        let mut choices:Vec<_>=self.candidates(c).into_iter().chain(crate::bridge::bridges(c)).chain(crate::bridge::relief(c)).filter_map(|p|c.smooth(&p)).collect();
        choices.sort_by(|a,b|(a.length+c.bend*a.bends as f64).total_cmp(&(b.length+c.bend*b.bends as f64)));
        for route in choices {
            let w=self.screen(c,&route.spine,trees);
            if w.margin>0.001 {return Ok(route)}
            if best.as_ref().is_none_or(|b|w.margin>b.margin){best=Some(w)}
        }
        if let Some(w)=best {bail!("no route, best tested capsule margin (mm): {}",serde_json::to_string(&w)?)}
        bail!("no bend/lead/bounds-compatible candidate between {} and {} (bend {} mm)",c.start.at,c.end.at,c.bend)
    }

    pub fn solve(&self,c:&Cable,old:Option<&Route>)->Result<Route> {
        for p in [&c.start,&c.end] {
            for part in self.parts {
                if p.seat.as_ref()!=Some(&part.name) && inside(p.at,&part.faces) {
                    bail!("port {} inside {}",p.at,part.name)
                }
            }
        }
        if let Some(mut r)=old.and_then(|o|c.smooth(&o.controls)) {
            if self.worst(c,&r.spine).margin>0.001 {
                r.retained=true;r.stability_mm=Some(0.);
                return Ok(r)
            }
        }
        let trees=self.index();
        let mut leg=c.clone();
        leg.guides.clear();
        let mut path=vec![];
        for g in &c.guides {
            leg.end=Port{at:g.at,out:-g.tangent,lead:g.half,seat:None};
            path.extend(self.leg(&leg,&trees)?.controls);
            leg.start=Port{out:g.tangent,..leg.end.clone()};
        }
        leg.end=c.end.clone();
        path.extend(self.leg(&leg,&trees)?.controls);
        let mut r=c.smooth(&path).context("combined route violates guides or global bounds")?;
        let w=self.screen(c,&r.spine,&trees);
        ensure!(w.margin>0.001,"combined path conflict: {}",serde_json::to_string(&w)?);
        if let Some(o)=old {
            r.stability_mm=Some(displacement(&o.spine,&r.spine).max(displacement(&r.spine,&o.spine)));
        }
        Ok(r)
    }
}

fn displacement(a:&[V],b:&[V])->f64 {
    a.iter().map(|&p|b.windows(2).map(|l|segments(p,p,l[0],l[1])).fold(f64::INFINITY,f64::min)).fold(0.,f64::max)
}
