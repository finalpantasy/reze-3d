use anyhow::{bail,ensure,Context,Result};
use cable_router::{geometry,route::{Cable,Route},search::World};
use serde::{Deserialize,Serialize};
use std::{fs,path::{Path,PathBuf},time::Instant};
mod export;
mod memory;
mod comparison;

#[derive(Serialize,Deserialize)]
struct Report {
    usable:bool,
    elapsed_ms:f64,
    peak_kib:Option<usize>,
    routes:Vec<Route>,
    #[serde(default)] changes:Vec<comparison::Change>,
    error:Option<String>,
}

fn solve(args:&[PathBuf],stage:&Path)->Result<(Vec<Route>,Vec<comparison::Change>)> {
    fs::copy(&args[0],stage.join("assembly.glb"))?;
    let parts=geometry::read(&stage.join("assembly.glb"))?;
    let mut cables:Vec<Cable>=serde_json::from_slice(&fs::read(&args[1])?)?;
    ensure!(!cables.is_empty(),"empty harness");
    let mut names=std::collections::HashSet::new();
    for c in &mut cables {
        ensure!(names.insert(c.name.clone()),"duplicate cable {}",c.name);
        c.validate(&parts).with_context(||c.name.clone())?;
    }
    let old=if let Some(p)=args.get(3) {
        let report:Report=serde_json::from_slice(&fs::read(p)?)?;
        ensure!(report.usable,"previous report is a refusal");
        report.routes
    } else {vec![]};
    let previous=|c:&Cable|old.iter().find(|r|r.name==c.name);
    let mut order:Vec<_>=cables.iter().collect();
    // Reserve still-valid old paths before routing the edited connection.
    order.sort_by_key(|c|previous(c).and_then(|o|c.smooth(&o.controls)).is_none());
    let mut world=World{parts:&parts,placed:vec![]};
    for c in order {
        let r=world.solve(c,previous(c)).with_context(||c.name.clone())?;
        world.placed.push((c,r));
    }
    let mut routes:Vec<_>=cables.iter().map(|c|world.placed.iter().find(|(p,_)|p.name==c.name).unwrap().1.clone()).collect();
    export::build(stage,&parts,&cables,&mut routes)?;
    let changes=comparison::changes(&old,&routes);
    Ok((routes,changes))
}

fn main()->Result<()> {
    let start=Instant::now();
    let args:Vec<PathBuf>=std::env::args_os().skip(1).map(PathBuf::from).collect();
    ensure!((3..=4).contains(&args.len()),"cable-router ASSEMBLY.glb CABLES.json NEW_DIRECTORY [previous/report.json]");
    let dest=&args[2];
    ensure!(!dest.try_exists()?,"choose a new directory to preserve previous results");
    let stage=dest.with_file_name(format!(".routing-{}",std::process::id()));
    fs::create_dir(&stage)?;
    let result=std::panic::catch_unwind(||solve(&args,&stage)).unwrap_or_else(|_|Err(anyhow::anyhow!("reader or solver failed")));
    let error=result.as_ref().err().map(|e|format!("{e:#}"));
    let (routes,changes)=result.unwrap_or_default();
    let report=Report{peak_kib:memory::peak_kib(),usable:error.is_none(),
        elapsed_ms:start.elapsed().as_secs_f64()*1000.,error,routes,changes};
    if !report.usable {
        for name in ["harness.glb","assembly.glb","harness.rz","reze.json"] {
            let path=stage.join(name);
            if path.exists(){fs::remove_file(path)?}
        }
    }
    fs::write(stage.join("report.json"),serde_json::to_vec_pretty(&report)?)?;
    fs::rename(&stage,dest)?;
    if let Some(e)=report.error {bail!("{e}")}
    println!("Verified {} cables in {:.1} ms: {}",report.routes.len(),report.elapsed_ms,dest.display());
    Ok(())
}
