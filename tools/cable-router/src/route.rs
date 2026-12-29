use super::*;
use std::f64::consts::FRAC_PI_2;
use geometry::*;

#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    pub at: V,
    pub out: V,
    pub lead: f64,
    #[serde(default)] pub seat: Option<String>,
}

#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Guide {
    pub at: V,
    pub tangent: V,
    pub half: f64,
    #[serde(default)] pub clip: Option<String>,
}
#[derive(Clone,Debug,Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cable {
    pub name: String,
    pub color: String,
    pub start: Port,
    pub end: Port,
    pub radius: f64,
    pub clearance: f64,
    pub bend: f64,
    #[serde(default)] pub guides: Vec<Guide>,
    #[serde(default)] pub limits: Option<[V;2]>,
    #[serde(default)] pub max_length: Option<f64>,
    #[serde(default)] pub max_bends: Option<usize>,
}

#[derive(Clone,Debug,Serialize,Deserialize)]
pub struct Route {
    pub name:String,
    pub controls:Vec<V>,
    pub length:f64,
    pub bends:usize,
    pub min_radius:Option<f64>,
    pub min_clearance:Option<f64>,
    pub stability_mm:Option<f64>,
    pub retained:bool,
    pub spine:Vec<V>,
}

pub fn clean(points:&[V])->Vec<V> {
    let mut p:Vec<V>=vec![];
    for &x in points {
        if p.last().is_some_and(|y|y.distance(x)<1e-8){continue}
        let n=p.len();
        if n>=2 && (p[n-1]-p[n-2]).normalize().distance((x-p[n-1]).normalize())<1e-9 {
            p.pop();
        }
        p.push(x);
    }
    p
}

pub const DETAIL:f64=0.04;
pub fn steps(radius:f64,angle:f64)->usize {
    let step=(2.*(1.-DETAIL/radius).acos()).clamp(0.5_f64.to_radians(),FRAC_PI_2);
    (angle/step-1e-9).ceil().max(1.) as usize
}
fn on_line(x:V,a:V,b:V)->bool {
    let d=(b-a).normalize();
    (x-a).cross(d).length()<1e-6 && (x-a).dot(d)>=-1e-6 && (b-x).dot(d)>=-1e-6
}

impl Cable {
    pub fn validate(&mut self,parts:&[Part])->Result<()> {
        ensure!(!self.name.is_empty() && self.name.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_'),"invalid name");
        ensure!(self.color.len()==7 && self.color.starts_with('#') && self.color[1..].bytes().all(|b|b.is_ascii_hexdigit()),"use #rrggbb");
        ensure!(self.radius>=0.2 && self.bend>self.radius && self.clearance>=0. && self.bend<1e5,"need bend > radius >= 0.2 and nonnegative clearance");
        for p in [&mut self.start,&mut self.end] {
            p.out=p.out.try_normalize().context("zero port direction")?;
            ensure!(p.lead>=0. && p.at.abs().max_element()<1e6,"invalid port");
            if let Some(name)=&p.seat {
                let matches:Vec<_>=parts.iter().filter(|o|&o.name==name).collect();
                ensure!(matches.len()==1,"seat {name} must identify one mesh node");
                let faces=&matches[0].faces;
                ensure!(faces.iter().flatten().all(|&v|(v-p.at).dot(p.out)<=0.001)
                    && faces.iter().any(|&t|gap(p.at,p.at,t)<0.001),
                    "seat {name} must touch the port and stay behind its face");
            }
        }
        for g in &mut self.guides {
            g.tangent=g.tangent.try_normalize().context("zero guide tangent")?;
            ensure!(g.half>0. && g.at.abs().max_element()<1e6,"invalid guide");
            if let Some(name)=&g.clip {
                let matches:Vec<_>=parts.iter().filter(|o|&o.name==name).collect();
                ensure!(matches.len()==1,"unknown or ambiguous clip {name}");
                let (lo,hi)=matches[0].faces.iter().map(|&t|bounds(t))
                    .reduce(|(a,b),(u,v)|(a.min(u),b.max(v))).context("empty clip")?;
                ensure!(g.at.cmpge(lo).all() && g.at.cmple(hi).all(),"guide outside clip {name}");
            }
        }
        Ok(())
    }

    // Match eval::round_corner, refusing any path Reze would tighten.
    pub fn smooth(&self,points:&[V])->Option<Route> {
        let p=clean(points);
        let a=p.first().copied()?;
        let b=*p.last()?;
        if a.distance(b)<0.01 || a.distance(self.start.at)>1e-7 || b.distance(self.end.at)>1e-7 {return None}
        let mut spine=vec![a];
        let r=self.bend;
        let mut length:f64=p.windows(2).map(|w|w[0].distance(w[1])).sum();
        for w in p.windows(3) {
            let (u,v)=(w[1]-w[0],w[2]-w[1]);
            let angle=u.normalize().dot(v.normalize()).clamp(-1.,1.).acos();
            let trim=r*(angle/2.).tan();
            if !(0.01..std::f64::consts::PI-0.01).contains(&angle) || trim>0.49899*u.length().min(v.length()){return None}
            length+=angle*r-2.*trim;
            let start=w[1]-u.normalize()*trim;
            let normal=u.cross(v).normalize();
            let center=start+normal.cross(u.normalize())*r;
            let n=steps(r,angle);
            for i in 0..=n {
                spine.push(center+glam::DQuat::from_axis_angle(normal,angle*i as f64/n as f64)*(start-center));
            }
        }
        spine.push(b);
        for (port,x) in [(&self.start,spine[1]),(&self.end,spine[spine.len()-2])] {
            let d=x-port.at;
            if d.normalize().distance(port.out)>1e-7 || d.length()+1e-7<port.lead {return None}
        }
        if spine.windows(2).any(|w|(w[0]-w[1]).abs().max_element()<0.011){return None}
        if let Some([lo,hi])=self.limits {
            if spine.iter().any(|&v|(v-self.radius).cmplt(lo).any() || (v+self.radius).cmpgt(hi).any()){return None}
        }
        let mut last=0;
        let mut prev=None;
        for g in &self.guides {
            let i=(last..spine.len()-1).find(|&i|{
                let (x,y)=(spine[i],spine[i+1]);
                (y-x).normalize().distance(g.tangent)<1e-7 &&
                [-g.half,g.half].iter().all(|&s|on_line(g.at+g.tangent*s,x,y))
                && (i!=last || prev.is_none_or(|v:V| (g.at-v).dot(g.tangent)>0.))
            })?;
            last=i;
            prev=Some(g.at);
        }
        let bends=p.len()-2;
        if self.max_length.is_some_and(|m|length>m) || self.max_bends.is_some_and(|m|bends>m){return None}
        Some(Route{name:self.name.clone(),controls:p,length,bends,min_radius:(bends>0).then_some(r),
            min_clearance:None,stability_mm:None,retained:false,spine})
    }
}
