use serde_json::{Value,json};
use std::{fs,path::PathBuf,process::Command};
use glam::{DMat4,DVec3};

struct Temp(PathBuf);
impl Drop for Temp{
    fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}
}
fn scratch(tag:&str)->Temp{
    let dir=std::env::temp_dir().join(format!("assembly-sheet-{tag}-{}",std::process::id()));
    fs::create_dir(&dir).unwrap();
    Temp(dir)
}
fn fixture(change:bool)->Vec<u8>{
    let mut bin=Vec::new();
    for i in 0..8{
        for bit in [1,2,4]{
            bin.extend_from_slice(&if i&bit==0{-0.5f32}else{0.5f32}.to_le_bytes());
        }
    }
    bin.extend([0,1,3,0,3,2,4,6,7,4,7,5,0,4,5,0,5,1,2,3,7,2,7,6,0,2,6,0,6,4,1,5,7,1,7,3]);
    let mesh=|m|json!({"primitives":[{"attributes":{"POSITION":0},"indices":1,"material":m}]});
    let doc=json!({
        "asset":{"version":"2.0"},"scene":1,"scenes":[{"nodes":[0]},{"nodes":[1]}],
        "buffers":[{"byteLength":bin.len()}],
        "bufferViews":[{"buffer":0,"byteLength":96},{"buffer":0,"byteOffset":96,"byteLength":36}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":8,"type":"VEC3","min":[-0.5,-0.5,-0.5],"max":[0.5,0.5,0.5]},
                     {"bufferView":1,"componentType":5121,"count":36,"type":"SCALAR"}],
        "materials":[{},{"pbrMetallicRoughness":{"baseColorFactor":[0.8,0.2,0.1,1.0]}}],
        "meshes":[mesh(0),mesh(1)],
        "nodes":[{"name":"inactive","mesh":0},
            {"rotation":[0.,0.,0.70710678,0.70710678],"children":[2,3,4,5,6]},
            {"name":"Base","mesh":0,"scale":[6.,1.,2.],"children":[7]},
            {"name":"Cap","mesh":0,"translation":[-2.,1.,0.]},
            {"name":"Cap","mesh":0,"translation":[-0.5,1.,0.]},
            {"name":"Cap","mesh":1,"translation":[1.,1.,0.]},
            {"name":"Cap","mesh":0,"translation":[2.5,1.,0.],"scale":[-1.,1.,1.]},
            {"name":"Foot","mesh":0,"scale":[if change{0.4}else{0.3},0.2,0.8],"translation":[0.,-0.6,0.]}]
    });
    gltf::binary::Glb{header:gltf::binary::Header{magic:*b"glTF",version:2,length:0},
        json:serde_json::to_vec(&doc).unwrap().into(),bin:Some(bin.into())}.to_vec().unwrap()
}
fn run(temp:&Temp,out:&str,plan:Option<Value>)->bool{
    let mut cmd=Command::new(env!("CARGO_BIN_EXE_assembly-sheets"));
    cmd.current_dir(&temp.0).args(["input.glb",out]);
    if let Some(p)=plan{
        fs::write(temp.0.join("side.json"),p.to_string()).unwrap();
        cmd.arg("side.json");
    }
    cmd.status().unwrap().success()
}
fn read(temp:&Temp,path:&str)->Value{
    serde_json::from_slice(&fs::read(temp.0.join(path)).unwrap()).unwrap()
}

// Resolve the exported graph via raw node JSON, independently of the tool.
fn placements(doc:&Value)->Vec<(usize,DMat4)>{
    let mut todo=vec![(1usize,DMat4::IDENTITY)];
    let mut result=Vec::new();
    while let Some((i,m))=todo.pop(){
        let n=&doc["nodes"][i];
        let vec3=|key:&str,fallback:DVec3|n[key].as_array().map(|a|DVec3::from_array(std::array::from_fn(|k|a[k].as_f64().unwrap()))).unwrap_or(fallback);
        let r=if i==1{glam::DQuat::from_rotation_z(std::f64::consts::FRAC_PI_2)}else{glam::DQuat::IDENTITY};
        let m=m*DMat4::from_scale_rotation_translation(vec3("scale",DVec3::ONE),r,vec3("translation",DVec3::ZERO));
        if n["mesh"].is_number(){result.push((i,m))}
        if let Some(children)=n["children"].as_array(){
            todo.extend(children.iter().map(|c|(c.as_u64().unwrap() as usize,m)));
        }
    }
    result.sort_by_key(|v|v.0);
    result
}
#[test]
fn nested_active_variants_reverse_and_replace(){
    let tmp=scratch("nested");
    let src=fixture(false);
    fs::write(tmp.0.join("input.glb"),&src).unwrap();
    assert!(run(&tmp,"first",None));
    assert_eq!(src,fs::read(tmp.0.join("first/assembled.glb")).unwrap());
    assert!(!run(&tmp,"first",None));
    let svg=fs::read_to_string(tmp.0.join("first/sheet.svg")).unwrap();
    let xml=roxmltree::Document::parse(&svg).unwrap();
    for dot in xml.descendants().filter(|n|n.has_attribute("data-node")){
        for stroke in dot.parent().unwrap().children().filter(|n|n.has_tag_name("path")){
            assert_eq!(stroke.attribute("fill"),Some("none"),"open leaders must not fill their bends");
        }
    }
    let report=read(&tmp,"first/parts.json");
    assert_eq!(report["occurrences"].as_array().unwrap().len(),6);
    assert_eq!(report["designs"].as_array().unwrap().len(),5);
    assert_eq!(report["designs"][1]["quantity"],2);
    assert_eq!(report["occurrences"][4]["mirrored"],true);
    assert_eq!(report["label_overlaps"],0);
    let plan=read(&tmp,"first/plan.json");
    let output=fs::read(tmp.0.join("first/exploded.glb")).unwrap();
    let a=gltf::binary::Glb::from_slice(&src).unwrap();
    let b=gltf::binary::Glb::from_slice(&output).unwrap();
    assert_eq!(a.bin,b.bin);
    let parse=|data:&[u8]|serde_json::from_slice::<Value>(data).unwrap();
    let before=parse(&a.json);
    let after=parse(&b.json);
    for field in ["materials","meshes","accessors","bufferViews"]{assert_eq!(before[field],after[field])}
    for (k,((_,a),(_,b))) in placements(&before).into_iter().zip(placements(&after)).enumerate(){
        let delta:DVec3=serde_json::from_value(plan["steps"][k]["offset"].clone()).unwrap();
        assert!((DMat4::from_translation(-delta)*b).abs_diff_eq(a,1e-5));
    }
    assert!(run(&tmp,"again",Some(plan)));
    assert_eq!(output,fs::read(tmp.0.join("again/exploded.glb")).unwrap());
    fs::write(tmp.0.join("input.glb"),fixture(true)).unwrap();
    assert!(run(&tmp,"changed",None));
    let changed=read(&tmp,"changed/parts.json");
    for i in 0..6{assert_eq!(report["occurrences"][i]["part"],changed["occurrences"][i]["part"])}
}
#[test]
fn bad_requests_leave_no_partial_files(){
    let tmp=scratch("invalid");
    fs::write(tmp.0.join("input.glb"),fixture(false)).unwrap();
    for bad in [json!({"directions":{"999":[0,1,0]}}),json!({"groups":{"3":4,"4":3}}),json!({"spacing":-1}),json!({"typo":1})]{
        assert!(!run(&tmp,"bad",Some(bad)));
        assert!(!tmp.0.join("bad").exists());
    }
    assert!(run(&tmp,"authored",Some(json!({"directions":{"3":[0.,0.,1.]},"groups":{"4":3}}))));
    let p=read(&tmp,"authored/plan.json");
    assert_eq!(p["steps"][1]["offset"],p["steps"][2]["offset"]);
}

#[test]
fn film_moves_as_one_piece_and_keeps_its_own_finish(){
    let tmp=scratch("film");
    let original=fixture(false);
    let mut glb=gltf::binary::Glb::from_slice(&original).unwrap();
    let mut doc:Value=serde_json::from_slice(&glb.json).unwrap();
    // A broad label, 1 mm thick, on an adjacent face. Both nodes share
    // the active scene parent, which also carries the rotated assembly.
    doc["nodes"][1]["children"].as_array_mut().unwrap().push(json!(8));
    doc["nodes"].as_array_mut().unwrap().push(json!({
        "name":"Ink","mesh":1,"translation":[0.,0.,1.0005],"scale":[2.,0.2,0.001]
    }));
    glb.json=serde_json::to_vec(&doc).unwrap().into();
    fs::write(tmp.0.join("input.glb"),glb.to_vec().unwrap()).unwrap();
    assert!(run(&tmp,"label",None));
    let report=read(&tmp,"label/parts.json");
    assert_eq!(report["occurrences"].as_array().unwrap().len(),6);
    let base=&report["occurrences"][0];
    assert_eq!(base["surface_nodes"],json!([8]));
    assert_eq!(base["materials"],json!([0]));
    assert_eq!(base["layers"][0]["materials"],json!([1]));
    assert!(report["max_reverse_error_m"].as_f64().unwrap()<1e-5);
}
