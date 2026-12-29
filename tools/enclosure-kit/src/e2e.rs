use super::*;

#[test]
#[ignore="needs REZE and an empty KIT_PROOF folder"]
fn exported_revisions()->Result<()>{
    let dir=std::path::PathBuf::from(env::var_os("KIT_PROOF").ok_or("set KIT_PROOF")?);
    fs::create_dir(&dir)?;
    let mut report=String::from("Width / stop bore (mm) / decision\n");
    let original=include_str!("../specs/field.toml");
    for width in [60,65,68,70,100,110,120,140]{
        for bore in [10,14,16,18,44]{
            let case=original.replace("[100,", &format!("[{width},"))
                .replace("x=18, z=3, bore=16",&format!("x=18, z=3, bore={bore}"));
            let output=dir.join(format!("w{width}b{bore}"));
            let result=generate(&case,&output);
            if width>=100 && bore<=18 {
                result?;
                let model=output.join("model.glb");
                let bytes=fs::read(&model)?;
                assert!(generate(original,&output).unwrap_err().to_string().contains("exists"));
                assert_eq!(bytes,fs::read(&model)?);
                let s:Spec=toml::from_str(&case)?;
                let cuts=s.layout()?;
                let mut parts=inspect::read(&model)?;
                let lid=parts.iter_mut().find(|m|m.name=="Lid").unwrap();
                // Insert an obstruction in the nominally open right port.
                lid.faces.push([[15.,32.,1.],[21.,32.,1.],[18.,32.,6.]]);
                let err=inspect::audit(&s,&cuts,&parts).unwrap_err();
                assert!(err.to_string().contains("port_stop"),"{err}");
                report.push_str(&format!("{width} / {bore} / exported, audited, preserved, obstruction detected\n"));
                fs::remove_dir_all(output)?;
            }else{
                let err=result.unwrap_err().to_string();
                assert!(err.contains("clearance"),"{err}");
                assert!(!output.exists());
                report.push_str(&format!("{width} / {bore} / {err}\n"));
            }
        }
    }
    fs::write(dir.join("matrix.txt"),report)?;
    Ok(())
}
