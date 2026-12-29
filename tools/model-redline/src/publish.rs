//! Publish the interactive entry point last. Backup only files we will
//! replace and retain recovery data if the filesystem prevents rollback.
use super::*;

pub fn publish(out:&Path,a:&Path,b:&Path,files:[(&str,String);3])->Result<()>{
    fs::create_dir_all(out)?;
    let inputs=[fs::canonicalize(a)?,fs::canonicalize(b)?];
    for (name,_) in &files{
        let path=out.join(name);
        if path.try_exists()? || path.is_symlink(){
            ensure!(!path.is_symlink() && path.is_file() && !inputs.contains(&fs::canonicalize(&path)?),
                "refusing to replace {}",path.display());
        }
    }
    let stage=out.join(format!(".redline-{}",std::process::id()));
    fs::create_dir(&stage).with_context(||format!("cannot stage report at {}",stage.display()))?;
    let mut saved=vec![];
    let mut installed=vec![];
    let result=(||->Result<()>{
        for (name,content) in &files{
            fs::write(stage.join(name),content)?;
        }
        for (name,_) in files{
            let path=out.join(name);
            if path.try_exists()?{
                let backup=stage.join(format!("{name}.previous"));
                fs::rename(&path,&backup)?;
                saved.push((backup,path.clone()));
            }
            fs::rename(stage.join(name),&path)?;
            installed.push(path);
        }
        Ok(())
    })();
    if result.is_err(){
        let recovery=||format!("restore previous report from {}",stage.display());
        for path in installed.into_iter().rev(){fs::remove_file(path).with_context(recovery)?}
        for (backup,path) in saved.into_iter().rev(){fs::rename(backup,path).with_context(recovery)?}
    }
    fs::remove_dir_all(stage)?;
    result
}
