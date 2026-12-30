//! Pictures in and out.
use std::io::Cursor;
use std::path::Path;

#[derive(Clone)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Vec<[u8; 4]>,
}

pub fn decode(bytes: &[u8]) -> Result<Img, String> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        let mut d = png::Decoder::new(Cursor::new(bytes));
        d.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut r = d.read_info().map_err(|e| format!("broken PNG: {e}"))?;
        let n = r.output_buffer_size().ok_or("PNG is too large")?;
        if n > 1 << 30 {
            return Err("PNG is too large (over 1 GB unpacked)".into());
        }
        let mut buf = vec![0; n];
        let i = r.next_frame(&mut buf).map_err(|e| format!("broken PNG: {e}"))?;
        let c = i.color_type.samples();
        let px = buf[..i.buffer_size()]
            .chunks_exact(c)
            .map(|p| match c {
                1 => [p[0], p[0], p[0], 255],
                2 => [p[0], p[0], p[0], p[1]],
                3 => [p[0], p[1], p[2], 255],
                _ => [p[0], p[1], p[2], p[3]],
            })
            .collect();
        return Ok(Img { w: i.width as usize, h: i.height as usize, px });
    }
    if bytes.starts_with(&[0xFF, 0xD8]) {
        use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let o = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(bytes), o);
        let buf = d.decode().map_err(|e| format!("broken JPEG: {e}"))?;
        let (w, h) = d.dimensions().ok_or("broken JPEG")?;
        let px: Vec<[u8; 4]> = buf.chunks_exact(3).map(|p| [p[0], p[1], p[2], 255]).collect();
        if px.len() != w * h {
            return Err("broken JPEG".into());
        }
        return Ok(Img { w, h, px });
    }
    Err("only PNG and JPEG pictures are read".into())
}

pub fn load(path: &Path) -> Result<Img, String> {
    reze_files::used(path);
    let b = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    decode(&b).map_err(|e| format!("{}: {e}", path.display()))
}

impl Img {
    pub fn new(w: usize, h: usize, c: [u8; 4]) -> Img {
        Img { w, h, px: vec![c; w * h] }
    }

    /// Area-averaged copy no larger than `max` on its long side, and the factor used.
    pub fn shrink(&self, max: usize) -> (Img, f32) {
        let long = self.w.max(self.h);
        if long <= max {
            return (self.clone(), 1.0);
        }
        let k = max as f32 / long as f32;
        let (w, h) = (((self.w as f32 * k).round() as usize).max(1), ((self.h as f32 * k).round() as usize).max(1));
        let mut o = Img::new(w, h, [0; 4]);
        let (sx, sy) = (self.w as f32 / w as f32, self.h as f32 / h as f32);
        for y in 0..h {
            for x in 0..w {
                let (x0, x1) = (x as f32 * sx, (x + 1) as f32 * sx);
                let (y0, y1) = (y as f32 * sy, (y + 1) as f32 * sy);
                let (mut s, mut t) = ([0.0f32; 4], 0.0);
                for yy in y0 as usize..(y1.ceil() as usize).min(self.h) {
                    let wy = (y1.min(yy as f32 + 1.0) - y0.max(yy as f32)).max(0.0);
                    for xx in x0 as usize..(x1.ceil() as usize).min(self.w) {
                        let wt = wy * (x1.min(xx as f32 + 1.0) - x0.max(xx as f32)).max(0.0);
                        let p = self.px[yy * self.w + xx];
                        for c in 0..4 {
                            s[c] += p[c] as f32 * wt;
                        }
                        t += wt;
                    }
                }
                o.px[y * w + x] = s.map(|v| (v / t.max(1e-6)).round() as u8);
            }
        }
        (o, k)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        self.stage(path)?.done().map_err(|e| format!("cannot write {}: {e}", path.display()))
    }

    pub(crate) fn stage(&self, path: &Path) -> Result<reze_files::Out, String> {
        let bad = |e: std::io::Error| format!("cannot write {}: {e}", path.display());
        let out = reze_files::Out::new(path).map_err(bad)?;
        let f = std::fs::File::create(out.path()).map_err(bad)?;
        let mut e = png::Encoder::new(std::io::BufWriter::new(f), self.w as u32, self.h as u32);
        e.set_color(png::ColorType::Rgb);
        e.set_depth(png::BitDepth::Eight);
        e.set_compression(png::Compression::Fast);
        e.set_filter(png::Filter::Up);
        let mut w = e.write_header().map_err(|e| e.to_string())?;
        let d: Vec<u8> = self.px.iter().flat_map(|p| [p[0], p[1], p[2]]).collect();
        w.write_image_data(&d).and_then(|_| w.finish()).map_err(|e| e.to_string())?;
        Ok(out)
    }

    pub fn dot(&mut self, x: f32, y: f32, r: f32, c: [u8; 3]) {
        let (x0, x1) = ((x - r).floor() as i32, (x + r).ceil() as i32);
        let (y0, y1) = ((y - r).floor() as i32, (y + r).ceil() as i32);
        for yy in y0.max(0)..=y1.min(self.h as i32 - 1) {
            for xx in x0.max(0)..=x1.min(self.w as i32 - 1) {
                if (xx as f32 - x).powi(2) + (yy as f32 - y).powi(2) <= r * r + 0.3 {
                    self.px[yy as usize * self.w + xx as usize] = [c[0], c[1], c[2], 255];
                }
            }
        }
    }

    pub fn line(&mut self, a: glam::Vec2, b: glam::Vec2, r: f32, c: [u8; 3]) {
        let n = ((b - a).length().min(8000.0) as usize).max(1);
        for i in 0..=n {
            let p = a.lerp(b, i as f32 / n as f32);
            self.dot(p.x, p.y, r, c);
        }
    }

    /// A number in a filled circle, so the picture and the list can be matched.
    pub fn badge(&mut self, x: f32, y: f32, n: usize, c: [u8; 3]) {
        const D: [[u8; 5]; 10] = [
            [7, 5, 5, 5, 7], [2, 6, 2, 2, 7], [7, 1, 7, 4, 7], [7, 1, 7, 1, 7], [5, 5, 7, 1, 1],
            [7, 4, 7, 1, 7], [7, 4, 7, 5, 7], [7, 1, 1, 1, 1], [7, 5, 7, 5, 7], [7, 5, 7, 1, 7],
        ];
        let s = n.to_string();
        let (x, y) = (x.clamp(11.0, (self.w as f32 - 12.0).max(11.0)), y.clamp(11.0, (self.h as f32 - 12.0).max(11.0)));
        self.dot(x, y, 10.5, [255, 255, 255]);
        self.dot(x, y, 9.0, c);
        let x0 = x as i32 - (s.len() as i32 * 8 - 2) / 2;
        for (i, ch) in s.bytes().enumerate() {
            for (r, bits) in D[(ch - b'0') as usize].iter().enumerate() {
                for k in 0..3 {
                    if bits >> (2 - k) & 1 == 1 {
                        for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                            let (px, py) = (x0 + i as i32 * 8 + k * 2 + dx, y as i32 - 5 + r as i32 * 2 + dy);
                            if px >= 0 && py >= 0 && (px as usize) < self.w && (py as usize) < self.h {
                                self.px[py as usize * self.w + px as usize] = [255, 255, 255, 255];
                            }
                        }
                    }
                }
            }
        }
    }
}
