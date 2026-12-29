//! Optional independent assembly. No sample meshes or user paths in Git.
use std::{env,fs,path::PathBuf,process::Command};
use serde_json::Value;

#[test]
#[ignore="set PANEL_FIT to the read-only directory containing seat-160, seat-192 and off-axis-192"]
fn distinguish_uncertainty_from_allowed_contact(){
    let source=PathBuf::from(env::var_os("PANEL_FIT").expect("PANEL_FIT"));
    let tmp=env::temp_dir().join(format!("insertion-panel-{}",std::process::id()));
    fs::create_dir(&tmp).unwrap();
    let result=std::panic::catch_unwind(||{
        for (case,exit) in [("seat-160",2),("seat-192",0),("off-axis-192",1)] {
            let original=source.join(case).join("plan.json");
            let mut p:Value=serde_json::from_slice(&fs::read(&original).unwrap()).unwrap();
            if case=="seat-160" {
                p["moving"]=serde_json::json!(["a/22/23"]);
                p["contact"].as_array_mut().unwrap().retain(|c|c["moving"]=="a/22/23");
            }
            let model=original.parent().unwrap().join(p["assembly"].as_str().unwrap()).canonicalize().unwrap();
            p["assembly"]=serde_json::json!(model);
            let file=tmp.join("plan.json");
            fs::write(&file,serde_json::to_vec(&p).unwrap()).unwrap();
            let dir=tmp.join(case);
            let output=Command::new(env!("CARGO_BIN_EXE_insertion-path")).arg("replay").arg(file).arg(&dir).output().unwrap();
            assert_eq!(output.status.code(),Some(exit),"{output:?}");
            let review:Value=serde_json::from_slice(&fs::read(dir.join("result.json")).unwrap()).unwrap();
            let r=&review["routes"][0];
            assert_eq!(r["checked_pairs"],r["total_pairs"]);
            if exit==2 {
                let detail=&r["unresolved_pair"];
                assert_eq!(detail["moving_id"],"a/22/23");
                assert_eq!(detail["fixed_id"],"a/2/3");
                assert_ne!(detail["pair"]["faces"],r["closest"]["faces"]);
                assert!(detail["upper_mm"].as_f64().unwrap()>detail["lower_mm"].as_f64().unwrap());
                assert!(r["permitted_contacts"].as_u64().unwrap()>0);
                println!("{detail}");
            } else if exit==1 {
                assert!((r["first_block_mm"][1].as_f64().unwrap()-7.043).abs()<0.002);
            }
        }
    });
    fs::remove_dir_all(tmp).unwrap();
    if let Err(reason)=result {std::panic::resume_unwind(reason)}
}
