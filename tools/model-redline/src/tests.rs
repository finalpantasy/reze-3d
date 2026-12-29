use super::*;

fn doc()->Value{
    json!({"asset":{"version":"2.0"},"scene":1,
        "scenes":[{"nodes":[2]},{"nodes":[0,1]}],
        "nodes":[{"mesh":0},{"mesh":0,"translation":[0.05,0,0]},{"mesh":1}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0},"material":0}]},
                  {"primitives":[{"attributes":{"POSITION":0},"material":1}]}],
        "materials":[{"pbrMetallicRoughness":{"baseColorFactor":[1,0,0,1]}},{"pbrMetallicRoughness":{"baseColorFactor":[0,0,1,1]}}],
        "accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[0,0,0],"max":[0.01,0.02,0]},
                     {"bufferView":1,"componentType":5126,"count":2,"type":"VEC3"}],
        "bufferViews":[{"buffer":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":24}],
        "buffers":[{"byteLength":60}]})
}

fn glb(j:&Value,x:f32)->Vec<u8>{
    let mut json=serde_json::to_vec(j).unwrap();
    while json.len()%4!=0{json.push(32)}
    let mut b=vec![];
    for word in [0x46546c67u32,2,88+json.len() as u32,json.len() as u32,0x4e4f534a]{b.extend(word.to_le_bytes())}
    b.extend(json);
    b.extend(60u32.to_le_bytes());
    b.extend(*b"BIN\0");
    for f in [0.,0.,0.,0.01,0.,0.,x,0.02,0.,0.,0.,0.,0.05,0.,0.]{b.extend(f.to_le_bytes())}
    b
}

fn check(a:Value,b:Value,x:f32,expected:&[&str])->Value{
    let old=read(&glb(&a,0.)).unwrap();
    let new=read(&glb(&b,x)).unwrap();
    let rows=compare(&old,&new).unwrap();
    let mut labels=rows.iter().map(|r|r.label.as_str()).collect::<Vec<_>>();
    labels.sort();
    assert_eq!(labels,expected);
    json!(rows.iter().map(|r|&r.data).collect::<Vec<_>>())
}

#[test]
fn shuffled_unnamed(){
    let mut b=doc();b["scenes"][1]["nodes"]=json!([1,0]);
    check(doc(),b,0.,&["unchanged","unchanged"]);
}
#[test]
fn one_instance(){
    let mut b=doc();b["nodes"][1]["translation"]=json!([0.052,0,0]);
    let r=check(doc(),b,0.,&["moved","unchanged"]);
    assert!((r[0]["distance_mm"].as_f64().unwrap()-2.).abs()<0.00001);
}
#[test]
fn same_bounds(){
    let r=check(doc(),doc(),0.004,&["reshaped","reshaped"]);
    assert_eq!(r[0]["size_delta_mm"],json!([0.,0.,0.]));
}
#[test]
fn renamed(){
    let mut b=doc();b["nodes"][0]["name"]=json!("nut");
    check(doc(),b,0.,&["renamed","unchanged"]);
}
#[test]
fn swap_finish(){
    let mut a=doc();a["nodes"][1]["mesh"]=json!(1);
    let mut b=a.clone();b["nodes"][0]["mesh"]=json!(1);b["nodes"][1]["mesh"]=json!(0);
    check(a,b,0.,&["finish","finish"]);
}
#[test]
fn parent_rotation(){
    let mut b=doc();b["nodes"][2]=json!({"children":[0,1],"rotation":[0,0,1,0]});
    b["scenes"]=json!([{"nodes":[]},{"nodes":[2]}]);
    check(doc(),b,0.,&["rotated","rotated"]);
}
#[test]
fn mirror(){
    let mut a=doc();a["nodes"][2]=json!({"children":[0,1],"scale":[-1,1,1]});
    a["scenes"]=json!([{"nodes":[]},{"nodes":[2]}]);
    let mut b=a.clone();b["nodes"][2]["children"]=json!([1,0]);b["nodes"][1]["translation"]=json!([0.052,0,0]);
    let r=check(a,b,0.,&["moved","unchanged"]);
    assert!(r[0]["center_delta_mm"][0].as_f64().unwrap()< -1.999);
}
#[test]
fn camera_only(){
    let mut b=doc();b["nodes"].as_array_mut().unwrap().push(json!({"camera":0}));
    b["cameras"]=json!([{"type":"perspective","perspective":{"yfov":1,"znear":0.1}}]);
    b["scenes"][1]["nodes"]=json!([0,1,3]);
    check(doc(),b,0.,&["unchanged","unchanged"]);
}
#[test]
fn inactive_mesh(){
    let mut b=doc();b["nodes"][2]["translation"]=json!([3,4,5]);
    check(doc(),b,0.,&["unchanged","unchanged"]);
}
#[test]
fn added_removed(){
    let mut b=doc();b["scenes"][1]["nodes"]=json!([0]);
    check(doc(),b.clone(),0.,&["removed","unchanged"]);
    check(b,doc(),0.,&["added","unchanged"]);
}
#[test]
fn tied(){
    let mut b=doc();b["nodes"][1]["translation"]=json!([0,0,0]);
    let r=check(b.clone(),b,0.,&["ambiguous","ambiguous"]);
    assert_eq!(r[0]["alternatives"].as_array().unwrap().len(),1);
}
#[test]
fn equidistant(){
    let mut b=doc();b["nodes"][0]["translation"]=json!([0.025,0,0]);
    b["scenes"][1]["nodes"]=json!([0]);
    check(doc(),b,0.,&["ambiguous + moved","ambiguous + removed"]);
}
#[test]
fn gpu_instances(){
    let mut b=doc();b["nodes"][0]["extensions"]=json!({"EXT_mesh_gpu_instancing":{"attributes":{"TRANSLATION":1}}});
    b["scenes"][1]["nodes"]=json!([0]);
    check(doc(),b,0.,&["unchanged","unchanged"]);
}
#[test]
fn primitive_reorder(){
    let mut a=doc();a["meshes"][0]["primitives"]=json!([{"attributes":{"POSITION":0},"material":0},{"attributes":{"POSITION":0},"material":1}]);
    a["scenes"][1]["nodes"]=json!([0]);
    let mut b=a.clone();b["meshes"][0]["primitives"].as_array_mut().unwrap().reverse();
    // Equal geometry and position make the identity uncertain. The multiset
    // of finishes is unchanged, so a reorder alone must not assert repaint.
    let rows=check(a,b,0.,&["ambiguous","ambiguous"]);
    for row in rows.as_array().unwrap(){
        assert_eq!(row["old"]["finish"],row["new"]["finish"]);
        assert_ne!(row["old"]["primitive"],row["new"]["primitive"]);
    }
}
#[test]
fn inert(){
    let mut a=doc();a["nodes"][0]["name"]=json!("</template><script>alert(42)</script>");
    let old=read(&glb(&a,0.)).unwrap();
    let mut rows=compare(&old,&old).unwrap();
    let (html,svg)=report::render(&mut rows,&mut json!({"old_file":"a","new_file":"b","new_size_mm":[1.,2.,3.]})).unwrap();
    assert!(!html.contains("<script>alert") && !svg.contains("<script>"));
}
#[path="regressions.rs"]
mod regressions;

#[test]
fn changed_normals(){
    let mut d=doc();
    d["meshes"][0]["primitives"][0]["attributes"]["NORMAL"]=json!(0);
    check(doc(),d,0.,&["shading","shading"]);
}
