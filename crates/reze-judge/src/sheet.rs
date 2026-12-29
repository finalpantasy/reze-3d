//! Contact sheets drawn by the shared renderer, and the blind side-by-side.

use std::path::{Path, PathBuf};
use std::process::Command;

pub const VIEWS: &str = "35:25,0:5,90:5,215:25";
const RTSHOT: &str = "rtshot";

struct Img {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

impl Img {
    fn new(w: usize, h: usize) -> Img {
        Img { w, h, rgb: vec![40; w * h * 3] }
    }
    fn paste(&mut self, o: &Img, x: usize, y: usize) {
        for row in 0..o.h.min(self.h - y) {
            let n = o.w.min(self.w - x) * 3;
            let to = ((y + row) * self.w + x) * 3;
            self.rgb[to..to + n].copy_from_slice(&o.rgb[row * o.w * 3..row * o.w * 3 + n]);
        }
    }
    /// A large letter A or B as the column label.
    fn label(&mut self, c: char, x: usize, y: usize) {
        let rows: [u8; 7] = if c == 'A' { [14, 17, 17, 31, 17, 17, 17] } else { [30, 17, 17, 30, 17, 17, 30] };
        for (j, bits) in rows.iter().enumerate() {
            for i in 0..5 {
                if bits & (16 >> i) != 0 {
                    for dy in 0..5 {
                        let at = ((y + j * 5 + dy) * self.w + x + i * 5) * 3;
                        self.rgb[at..at + 15].fill(255);
                    }
                }
            }
        }
    }
    fn save(&self, path: &Path) -> Result<(), String> {
        let f = std::fs::File::create(path).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), self.w as u32, self.h as u32);
        e.set_color(png::ColorType::Rgb);
        e.write_header().and_then(|mut w| w.write_image_data(&self.rgb)).map_err(|e| e.to_string())
    }
    fn load(path: &Path) -> Result<Img, String> {
        let f = std::fs::File::open(path).map_err(|e| format!("no picture {}: {e}", path.display()))?;
        let mut d = png::Decoder::new(std::io::BufReader::new(f));
        d.set_transformations(png::Transformations::normalize_to_color8());
        let mut r = d.read_info().map_err(|e| e.to_string())?;
        let mut buf = vec![0; r.output_buffer_size().ok_or("picture too large")?];
        let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
        let ch = info.color_type.samples();
        let rgb = buf[..info.buffer_size()].chunks_exact(ch).flat_map(|p| if ch >= 3 { [p[0], p[1], p[2]] } else { [p[0]; 3] }).collect();
        Ok(Img { w: info.width as usize, h: info.height as usize, rgb })
    }
}

/// One column of views of a model.
fn column(model: &Path, scratch: &Path, views: &str) -> Result<Vec<Img>, String> {
    std::fs::create_dir_all(scratch).map_err(|e| e.to_string())?;
    let exe = std::env::var("REZE_JUDGE_RTSHOT").unwrap_or_else(|_| RTSHOT.into());
    views
        .split(',')
        .enumerate()
        .map(|(i, v)| {
            let out = scratch.join(format!("view{i}.png"));
            let done = Command::new(&exe)
                .arg("shot")
                .arg(model)
                .arg("--out")
                .arg(&out)
                .args(["--views", v, "--png", "--size", "640x480"])
                .output()
                .map_err(|e| format!("cannot start the renderer {exe}: {e}"))?;
            if !done.status.success() {
                return Err(format!("renderer failed on {}: {}", model.display(), String::from_utf8_lossy(&done.stderr).trim()));
            }
            Img::load(&out)
        })
        .collect()
}

/// Contact sheet of one model: DIR/<name>.png
pub fn pictures(model: &Path, dir: &Path, views: &str) -> Result<PathBuf, String> {
    let stem = model.file_stem().and_then(|s| s.to_str()).unwrap_or("model");
    let scratch = dir.join(format!(".{stem}-views"));
    let col = column(model, &scratch, views)?;
    let (w, h) = (col[0].w, col[0].h);
    let mut sheet = Img::new(w * 2 + 4, h * col.len().div_ceil(2) + 4);
    for (i, img) in col.iter().enumerate() {
        sheet.paste(img, (i % 2) * (w + 4), (i / 2) * (h + 4));
    }
    let out = dir.join(format!("{stem}.png"));
    sheet.save(&out)?;
    let _ = std::fs::remove_dir_all(scratch);
    Ok(out)
}

fn models(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot list {}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("glb")))
        .collect();
    v.sort();
    Ok(v)
}

/// Which pairs to show: same file names, or the single file of each side.
fn pairs(a: &Path, b: &Path) -> Result<Vec<(String, PathBuf, PathBuf)>, String> {
    let (la, lb) = (models(a)?, models(b)?);
    let name = |p: &PathBuf| p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut out: Vec<_> = la.iter().filter_map(|x| lb.iter().find(|y| name(x) == name(y)).map(|y| (name(x), x.clone(), y.clone()))).collect();
    if out.is_empty() && la.len() == 1 && lb.len() == 1 {
        out.push(("model".into(), la[0].clone(), lb[0].clone()));
    }
    if out.is_empty() {
        return Err("no .glb files with the same name in the two folders".into());
    }
    Ok(out)
}

/// True when side A of the pair is drawn in the left column.
pub fn a_is_left(seed: u64, index: u64) -> bool {
    let mut z = seed.wrapping_add(index.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)) & 1 == 0
}

pub fn compare(a: &Path, b: &Path, out: &Path, seed: Option<u64>, views: &str) -> Result<Vec<PathBuf>, String> {
    let seed = seed.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64));
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    // Renders happen outside OUT so no file name there gives a side away.
    let scratch = std::env::temp_dir().join(format!("reze-judge-{}", std::process::id()));
    let (mut key, mut made) = (serde_json::Map::new(), Vec::new());
    for (i, (name, pa, pb)) in pairs(a, b)?.into_iter().enumerate() {
        let left_a = a_is_left(seed, i as u64);
        let (l, r) = if left_a { (&pa, &pb) } else { (&pb, &pa) };
        let cols = [column(l, &scratch.join("l"), views)?, column(r, &scratch.join("r"), views)?];
        let (w, h) = (cols[0][0].w, cols[0][0].h);
        let mut sheet = Img::new(w * 2 + 12, h * cols[0].len() + 48);
        for (s, col) in cols.iter().enumerate() {
            for (j, img) in col.iter().enumerate() {
                sheet.paste(img, s * (w + 12), 48 + j * h);
            }
            sheet.label(if s == 0 { 'A' } else { 'B' }, s * (w + 12) + w / 2, 6);
        }
        let file = out.join(format!("{name}.png"));
        sheet.save(&file)?;
        let side = |x: bool| if x { a.display().to_string() } else { b.display().to_string() };
        key.insert(name, serde_json::json!({"A": side(left_a), "B": side(!left_a)}));
        made.push(file);
    }
    let _ = std::fs::remove_dir_all(&scratch);
    let key_file = PathBuf::from(format!("{}.key.json", out.display().to_string().trim_end_matches(['/', '\\'])));
    std::fs::write(&key_file, serde_json::to_string_pretty(&key).unwrap()).map_err(|e| e.to_string())?;
    Ok(made)
}
