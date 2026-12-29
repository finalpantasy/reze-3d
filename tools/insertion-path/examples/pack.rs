use serde_json::{json, Value};
use std::{fs, path::Path};
type P = [f32;3];
type Mesh = Vec<P>;

// Revolve an axial profile, or extrude a closed polygon between two Y planes.
fn quad(out:&mut Mesh,[a,b,c,d]:[P;4], flip:bool) {
    out.extend(if flip {[b,c,d,d,a,b]} else {[a,b,c,c,d,a]});
}
fn prism(poly:&[[f32;2]], y:f32, top:f32, flip:bool)->Mesh {
    let mut out=vec![];
    let p=|i:usize,h| [poly[i][0],h,poly[i][1]];
    for i in 0..poly.len() {
        let j=(i+1)%poly.len();
        quad(&mut out,[p(j,y),p(i,y),p(i,top),p(j,top)],flip);
        if i>0 && j>0 {
            out.extend([p(0,y),p(i,y),p(j,y),p(0,top),p(j,top),p(i,top)]);
        }
    }
    out
}
fn bar(x:f32,r:f32,y:f32,t:f32,z:f32,w:f32)->Mesh {
    prism(&[[x,z],[r,z],[r,w],[x,w]],y,t,false)
}
fn round(r:f32,y:f32,t:f32,n:usize)->Mesh {
    let poly:Vec<_>=(0..n).map(|i|{
        let (s,c)=(std::f32::consts::TAU*i as f32/n as f32).sin_cos();
        [r*c,r*s]
    }).collect();
    prism(&poly,y,t,false)
}
fn write(path:&Path, parts:Vec<(&str,Mesh)>, transform:Value) {
    let (mut nodes,mut views,mut access,mut meshes,mut bin)=(vec![],vec![],vec![],vec![],vec![]);
    for (name,points) in parts {
        let i=nodes.len();
        let mut lo=[f32::INFINITY;3];
        let mut hi=[f32::NEG_INFINITY;3];
        views.push(json!({"buffer":0,"byteOffset":bin.len(),"byteLength":points.len()*12}));
        for p in &points {
            for k in 0..3 {
                let v=p[k]/1000.;
                lo[k]=lo[k].min(v);
                hi[k]=hi[k].max(v);
                bin.extend(v.to_le_bytes());
            }
        }
        access.push(json!({"bufferView":i,"componentType":5126,"count":points.len(),"type":"VEC3","min":lo,"max":hi}));
        nodes.push(json!({"name":name,"mesh":i}));
        meshes.push(json!({"primitives":[{"attributes":{"POSITION":i}}]}));
    }
    let root=nodes.len();
    let mut parent=transform;
    parent["children"]=json!((0..root).collect::<Vec<_>>());
    nodes.push(parent);
    let mut doc=serde_json::to_vec(&json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[root]}],
        "nodes":nodes,"meshes":meshes,"buffers":[{"byteLength":bin.len()}],"bufferViews":views,"accessors":access})).unwrap();
    while doc.len()%4!=0 {doc.push(b' ')}
    let mut bytes=b"glTF".to_vec();
    for n in [2,28+doc.len()+bin.len(),doc.len(),0x4e4f534a] {bytes.extend((n as u32).to_le_bytes())}
    bytes.extend(doc);
    bytes.extend((bin.len() as u32).to_le_bytes());
    bytes.extend(b"BIN\0");
    bytes.extend(bin);
    fs::write(path,bytes).unwrap();
}
fn main(){
    let dir=std::env::args().nth(1).expect("output directory");
    let dir=Path::new(&dir);
    fs::create_dir_all(dir).unwrap();
    for (name,left) in [("catch",4.),("pass",8.)] {
        write(&dir.join(format!("{name}.glb")),vec![
            ("Dowel",round(2.,0.,16.,12)),("Head",round(6.,-3.,-0.25,16)),
            ("Left jaw",bar(-12.,-3.,1.,13.,-7.,7.)),("Right jaw",bar(3.,12.,1.,13.,-7.,7.)),
            ("Retaining lip",bar(left,14.,-17.,-16.,-4.,4.))],json!({}));
    }
    write(&dir.join("pin.glb"),vec![("Probe",round(6.,-2.,44.,16))],json!({}));
    // At start (-40) and seat (0) neither pin nor head touches the lip.
    for x in [4.,8.] {
        let overlap=|s:f32| x<=6. && s-3.<=-16. && s-0.25>=-17.;
        println!("lip x={x} endpoints {} {} mid {} first travel {:?}",
            overlap(-40.),overlap(0.),overlap(-15.),(x<=6.).then_some(23.25));
    }
}
