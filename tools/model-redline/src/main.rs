use anyhow::{ensure,Context,Result};
use glam::DVec3 as V;
use serde_json::{Value,json};
use model_redline::scene::{Part,read};
use std::{fs,path::Path};
use compare::{compare,Row};
use draw::Camera;

mod compare;
mod draw;
mod report;
mod patches;
mod publish;
mod measure;

fn size(parts:&[Part])->V{
    if parts.is_empty(){return V::ZERO}
    let mut lo=V::splat(f64::INFINITY);
    let mut hi=-lo;
    for p in parts{
        lo=lo.min(p.center-p.size*0.5);
        hi=hi.max(p.center+p.size*0.5);
    }
    hi-lo
}

fn run(a:&Path,b:&Path,out:&Path)->Result<()>{
    let start=std::time::Instant::now();
    let load=|file:&Path|read(&fs::read(file)?).with_context(||file.display().to_string());
    let (old,new)=(load(a)?,load(b)?);
    let mut rows=compare(&old,&new)?;
    let mut data=json!({"schema":"model-redline/1","world":"original","unit":"mm","tolerance_mm":0.0001,
        "old_size_mm":size(&old),"new_size_mm":size(&new),
        "old_file":a.file_name().unwrap_or_default().to_string_lossy(),"new_file":b.file_name().unwrap_or_default().to_string_lossy()});
    let (html,sheet)=report::render(&mut rows,&mut data)?;
    publish::publish(out,a,b,[("report.json",serde_json::to_string_pretty(&data)?),("sheet.svg",sheet),("index.html",html)])?;
    println!("{} rows, {} flagged, {} ambiguous, {} ms",rows.len(),rows.iter().filter(|r|r.label!="unchanged").count(),rows.iter().filter(|r|r.label.contains("ambiguous")).count(),start.elapsed().as_millis());
    Ok(())
}

fn main()->Result<()>{
    let args:Vec<_>=std::env::args_os().skip(1).collect();
    ensure!(args.len()==3,"usage: model-redline OLD.glb NEW.glb OUTPUT_DIRECTORY");
    run(args[0].as_ref(),args[1].as_ref(),args[2].as_ref())
}

#[cfg(test)]
mod tests;
