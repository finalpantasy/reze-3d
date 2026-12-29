//! Static GLB assembly index and orthographic plate.
use anyhow::{Context,Result,ensure};
use glam::DVec3 as V;
use serde_json::{Value,json};
use std::{fs,path::PathBuf};
mod model;
mod leaders;
mod physical;
mod names;
mod plan;
mod render;
mod sheet;
use model::Part;
use plan::Step;

fn main()->Result<()>{
    let args:Vec<PathBuf>=std::env::args_os().skip(1).map(PathBuf::from).collect();
    ensure!((2..=3).contains(&args.len()),"usage: assembly-sheets INPUT.glb NEW_DIRECTORY [PLAN.json]");
    let out=&args[1];
    ensure!(!out.exists(),"choose a new directory to preserve existing results");
    let bytes=fs::read(&args[0]).context("reading GLB")?;
    let mut parts=physical::collect(model::read(&bytes)?);
    ensure!(parts.len()>1,"only one physical part after joining surface layers");
    plan::number(&mut parts);
    let request=if let Some(path)=args.get(2){
        serde_json::from_slice(&fs::read(path).context("reading sidecar")?).context("invalid plan")?
    }else{plan::Plan::default()};
    let mut plan=plan::arrange(&parts,request)?;
    let exploded=model::explode(&bytes,&parts,&plan.steps)?;
    let check=model::read(&exploded)?;
    let order=parts.iter().zip(&plan.steps).flat_map(|(p,s)|std::iter::once(p).chain(&p.layers).map(move |q|(q,s))).collect::<Vec<_>>();
    ensure!(check.len()==order.len(),"lost occurrence");
    let mut error=0_f64;
    for ((p,s),q) in order.into_iter().zip(check){
        ensure!(p.mesh==q.mesh && p.finish==q.finish,"changed design");
        for ((before,_),(after,_)) in p.tris.iter().zip(&q.tris){
            for k in 0..3{error=error.max(before[k].distance(after[k]-s.offset))}
        }
    }
    let title=args[0].file_stem().unwrap_or_default().to_string_lossy();
    let (svg,mut report)=sheet::make(&parts,&mut plan,&title,error)?;
    report["rest_pose_only"]=json!(gltf::Gltf::from_slice(&bytes)?.animations().next().is_some());
    fs::create_dir(out).context("create an unused output folder under an existing directory")?;
    let write=||->Result<()>{
        fs::write(out.join("assembled.glb"),bytes)?;
        fs::write(out.join("exploded.glb"),exploded)?;
        fs::write(out.join("plan.json"),serde_json::to_vec_pretty(&plan)?)?;
        fs::write(out.join("parts.json"),serde_json::to_vec_pretty(&report)?)?;
        fs::write(out.join("sheet.svg"),svg)?;
        Ok(())
    };
    write().context("incomplete export, check free space and use another folder")?;
    println!("{}: {}/{} visible, {} pointers, {} crossings, inset {}, reverse error {error:.3e} m",
        out.display(),report["visible"],parts.len(),report["pointers"],report["crossings"],report["requires_inset"]);
    Ok(())
}
