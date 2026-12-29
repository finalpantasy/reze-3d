mod layout;
mod solve;
mod fit;
mod panel;
mod emit;
mod inspect;
mod sheet;
#[cfg(test)] mod tests;
#[cfg(test)] mod e2e;

use std::{env,fs,path::Path,process::Command};
use layout::Spec;
type Result<T>=std::result::Result<T,Box<dyn std::error::Error>>;

fn generate(input:&str,dest:&Path)->Result<()>{
    let s=toml::from_str::<Spec>(input)?.resolve()?;
    let cuts=s.layout()?;
    let parent=dest.parent().ok_or("provide a new output folder")?;
    if dest.exists(){return Err(format!("{} exists, choose a new revision directory",dest.display()).into())}
    if !parent.as_os_str().is_empty(){fs::create_dir_all(parent)?}
    let dir=parent.join(format!(".enclosure-{}",std::process::id()));
    fs::create_dir(&dir)?;
    let result=(||->Result<()>{
        fs::write(dir.join("spec.toml"),input)?;
        fs::write(dir.join("model.rz"),emit::source(&s,&cuts))?;
        fs::write(dir.join("panel.svg"),emit::drawing(&s,&cuts))?;
        fs::write(dir.join("JOINTS.txt"),fit::joints(&s,&cuts))?;
        fs::write(dir.join("bom.csv"),emit::bom(&s,&cuts))?;
        let reze=env::var_os("REZE").unwrap_or_else(||"reze".into());
        let run=Command::new(&reze).arg("make").arg(dir.join("model.rz")).arg("-o").arg(dir.join("model.glb"))
            .output().map_err(|e|format!("cannot start {reze:?} (set REZE to executable path): {e}"))?;
        let stderr=String::from_utf8_lossy(&run.stderr);
        if !run.status.success(){
            return Err(format!("Reze {}: {stderr} {}",run.status,String::from_utf8_lossy(&run.stdout)).into())
        }
        eprint!("{stderr}");
        let all=inspect::read(&dir.join("model.glb"))?;
        let report=inspect::audit(&s,&cuts,&all)?;
        fs::write(dir.join("inspection.txt"),report)?;
        let section=s.devices.first().map_or(cuts[0].z,|f|f.z);
        sheet::render(&all,&dir.join("views.png"),section)?;
        fs::rename(&dir,dest)?;
        Ok(())
    })();
    if result.is_err(){fs::remove_dir_all(dir)?}
    result
}

fn run()->Result<()>{
    let args:Vec<_>=env::args_os().skip(1).collect();
    match args.as_slice(){
        [spec,out]=>generate(&fs::read_to_string(spec)?,Path::new(out)),
        [cmd,spec,path] if cmd=="source"=>{
            use std::io::Write;
            let s=toml::from_str::<Spec>(&fs::read_to_string(spec)?)?.resolve()?;
            let text=emit::source(&s,&s.layout()?);
            fs::File::create_new(path)?.write_all(text.as_bytes())?;
            Ok(())
        }
        [cmd,spec,model] if cmd=="audit"=>{
            let s=toml::from_str::<Spec>(&fs::read_to_string(spec)?)?.resolve()?;
            let report=inspect::audit(&s,&s.layout()?,&inspect::read(Path::new(model))?)?;
            print!("{report}");
            Ok(())
        }
        _=>Err("usage: enclosure-kit SPEC.toml NEW_DIR | enclosure-kit source SPEC.toml NEW.rz | enclosure-kit audit SPEC.toml MODEL.glb".into())
    }
}

fn main(){
    if let Err(e)=run(){eprintln!("enclosure-kit: {e}");std::process::exit(1)}
}
