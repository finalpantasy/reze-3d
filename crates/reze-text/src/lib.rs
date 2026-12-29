//! Letter outlines from a TrueType font found on this PC (or named by `REZE_FONT`).

use std::collections::BTreeMap;
use std::sync::Mutex;
use ttf_parser::{Face, OutlineBuilder};

pub type Contour = Vec<[f32; 2]>;

/// One letter: its outlines, in metres, x right and y up.
pub struct Glyph {
    pub contours: Vec<Contour>,
}

pub struct Line {
    pub glyphs: Vec<Glyph>,
    pub width: f32,
}

fn windows() -> String {
    std::env::var("WINDIR").unwrap_or_else(|_| "C:/Windows".into())
}

fn latin_places() -> Vec<String> {
    let win = windows();
    vec![
        format!("{win}/Fonts/DejaVuSans-Bold.ttf"),
        format!("{win}/Fonts/arialbd.ttf"),
        format!("{win}/Fonts/segoeuib.ttf"),
        "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf".into(),
        "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf".into(),
        "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf".into(),
        "/System/Library/Fonts/Supplemental/Arial Bold.ttf".into(),
    ]
}

fn cjk_places() -> Vec<String> {
    let win = windows();
    vec![
        format!("{win}/Fonts/YuGothB.ttc"),
        format!("{win}/Fonts/meiryob.ttc"),
        format!("{win}/Fonts/msyhbd.ttc"),
        format!("{win}/Fonts/msgothic.ttc"),
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc".into(),
        "/usr/share/fonts/truetype/noto/NotoSansCJK-Bold.ttc".into(),
        "/System/Library/Fonts/Hiragino Sans GB.ttc".into(),
    ]
}

/// Names the font files in use, with their size and time of change. Anything kept that holds
/// lettering is only good while this stays the same.
pub fn fonts_mark() -> String {
    let about = |own: &str, places: Vec<String>| {
        let own = std::env::var(own).ok();
        own.into_iter().chain(places).find_map(|p| file_mark(&p))
    };
    [about("REZE_FONT", latin_places()), about("REZE_CJK_FONT", cjk_places())].into_iter().flatten().collect()
}

fn file_mark(path: &str) -> Option<String> {
    let m = std::fs::metadata(path).ok()?;
    let shown = if std::path::Path::new(path).is_absolute() {
        std::borrow::Cow::Borrowed(path)
    } else {
        std::borrow::Cow::Owned(
            std::path::absolute(path)
                .map(|a| a.display().to_string())
                .unwrap_or_else(|_| path.to_string()),
        )
    };
    let stamp = match m.modified() {
        Ok(t) => match t.duration_since(std::time::UNIX_EPOCH) {
            Ok(d) => format!("+{}", d.as_nanos()),
            Err(e) => format!("-{}", e.duration().as_nanos()),
        },
        Err(_) => format!("{:x?}", reze_files::digest(path.as_ref()).ok()),
    };
    Some(format!("{shown} {} {stamp};", m.len()))
}

/// A font read by this process: its digest and bytes.
type Loaded = Mutex<BTreeMap<String, (reze_files::Digest, &'static [u8])>>;

/// The bytes of the font file at `path`, read again when the file holds something else.
fn font_file(path: &str) -> std::io::Result<&'static [u8]> {
    static FONTS: Loaded = Mutex::new(BTreeMap::new());
    reze_files::used(path);
    let held = reze_files::digest(path.as_ref())?;
    let mut fonts = FONTS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, bytes)) = fonts.get(path).filter(|f| f.0 == held) {
        return Ok(bytes);
    }
    // faces borrow the bytes for good; a font is replaced seldom enough to leave the old ones
    let bytes: &'static [u8] = std::fs::read(path)?.leak();
    fonts.insert(path.to_string(), (held, bytes));
    Ok(bytes)
}

fn font_data() -> Result<&'static [u8], String> {
    if let Ok(p) = std::env::var("REZE_FONT") {
        return font_file(&p).map_err(|e| format!("REZE_FONT: can't read '{p}': {e}"));
    }
    latin_places()
        .iter()
        .find_map(|p| font_file(p).ok())
        .ok_or_else(|| "no font found; set REZE_FONT to a .ttf file".into())
}

struct Flat {
    done: Vec<Contour>,
    now: Contour,
    scale: f32,
    dx: f32,
    dy: f32,
    steps: usize,
}

impl Flat {
    fn p(&self, x: f32, y: f32) -> [f32; 2] {
        [x * self.scale + self.dx, y * self.scale + self.dy]
    }
    fn last(&self) -> [f32; 2] {
        self.now.last().copied().unwrap_or([0.0; 2])
    }
}

impl OutlineBuilder for Flat {
    fn move_to(&mut self, x: f32, y: f32) {
        self.close();
        let p = self.p(x, y);
        self.now.push(p);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.p(x, y);
        self.now.push(p);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, b, c) = (self.last(), self.p(x1, y1), self.p(x, y));
        for i in 1..=self.steps {
            let t = i as f32 / self.steps as f32;
            let s = 1.0 - t;
            self.now
                .push([0, 1].map(|k| s * s * a[k] + 2.0 * s * t * b[k] + t * t * c[k]));
        }
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (a, b, c, d) = (self.last(), self.p(x1, y1), self.p(x2, y2), self.p(x, y));
        for i in 1..=self.steps {
            let t = i as f32 / self.steps as f32;
            let s = 1.0 - t;
            self.now.push([0, 1].map(|k| {
                s * s * s * a[k] + 3.0 * s * s * t * b[k] + 3.0 * s * t * t * c[k] + t * t * t * d[k]
            }));
        }
    }
    fn close(&mut self) {
        let mut c = std::mem::take(&mut self.now);
        // drop repeated points, including the closing one
        c.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-7);
        if c.len() > 1 {
            let (a, b) = (c[0], c[c.len() - 1]);
            if (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-7 {
                c.pop();
            }
        }
        if c.len() >= 3 {
            self.done.push(c);
        }
    }
}

fn cjk_font_data() -> Option<&'static [u8]> {
    let own = std::env::var("REZE_CJK_FONT").ok();
    own.into_iter().chain(cjk_places()).find_map(|p| font_file(&p).ok())
}

/// `text` with capitals `height` metres tall, centred on the origin. `steps` cuts each curve.
pub fn line(text: &str, height: f32, steps: usize) -> Result<Line, String> {
    if text.trim().is_empty() || text.chars().count() > 80 {
        return Err("text needs 1 to 80 characters".into());
    }
    let face = Face::parse(font_data()?, 0).map_err(|e| format!("bad font: {e}"))?;
    let cjk_face = cjk_font_data().and_then(|d| Face::parse(d, 0).ok());
    let cap = face
        .capital_height()
        .map_or(face.units_per_em() as f32 * 0.72, f32::from);
    let scale = height / cap.max(1.0);
    let cjk_scale = cjk_face.as_ref().map(|cf| {
        let cc = cf
            .capital_height()
            .map_or(cf.units_per_em() as f32 * 0.78, f32::from);
        height / cc.max(1.0)
    });
    let resolve = |c: char| -> Option<(bool, ttf_parser::GlyphId, f32)> {
        if let Some(id) = face.glyph_index(c) {
            let adv = face
                .glyph_hor_advance(id)
                .map_or(face.units_per_em() as f32 * 0.3, f32::from)
                * scale;
            return Some((false, id, adv));
        }
        if let (Some(cf), Some(cs)) = (&cjk_face, cjk_scale) {
            if let Some(id) = cf.glyph_index(c) {
                let adv = cf
                    .glyph_hor_advance(id)
                    .map_or(cf.units_per_em() as f32, f32::from)
                    * cs;
                return Some((true, id, adv));
            }
        }
        None
    };
    let space_adv = face.units_per_em() as f32 * 0.3 * scale;
    let width: f32 = text
        .chars()
        .map(|c| resolve(c).map_or(space_adv, |r| r.2))
        .sum();
    let mut x = -width / 2.0;
    let mut glyphs = Vec::new();
    for ch in text.chars() {
        if let Some((use_cjk, id, step)) = resolve(ch) {
            let (active_face, active_scale) = if use_cjk {
                (cjk_face.as_ref().expect("cjk"), cjk_scale.expect("cjk_scale"))
            } else {
                (&face, scale)
            };
            let mut f = Flat {
                done: Vec::new(),
                now: Vec::new(),
                scale: active_scale,
                dx: x,
                dy: -height / 2.0,
                steps: steps.max(1),
            };
            active_face.outline_glyph(id, &mut f);
            f.close();
            if !f.done.is_empty() {
                glyphs.push(Glyph { contours: f.done });
            }
            x += step;
        } else if ch.is_whitespace() {
            x += space_adv;
        } else {
            return Err(format!("the font has no letter '{ch}'"));
        }
    }
    Ok(Line { glyphs, width })
}

/// Even-odd inside test.
pub fn inside(contours: &[Contour], p: [f32; 2]) -> bool {
    let mut hit = false;
    for c in contours {
        let mut a = c[c.len() - 1];
        for &b in c {
            if (a[1] > p[1]) != (b[1] > p[1])
                && p[0] < a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0])
            {
                hit = !hit;
            }
            a = b;
        }
    }
    hit
}

/// How many other contours each contour lies inside (even = solid, odd = hole).
pub fn depths(contours: &[Contour]) -> Vec<usize> {
    contours
        .iter()
        .enumerate()
        .map(|(i, c)| {
            (0..contours.len())
                .filter(|&j| j != i && inside(std::slice::from_ref(&contours[j]), c[0]))
                .count()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write_at(path: &std::path::Path, bytes: &[u8], at: SystemTime) {
        std::fs::write(path, bytes).unwrap();
        std::fs::File::options().write(true).open(path).unwrap().set_modified(at).unwrap();
    }

    #[test]
    fn fonts_mark_tracks_size_mtime_and_path() {
        let _guard = env_lock();
        let dir = std::env::temp_dir().join(format!("reze-text-mark-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f1 = dir.join("a.ttf");
        let f2 = dir.join("b.ttf");
        let t1 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let t2 = t1 + Duration::from_secs(10);
        let prev = std::env::var_os("REZE_FONT");

        write_at(&f1, b"font-bytes-1234", t1);
        std::env::set_var("REZE_FONT", &f1);
        let m1 = fonts_mark();
        let m1_repeat = fonts_mark();
        assert_eq!(m1, m1_repeat, "unchanged font should keep same mark");

        // Same bytes, different mtime: metadata mark must change without hashing contents.
        write_at(&f1, b"font-bytes-1234", t2);
        let m_mtime = fonts_mark();
        assert_ne!(m1, m_mtime, "mtime change must invalidate fonts_mark");

        // Same mtime, different size: mark must change.
        write_at(&f1, b"font-bytes-12345", t2);
        let m_size = fonts_mark();
        assert_ne!(m_mtime, m_size, "size change must invalidate fonts_mark");

        // Same bytes/size/mtime at a different path: mark must change.
        write_at(&f2, b"font-bytes-12345", t2);
        std::env::set_var("REZE_FONT", &f2);
        let m_path = fonts_mark();
        assert_ne!(m_size, m_path, "path change must invalidate fonts_mark");

        match prev {
            Some(v) => std::env::set_var("REZE_FONT", v),
            None => std::env::remove_var("REZE_FONT"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn font_file_reloads_when_replaced_with_same_size_and_mtime() {
        let dir = std::env::temp_dir().join(format!("reze-text-reload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("same.ttf");
        let path = f.to_string_lossy().to_string();
        let at = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        reze_files::new_build();
        write_at(&f, b"AAAA1111", at);
        assert_eq!(font_file(&path).unwrap(), b"AAAA1111");

        reze_files::new_build();
        write_at(&f, b"BBBB2222", at);
        assert_eq!(font_file(&path).unwrap(), b"BBBB2222");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
