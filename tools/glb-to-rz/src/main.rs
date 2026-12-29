mod bore;
mod seat;
mod binding;
mod residual;
mod fit;
mod hex;
mod emit;
mod mesh;
use emit::Piece;
use glam::{DMat3 as M,DQuat,DVec3 as V};
use reze_io::{Material,Model};
use serde_json::{json,Value};
use std::{env,fs,path::Path};

type Result<T>=std::result::Result<T,Box<dyn std::error::Error>>;

// Inspect metadata that the general-purpose reader deliberately flattens.
fn metadata(path:&Path)->Result<Value>{
    use std::io::Read;
    let mut file=fs::File::open(path)?;
    let mut header=[0;20];
    file.read_exact(&mut header)?;
    if &header[..8]!=b"glTF\x02\0\0\0" || &header[16..]!=b"JSON"{return Err("expected binary glTF 2".into())}
    let length=u32::from_le_bytes(header[12..16].try_into()?) as u64;
    let doc:Value=serde_json::from_reader(file.take(length))?;
    for k in ["buffers","images"]{
        if doc[k].as_array().into_iter().flatten().any(|v|v.get("uri").is_some()){
            return Err("embed all buffers and images in the GLB".into())
        }
    }
    for k in ["animations","skins","extensionsRequired"]{
        if doc[k].as_array().is_some_and(|v|!v.is_empty()){return Err(format!("unsupported {k}").into())}
    }
    for m in doc["meshes"].as_array().ok_or("missing meshes")?{
        for p in m["primitives"].as_array().ok_or("missing primitives")?{
            if p.get("targets").is_some() || p["mode"].as_u64().unwrap_or(4)!=4 ||
                !p["extensions"].is_null(){return Err("need uncompressed static triangle primitives".into())}
        }
    }
    Ok(doc)
}

fn active(doc:&Value,model:&Model)->Result<Vec<bool>>{
    let mut seen=vec![false;model.nodes.len()];
    let mut stack=vec![];
    if let Some(scenes)=doc["scenes"].as_array(){
        let scene=scenes.get(doc["scene"].as_u64().unwrap_or(0) as usize).ok_or("missing scene")?;
        for root in scene["nodes"].as_array().ok_or("no scene roots")?{
            let i=root.as_u64().ok_or("invalid root")? as usize;
            if model.nodes.get(i).ok_or("missing root")?.parent.is_some(){return Err("invalid root parent".into())}
            stack.push(i)
        }
    }else{stack.extend(0..seen.len())}
    while let Some(i)=stack.pop(){
        let entry=seen.get_mut(i).ok_or("invalid node")?;
        if *entry{continue}
        *entry=true;
        let node=&doc["nodes"][i];
        if !node["extensions"]["EXT_mesh_gpu_instancing"].is_null(){
            return Err("expand GPU instances to ordinary nodes first".into())
        }
        if let Some(a)=node["matrix"].as_array(){
            if a.len()!=16 || a.iter().zip(model.nodes[i].matrix().to_cols_array()).any(|(v,w)|
                v.as_f64().is_none_or(|x|(x-w).abs()>1e-6)){return Err("sheared node matrix".into())}
        }
        for child in node["children"].as_array().into_iter().flatten(){
            stack.push(child.as_u64().ok_or("bad node")? as usize)
        }
    }
    Ok(seen)
}

fn convert(path:&Path,out:&Path)->Result<()>{
    let doc=metadata(path)?;
    let mut model=reze_io::load(path,Default::default())?;
    if !model.warnings.is_empty(){return Err(model.warnings.join(", ").into())}
    let seen=active(&doc,&model)?;
    let world=model.world();
    let default=model.materials.len();
    model.materials.push(Material{base_color:[1.;4],metallic:1.,roughness:1.,..Default::default()});
    let mut pieces=vec![];
    let mut seats=vec![];
    let mut regions=vec![];
    let mut recovered=0;
    let mut residual=0;
    let mut remaining=vec![];
    for (node,n) in model.nodes.iter().enumerate(){

        if !seen[node]{continue}
        let Some(mi)=n.mesh else{continue};

        for (pi,p) in model.meshes[mi].prims.iter().enumerate(){
            let material=p.material.unwrap_or(default);
            let m=&model.materials[material];
            let rich=m.base_texture.is_some() || m.normal_texture.is_some() || m.metal_rough_texture.is_some()
                || m.occlusion_texture.is_some() || m.emissive_texture.is_some() || m.alpha!="OPAQUE"
                || m.emissive!=[0.;3] || !p.colors.is_empty();

            for (si,s) in mesh::shells(p)?.iter().enumerate(){
                let count=s.faces.len();
                let mut report=json!({"node":node,"primitive":pi,"shell":si,"triangles":count,"material":material});
                if let Some(mut f)=(!rich).then(||fit::recover(s)).flatten(){
                    let mut transforms=vec![(V::ONE,f.frame)];
                    let mut cursor=Some(node);
                    while let Some(i)=cursor{
                        let a=&model.nodes[i];
                        let scale=V::from(a.scale);
                        let rot=DQuat::from_array(a.rotation).normalize();
                        if !rot.is_finite() || scale.abs().min_element()<1e-6{return Err("invalid transform".into())}
                        transforms.push((scale,M::from_quat(rot)));
                        cursor=a.parent;
                    }
                    seats.push(seat::caps(s,&f,world[node]));
                    f.center=world[node].transform_point3(f.center);
                    report["family"]=json!(f.family());
                    report["center_mm"]=json!((f.center*1000.).to_array());
                    report["max_local_sample_mm"]=json!(f.error*1000.);
                    let flat=matches!(f.shape,fit::Shape::Turned{sides:6,..}) && mesh::flat_wall(p,s,f.frame.y_axis);
                    report["hard_wall"]=json!(flat);
                    pieces.push(Piece{flat,fit:f,node,material,transforms,id:pieces.len()});
                    recovered+=count
                }else{
                    report["residual"]=json!(if rich{"texture or complex finish"}else if !s.closed{"open or nonmanifold"}else{"outside fit tolerance"});
                    let name=if remaining.is_empty(){"residual.glb".into()}else{format!("residual_{}.glb",remaining.len()+1)};
                    report["file"]=json!(name);
                    let prim=mesh::compact(p,s.indices.clone());
                    let extent=binding::extent(&prim.positions,world[node]);
                    remaining.push(residual::Region{name,node,prim,extent});
                    residual+=count;
                }
                regions.push(report);
            }

        }

    }
    if recovered+residual==0{return Err("no placed triangles".into())}
    let report=json!({"units":"mm","solids":pieces.len(),"recovered_triangles":recovered,
        "residual_triangles":residual,"residual_regions":regions.len()-pieces.len(),"regions":regions});
    let script=emit::script(&pieces,&model.materials,&remaining,&seats);
    fs::create_dir(out).map_err(|e|format!("need a new output directory {}: {e}",out.display()))?;
    for region in remaining{region.write(&model,out)?}
    fs::write(out.join("fit.json"),serde_json::to_vec_pretty(&report)?)?;
    fs::write(out.join("model.rz"),script)?;
    println!("{} solids, {recovered} recovered triangles, {residual} residual triangles",pieces.len());
    Ok(())
}
fn main(){
    let args:Vec<_>=env::args_os().skip(1).collect();
    if args.len()!=2{
        eprintln!("usage: glb-to-rz INPUT.glb NEW_DIRECTORY");
        std::process::exit(2)
    }
    if let Err(e)=convert(Path::new(&args[0]),Path::new(&args[1])){
        eprintln!("glb-to-rz: {e}");
        std::process::exit(1)
    }
}
#[cfg(test)]
#[path="../examples/fixtures.rs"]
mod fixtures;
#[cfg(test)]
mod tests;
