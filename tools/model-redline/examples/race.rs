//! Independent check for stable-order race exports only.
//! No model-redline reader, matching, geometry routines or fixture name rules.
use anyhow::{ensure,Context,Result};
use glam::DVec3 as V;
use serde_json::{json,Value};
use std::{fs,path::Path,process::Command,time::Instant};

struct Sample{
    key:Vec<usize>,
    pts:Vec<V>,
    material:Value,
}

fn snapshot(path:&Path)->Result<Vec<Sample>>{
    let file=fs::read(path)?;
    let u32_at=|i:usize|u32::from_le_bytes(file[i..i+4].try_into().unwrap()) as usize;
    let end=20+u32_at(12);
    let doc:Value=serde_json::from_slice(&file[20..end])?;
    let bin=&file[end+8..];
    let mut out=vec![];
    let mut todo=vec![];
    for i in doc["scenes"][doc["scene"].as_u64().unwrap_or(0) as usize]["nodes"].as_array().unwrap(){
        todo.push((vec![i.as_u64().unwrap() as usize],V::ZERO));
    }
    while let Some((key,t))=todo.pop(){
        let node=&doc["nodes"][*key.last().unwrap()];
        ensure!(node["matrix"].is_null() && (node["scale"].is_null() || serde_json::from_value::<V>(node["scale"].clone())?==V::ONE)
            && (node["rotation"].is_null() || node["rotation"][3].as_f64().unwrap().abs()==1.),"oracle requires translation only");
        let t=t+serde_json::from_value::<V>(node["translation"].clone()).unwrap_or_default();
        for i in node["children"].as_array().into_iter().flatten(){
            let mut p=key.clone();p.push(i.as_u64().unwrap() as usize);todo.push((p,t));
        }
        let Some(m)=node["mesh"].as_u64() else {continue};
        for (index,p) in doc["meshes"][m as usize]["primitives"].as_array().unwrap().iter().enumerate(){
            let mut key=key.clone();key.push(index);
            let a=&doc["accessors"][p["attributes"]["POSITION"].as_u64().unwrap() as usize];
            ensure!(a["componentType"]==5126 && a["type"]=="VEC3");
            let view=&doc["bufferViews"][a["bufferView"].as_u64().unwrap() as usize];
            let start=(view["byteOffset"].as_u64().unwrap_or(0)+a["byteOffset"].as_u64().unwrap_or(0)) as usize;
            let stride=view["byteStride"].as_u64().unwrap_or(12) as usize;
            let mut pts=vec![];
            for i in 0..a["count"].as_u64().unwrap() as usize{
                let x=start+i*stride;
                let read=|j:usize|f32::from_le_bytes(bin[x+j..x+j+4].try_into().unwrap()) as f64;
                pts.push((V::new(read(0),read(4),read(8))+t)*1000.);
            }
            let mut material=doc["materials"][p["material"].as_u64().unwrap() as usize].clone();
            material.as_object_mut().unwrap().remove("name");
            out.push(Sample{key,pts,material})
        }
    }
    Ok(out)
}

fn main()->Result<()>{
    let args=std::env::args_os().skip(1).collect::<Vec<_>>();
    ensure!(args.len()==3,"race EXE RACE_DIR OUTPUT_ROOT");
    let root=Path::new(&args[2]);
    let mut results=vec![];
    let mut errors=0;
    for entry in fs::read_dir(&args[1])?{
        let entry=entry?;
        let dir=entry.path().join("timed");
        let (a,b)=(dir.join("cold.glb"),dir.join("color.glb"));
        if !a.exists() || !b.exists(){continue}
        let out=root.join(entry.file_name());
        let begin=Instant::now();
        ensure!(Command::new(&args[0]).args([&a,&b,&out]).status()?.success(),"CLI failure");
        let ms=begin.elapsed().as_millis();
        let v:Value=serde_json::from_slice(&fs::read(out.join("report.json"))?)?;
        let rows=v["occurrences"].as_array().context("occurrences")?;
        let (x,y)=(snapshot(&a)?,snapshot(&b)?);
        ensure!(x.len()==rows.len() && x.len()==y.len(),"count");
        let (mut fp,mut missed,mut ties,mut moved,mut finish)=(0,0,0,0,0);
        let (mut lo,mut hi)=(V::splat(f64::INFINITY),V::splat(f64::NEG_INFINITY));
        let mut worst:f64=0.;
        for (u,w) in x.iter().zip(y){
            ensure!(u.key==w.key && u.pts.len()==w.pts.len(),"unstable ordering");
            let r=rows.iter().find(|r|{
                let mut k:Vec<usize>=serde_json::from_value(r["old"]["path"].clone()).unwrap();
                k.push(r["old"]["primitive"].as_u64().unwrap() as usize);k==u.key
            }).context("missing key")?;
            ensure!(r["old"]["path"]==r["new"]["path"],"unexpected reassignment");
            let delta=w.pts[0]-u.pts[0];
            let mut expected=vec![];
            for (&p,&q) in u.pts.iter().zip(&w.pts){
                lo=lo.min(q);hi=hi.max(q);
                ensure!((q-p).abs_diff_eq(delta,0.0001),"oracle requires rigid translation");
                worst=worst.max((q-p).distance(serde_json::from_value(r["center_delta_mm"].clone())?));
            }
            if delta.length()>0.0001{expected.push("moved");moved+=1}
            if u.material!=w.material{expected.push("finish");finish+=1}
            let changes:Vec<String>=serde_json::from_value(r["changes"].clone())?;
            if changes.iter().any(|s|s=="ambiguous"){ties+=1}
            for s in &changes{
                if s!="unchanged" && s!="ambiguous" && !expected.contains(&s.as_str()){fp+=1}
            }
            for s in expected{if !changes.iter().any(|c|c==s){missed+=1}}
        }
        errors+=missed+fp;
        ensure!(worst<0.0001 && (hi-lo).abs_diff_eq(serde_json::from_value(v["new_size_mm"].clone())?,0.0001),"dimension mismatch");
        results.push(json!({"pair":entry.file_name().to_string_lossy(),"rows":rows.len(),"false_positive":fp,"missed":missed,
            "ambiguous":ties,"moves":moved,"finishes":finish,"span_mm":hi-lo,"max_delta_error_mm":worst,"wall_ms":ms}));
    }
    results.sort_by_key(|v|v["pair"].to_string());
    fs::write(root.join("race.json"),serde_json::to_string_pretty(&results)?)?;
    ensure!(results.len()==12 && errors==0,"{} pairs, {errors} errors",results.len());
    Ok(())
}
