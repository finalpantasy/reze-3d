//! `reze photo-scan`: a photo becomes a seamless surface with a name, for `scan("name")`.

use std::path::{Path, PathBuf};

use reze_pbr_synth::{pbr_bytes, synthesize_square, MaterialClass, SynthConfig};
use reze_tex::picture::encode_jpeg;
use serde_json::{json, Value};

use crate::making::number;

pub const HELP: &str = "\
--size is the real width of what the whole photo shows, such as 1.2m, 80cm or 4ft
--name is what scripts call it: letters, digits, _ and -
--class masonry (usual), wood, painted_metal, bare_metal, concrete, soil or fabric: how rough and deep it is
--lib is the folder it goes in, `scans` in this folder unless given. A script finds the `scans` folder beside it by itself.
--max is the largest texture, 2k unless given | --replace takes the place of a surface with this name
Take the photo straight on, in even light, with several bricks or boards in it.";

struct Ask {
    photo: PathBuf,
    name: String,
    /// Metres the photo is wide.
    width: f64,
    class: MaterialClass,
    lib: PathBuf,
    max: usize,
    replace: bool,
}

fn parse(args: &[String]) -> Result<Ask, String> {
    let (mut photo, mut name, mut width) = (None, None, None);
    let (mut class, mut lib, mut max, mut replace) = (MaterialClass::Masonry, PathBuf::from("scans"), 2048, false);
    let mut rest = args.iter();
    while let Some(a) = rest.next() {
        let mut value = || rest.next().ok_or(format!("{a} needs a value"));
        match a.as_str() {
            "--name" => name = Some(value()?.clone()),
            "--size" => {
                let units = [("m", 1.0), ("cm", 0.01), ("mm", 0.001), ("in", 0.0254), ("ft", 0.3048)];
                width = Some(number(a, value()?, &units)?);
            }
            "--class" => class = MaterialClass::parse(value()?).map_err(|e| e.to_string())?,
            "--lib" => lib = value()?.into(),
            "--max" => {
                max = match value()?.as_str() {
                    "1k" => 1024,
                    "2k" => 2048,
                    "4k" => 4096,
                    v => return Err(format!("--max takes 1k, 2k or 4k, not '{v}'")),
                }
            }
            "--replace" => replace = true,
            _ if a.starts_with('-') => return Err(format!("unknown photo-scan option: {a}")),
            _ if photo.is_none() => photo = Some(PathBuf::from(a)),
            _ => return Err("photo-scan takes one photo".into()),
        }
    }
    let photo = photo.ok_or("photo-scan needs a photo: reze photo-scan PHOTO.jpg --name my_brick --size 1.2m")?;
    let name = name.ok_or("photo-scan needs a name for scripts to use: --name my_brick")?;
    let good = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(good) {
        return Err(format!("--name takes letters, digits, _ and -, and starts with a letter or digit, not '{name}'"));
    }
    let width = width.ok_or("photo-scan needs the real width of what the photo shows: --size 1.2m")?;
    if !(0.01..=50.0).contains(&width) {
        return Err(format!("--size {width}m: a photo of a surface is 1 cm to 50 m wide"));
    }
    Ok(Ask { photo, name, width, class, lib, max, replace })
}

/// The list of the folder; an empty one when there is none yet.
fn read_list(lib: &Path) -> Result<Value, String> {
    let file = lib.join("manifest.json");
    let bad = |e: String| format!("{}: {e}", file.display());
    match std::fs::read(&file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({"version": 1, "materials": []})),
        Err(e) => Err(bad(e.to_string())),
        Ok(text) => {
            let list: Value = serde_json::from_slice(&text).map_err(|e| bad(e.to_string()))?;
            if list["materials"].is_array() { Ok(list) } else { Err(bad("no materials list".into())) }
        }
    }
}

/// Windows has one folder for `Brick` and `brick`.
fn is_named(entry: &Value, name: &str) -> bool {
    entry["name"].as_str().is_some_and(|n| n.eq_ignore_ascii_case(name))
}

fn refuse_taken(a: &Ask) -> Result<(), String> {
    if a.replace {
        return Ok(());
    }
    let list = read_list(&a.lib)?;
    let listed = list["materials"].as_array().is_some_and(|all| all.iter().any(|m| is_named(m, &a.name)));
    if listed || a.lib.join(&a.name).exists() {
        return Err(format!(
            "'{}' is already in {}; choose another name, or add --replace to put this photo in its place",
            a.name,
            a.lib.display()
        ));
    }
    // one of the library would no longer be found from beside this folder
    let elsewhere = reze_tex::scan::library_dir().ok().filter(|l| l.canonicalize().ok() != a.lib.canonicalize().ok());
    match elsewhere.and_then(|_| reze_tex::scan::find(&a.name).ok()) {
        Some(s) => Err(format!(
            "scan(\"{}\") already gives '{}' of the library; choose another name, or add --replace to use this photo instead (the library stays as it is)",
            a.name, s.name
        )),
        None => Ok(()),
    }
}

fn photo_scan(args: &[String]) -> Result<String, String> {
    let a = parse(args)?;
    refuse_taken(&a)?;
    reze_files::used(&a.photo);
    let photo = reze_pbr_synth::load_image_linear(&a.photo).map_err(|e| format!("{}: {e}", a.photo.display()))?;
    let made = synthesize_square(&photo, &SynthConfig::for_class(a.class), a.max)
        .map_err(|e| format!("{}: {e}", a.photo.display()))?;
    drop(photo);
    let px = made.maps.albedo.width;
    let side = (a.width * f64::from(made.share) * 1e4).round() / 1e4;
    let [color, normal, arm, height] = pbr_bytes(&made.maps);
    let height: Vec<u8> = height.iter().flat_map(|h| [*h; 3]).collect();

    let folder = a.lib.join(&a.name);
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    let mut maps = serde_json::Map::new();
    for (key, rgb) in [("color", color), ("normal", normal), ("arm", arm), ("height", height)] {
        let file = format!("{key}.jpg");
        let jpeg = encode_jpeg(px as u32, px as u32, &rgb).map_err(|e| e.to_string())?;
        let to = folder.join(&file);
        reze_files::write(&to, jpeg).map_err(|e| format!("{}: {e}", to.display()))?;
        maps.insert(key.into(), file.into());
    }
    // read again: another photo may have come in meanwhile
    let mut list = read_list(&a.lib)?;
    let entry = json!({
        "name": a.name, "word": a.class.profile().name, "source_url": "", "licence": "your photo",
        "size_m": [side, side], "size_estimated": false, "px": px, "maps": maps,
    });
    if let Some(all) = list["materials"].as_array_mut() {
        all.retain(|m| !is_named(m, &a.name));
        all.push(entry);
    }
    let text = serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?;
    let file = a.lib.join("manifest.json");
    reze_files::write(&file, text).map_err(|e| format!("{}: {e}", file.display()))?;

    let where_ = if a.lib.file_name().is_some_and(|n| n == "scans") {
        format!("scripts beside {} find it", a.lib.display())
    } else {
        format!("set REZE_SCANS to {} for scripts to find it", a.lib.display())
    };
    let stretch = (made.stretch - 1.0) * 100.0;
    let note = if stretch.abs() < 3.0 {
        String::new()
    } else {
        format!("\nThe pattern is stretched {:.0}% to repeat in a square; a photo of a larger piece fits better.", stretch.abs())
    };
    Ok(format!(
        "{}: one tile is {side:.2} m, {px} x {px}, {} ({where_}){note}\nPaste into a script:  |> scan(\"{}\")",
        a.name,
        a.class.profile().name,
        a.name
    ))
}

pub fn cmd_photo_scan(args: &[String]) -> i32 {
    match photo_scan(args) {
        Ok(text) => {
            println!("{text}");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reze_pbr_synth::MATERIAL_PROFILES;

    fn ask(line: &str) -> Result<Ask, String> {
        parse(&line.split(' ').map(String::from).collect::<Vec<_>>())
    }

    #[test]
    fn what_was_asked_is_read_or_refused() {
        let a = ask("wall.jpg --name my_brick --size 120cm --class concrete --max 1k").unwrap();
        assert!((a.width - 1.2).abs() < 1e-9 && a.class == MaterialClass::Concrete && a.max == 1024 && !a.replace);
        assert_eq!(a.lib, Path::new("scans"));
        for (line, says) in [
            ("--name a --size 1m", "needs a photo"),
            ("a.jpg --size 1m", "needs a name"),
            ("a.jpg --name a", "real width"),
            ("a.jpg --name ../a --size 1m", "--name takes"),
            ("a.jpg --name .a --size 1m", "--name takes"),
            ("a.jpg --name a --size 900m", "1 cm to 50 m"),
            ("a.jpg --name a --size wide", "--size needs"),
            ("a.jpg --name a --size 1m --max 3k", "1k, 2k or 4k"),
            ("a.jpg --name a --size 1m --class jelly", "masonry"),
        ] {
            let e = ask(line).err().unwrap();
            assert!(e.contains(says), "{line}: {e}");
        }
    }

    #[test]
    fn the_help_names_every_class() {
        for p in &MATERIAL_PROFILES {
            assert!(HELP.contains(p.name), "{}", p.name);
        }
    }
}
