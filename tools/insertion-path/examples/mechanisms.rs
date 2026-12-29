//! Additional assemblies, with a linked clamp jaw and a nested carrier.
pub mod shapes {
    #![allow(dead_code)]
    include!("pack.rs");

    pub fn build(dir:&Path){
        let mut rail=round(1.75,-4.,11.,16);
        rail.extend(bar(-4.,4.,-8.,-4.5,-2.,2.));
        write(&dir.join("carriage.glb"),vec![
            ("Slide key",rail),
            ("Bed",bar(-12.,-3.,0.,12.,-6.,6.)),
            ("Right rail",bar(3.,12.,0.,12.,-6.,6.)),
            ("Bridge",bar(5.,15.,-25.,-21.,-5.,5.)),
        ],json!({}));
        for (name,x) in [("stack",1.5),("aligned",3.5)]{
            write(&dir.join(format!("{name}.glb")),vec![
                ("Locator",round(2.,-1.,26.,24)),
                ("Lower plate",bar(-11.,-3.5,0.,8.,-7.,7.)),
                ("Lower guide",bar(3.5,11.,0.,8.,-7.,7.)),
                ("Upper plate",bar(x-15.,x-7.,14.,22.,-7.,7.)),
                ("Offset guide",bar(x,x+8.,14.,22.,-7.,7.)),
            ],json!({"translation":[0.04,0.003,0.008],"scale":[-1,1,1]}));
        }
        for (name,rad,occupied) in [("occupied",2.,true),("shoulder",4.,false),("room",2.,false)]{
            let mut parts=vec![("Stem",round(1.,-2.,12.,12)),("Shoulder",round(rad,-3.,-1.,16)),
                ("Socket",bar(3.,9.,-5.,10.,-6.,6.))];
            if occupied {parts.push(("Old rivet",round(1.25,0.,10.,12)))}
            write(&dir.join(format!("{name}.glb")) ,parts,json!({}));
        }
        write(&dir.join("driver.glb"),vec![
            ("Bit",round(1.,0.,13.,16)),("Chuck",round(10.,-14.,-1.,24)),
            ("Left cheek",bar(-16.,-6.,1.,10.,-6.,6.)),("Right cheek",bar(6.,16.,1.,10.,-6.,6.)),
            ("Neighboring handle",bar(8.,12.,-29.,-25.,-4.,4.))],json!({}));
        write(&dir.join("sliver.glb"),vec![
            ("Tab",bar(-1.,1.,0.,0.002,-1.,1.)),("Foil",bar(0.,3.,-15.125,-15.124,-1.,1.))],json!({}));
        write(&dir.join("tangent.glb"),vec![
            ("Runner",bar(-1.,1.,0.,2.,-1.,1.)),("Fence",bar(1.,3.,-15.,-10.,-1.,1.))],json!({}));

        let file=dir.join("linked.glb");
        write(&file,vec![("Plug",round(2.,0.,10.,12)),("Second plug",round(2.,0.,10.,12))],
            json!({"rotation":[0.,0.,0.7071067811865476,0.7071067811865476]}));
        let bytes=fs::read(&file).unwrap();
        let n=u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let mut doc:Value=serde_json::from_slice(&bytes[20..20+n]).unwrap();
        doc["nodes"][1]["mesh"]=json!(0);
        doc["nodes"][1]["translation"]=json!([0.,-0.02,0.]);
        doc["nodes"][2]["children"]=json!([3]);
        doc["nodes"].as_array_mut().unwrap().push(json!({"children":[0,1],"scale":[-1.,1.,1.],"translation":[0.1,0.2,0.3]}));
        let mut chunk=serde_json::to_vec(&doc).unwrap();
        while chunk.len()%4!=0 {chunk.push(b' ')}
        let mut glb=bytes[..8].to_vec();
        glb.extend(((bytes.len()-n+chunk.len()) as u32).to_le_bytes());
        glb.extend((chunk.len() as u32).to_le_bytes());
        glb.extend(&bytes[16..20]);
        glb.extend(chunk);
        glb.extend(&bytes[20+n..]);
        fs::write(file,glb).unwrap();
    }
}
#[allow(dead_code)]
fn main(){
    let path=std::env::args().nth(1).expect("directory");
    std::fs::create_dir_all(&path).unwrap();
    shapes::build(std::path::Path::new(&path))
}
