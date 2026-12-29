//! Optional CLI regression. Set REZE_BIN to the local executable.
#[allow(dead_code)]
#[path="../examples/fixtures.rs"]
mod fixtures;
use std::{fs,path::PathBuf,process::Command};

struct Folder(PathBuf);
impl Drop for Folder{
    fn drop(&mut self){fs::remove_dir_all(&self.0).unwrap()}
}

#[test]
fn ground_and_interfaces_after_thickness_edit(){
    let Some(cli)=std::env::var_os("REZE_BIN") else{
        eprintln!("Set REZE_BIN to run the native rebuild check");
        return
    };
    let path=std::env::temp_dir().join(format!("rz-seat-{}",std::process::id()));
    fs::create_dir(&path).unwrap();
    let _cleanup=Folder(path.clone());
    let src=path.join("assembly.glb");
    let out=path.join("out");
    reze_io::write_glb(&fixtures::assembly(0),&src).unwrap();
    assert!(Command::new(env!("CARGO_BIN_EXE_glb-to-rz")).arg(src).arg(&out).status().unwrap().success());
    for (h,name) in [(9.,"original.glb"),(11.,"raised.glb")]{
        let output=out.join(name);
        assert!(Command::new(&cli).arg("make").arg(out.join("model.rz"))
            .args(["--no-cache","--set",&format!("plate2_thickness={h}mm"),"-o"])
            .arg(&output).status().unwrap().success());
        let file=gltf::Gltf::open(output).unwrap();
        let mut parts=vec![];
        fn visit(node:gltf::Node,parent:glam::Mat4,bytes:&[u8],parts:&mut Vec<(f32,f32)>){
            let world=parent*glam::Mat4::from_cols_array_2d(&node.transform().matrix());
            if let Some(mesh)=node.mesh(){
                let mut low=f32::INFINITY;
                let mut high=f32::NEG_INFINITY;
                for prim in mesh.primitives(){
                    for v in prim.reader(|_|Some(bytes)).read_positions().unwrap(){
                        let y=world.transform_point3(v.into()).y*1000.;
                        low=low.min(y);
                        high=high.max(y);
                    }
                }
                parts.push((low,high))
            }
            for child in node.children(){visit(child,world,bytes,parts)}
        }
        for node in file.default_scene().unwrap().nodes(){
            visit(node,glam::Mat4::IDENTITY,file.blob.as_ref().unwrap(),&mut parts)
        }
        parts.sort_by(|a,b|a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        assert_eq!(parts.len(),5);
        let target=[(0.,h),(h,h+8.),(h,h+8.),(h,h+8.),(h,h+29.)];
        for ((lo,hi),(bottom,top)) in parts.into_iter().zip(target){
            assert!((lo-bottom).abs()<0.001 && (hi-top).abs()<0.001,"{lo}..{hi} vs {bottom}..{top}")
        }
    }
}
