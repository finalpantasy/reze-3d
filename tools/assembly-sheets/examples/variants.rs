//! Corpus transformations for exercising assembly order independent of authoring software.
//! Takes the nine-design comb GLB, never writes into the input directory.
use anyhow::{Context,Result,ensure};
use gltf::binary::Glb;
use serde_json::{Value,json};
use std::{fs,path::PathBuf};

fn main()->Result<()>{
    let args:Vec<_>=std::env::args_os().skip(1).map(PathBuf::from).collect();
    ensure!(args.len()==2,"variants COMB.glb NEW_DIRECTORY");
    let input=fs::read(&args[0])?;
    let mut glb=Glb::from_slice(&input)?;
    let original:Value=serde_json::from_slice(&glb.json)?;
    ensure!(original["meshes"].as_array().context("meshes")?.len()==9,"expected the shared nine-design comb");
    let scene=original["scene"].as_u64().unwrap_or(0) as usize;
    let roots=original["scenes"][scene]["nodes"].as_array().context("scene roots")?;
    ensure!(roots.len()==33,"expected 33 stations and components");
    fs::create_dir(&args[1])?;
    let mut save=|name:&str,doc:Value|->Result<()>{
        glb.json=serde_json::to_vec(&doc)?.into();
        fs::write(args[1].join(name),glb.to_vec()?)?;
        Ok(())
    };
    let mut replaced=original.clone();
    let rail=replaced["nodes"].as_array_mut().unwrap().iter_mut()
        .find(|n|n["name"]=="rail").context("named rail")?;
    rail["scale"]=json!([1.02,1.,1.]);
    save("replacement.glb",replaced)?;

    // Place a nested station on its side, mirrored across the local X plane.
    let mut station=original.clone();
    let nodes=station["nodes"].as_array_mut().unwrap();
    let first=nodes.len();
    nodes.push(json!({"name":"bearing group","children":roots[2..8],"scale":[-1.,1.,1.]}));
    nodes.push(json!({"name":"sideways","rotation":[0.,0.,0.7071067811865476,0.7071067811865476],"children":[first]}));
    station["scenes"][scene]["nodes"]=json!([first+1]);
    save("sideways.glb",station)?;

    let mut split=original.clone();
    let mut hardware=split["meshes"][2].clone();
    hardware["primitives"][0]["material"]=json!(1);
    split["meshes"].as_array_mut().unwrap().push(hardware);
    let target=split["nodes"].as_array_mut().unwrap().iter_mut().rev().find(|n|n["mesh"]==2).context("repeated flange")?;
    target["mesh"]=json!(9);
    save("duotone.glb",split)?;
    Ok(())
}
