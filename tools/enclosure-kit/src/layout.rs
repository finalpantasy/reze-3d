use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize,Clone,Debug)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub body:[f64;3], pub wall:f64, pub radius:f64, pub lid:f64,
    pub lip:f64, pub gap:f64, pub seal:f64, pub web:f64,
    pub bolt:f64, pub inset:f64, pub side:String,
    pub colors:[String;4],
    pub search:Option<crate::solve::Search>,
    #[serde(default)] pub devices:Vec<Device>,
    #[serde(default)] pub vents:Vec<Vent>,
    #[serde(default)] pub keep:Vec<[f64;5]>,
    #[serde(default)] pub mounts:Vec<[f64;3]>,
}

#[derive(Deserialize,Clone,Debug)]
#[serde(deny_unknown_fields)]
pub struct Device {
    pub id:String, pub x:f64, pub z:f64, pub bore:f64, pub depth:f64,
    pub label:String, pub color:String,
    #[serde(default)] pub dial:bool,
}

#[derive(Deserialize,Clone,Debug)]
#[serde(deny_unknown_fields)]
pub struct Vent {
    pub id:String, pub x:f64, pub z:f64, pub count:usize,
    pub length:f64, pub width:f64, pub pitch:f64,
}

#[derive(Debug,Clone)]
pub struct Cut {
    pub id:String, pub x:f64, pub z:f64, pub w:f64, pub h:f64,
    pub floor:bool, pub slot:bool,
}

struct Space {
    id:String, x:f64, z:f64, a:f64, b:f64, low:f64, high:f64,
}

fn range(name:&str,v:f64,min:f64,max:f64)->Result<(),String>{
    if v.is_finite() && v>=min && v<=max {Ok(())}
    else {Err(format!("{name} {v} outside {min:.3}..{max:.3} mm"))}
}
fn color(s:&str)->bool {s.len()==6 && s.bytes().all(|c|c.is_ascii_hexdigit())}

impl Spec {
    pub fn layout(&self)->Result<Vec<Cut>,String>{
        let [w,d,h]=self.body;
        for (key,v,min,max) in [
            ("width",w,50.,600.),("depth",d,50.,500.),("height",h,16.,150.),
            ("wall",self.wall,2.,8.),("lid",self.lid,2.,8.),("seal",self.seal,0.5,2.),
            ("web",self.web,1.,6.),("lip",self.lip,self.seal+0.8,h/3.),
            ("gap",self.gap,0.2,1.),("bolt",self.bolt,3.,6.),
            ("radius",self.radius,self.wall+self.gap+2.5,w.min(d)/2.-1.),
            ("inset",self.inset,1.,w.min(d)/2.-self.bolt*1.6-self.web/2.),
        ] {range(key,v,min,max)?;}
        if !self.colors.iter().all(|s|color(s)){return Err("four RRGGBB colors required".into())}
        range("pilot stock",h+self.seal-self.wall,10.5,150.)?;
        let mut cuts=vec![];
        let mut used:Vec<Space>=vec![];
        let mut ids=HashSet::new();
        let seat=h+self.seal;
        let top=seat+self.lid;
        let edge=self.wall+self.gap+1.5;
        let mut reserve=|id:String,x:f64,z:f64,a:f64,b:f64,low:f64,high:f64| {
            if !x.is_finite() || !z.is_finite(){return Err(format!("{id}: nonfinite center"))}
            let dx=(x.abs()+a-w/2.+self.radius).max(0.);
            let dz=(z.abs()+b-d/2.+self.radius).max(0.);
            let left=self.radius-dx.hypot(dz)-edge;
            if left+1e-8<self.web {
                return Err(format!("{id} at {x},{z} footprint {} x {}: lip/seal clearance {left:.3} < {} mm on {w} x {d}",2.*a,2.*b,self.web));
            }
            for other in &used {
                if low>=other.high || high<=other.low {continue}
                let gap=((x-other.x).abs()-a-other.a).max((z-other.z).abs()-b-other.b);
                if gap+1e-8<self.web {
                    return Err(format!("{id} vs {}: clearance {gap:.3} < {} mm",other.id,self.web))
                }
            }
            used.push(Space{id,x,z,a,b,low,high});
            Ok(())
        };
        let u=w/2.-self.inset;
        let v=d/2.-self.inset;
        let mut screws=vec![("nw",-u,-v),("ne",u,-v),("sw",-u,v),("se",u,v)];
        match self.side.as_str(){
            "corners"=>(),
            "x"=>screws.extend([("west",-u,0.),("east",u,0.)]),
            "z"=>screws.extend([("north",0.,-v),("south",0.,v)]),
            _=>return Err("side must be corners, x or z".into())
        }
        for (name,x,z) in screws {
            let id=format!("fix_{name}");
            let tool=self.bolt*1.6;
            reserve(id.clone(),x,z,tool,tool,0.,top+20.)?;
            cuts.push(Cut{id,x,z,w:self.bolt+0.6,h:self.bolt+0.6,floor:false,slot:false});
        }
        for (i,&[x,z,a,b,y]) in self.keep.iter().enumerate(){
            range("keep width",a,0.1,w)?;
            range("keep depth",b,0.1,d)?;
            range("keep height",y,0.1,seat-self.wall-self.web)?;
            reserve(format!("keep_{i}"),x,z,a/2.,b/2.,self.wall,self.wall+y+self.web)?;
        }
        for (i,&[x,z,bore]) in self.mounts.iter().enumerate(){
            range("mount diameter",bore,2.,15.)?;
            let id=format!("mount_{i}");
            reserve(id.clone(),x,z,bore,bore,0.,top+20.)?;
            cuts.push(Cut{id,x,z,w:bore,h:bore,floor:true,slot:false});
        }
        let mut unique=|id:&str| {
            if id.is_empty() || id.len()>24 || !id.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_') || !ids.insert(id.to_string()){
                return Err(format!("invalid or duplicate feature id {id:?}"))
            }
            Ok(())
        };
        for f in &self.devices {
            unique(&f.id)?;
            range("switch bore",f.bore,8.,60.)?;
            range("switch penetration",f.depth,2.,seat-self.wall-self.web)?;
            if (!f.label.is_empty() && f.label.trim().is_empty()) || !color(&f.color) || f.label.len()>12 || !f.label.bytes().all(|b|b.is_ascii_uppercase()||b.is_ascii_digit()||b==b' '){
                return Err(format!("{}: RRGGBB and up to 12 uppercase letters/digits required",f.id))
            }
            let r=f.bore/2.+3.;
            reserve(f.id.clone(),f.x,f.z,r,r,seat-f.depth,top+15.)?;
            if !f.label.is_empty(){
                reserve(format!("legend_{}",f.id),f.x,f.z-r-6.,f.label.len() as f64*2.2,2.,top,top+0.2)?;
            }
            cuts.push(Cut{id:format!("port_{}",f.id),x:f.x,z:f.z,w:f.bore,h:f.bore,floor:false,slot:false});
        }
        for f in &self.vents {
            unique(&f.id)?;
            range("vent width",f.width,2.,15.)?;
            range("vent length",f.length,f.width+1.,w)?;
            range("vent pitch",f.pitch,f.width+self.web,d)?;
            if !(1..=48).contains(&f.count){return Err(format!("vent count {} outside 1..48",f.count))}
            for i in 0..f.count {
                let id=format!("vent_{}_{i}",f.id);
                let z=f.z+(i as f64-(f.count-1) as f64/2.)*f.pitch;
                reserve(id.clone(),f.x,z,f.length/2.,f.width/2.,seat-self.web,top)?;
                cuts.push(Cut{id,x:f.x,z,w:f.length,h:f.width,floor:false,slot:true});
            }
        }
        Ok(cuts)
    }
}
