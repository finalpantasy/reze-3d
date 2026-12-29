use serde_json::json;
use std::{error::Error, fs, io::Cursor, path::Path};
use zune_jpeg::{
    zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions},
    JpegDecoder,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const USAGE: &str = "ground-tile OUT_DIR SOURCE_METERS COPIES SEED COLOR [--normal FILE] [--arm FILE]\nSquare opaque PNG or JPEG tiles. COPIES 2..32, output at most 4096 px and 50 m per side.";
const MAX: usize = 4096;

fn dimensions(w: usize, h: usize, copies: usize) -> Result<()> {
    if w != h || w < 8 || w > MAX / copies {
        return Err(format!(
            "expected square input 8..{} px per side, got {w}x{h}",
            MAX / copies
        )
        .into());
    }
    Ok(())
}

fn read(path: &str, copies: usize) -> Result<(usize, Vec<u8>)> {
    let bytes = fs::read(path)?;
    if bytes.starts_with(&[255, 216]) {
        let opts = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut decoder = JpegDecoder::new_with_options(ZCursor::new(&bytes), opts);
        decoder.decode_headers()?;
        let (w, h) = decoder.dimensions().ok_or("missing JPEG size")?;
        dimensions(w, h, copies)?;
        let data = decoder.decode()?;
        if data.len() != w * h * 3 {
            return Err("expected RGB JPEG".into());
        }
        return Ok((w, data));
    }
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info()?;
    let (w, h) = reader.info().size();
    dimensions(w as usize, h as usize, copies)?;
    if reader.info().animation_control.is_some() {
        return Err("animated PNG unsupported".into());
    }
    let mut data = vec![0; reader.output_buffer_size().ok_or("oversize PNG")?];
    let info = reader.next_frame(&mut data)?;
    match info.color_type {
        png::ColorType::Rgb => (),
        png::ColorType::Rgba if data.chunks_exact(4).all(|p| p[3] == 255) => {
            data = data
                .chunks_exact(4)
                .flat_map(|p| [p[0], p[1], p[2]])
                .collect()
        }
        _ => return Err("expected opaque RGB or RGBA PNG".into()),
    }
    Ok((w as usize, data))
}

fn write(path: &Path, side: usize, pixels: &[u8]) -> Result<()> {
    let mut encoder = png::Encoder::new(fs::File::create_new(path)?, side as u32, side as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(())
}

mod field;
use field::{Field, Kind};

fn run(args: &[String]) -> Result<()> {
    if args.len() < 5 || args.len() % 2 == 0 {
        return Err(USAGE.into());
    }
    let root = Path::new(&args[0]);
    let meters = args[1].parse::<f64>()?;
    let copies = args[2].parse::<usize>()?;
    let seed = args[3].parse::<u64>()?;
    let span = meters * copies as f64;
    if !(2..=32).contains(&copies) || !(0.005..=50.).contains(&span) {
        return Err("need 2..32 copies and total side 0.005..50 m".into());
    }
    let mut files = vec![(Kind::Color, &args[4])];
    for pair in args[5..].chunks_exact(2) {
        let kind = match pair[0].as_str() {
            "--normal" => Kind::Normal,
            "--arm" => Kind::Arm,
            _ => return Err(USAGE.into()),
        };
        if files.iter().any(|(k, _)| *k == kind) {
            return Err("duplicate map".into());
        }
        files.push((kind, &pair[1]));
    }
    let mut maps = vec![];
    let mut n = 0;
    for (kind, path) in files {
        let (w, data) = read(path, copies).map_err(|e| format!("{path}: {e}"))?;
        if n != 0 && w != n {
            return Err(format!("{path}: map side {w} must match color side {n}").into());
        }
        n = w;
        maps.push((kind, data));
    }
    fs::create_dir(root)
        .map_err(|e| format!("use a new output directory {}: {e}", root.display()))?;
    let dir = root.join("ground");
    fs::create_dir(&dir)?;
    let field = Field::new(n, copies, seed);
    let mut names = json!({});
    for (kind, data) in maps {
        let filename = format!("{}.png", kind.name());
        write(&dir.join(&filename), n * copies, &field.bake(kind, &data))?;
        names[kind.name()] = json!(filename);
    }
    let manifest = json!({"materials":[{"name":"ground","word":"gravel","size_m":[span,span],
        "px":n*copies,"maps":names,"licence":"See input material terms"}]});
    serde_json::to_writer_pretty(fs::File::create_new(root.join("manifest.json"))?, &manifest)?;
    println!(
        "{} px, {span} m per side. Set REZE_SCANS to {} and use scan(\"ground\").",
        n * copies,
        root.display()
    );
    Ok(())
}

fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if matches!(args.first().map(String::as_str), Some("-h" | "--help")) {
        println!("{USAGE}");
        return;
    }
    if let Err(e) = run(&args) {
        eprintln!("ground-tile: {e}");
        std::process::exit(2)
    }
}

#[cfg(test)]
mod tests;
