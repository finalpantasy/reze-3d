//! Optional real-input acceptance checks. Keep customer assets outside the package.
use serde_json::Value;
use std::{collections::BTreeMap,fs,path::PathBuf};

fn report(id:&str)->Value{
    let dir=PathBuf::from(std::env::var_os("ASSEMBLY_CORPUS").expect("set ASSEMBLY_CORPUS to a generated run"));
    serde_json::from_slice(&fs::read(dir.join(id).join("parts.json")).unwrap()).unwrap()
}
fn numbers(doc:&Value)->BTreeMap<u64,u64>{
    doc["occurrences"].as_array().unwrap().iter().map(|p|(p["node"].as_u64().unwrap(),p["part"].as_u64().unwrap())).collect()
}
#[test]
#[ignore="requires generated local examples"]
fn edits_keep_slots(){
    let comb=report("comb");
    let ids=numbers(&comb);
    assert_eq!(ids.len(),33);
    assert_eq!(comb["designs"].as_array().unwrap().len(),9);
    assert_eq!(numbers(&report("repaint")),ids);
    assert_eq!(numbers(&report("replacement")),ids);
    assert_eq!(report("duotone")["designs"].as_array().unwrap().len(),10);
    let station=report("sideways");
    assert!(station["occurrences"].as_array().unwrap().iter().all(|r|r["mirrored"]==true));
}

#[test]
#[ignore="requires generated local examples"]
fn stack_membership(){
    let comb=report("comb");
    let rows=comb["occurrences"].as_array().unwrap();
    let by_node:BTreeMap<_,_>=rows.iter().map(|p|(p["node"].as_u64().unwrap(),p)).collect();
    for row in rows{
        let name=row["name"].as_str().unwrap();
        if let Some(prefix)=name.strip_suffix("_head"){
            let parent=by_node[&row["parent"].as_u64().unwrap()];
            assert_eq!(parent["name"],format!("{prefix}_washer"));
        }
    }
    let tally=report("tally-box");
    assert_eq!(tally["designs"].as_array().unwrap().len(),12);
    let rows=tally["occurrences"].as_array().unwrap();
    for row in rows{
        let name=row["name"].as_str().unwrap();
        if let Some(suffix)=name.strip_prefix("hex_"){
            let parent=rows.iter().find(|p|p["node"]==row["parent"]).unwrap();
            assert_eq!(parent["name"],format!("washer_{suffix}"));
        }
    }
}

#[test]
#[ignore="requires generated local examples"]
fn plates(){
    for id in ["comb","tally-box","bearing"]{
        let doc=report(id);
        assert_eq!(doc["visible"],doc["occurrences"].as_array().unwrap().len(),"{id}");
        assert_eq!(doc["crossings"],0,"{id}");
        assert_eq!(doc["label_overlaps"],0,"{id}");
        assert_eq!(doc["requires_inset"],false,"{id}");
        assert_eq!(doc["pointers"],doc["designs"].as_array().unwrap().len(),"{id}");
        assert!(doc["max_reverse_error_m"].as_f64().unwrap()<1e-6);
    }
}

#[test]
#[ignore="requires generated local examples"]
fn coaxial_stacks_do_not_reverse_or_split_on_rotation(){
    let flange=report("flange");
    assert_eq!(flange["designs"].as_array().unwrap().len(),4);
    assert_eq!(flange["visible"],25);
    for design in &flange["designs"].as_array().unwrap()[1..]{
        assert_eq!(design["quantity"],8);
    }
    for row in report("comb")["occurrences"].as_array().unwrap(){
        let name=row["name"].as_str().unwrap();
        if name.starts_with("mount_") && name.ends_with("_washer"){
            assert_eq!(row["parent"],3,"end washers seat on the rail");
        }
    }
    let bearing=report("bearing");
    for row in bearing["occurrences"].as_array().unwrap(){
        assert!(row["coverage"].as_f64().unwrap()>0.75,"{} hidden by its neighbour",row["name"]);
    }
}

#[test]
#[ignore="requires generated local examples"]
fn shared_unique_and_finish_control(){
    let guide=report("guide");
    for name in ["guide","unique","strip"]{
        let doc=report(name);
        assert_eq!(numbers(&doc),numbers(&guide));
        assert_eq!(doc["occurrences"].as_array().unwrap().len(),9);
        assert_eq!(doc["designs"].as_array().unwrap().len(),7);
        assert_eq!(doc["pointers"],7);
        assert_eq!(doc["leader_obstructions"],0);
        assert_eq!(doc["designs"][4]["name"],"Bolt");
        assert_eq!(doc["visible"],9);
        assert_eq!(doc["crossings"],0);
        assert_eq!(doc["label_overlaps"],0);
        assert_eq!(doc["occurrences"][0]["surface_nodes"].as_array().unwrap().len(),1);
        for i in [3,4]{assert_eq!(doc["designs"][i]["quantity"],2)}
    }
}
