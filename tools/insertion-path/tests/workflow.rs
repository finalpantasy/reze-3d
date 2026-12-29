#[path="../examples/mechanisms.rs"]
mod mechanisms;
use serde_json::Value;
use std::{path::{Path,PathBuf},process::Command,fs};
struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self){fs::remove_dir_all(&self.0).unwrap()}
}
fn temp(tag:&str)->Temp{
    let path=std::env::temp_dir().join(format!("insertion-{tag}-{}",std::process::id()));
    fs::create_dir(&path).unwrap();
    Temp(path)
}
fn run(dir:&Path,args:&[&str],code:i32)->String{
    let output=Command::new(env!("CARGO_BIN_EXE_insertion-path")).args(args).current_dir(dir).output().unwrap();
    assert_eq!(output.status.code(),Some(code),"{args:?} {output:?}");
    String::from_utf8(output.stdout).unwrap()
}
fn result(dir:&Path,name:&str)->Value{
    serde_json::from_slice(&fs::read(dir.join(name).join("result.json")).unwrap()).unwrap()
}
#[test]
fn mechanism_replay(){
    let tmp=temp("mechanisms");
    let dir=&tmp.0;
    mechanisms::shapes::build(dir);
    for (name,ids,travel) in [
        ("occupied","a/4/0,a/4/1",Some(28.)),("room","a/3/0,a/3/1",None),
        ("shoulder","a/3/0,a/3/1",Some(36.)),("driver","a/5/0,a/5/1",Some(12.)),
        ("stack","a/5/0",Some(28.)),("aligned","a/5/0",None),
        ("sliver","a/2/0",Some(24.873)),("tangent","a/2/0",Some(23.))] {
        run(dir,&["check",&format!("{name}.glb"),name,"--move",ids,"--from","0,-40,0"],travel.is_some() as i32);
        let res=result(dir,name);
        let r=&res["routes"][0];
        assert_eq!(r["checked_pairs"],r["total_pairs"]);
        if let Some(d)=travel {
            let a=&r["first_block_mm"];
            assert!((a[1].as_f64().unwrap()-d).abs()<0.00101,"{name} {r}");
        }
    }
    let list=run(dir,&["list","linked.glb"],0);
    assert!(list.contains("a/2/3/0")&&list.contains("a/2/3/1"));
    run(dir,&["check","linked.glb","linked","--move","a/2/3/0","--from","40,0,0"],1);
    let linked=result(dir,"linked");
    assert_eq!(linked["rank"][0],1);
    assert!((linked["routes"][0]["first_block_mm"][1].as_f64().unwrap()-10.).abs()<0.00101);
    run(dir,&["check","carriage.glb","direct","--move","a/4/0","--from","20,-40,0"],1);
    run(dir,&["check","carriage.glb","detour","--move","a/4/0","--from","20,-40,0","--via","0,-40,0"],0);
    run(dir,&["replay","detour/plan.json","again"],0);
    assert_eq!(result(dir,"detour"),result(dir,"again"));
    run(dir,&["replay","direct/plan.json","again"],2);
    assert_eq!(result(dir,"detour"),result(dir,"again"));
    run(dir,&["check","linked.glb","invalid","--move","a/2/3/42","--from","40,0,0"],2);
    assert!(!dir.join("invalid").exists());
}
#[test]
#[ignore="set SLEEVE_CHECKS to the read-only directory containing through and capped"]
fn supplied_sleeves(){
    let tmp=temp("sleeves");
    let source=PathBuf::from(std::env::var_os("SLEEVE_CHECKS").expect("set SLEEVE_CHECKS"));
    let pin=PathBuf::from(std::env::var_os("INSERTION_PIN").expect("set INSERTION_PIN to pack/pin.glb"));
    for (name,status) in [("through",0),("capped",1)]{
        let assembly=source.join(name).join("prop.glb");
        run(&tmp.0,&["check",assembly.to_str().unwrap(),name,"--pin",pin.to_str().unwrap(),"--from","0,-60,0"],status);
        let res=result(&tmp.0,name);
        let r=&res["routes"][0];
        assert_eq!(r["checked_pairs"],r["total_pairs"]);
        if status==1 {
            assert!((r["first_block_mm"][1].as_f64().unwrap()-55.).abs()<=0.00101);
        }else{
            assert!(r["clearance_bounds_mm"][0].as_f64().unwrap()>2.9);
        }
    }
}
