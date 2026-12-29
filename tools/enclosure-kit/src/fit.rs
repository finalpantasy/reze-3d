//! Assembly probes distinct from the panel stock checks.
use crate::{layout::{Spec,Cut},inspect::Mesh,Result};
use std::fmt::Write;

pub fn verify(s:&Spec,cuts:&[Cut],all:&[Mesh])->Result<String>{
    let mut note=String::new();
    let part=|name:&str|all.iter().find(|m|m.name==name).ok_or_else(||format!("missing {name}"));
    let seat=s.body[2]+s.seal;
    let top=seat+s.lid;
    for f in &s.devices{
        let r=f.bore/2.;
        for (prefix,radius) in [("Barrel",r-0.25),("Bezel",r+3.),("Boot",r+1.6),("Button",r-0.4)]{
            let m=part(&format!("{prefix}_{}",f.id))?;
            let [a,b]=m.bounds();
            for (axis,center) in [(0,f.x),(2,f.z)]{
                if (a[axis]-center+radius).abs()>0.035 || (b[axis]-center-radius).abs()>0.035{
                    return Err(format!("{} axis {axis} extents {}..{} expected {center} +/- {radius} mm",m.name,a[axis],b[axis]).into())
                }
            }
        }
        if !f.label.is_empty(){
            let m=part(&format!("Legend_{}",f.id))?;
            let [lo,hi]=m.bounds();
            let center=f.z-r-9.;
            if lo[0]<f.x-f.label.len() as f64*2.2 || hi[0]>f.x+f.label.len() as f64*2.2 ||
                lo[2]<center-2. || hi[2]>center+2.{
                return Err(format!("{} font outside reserved {} x 4 mm, actual {:.3} x {:.3} mm",m.name,
                    f.label.len() as f64*4.4,hi[0]-lo[0],hi[2]-lo[2]).into())
            }
        }
        if f.dial{
            let [lo,hi]=part(&format!("Index_{}",f.id))?.bounds();
            if (lo[1]-top-13.2).abs()>0.035 || hi[2]>f.z || lo[2]<f.z-r+1.3 {
                return Err(format!("{} dial index outside bearing face",f.id).into())
            }
        }
        writeln!(note,"{} barrel clearance 0.250 radial, bezel land 3.000, depth {:.3}",f.id,f.depth)?;
    }
    for c in cuts {
        if c.id.starts_with("fix_"){
            let screw=part(&format!("Screw_{}",c.id))?;
            let [lo,hi]=screw.bounds();
            if (lo[1]-seat+8.).abs()>0.035 || (hi[1]-top-s.bolt).abs()>0.035 {
                return Err(format!("{} length or seating differs from M{} x {}",screw.name,s.bolt,s.lid+8.).into())
            }
            let bottom=lo[1]-s.wall-2.;
            if bottom<0.49 {return Err(format!("{} pilot bottom reserve {bottom:.3} < 0.5 mm",c.id).into())}
            let head=(hi[0]-lo[0]-c.w)/2.;
            if head<0.35 {return Err(format!("{} head land {head:.3} < 0.35 mm",c.id).into())}
            writeln!(note,"{} head land {head:.3}, pilot bottom reserve {bottom:.3}",c.id)?;
        }
        if c.slot || c.floor {
            for m in all {
                if m.name=="Shell" || m.name=="Lid" {continue}
                let [a,b]=m.bounds();
                if a[0]>c.x+c.w/2. || b[0]<c.x-c.w/2. || a[2]>c.z+c.h/2. || b[2]<c.z-c.h/2. {continue}
                for i in [-0.45,0.,0.45]{
                    let p=[c.x+c.w*i,0.,c.z];
                    if !m.hits(1,p).is_empty(){return Err(format!("{} blocked by {}",c.id,m.name).into())}
                }
            }
        }
    }
    Ok(note)
}

pub fn joints(s:&Spec,cuts:&[Cut])->String {
    let mut rules=String::new();
    let mut touch=|a:&str,b:&str|writeln!(rules,"{a}_paint touches {b}_paint 0.05").unwrap();
    touch("Seal","Shell");
    touch("Seal","Lid");
    touch("Lip","Lid");
    for c in cuts.iter().filter(|c|c.id.starts_with("fix_")){
        let boss=format!("Boss_{}",c.id);
        touch(&boss,"Shell");
        touch(&boss,"Lid");
        touch(&format!("Screw_{}",c.id),"Lid");
    }
    for f in &s.devices {
        let id=&f.id;
        let bezel=format!("Bezel_{id}");
        let boot=format!("Boot_{id}");
        let cap=format!("Button_{id}");
        touch(&bezel,"Lid");
        touch(&format!("Barrel_{id}"),&bezel);
        touch(&boot,&bezel);
        touch(&cap,&boot);
        if !f.label.is_empty(){touch(&format!("Legend_{id}"),"Lid")}
        if f.dial {touch(&format!("Index_{id}"),&cap)}
    }
    rules
}
