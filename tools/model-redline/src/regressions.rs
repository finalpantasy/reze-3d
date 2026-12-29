use super::*;

// The reader must validate the rest of the document even when a placement
// extension is interpreted by this tool rather than the gltf crate.
#[test]
fn required_gpu_instance(){
    let mut b=doc();
    b["extensionsRequired"]=json!(["EXT_mesh_gpu_instancing"]);
    b["extensionsUsed"]=b["extensionsRequired"].clone();
    b["nodes"][0]["extensions"]=json!({"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":1}}});
    b["scenes"][1]["nodes"]=json!([0]);
    check(doc(),b.clone(),0.,&["unchanged","unchanged"]);
    b["nodes"][0]["mesh"]=json!(1000);
    assert!(read(&glb(&b,0.)).is_err());
}

#[test]
fn symmetric_rotation(){
    // Same square, different diagonal after 90 degrees. No observable motion.
    let mut a=doc();
    a["scenes"][1]["nodes"]=json!([0]);
    a["accessors"][0]["count"]=json!(6);
    a["bufferViews"][0]["byteLength"]=json!(72);
    a["buffers"][0]["byteLength"]=json!(72);
    let square=|d:&Value|{
        let mut b=glb(d,0.);
        b.truncate(b.len()-68);
        b.extend(72u32.to_le_bytes());
        b.extend(*b"BIN\0");
        for (x,y) in [(-1.,-1.),(1.,-1.),(1.,1.),(-1.,-1.),(1.,1.),(-1.,1.)]{
            for f in [x,y,0f32]{b.extend((f*0.01).to_le_bytes())}
        }
        let len=b.len() as u32;b[8..12].copy_from_slice(&len.to_le_bytes());
        read(&b).unwrap()
    };
    let mut b=a.clone();
    b["nodes"][0]["rotation"]=json!([0,0,0.707106781,0.707106781]);
    let (x,y)=(square(&a),square(&b));
    assert_eq!(compare(&x,&y).unwrap()[0].label,"unchanged");
}

#[test]
fn explicit_defaults(){
    let mut a=doc();
    a["materials"][0]=json!({});
    let mut b=a.clone();
    b["materials"][0]=json!({"name":"fresh","pbrMetallicRoughness":{"baseColorFactor":[1,1,1,1],"metallicFactor":1,"roughnessFactor":1},"doubleSided":false,"alphaMode":"OPAQUE"});
    check(a,b,0.,&["unchanged","unchanged"]);
}

#[test]
fn repeated_names_and_renames(){
    let mut a=doc();
    a["nodes"][0]["name"]=json!("A");
    a["nodes"][1]["name"]=json!("B");
    let mut b=a.clone();
    b["nodes"][0]["name"]=json!("B");
    b["nodes"][1]["name"]=json!("A");
    b["scenes"][1]["nodes"]=json!([1,0]);
    check(a,b,0.,&["renamed","renamed"]);
}

#[test]
fn no_stale_or_partial_output(){
    let out=std::env::temp_dir().join(format!("redline-{}",std::process::id()));
    fs::create_dir(&out).unwrap();
    let a=out.join("a.glb");
    let b=out.join("b.glb");
    let html=out.join("index.html");
    let result=(||->Result<()>{
        fs::write(&a,glb(&doc(),0.))?;
        fs::write(&b,glb(&doc(),0.004))?;
        run(&a,&b,&out)?;
        ensure!(fs::read_to_string(&html)?.contains("reshaped"));
        run(&a,&a,&out)?;
        let clean=fs::read(&html)?;
        ensure!(!String::from_utf8_lossy(&clean).contains("reshaped"));
        fs::write(&b,b"bad")?;
        ensure!(run(&a,&b,&out).is_err() && clean==fs::read(&html)?);
        Ok(())
    })();
    fs::remove_dir_all(out).unwrap();
    result.unwrap();
}
#[test]
fn color_only_edit(){
    let mut a=doc();
    a["accessors"][1]["count"]=json!(3);
    a["accessors"][1]["bufferView"]=json!(0);
    a["meshes"][0]["primitives"][0]["attributes"]["COLOR_0"]=json!(1);
    let old=read(&glb(&doc(),0.)).unwrap();
    let new=read(&glb(&a,0.)).unwrap();
    for row in compare(&old,&new).unwrap(){assert!(row.label.contains("finish"))}
}

#[test]
fn changed_roughness_only(){
    let mut a=doc();
    a["materials"][0]["pbrMetallicRoughness"]["roughnessFactor"]=json!(0.33);
    check(doc(),a,0.,&["finish","finish"]);
}

#[test]
fn missing_material_and_empty_scene(){
    let mut a=doc();
    a["meshes"][0]["primitives"][0].as_object_mut().unwrap().remove("material");
    let mut b=a.clone();
    b["scenes"][1]["nodes"]=json!([]);
    check(a,b,0.,&["removed","removed"]);
}
#[test]
fn inactive_tangents_do_not_repaint(){
    let mut a=doc();
    a["meshes"][0]["primitives"][0]["attributes"]["TANGENT"]=json!(1);
    a["accessors"][1]=json!({"bufferView":1,"componentType":5126,"count":3,"type":"VEC4"});
    a["bufferViews"][1]["byteLength"]=json!(48);
    a["buffers"][0]["byteLength"]=json!(84);
    let sample=|sign:f32|{
        let mut bytes=glb(&a,0.);
        bytes.truncate(bytes.len()-24);
        for _ in 0..3{for c in [1.,0.,0.,sign]{bytes.extend(c.to_le_bytes())}}
        let len=bytes.len();
        bytes[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        bytes[len-92..len-88].copy_from_slice(&84u32.to_le_bytes());
        read(&bytes).unwrap()
    };
    let (old,new)=(sample(1.),sample(-1.));
    for row in compare(&old,&new).unwrap(){assert_eq!(row.label,"unchanged")}
}

#[test]
fn printable_signed_travel_and_passive_arrows(){
    let mut b=doc();
    b["nodes"][1]["translation"]=json!([0.048,0,0]);
    let old=read(&glb(&doc(),0.)).unwrap();
    let new=read(&glb(&b,0.)).unwrap();
    let mut rows=compare(&old,&new).unwrap();
    let (_,sheet)=report::render(&mut rows,&mut json!({"old_file":"a","new_file":"b","new_size_mm":[1.,2.,3.]})).unwrap();
    assert!(sheet.contains("X -2.000"));
    assert!(sheet.contains("pointer-events='none'") && sheet.contains("marker-end"));
    assert!(rows[0].data["leader_px"].is_array());
}
#[test]
fn normal_angle_measurement(){
    let mut d=doc();
    d["accessors"][1]["count"]=json!(3);
    d["bufferViews"][1]["byteLength"]=json!(36);
    d["buffers"][0]["byteLength"]=json!(72);
    d["meshes"][0]["primitives"][0]["attributes"]["NORMAL"]=json!(1);
    let angled=|deg:f32|{
        let mut bytes=glb(&d,0.);
        bytes.truncate(bytes.len()-24);
        let (s,c)=deg.to_radians().sin_cos();
        for v in [0.,0.,1.,0.,s,c,0.,s,c]{bytes.extend(v.to_le_bytes())}
        let len=bytes.len();
        bytes[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        bytes[len-80..len-76].copy_from_slice(&72u32.to_le_bytes());
        read(&bytes).unwrap()
    };
    let (old,new)=(angled(0.),angled(42.));
    let rows=compare(&old,&new).unwrap();
    let angles=&rows[0].data["normal_delta"];
    assert_eq!(rows[0].label,"shading");
    assert_eq!(angles["changed_corners"],2);
    assert!((angles["max_deg"].as_f64().unwrap()-42.).abs()<0.0001);
}
