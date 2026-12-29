mod model;
mod check;
mod sweep;
mod span;
mod diagnostic;
use anyhow::{Context,Result,ensure,bail};
use glam::DVec3 as V;
use serde::{Serialize,Deserialize};
use std::{fs,path::{Path,PathBuf}};
type Tri=[V;3];

#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Contact {
    moving:String, fixed:String, moving_faces:Vec<usize>, fixed_faces:Vec<usize>
}
#[derive(Serialize,Deserialize)]
#[serde(deny_unknown_fields)]
struct Plan {
    assembly:PathBuf,
    separate:Option<PathBuf>,
    moving:Vec<String>,
    from_mm:V,
    via_mm:Option<V>,
    clearance_mm:f64,
    tolerance_mm:f64,
    budget:u64,
    #[serde(default)] contact:Vec<Contact>,
}
const HELP:&str="insertion-path list ASSEMBLY.glb
insertion-path faces ASSEMBLY.glb a/5/1
insertion-path check ASSEMBLY.glb NEW_DIR --move a/5/0,a/5/1 --from 0,-40,0 [--via 0,-20,0] [--clearance 0.1]
insertion-path check ASSEMBLY.glb NEW_DIR --pin PART.glb --from 0,-60,0
insertion-path replay PLAN.json NEW_DIR
Offsets in world mm from authored seat. Options: --tolerance 0.001 --budget 20000000 --contact JSON_ARRAY
Exit 0 clear, 1 blocked, 2 unresolved or invalid. Opposite direction assessed separately.";
fn vector(s:&str)->Result<V>{
    let v=s.split(',').map(str::parse).collect::<Result<Vec<f64>,_>>()?;
    ensure!(v.len()==3,"expected x,y,z");
    Ok(V::from_slice(&v))
}
fn parse(args:&[String])->Result<Plan>{
    let mut p=Plan{assembly:PathBuf::from(&args[1]),separate:None,moving:vec![],from_mm:V::ZERO,
        via_mm:None,clearance_mm:0.,tolerance_mm:0.001,budget:20_000_000,contact:vec![]};
    for opt in args[3..].chunks(2){
        let value=opt.get(1).context("missing option value")?;
        match opt[0].as_str(){
            "--move"=>p.moving=value.split(',').map(String::from).collect(),
            "--pin"=>p.separate=Some(value.into()),
            "--from"=>p.from_mm=vector(value)?,
            "--via"=>p.via_mm=Some(vector(value)?),
            "--clearance"=>p.clearance_mm=value.parse()?,
            "--tolerance"=>p.tolerance_mm=value.parse()?,
            "--budget"=>p.budget=value.parse()?,
            "--contact"=>p.contact=serde_json::from_str(value)?,
            k=>bail!("unknown option {k}")
        }
    }
    Ok(p)
}
fn relative(path:&Path,base:&Path)->Result<PathBuf>{
    let path=path.canonicalize()?;
    for (n,ancestor) in base.ancestors().enumerate(){
        if let Ok(tail)=path.strip_prefix(ancestor){
            let mut result=PathBuf::new();
            for _ in 0..n {result.push("..")}
            return Ok(result.join(tail))
        }
    }
    Ok(path)
}
fn main()->std::process::ExitCode{
    match execute(){
        Ok(n)=>n.into(),
        Err(e)=>{eprintln!("Cannot review: {e:#}");2.into()}
    }
}
fn execute()->Result<u8>{
    let args:Vec<_>=std::env::args().skip(1).collect();
    match args.first().map(String::as_str){
        None|Some("--help")=>{println!("{HELP}");return Ok(0)}
        Some("faces") if args.len()==3=>{
            let prefix=if args[2].starts_with("p/") {"p"} else {"a"};
            let parts=model::read(Path::new(&args[1]),prefix)?;
            let p=parts.iter().find(|p|p.id==args[2]).context("unknown occurrence. Run list")?;
            for (i,t) in p.tris.iter().enumerate(){
                let n=(t[1]-t[0]).cross(t[2]-t[0]).normalize_or_zero();
                println!("{}",serde_json::json!({"triangle":i,"vertices_mm":t,"normal":n}));
            }
            return Ok(0)
        }
        Some("list") if args.len()==2=>{
            for p in model::read(Path::new(&args[1]),"a")? {
                println!("{}\t{}\t{} triangles\t{}",p.id,p.name,p.tris.len(),p.issue.as_deref().unwrap_or("closed"));
            }
            return Ok(0)
        }
        Some("check") if args.len()>=3=>(),
        Some("replay") if args.len()==3=>(),
        _=>bail!("{HELP}")
    }
    let mut plan=if args[0]=="check" {parse(&args)?} else {
        let file=Path::new(&args[1]);
        let mut p:Plan=serde_json::from_slice(&fs::read(file)?)?;
        let dir=file.parent().unwrap();
        p.assembly=dir.join(p.assembly);
        p.separate=p.separate.map(|s|dir.join(s));
        p
    };
    let output=Path::new(&args[2]);
    ensure!(!output.exists(),"choose a new output directory to preserve previous evidence");
    ensure!((0.0..=1e6).contains(&plan.clearance_mm) && (1e-7..=1e6).contains(&plan.tolerance_mm),"invalid clearance or tolerance");
    let mut path=vec![plan.from_mm];
    path.extend(plan.via_mm);
    path.push(V::ZERO);
    ensure!(plan.from_mm!=V::ZERO && path.iter().all(|v|v.is_finite()&&v.abs().max_element()<=1e6)
        && path.windows(2).all(|w|w[0].distance(w[1])>1e-7),"provide distinct, finite --from and optional --via offsets");
    let all=model::read(&plan.assembly,"a")?;
    let (movers,fixed)=if let Some(pin)=&plan.separate {
        ensure!(plan.moving.is_empty(),"choose --pin or --move");
        (model::read(pin,"p")?,all)
    }else{
        let (m,f):(Vec<_>,Vec<_>)=all.into_iter().partition(|p|plan.moving.contains(&p.id));
        ensure!(plan.moving.len()==m.len() && plan.moving.iter().all(|id|m.iter().any(|p|p.id==*id)),"unknown or repeated occurrence. Run list");
        (m,f)
    };
    ensure!(!movers.is_empty()&&!fixed.is_empty(),"need both moving and fixed occurrences. Run list");
    for c in &plan.contact {
        ensure!(plan.clearance_mm==0.,"end contact requires zero clearance");
        for (parts,id,faces) in [(&movers,&c.moving,&c.moving_faces),(&fixed,&c.fixed,&c.fixed_faces)]{
            ensure!(parts.iter().any(|p|p.id==*id && !faces.is_empty() && faces.iter().all(|&i|i<p.tris.len())),
                "unknown contact occurrence or face for {id}");
        }
    }
    let mut routes=vec![check::run(&plan,&movers,&fixed,path)];
    if plan.via_mm.is_none(){
        routes.push(check::run(&plan,&movers,&fixed,vec![-plan.from_mm,V::ZERO]));
    }
    let mut rank:Vec<_>=(0..routes.len()).collect();
    // For equal classes prefer more margin, then more travel before impact.
    let score=|i:usize|{
        let r=&routes[i];
        match r.status {
            "clear"=>(2,r.clearance_bounds_mm.unwrap()[0]),
            "unresolved"=>(1,0.),
            _=>(0,r.first_block_mm.unwrap()[0])
        }
    };
    rank.sort_by(|&a,&b|score(b).partial_cmp(&score(a)).unwrap());
    let primary=&routes[0];
    let result=serde_json::json!({"routes":routes,"rank":rank});
    fs::create_dir(output)?;
    let root=output.canonicalize()?;
    plan.assembly=relative(&plan.assembly,&root)?;
    plan.separate=plan.separate.map(|p|relative(&p,&root)).transpose()?;
    fs::write(output.join("plan.json"),serde_json::to_vec_pretty(&plan)?)?;
    fs::write(output.join("result.json"),serde_json::to_vec_pretty(&result)?)?;
    let labels:Vec<_>=routes.iter().map(|r|diagnostic::gap_labels(r.clearance_bounds_mm,plan.clearance_mm)).collect();
    let data=serde_json::json!({"reviews":result,"plan":plan,"moving":movers,"fixed":fixed,"labels":labels});
    fs::write(output.join("index.html"),include_str!("report.html").replace("__DATA__",&data.to_string().replace('<',"\\u003c")))?;
    for &i in &rank {
        let r=&routes[i];
        let name=if i==0 {"requested"}else{"opposite"};
        println!("{name} · {} · {} · {} / {} pairs",r.status,r.reason,r.checked_pairs,r.total_pairs);
        if let Some([lo,hi])=r.first_block_mm {
            println!("  first obstruction {lo:.6}..{hi:.6} mm");
            if let Some([a,b])=r.release_mm {
                println!("  release {a:.6}..{b:.6} mm");
            } else {println!("  release: {}",r.release_status)}
        }
        if let Some(d)=r.unresolved_pair.as_ref().filter(|_|r.status=="unresolved"){
            println!("  uncertain from {:.9} mm: {} #{} → {} #{} · gap {:.6e}..{:.6e} mm",
                d.from_mm,d.moving_id,d.pair.faces[0],d.fixed_id,d.pair.faces[1],d.lower_mm,d.upper_mm);
            println!("  {}",d.explanation);
        } else if let Some(p)=r.blocker.as_ref().or(r.closest.as_ref()){
            println!("  {} #{} → {} #{}",p.moving,p.faces[0],p.obstacle,p.faces[1]);
        }
    }
    println!("{}",output.join("index.html").display());
    Ok(match primary.status {"clear"=>0,"blocked"=>1,_=>2})
}

#[cfg(test)] mod tests;
#[cfg(test)] mod accuracy;
