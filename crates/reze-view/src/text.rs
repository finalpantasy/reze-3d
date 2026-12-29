//! Small fixed-width text drawn into an RGBA picture.

use font8x8::UnicodeFonts;

pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Premultiplied RGBA.
    pub px: Vec<u8>,
}

impl Picture {
    pub fn new(width: u32, height: u32, fill: [u8; 4]) -> Picture {
        Picture { width, height, px: fill.repeat((width * height) as usize) }
    }

    pub fn text(&mut self, x: u32, y: u32, scale: u32, ink: [u8; 4], text: &str) {
        for (n, c) in text.chars().enumerate() {
            let shape = font8x8::BASIC_FONTS.get(c).or_else(|| font8x8::LATIN_FONTS.get(c)).unwrap_or([0x7E; 8]);
            for (row, bits) in shape.iter().enumerate() {
                for col in (0..8).filter(|b| bits >> b & 1 == 1) {
                    for k in 0..scale * scale {
                        let (px, py) = (x + (n as u32 * 8 + col) * scale + k % scale, y + row as u32 * scale + k / scale);
                        if px < self.width && py < self.height {
                            let at = ((py * self.width + px) * 4) as usize;
                            self.px[at..at + 4].copy_from_slice(&ink);
                        }
                    }
                }
            }
        }
    }

    pub fn paste(&mut self, x: u32, y: u32, w: u32, px: &[u8]) {
        for (row, line) in px.chunks_exact(w as usize * 4).enumerate() {
            let at = (((y + row as u32) * self.width + x) * 4) as usize;
            self.px[at..at + line.len()].copy_from_slice(line);
        }
    }
}
