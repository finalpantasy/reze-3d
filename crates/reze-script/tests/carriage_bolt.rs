//! DIN 603 carriage-bolt geometry, not command-count guesses.
use glam::{DMat4 as M, DQuat as Q, DVec3 as V};
use reze_geom::eval_geom_op;
use reze_scene::spatial::touch::Solid;
use reze_script::{compile, compile_shared_in, Share};
use serde_json::Value;
use std::{collections::HashMap, path::Path};

fn commands(call: &str) -> Vec<Value> {
    compile(&format!("use \"parts\"\nshow {call}"), &[]).unwrap_or_else(|e| panic!("{call}: {e}"))
}
fn vec3(v:&Value)->V { V::from_array([0,1,2].map(|i|v[i].as_f64().unwrap_or(0.0))) }
fn world(cmds:&[Value],id:&str)->M {
    let mut name=Some(id); let mut result=M::IDENTITY;
    for _ in 0..cmds.len() {
        let Some(id)=name else {return result};
        let n=cmds.iter().find(|n|n["op"]=="create_node"&&n["id"]==id).expect("mesh node");
        let q=n["rotation"].as_array().map_or(Q::IDENTITY,|r|Q::from_array([0,1,2,3].map(|i|r[i].as_f64().unwrap())).normalize());
        let scale=n["scale"].as_array().map_or(V::ONE,|_|vec3(&n["scale"]));
        result=M::from_scale_rotation_translation(scale,q,vec3(&n["translation"]))*result;
        name=n["parent"].as_str();
    }
    panic!("node cycle")
}
fn balanced(m:&reze_types::MeshData)->bool {
    let key=|i:u32|m.positions[i as usize].map(|x|(f64::from(x)*1e6).round() as i64);
    let mut edges=HashMap::new();
    for t in &m.indices { for i in 0..3 {
        let (a,b)=(key(t[i]),key(t[(i+1)%3]));
        if a!=b {*edges.entry((a.min(b),a.max(b))).or_insert(0i32)+=if a<b{1}else{-1};}
    }}
    edges.values().all(|n|*n==0)
}
fn make(cmds:&[Value])->(Solid,usize) {
    let mut tris=Vec::new();
    for c in cmds.iter().filter(|c|c["op"]=="create_mesh") {
        let id=c["id"].as_str().unwrap();
        let node=cmds.iter().find(|n|n["op"]=="create_node"&&n["mesh_id"]==id).expect("made mesh node");
        let w=world(cmds,node["id"].as_str().unwrap());
        let (m,_)=eval_geom_op(&serde_json::from_value(c["recipe"].clone()).unwrap(),true).unwrap_or_else(|e|panic!("{id}: {}",e.message));
        m.validate().expect("valid native geometry");
        assert!(m.signed_volume()>0.0&&balanced(&m),"{id}: open or reversed geometry");
        tris.extend(m.indices.iter().map(|t|t.map(|i|w.transform_point3(V::from_array(m.positions[i as usize].map(f64::from))))));
    }
    let n=tris.len(); assert!(n>0); (Solid::new(tris),n)
}
fn near(got:f64,want:f64,what:&str){assert!((got-want).abs()<=2e-5,"{what}: {got} vs {want}");}

#[test]
fn carriage_bolt_real_dimensions_and_lower_tiers() {
    // Nominal midpoint dimensions in mm from Böllhoff's DIN603 A4 datasheet.
    for (m,long,head,high,neck) in [(5,20,13.0,3.0,3.5),(6,25,16.0,3.5,4.0),(8,30,20.0,4.5,5.0),(10,40,24.0,5.0,6.0),(12,50,30.0,6.5,8.0),(16,75,38.0,8.5,12.0)] {
        let mut counts=Vec::new();
        for detail in ["full","game","far"] {
            let call=format!("carriage_bolt({m}mm, {long}mm, detail: \"{detail}\")");
            let (solid,n)=make(&commands(&call)); counts.push(n);
            near(solid.min.y,-(long as f64)/1000.0,"under-head length");
            near(solid.max.y,high/1000.0,"head height");
            near(solid.min.x,-head/2000.0,"head x min"); near(solid.max.x,head/2000.0,"head x max");
            near(solid.min.z,-head/2000.0,"head z min"); near(solid.max.z,head/2000.0,"head z max");
            // A diagonal ray distinguishes the claimed square neck from a round cylinder.
            let y=-neck/2000.0;
            let p=solid.ray(V::new(1.0,y,1.0),V::new(-1.0,0.0,-1.0).normalize()).expect("square neck").0;
            near(p.x,m as f64/2000.0,"square neck x");near(p.z,m as f64/2000.0,"square neck z");
            // Just above and below its lower end, square transitions to round shank.
            let r=m as f64/2000.0;
            let d=V::new(-1.0,0.0,-1.0).normalize();
            let p=solid.ray(V::new(1.0,-(neck-0.2)/1000.0,1.0),d).expect("full neck depth").0;
            near(p.x,r,"neck lower x"); near(p.z,r,"neck lower z");
            let p=solid.ray(V::new(1.0,-(neck+0.2)/1000.0,1.0),d).expect("round shank diagonal").0;
            assert!(p.x<r*0.8 && p.z<r*0.8,"square neck goes too far down the shank");
            let p=solid.ray(V::new(1.0,-(neck+0.2)/1000.0,0.0),-V::X).expect("round shank").0;
            near(p.x,r,"shank radius");
            let p=solid.ray(V::new(0.0,1.0,0.0),-V::Y).expect("unbroken dome top").0;
            near(p.y,high/1000.0,"dome top, no slot");
            let q=solid.ray(V::new(head/4000.0,1.0,0.0),-V::Y).expect("domed shoulder").0;
            assert!(q.y>0.0&&q.y<p.y-0.1e-3,"head must curve, not be a flat plate: {call}");
        }
        eprintln!("M{m}×{long} full/game/far: {counts:?}");
        assert!(counts[0]>counts[1]&&counts[1]>counts[2]&&counts[2]<150,"{counts:?}");
    }
}

#[test]
fn carriage_bolt_mounts_at_under_head_not_shank_tip(){
    for detail in ["full","game","far"] {
        let c=commands(&format!("place(carriage_bolt(detail: \"{detail}\"), on: box(50mm, 50mm, 50mm), at: [0m,0m,0m], facing: \"up\")"));
        let (s,_)=make(&c);
        near(s.max.y,0.030,"head apex above work surface");
        near(s.min.y,-0.015,"shank sunk at under-head mount");
    }
}

#[test]
fn carriage_bolt_defaults_numeric_compatibility_and_refuses_bad_arguments(){
    assert_eq!(commands("carriage_bolt()"),commands("carriage_bolt(detail: \"full\")"));
    assert_eq!(commands("carriage_bolt(detail: 0.5)"),commands("carriage_bolt(detail: \"game\")"));
    for (call,want) in [("carriage_bolt(detail: \"unknown\")","detail"),("carriage_bolt(7mm, 40mm)","size"),("carriage_bolt(10mm, 5mm)","length")] {
        let e=compile(&format!("use \"parts\"\nshow {call}"),&[]).expect_err("malformed argument accepted");
        assert!(e.contains(want),"{call}: {e}");
    }
}

fn mesh_refs(v:&Value,id:&str)->usize{
    if v["op"]=="create_node"&&v["mesh_id"]==id{1}
    else{v["ops"].as_array().map_or(0,|ops|ops.iter().map(|v|mesh_refs(v,id)).sum())}
}
#[test]
fn mixed_length_carriage_bolts_share_the_same_head_mesh(){
    let src="use \"parts\"\nshow for i in 0..8: carriage_bolt(10mm, 30mm + i*5mm) |> move(x: i*5cm)";
    let c=compile_shared_in(src,&[],Path::new("."),Share::All,true).unwrap_or_else(|e|panic!("{e}"));
    let mut shared_heads=0;
    for mesh in c.commands.iter().filter(|c|c["op"]=="create_mesh") {
        let (m,_)=eval_geom_op(&serde_json::from_value(mesh["recipe"].clone()).unwrap(),true).unwrap();
        let (lo,hi)=m.bounds();
        if lo[1]>=-0.00002 && (hi[1]-0.005).abs()<0.00002 && (hi[0]-lo[0]-0.024).abs()<0.00002 {
            let id=mesh["id"].as_str().unwrap();
            assert_eq!(c.commands.iter().map(|n|mesh_refs(n,id)).sum::<usize>(),8,"head is not referenced by all eight bolts");
            shared_heads+=1;
        }
    }
    assert_eq!(shared_heads,1,"repeated head did not become one independent shared mesh");
}
