//! Independent print proof using resvg and a second XML parser.
use anyhow::{Result,ensure};
use resvg::{usvg,tiny_skia};
use std::{fs,path::PathBuf};

fn main()->Result<()>{
    let mut opt=usvg::Options::default();
    opt.fontdb_mut().load_system_fonts();
    for arg in std::env::args_os().skip(1){
        let dir=PathBuf::from(arg);
        let data=fs::read_to_string(dir.join("sheet.svg"))?;
        let doc=roxmltree::Document::parse(&data)?;
        let report:serde_json::Value=serde_json::from_slice(&fs::read(dir.join("parts.json"))?)?;
        let mut count=0;
        for dot in doc.descendants().filter(|n|n.has_attribute("data-node")){
            let id:usize=dot.attribute("data-node").unwrap().parse()?;
            let row=report["occurrences"].as_array().unwrap().iter().find(|r|r["node"]==id).unwrap();
            for (k,key) in ["cx","cy"].iter().enumerate(){
                ensure!((dot.attribute(*key).unwrap().parse::<f64>()?-row["pointer"][k].as_f64().unwrap()).abs()<0.01,"pointer mismatch");
            }
            count+=1;
        }
        ensure!(count==report["pointers"].as_u64().unwrap());
        let tree=usvg::Tree::from_data(data.as_bytes(),&opt)?;
        let size=tree.size().to_int_size();
        let mut pix=tiny_skia::Pixmap::new(size.width(),size.height()).unwrap();
        resvg::render(&tree,tiny_skia::Transform::default(),&mut pix.as_mut());
        pix.save_png(dir.join("proof.png"))?;
        println!("{} {} x {}, {count} endpoints",dir.display(),size.width(),size.height());
    }
    Ok(())
}
