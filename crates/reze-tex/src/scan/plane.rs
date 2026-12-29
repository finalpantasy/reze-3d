//! Keep JPEG scans at one or three bytes per pixel when possible. Colored
//! scalar sources still use their red channel, never a conversion to luminance.
use super::{fit_channels, jpeg_frame, Path, Picture};

pub(super) trait Samples: Sync {
    fn dimensions(&self) -> (usize, usize);
    fn pixel(&self, i: usize) -> [u8; 4];
}

impl Samples for Picture {
    fn dimensions(&self) -> (usize, usize) { (self.w, self.h) }
    fn pixel(&self, i: usize) -> [u8; 4] { self.rgba[i] }
}

pub(super) struct Gray(usize, usize, Vec<u8>);

impl Samples for Gray {
    fn dimensions(&self) -> (usize, usize) { (self.0, self.1) }
    fn pixel(&self, i: usize) -> [u8; 4] {
        let v = self.2[i];
        [v, v, v, 255]
    }
}

impl Gray {
    fn decode(data: &[u8]) -> Option<Self> {
        use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let (w, h, 1) = jpeg_frame(data)? else { return None };
        if w == 0 || h == 0 { return None; }
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::Luma);
        let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
        d.decode_headers().ok()?;
        if d.input_colorspace()? != ColorSpace::Luma || d.info()?.pixel_density != 8 { return None; }
        let pixels = d.decode().ok()?;
        let (w, h) = d.dimensions()?;
        if w == 0 || h == 0 || w.checked_mul(h)? != pixels.len() { return None; }
        Some(Self(w, h, pixels))
    }
}

pub(super) struct Rgb(usize, usize, Vec<[u8; 3]>);

impl Samples for Rgb {
    fn dimensions(&self) -> (usize, usize) { (self.0, self.1) }
    fn pixel(&self, i: usize) -> [u8; 4] {
        let [r, g, b] = self.2[i];
        [r, g, b, 255]
    }
}

impl Rgb {
    fn decode(data: &[u8]) -> Option<Self> {
        use zune_jpeg::zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let (w, h, 3) = jpeg_frame(data)? else { return None };
        if w == 0 || h == 0 { return None; }
        let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
        d.decode_headers().ok()?;
        // Use the same YCbCr conversion as Picture, omitting only opaque alpha.
        // Leave deferred heights, other color spaces and precisions to Picture.
        if d.input_colorspace()? != ColorSpace::YCbCr || d.info()?.pixel_density != 8 { return None; }
        let (w, h) = d.dimensions()?;
        if w == 0 || h == 0 { return None; }
        let count = w.checked_mul(h)?;
        let mut pixels = Vec::<[u8; 3]>::new();
        pixels.try_reserve_exact(count).ok()?;
        pixels.resize(count, [0; 3]);
        d.decode_into(pixels.as_flattened_mut()).ok()?;
        Some(Self(w, h, pixels))
    }
}

pub(super) enum Plane {
    Rgba(Picture),
    Rgb(Rgb),
    Gray(Gray),
}

impl Plane {
    pub fn load<const N: usize>(path: &Path) -> Option<Self> {
        reze_files::used(path);
        Self::decode::<N>(&std::fs::read(path).ok()?, path)
    }

    pub fn decode<const N: usize>(data: &[u8], path: &Path) -> Option<Self> {
        if N == 1 {
            if let Some(m) = Gray::decode(data) { return Some(Self::Gray(m)); }
        } else if N == 3 {
            if let Some(m) = Rgb::decode(data) { return Some(Self::Rgb(m)); }
        }
        Picture::decode(data, &path.to_string_lossy()).ok().map(Self::Rgba)
    }

    pub fn fit<const N: usize>(&self, size: usize, ru: f32, rv: f32) -> Vec<[f32; N]> {
        match self {
            Self::Gray(p) => fit_channels::<N>(p, size, ru, rv),
            Self::Rgb(p) => fit_channels::<N>(p, size, ru, rv),
            Self::Rgba(p) => fit_channels::<N>(p, size, ru, rv),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_jpeg_omits_only_opaque_alpha_for_every_scan_fit() {
        use jpeg_encoder::SamplingFactor::{F_1_1, F_1_2, F_2_1, F_2_2};
        for (w, h) in [(64, 64), (37, 19), (1, 1)] {
            let data: Vec<u8> = (0..w * h * 3).map(|i| (i * 137 + i / 7) as u8).collect();
            for factor in [F_1_1, F_1_2, F_2_1, F_2_2] {
                for progressive in [false, true] {
                    let mut bytes = Vec::new();
                    let mut e = jpeg_encoder::Encoder::new(&mut bytes, 92);
                    e.set_sampling_factor(factor);
                    e.set_progressive(progressive);
                    e.encode(&data, w as u16, h as u16, jpeg_encoder::ColorType::Rgb).unwrap();
                    let plane = Plane::decode::<3>(&bytes, Path::new("scan.jpg")).unwrap();
                    let Plane::Rgb(rgb) = &plane else { panic!("expanded an ordinary JPEG") };
                    let full = Picture::decode(&bytes, "source").unwrap();
                    assert_eq!(rgb.dimensions(), (w, h));
                    assert_eq!(rgb.2.as_flattened().len(), 3 * w * h);
                    for (i, p) in full.rgba.iter().enumerate() { assert_eq!(rgb.pixel(i), *p); }
                    for (s, ru, rv) in [(64, 1.0, 1.0), (16, 1.0, 1.0), (3, 2.0, 1.0)] {
                        let expected = fit_channels::<3>(&full, s, ru, rv);
                        let fitted = plane.fit::<3>(s, ru, rv);
                        assert_eq!(fitted.len(), expected.len());
                        for (a, b) in fitted.iter().zip(expected) {
                            assert_eq!(a.map(f32::to_bits), b.map(f32::to_bits));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn unusual_jpeg_headers_still_follow_the_picture_path() {
        let rgb = crate::picture::encode_jpeg(16, 16, &[75; 16 * 16 * 3]).unwrap();
        let header = rgb.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
        let mut deferred = rgb.clone();
        deferred[header + 5..header + 7].fill(0);
        let end = deferred.len() - 2;
        deferred.splice(end..end, [0xff, 0xdc, 0, 4, 0, 16]);
        let p = Plane::decode::<3>(&deferred, Path::new("deferred.jpg")).unwrap();
        let Plane::Rgba(full) = p else { panic!("short-circuited deferred height") };
        assert_eq!(full.rgba, Picture::decode(&rgb, "source").unwrap().rgba);
        let mut extended = rgb;
        extended[header + 1] = 0xc1;
        extended[header + 4] = 12;
        assert!(Rgb::decode(&extended).is_none());
        assert!(Plane::decode::<3>(&extended, Path::new("12-bit.jpg")).is_none());
        assert!(Plane::decode::<3>(&[0xff, 0xd8], Path::new("short.jpg")).is_none());
    }

    #[test]
    fn a_single_component_jpeg_uses_one_byte_and_keeps_every_red_sample() {
        for (w, h) in [(64, 64), (21, 15)] {
            for progressive in [false, true] {
                let data: Vec<u8> = (0..w * h).map(|i| (i * 137 + i / 7) as u8).collect();
                let mut bytes = Vec::new();
                let mut e = jpeg_encoder::Encoder::new(&mut bytes, 92);
                e.set_progressive(progressive);
                e.encode(&data, w as u16, h as u16, jpeg_encoder::ColorType::Luma).unwrap();
                let p = Plane::decode::<1>(&bytes, Path::new("scalar.jpg")).unwrap();
                let Plane::Gray(g) = &p else { panic!("expanded a scalar JPEG") };
                assert_eq!(g.2.len(), w * h);
                let full = Picture::decode(&bytes, "source").unwrap();
                for (s, ru, rv) in [(64, 1.0, 1.0), (16, 1.0, 1.0), (3, 2.0, 1.0)] {
                    let red = fit_channels::<1>(&full, s, ru, rv);
                    assert_eq!(p.fit::<1>(s, ru, rv), red);
                }
            }
        }
        let mut extended = Vec::new();
        jpeg_encoder::Encoder::new(&mut extended, 90)
            .encode(&[99; 16 * 16], 16, 16, jpeg_encoder::ColorType::Luma).unwrap();
        let header = extended.windows(2).position(|b| b == [0xff, 0xc0]).unwrap();
        extended[header + 1] = 0xc1;
        extended[header + 4] = 12;
        assert!(Gray::decode(&extended).is_none());
        assert!(Plane::decode::<1>(&extended, Path::new("12-bit.jpg")).is_none());
        let rgb = crate::picture::encode_jpeg(16, 16, &[75; 16 * 16 * 3]).unwrap();
        assert!(matches!(Plane::decode::<1>(&rgb, Path::new("color.jpg")), Some(Plane::Rgba(_))));
        assert!(Plane::decode::<1>(&[0xff, 0xd8], Path::new("short.jpg")).is_none());
    }
}
