use super::*;
use glam::DVec3 as V;
use cable_router::{geometry::*,route::*};
use std::collections::BTreeMap;
use std::process::Command;

fn source(cables:&[Cable],routes:&[Route])->String {
    let mut s=format!("detail {DETAIL}mm\npart chassis = import(\"assembly.glb\")\n");
    for (c,r) in cables.iter().zip(routes) {
        for g in &c.guides {
            s+=&format!("# guide {} at {} mm\n",g.clip.as_deref().unwrap_or("pass-through"),g.at);
        }
        s+=&format!("part wire_{} = tube({}mm,{}mm",c.name,c.radius,c.bend);
        for v in &r.controls {
            s+=&format!(",{:.8}mm,{:.8}mm,{:.8}mm",v.x,v.y,v.z);
        }
        s+=&format!(") |> paint(\"{}\",0.42)\n",c.color);
    }
    s
}

type Key=[[i64;3];3];
fn key(t:Tri)->Key {
    let mut k=t.map(|v|v.to_array().map(|x|(x*1000.).round() as i64));
    k.sort();
    k
}

// Recover actual assembly triangles in the original node groups, even though
// Reze flattens the imported scene. Refuse missing or unexpected geometry.
fn match_parts(parts:&[Part],raw:&[Part])->Result<Vec<Part>> {
    let mut map:BTreeMap<Key,Vec<Tri>>=BTreeMap::new();
    for t in raw.iter().filter(|p|p.name.starts_with("chassis_")).flat_map(|p|&p.faces) {
        map.entry(key(*t)).or_default().push(*t);
    }
    let mut result=vec![];
    for p in parts {
        let mut faces=vec![];
        for &t in &p.faces {
            faces.push(map.get_mut(&key(t)).and_then(Vec::pop).context("assembly geometry changed during import")?);
        }
        result.push(Part{name:p.name.clone(),faces});
    }
    ensure!(map.values().all(Vec::is_empty),"extra imported faces");
    Ok(result)
}

fn rings(c:&Cable,r:&Route,part:&Part)->Result<()> {
    let sides=steps(c.radius,std::f64::consts::TAU).clamp(6,512);
    let n=r.spine.len();
    ensure!(part.faces.len()==2*sides*n,"unexpected sweep topology: {} faces vs {}",part.faces.len(),2*sides*n);
    let mut rings=vec![Vec::<V>::new();n];
    let mut caps=[false;2];
    for &v in part.faces.iter().flatten() {
        if let Some([lo,hi])=c.limits {
            ensure!(v.cmpge(lo).all() && v.cmple(hi).all(),"export exceeds envelope");
        }
        if v.distance(r.spine[0])<0.001 {caps[0]=true;continue}
        if v.distance(r.spine[n-1])<0.001 {caps[1]=true;continue}
        let i=(0..n).find(|&i|{
            let delta=v-r.spine[i];
            let axis=(r.spine[(i+1).min(n-1)]-r.spine[i.saturating_sub(1)]).normalize();
            (delta.length()-c.radius).abs()<0.001 && axis.dot(delta).abs()<0.002
        }).context("vertex outside predicted rings")?;
        if !rings[i].iter().any(|q|v.distance(*q)<0.0001) {rings[i].push(v)}
    }
    ensure!(caps==[true,true],"missing cap");
    for (i,vs) in rings.iter().enumerate() {
        ensure!(vs.len()==sides && (vs.iter().sum::<V>()/sides as f64).distance(r.spine[i])<0.001,
            "ring {i} differs from planned center or side count");
    }
    Ok(())
}

fn measure(c:&Cable,wire:&Part,p:&Part,allow_seat:bool)->f64 {
    let index=cable_router::index::Index::new(&p.faces);
    let mut best=f64::INFINITY;
    for &a in &wire.faces {
        // A designated seat is wholly behind the terminal plane. Only the
        // cap and first straight strip can touch it. Never waive another node.
        if allow_seat && [&c.start,&c.end].iter().any(|port|
            port.seat.as_ref()==Some(&p.name) && a.iter().any(|v|v.distance(port.at)<=c.radius+0.001
                && (*v-port.at).dot(port.out).abs()<0.001)) {continue}
        best=index.surface(a,best);
    }
    best
}

pub fn build(dir:&Path,parts:&[Part],cables:&[Cable],routes:&mut [Route])->Result<()> {
    fs::write(dir.join("harness.rz"),source(cables,routes))?;
    let exe=std::env::var_os("REZE_EXE").unwrap_or_else(||"reze".into());
    let output=Command::new(exe).current_dir(dir)
        .args(["make","harness.rz","-o","harness.glb"]).output().context("set REZE_EXE to an absolute Reze executable")?;
    ensure!(output.status.success(),"Reze rejected export: {}",String::from_utf8_lossy(&output.stderr));
    let raw=read(&dir.join("harness.glb"))?;
    let actual=match_parts(parts,&raw)?;
    let wires:Vec<_>=cables.iter().map(|c|raw.iter().find(|p|p.name==format!("wire_{}_paint",c.name)).context("missing wire mesh")).collect::<Result<_>>()?;
    ensure!(raw.iter().filter(|p|!p.name.starts_with("chassis_")).count()==wires.len(),"extra wire mesh");
    for (i,c) in cables.iter().enumerate() {
        rings(c,&routes[i],wires[i]).with_context(||c.name.clone())?;
        let mut nearest=f64::INFINITY;
        for part in &actual {
            let gap=measure(c,wires[i],part,true);
            ensure!(gap>0.00001 && gap>=c.clearance,"{} vs {}: exported gap {} mm",c.name,part.name,gap);
            nearest=nearest.min(gap);
        }
        for j in 0..i {
            let gap=measure(c,wires[i],wires[j],false);
            ensure!(gap>0.00001 && gap>=c.clearance.max(cables[j].clearance),"exported cables conflict");
            nearest=nearest.min(gap);
            routes[j].min_clearance=Some(routes[j].min_clearance.unwrap_or(f64::INFINITY).min(gap));
        }
        routes[i].min_clearance=nearest.is_finite().then_some(nearest);
    }
    fs::write(dir.join("reze.json"),output.stdout)?;
    Ok(())
}
