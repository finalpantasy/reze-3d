//! Clean-room single-photo to seamless 4-map PBR material synthesizer.
//!
//! Pipeline:
//! 1. High-pass quadratic + multi-scale illumination delighting ([`delight`]).
//! 2. Phase-aligned Efros-Freeman DP seam-cut tiling ([`tile`]).
//! 3. Periodic Scharr/Poisson height, OpenGL `+Y` normal, cavity AO, and ORM ([`maps`]).
//! 4. PNG export, 2x2 tiled preview `.glb` writer, and diagnostic sheet output.

pub mod delight;
pub mod maps;
pub mod square;
pub mod tile;

use std::f32::consts::{PI, TAU};
use std::io::Cursor;
use std::path::Path;

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use delight::{DelightParams, DelightReport};
pub use maps::PbrMaps;
pub use square::{synthesize_square, SquareTile};
pub use tile::{TileParams, TileReport};

const MAX_IMAGE_DIM: usize = 8192;

#[derive(Debug, Error)]
pub enum SynthError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid PNG input: {0}")]
    InvalidPng(String),
    #[error("invalid JPEG input: {0}")]
    InvalidJpeg(String),
    #[error("PNG encode error: {0}")]
    EncodePng(String),
    #[error("invalid parameter: {0}")]
    InvalidParam(String),
}

#[derive(Clone, Debug)]
pub struct RgbImage {
    pub width: usize,
    pub height: usize,
    /// Linear RGB pixels in `[0, 1]`.
    pub pixels: Vec<[f32; 3]>,
}

impl RgbImage {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![[0.0; 3]; width * height],
        }
    }

    #[inline]
    pub fn get(&self, x: usize, y: usize) -> [f32; 3] {
        self.pixels[y * self.width + x]
    }

    #[inline]
    pub fn set(&mut self, x: usize, y: usize, rgb: [f32; 3]) {
        self.pixels[y * self.width + x] = rgb;
    }

    pub fn tile_2x2(&self) -> Self {
        let mut out = Self::new(self.width * 2, self.height * 2);
        for ty in 0..2 {
            for tx in 0..2 {
                for y in 0..self.height {
                    for x in 0..self.width {
                        out.set(tx * self.width + x, ty * self.height + y, self.get(x, y));
                    }
                }
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MaterialClass {
    Masonry,
    Wood,
    PaintedMetal,
    BareMetal,
    Concrete,
    Soil,
    Fabric,
}

#[derive(Clone, Copy, Debug)]
pub struct MaterialProfile {
    pub class: MaterialClass,
    pub name: &'static str,
    pub normal_strength: f32,
    pub height_contrast: f32,
    pub lum_to_height: f32,
    pub sat_to_height: f32,
    pub hf_detail_weight: f32,
    pub roughness_base: f32,
    pub roughness_range: f32,
    pub roughness_min: f32,
    pub roughness_max: f32,
    pub metallic_base: f32,
    pub metallic_min: f32,
    pub metallic_max: f32,
    pub ao_strength: f32,
    pub ao_radius_frac: f32,
    pub delight_sigma_frac: f32,
}

pub const MATERIAL_PROFILES: [MaterialProfile; 7] = [
    MaterialProfile {
        class: MaterialClass::Masonry,
        name: "masonry",
        normal_strength: 2.4,
        height_contrast: 1.05,
        lum_to_height: 0.85,
        sat_to_height: 0.90,
        hf_detail_weight: 0.50,
        roughness_base: 0.82,
        roughness_range: 0.24,
        roughness_min: 0.62,
        roughness_max: 0.96,
        metallic_base: 0.0,
        metallic_min: 0.0,
        metallic_max: 0.0,
        ao_strength: 0.65,
        ao_radius_frac: 0.04,
        delight_sigma_frac: 0.16,
    },
    MaterialProfile {
        class: MaterialClass::Wood,
        name: "wood",
        normal_strength: 1.6,
        height_contrast: 1.0,
        lum_to_height: 0.95,
        sat_to_height: 0.15,
        hf_detail_weight: 0.55,
        roughness_base: 0.66,
        roughness_range: 0.30,
        roughness_min: 0.44,
        roughness_max: 0.86,
        metallic_base: 0.0,
        metallic_min: 0.0,
        metallic_max: 0.0,
        ao_strength: 0.45,
        ao_radius_frac: 0.035,
        delight_sigma_frac: 0.16,
    },
    MaterialProfile {
        class: MaterialClass::PaintedMetal,
        name: "painted_metal",
        normal_strength: 1.2,
        height_contrast: 0.95,
        lum_to_height: 0.85,
        sat_to_height: -0.25,
        hf_detail_weight: 0.45,
        roughness_base: 0.42,
        roughness_range: 0.32,
        roughness_min: 0.24,
        roughness_max: 0.72,
        metallic_base: 0.12,
        metallic_min: 0.0,
        metallic_max: 0.35,
        ao_strength: 0.40,
        ao_radius_frac: 0.035,
        delight_sigma_frac: 0.17,
    },
    MaterialProfile {
        class: MaterialClass::BareMetal,
        name: "bare_metal",
        normal_strength: 1.3,
        height_contrast: 0.95,
        lum_to_height: 0.80,
        sat_to_height: -0.35,
        hf_detail_weight: 0.55,
        roughness_base: 0.42,
        roughness_range: 0.30,
        roughness_min: 0.20,
        roughness_max: 0.68,
        metallic_base: 0.95,
        metallic_min: 0.85,
        metallic_max: 1.0,
        ao_strength: 0.65,
        ao_radius_frac: 0.03,
        delight_sigma_frac: 0.17,
    },
    MaterialProfile {
        class: MaterialClass::Concrete,
        name: "concrete",
        normal_strength: 1.4,
        height_contrast: 1.0,
        lum_to_height: 1.0,
        sat_to_height: 0.0,
        hf_detail_weight: 0.50,
        roughness_base: 0.82,
        roughness_range: 0.24,
        roughness_min: 0.62,
        roughness_max: 0.97,
        metallic_base: 0.0,
        metallic_min: 0.0,
        metallic_max: 0.0,
        ao_strength: 0.95,
        ao_radius_frac: 0.04,
        delight_sigma_frac: 0.16,
    },
    MaterialProfile {
        class: MaterialClass::Soil,
        name: "soil",
        normal_strength: 3.6,
        height_contrast: 1.15,
        lum_to_height: 1.0,
        sat_to_height: 0.20,
        hf_detail_weight: 0.65,
        roughness_base: 0.90,
        roughness_range: 0.20,
        roughness_min: 0.76,
        roughness_max: 0.99,
        metallic_base: 0.0,
        metallic_min: 0.0,
        metallic_max: 0.0,
        ao_strength: 1.15,
        ao_radius_frac: 0.045,
        delight_sigma_frac: 0.16,
    },
    MaterialProfile {
        class: MaterialClass::Fabric,
        name: "fabric",
        normal_strength: 1.3,
        height_contrast: 0.95,
        lum_to_height: 0.90,
        sat_to_height: 0.0,
        hf_detail_weight: 0.60,
        roughness_base: 0.85,
        roughness_range: 0.22,
        roughness_min: 0.70,
        roughness_max: 0.98,
        metallic_base: 0.0,
        metallic_min: 0.0,
        metallic_max: 0.0,
        ao_strength: 0.95,
        ao_radius_frac: 0.025,
        delight_sigma_frac: 0.16,
    },
];

impl MaterialClass {
    pub fn profile(self) -> &'static MaterialProfile {
        MATERIAL_PROFILES
            .iter()
            .find(|p| p.class == self)
            .expect("all material classes present in MATERIAL_PROFILES")
    }

    pub fn parse(name: &str) -> Result<Self, SynthError> {
        let key = name.trim().to_ascii_lowercase().replace('-', "_");
        MATERIAL_PROFILES
            .iter()
            .find(|p| p.name == key)
            .map(|p| p.class)
            .ok_or_else(|| {
                let valid: Vec<&str> = MATERIAL_PROFILES.iter().map(|p| p.name).collect();
                SynthError::InvalidParam(format!(
                    "unknown material class '{name}', expected one of: {}",
                    valid.join(", ")
                ))
            })
    }
}

#[derive(Clone, Debug)]
pub struct SynthConfig {
    pub class: MaterialClass,
    pub delight: DelightParams,
    pub tile: TileParams,
}

impl SynthConfig {
    pub fn for_class(class: MaterialClass) -> Self {
        let prof = class.profile();
        Self {
            class,
            delight: DelightParams {
                sigma_coarse_frac: prof.delight_sigma_frac,
                sigma_mid_frac: prof.delight_sigma_frac * 0.5,
                ..DelightParams::default()
            },
            tile: TileParams::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct SynthResult {
    pub albedo: RgbImage,
    pub maps: PbrMaps,
    pub delight_report: DelightReport,
    pub tile_report: TileReport,
}

/// Full photo-to-seamless-4-map-PBR pipeline.
pub fn synthesize(input: &RgbImage, cfg: &SynthConfig) -> Result<SynthResult, SynthError> {
    if input.width < 16 || input.height < 16 {
        return Err(SynthError::InvalidParam(format!(
            "image too small ({}x{}), need at least 16x16",
            input.width, input.height
        )));
    }
    if input.pixels.len() != input.width * input.height {
        return Err(SynthError::InvalidParam("pixel buffer length mismatch".into()));
    }
    let (delighted, delight_report) = delight::delight(input, cfg.delight);
    let (tiled, tile_report) = tile::make_seamless(&delighted, cfg.tile);
    let maps = maps::synthesize_maps(&tiled, cfg.class.profile());
    Ok(SynthResult {
        albedo: tiled,
        maps,
        delight_report,
        tile_report,
    })
}

/// Save `albedo.png`, `normal.png`, `orm.png`, `height.png`, and `manifest.json`.
pub fn write_pbr_bundle(
    out_dir: &Path,
    result: &SynthResult,
    class: MaterialClass,
) -> Result<PbrPngBytes, SynthError> {
    std::fs::create_dir_all(out_dir).map_err(|e| SynthError::Io {
        path: out_dir.display().to_string(),
        source: e,
    })?;
    let w = result.albedo.width as u32;
    let h = result.albedo.height as u32;
    let bytes = encode_pbr_pngs(result)?;
    write_file(&out_dir.join("albedo.png"), &bytes.albedo)?;
    write_file(&out_dir.join("normal.png"), &bytes.normal)?;
    write_file(&out_dir.join("orm.png"), &bytes.orm)?;
    write_file(&out_dir.join("height.png"), &bytes.height)?;

    let manifest = serde_json::json!({
        "material_class": class.profile().name,
        "width": w,
        "height": h,
        "delight": {
            "input_illum_cov": result.delight_report.input_illum_cov,
            "output_illum_cov": result.delight_report.output_illum_cov,
            "input_quadrant_spread": result.delight_report.input_quadrant_spread,
            "output_quadrant_spread": result.delight_report.output_quadrant_spread,
            "mean_chromaticity_shift": result.delight_report.mean_chromaticity_shift,
        },
        "tile": {
            "overlap_x": result.tile_report.overlap_x,
            "overlap_y": result.tile_report.overlap_y,
            "input_wrap_ratio": result.tile_report.input_wrap_ratio,
            "output_wrap_ratio": result.tile_report.output_wrap_ratio,
            "cut_seam_ratio": result.tile_report.cut_seam_ratio,
        },
        "normal_convention": "opengl_plus_y",
        "orm_channels": { "r": "ao", "g": "roughness", "b": "metallic" }
    });
    let json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| SynthError::InvalidParam(e.to_string()))?;
    write_file(&out_dir.join("manifest.json"), &json)?;
    Ok(bytes)
}

#[derive(Clone, Debug)]
pub struct PbrPngBytes {
    pub albedo: Vec<u8>,
    pub normal: Vec<u8>,
    pub orm: Vec<u8>,
    pub height: Vec<u8>,
}

/// The four maps as bytes: sRGB color, normal and ORM with three channels, height with one.
pub fn pbr_bytes(result: &SynthResult) -> [Vec<u8>; 4] {
    let n = result.albedo.pixels.len();

    let mut albedo_rgb = Vec::with_capacity(n * 3);
    for &p in &result.albedo.pixels {
        albedo_rgb.push(to_srgb_u8(p[0]));
        albedo_rgb.push(to_srgb_u8(p[1]));
        albedo_rgb.push(to_srgb_u8(p[2]));
    }
    let mut normal_rgb = Vec::with_capacity(n * 3);
    for &nr in &result.maps.normals {
        normal_rgb.push(to_u8(nr[0] * 0.5 + 0.5));
        normal_rgb.push(to_u8(nr[1] * 0.5 + 0.5));
        normal_rgb.push(to_u8(nr[2] * 0.5 + 0.5));
    }
    let mut orm_rgb = Vec::with_capacity(n * 3);
    for i in 0..n {
        orm_rgb.push(to_u8(result.maps.ao[i]));
        orm_rgb.push(to_u8(result.maps.roughness[i]));
        orm_rgb.push(to_u8(result.maps.metallic[i]));
    }
    let mut height_g = Vec::with_capacity(n);
    for &hv in &result.maps.height_map {
        height_g.push(to_u8(hv));
    }

    [albedo_rgb, normal_rgb, orm_rgb, height_g]
}

pub fn encode_pbr_pngs(result: &SynthResult) -> Result<PbrPngBytes, SynthError> {
    let w = result.albedo.width as u32;
    let h = result.albedo.height as u32;
    let [albedo, normal, orm, height] = pbr_bytes(result);
    Ok(PbrPngBytes {
        albedo: encode_png_rgb8(w, h, &albedo)?,
        normal: encode_png_rgb8(w, h, &normal)?,
        orm: encode_png_rgb8(w, h, &orm)?,
        height: encode_png_gray8(w, h, &height)?,
    })
}

/// True when `data` begins with the JPEG SOI marker (`0xFF 0xD8`).
pub fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0xd8])
}

/// Load a PNG or JPEG image from disk into linear RGB `[0, 1]`.
pub fn load_image_linear(path: &Path) -> Result<RgbImage, SynthError> {
    let data = std::fs::read(path).map_err(|e| SynthError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    decode_image_linear(&data)
}

/// Decode a PNG or JPEG byte slice into linear RGB `[0, 1]`.
pub fn decode_image_linear(data: &[u8]) -> Result<RgbImage, SynthError> {
    if is_jpeg(data) {
        decode_jpeg_linear(data)
    } else {
        decode_png_linear(data)
    }
}

/// Decode a JPEG byte slice into linear RGB `[0, 1]` using `zune-jpeg`.
pub fn decode_jpeg_linear(data: &[u8]) -> Result<RgbImage, SynthError> {
    let (w, h, rgb) = decode_jpeg_rgb8(data)?;
    let pixels = rgb
        .into_iter()
        .map(|p| [srgb_u8_to_linear(p[0]), srgb_u8_to_linear(p[1]), srgb_u8_to_linear(p[2])])
        .collect();
    Ok(RgbImage {
        width: w,
        height: h,
        pixels,
    })
}

/// Load a PNG or JPEG image from disk as raw 8-bit RGB (no sRGB transfer applied).
/// Useful for linear data maps such as normal, roughness, AO, ORM, or height.
pub fn load_image_u8(path: &Path) -> Result<(usize, usize, Vec<[u8; 3]>), SynthError> {
    let data = std::fs::read(path).map_err(|e| SynthError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    decode_image_u8(&data)
}

/// Decode a PNG or JPEG byte slice as raw 8-bit RGB (no sRGB transfer applied).
pub fn decode_image_u8(data: &[u8]) -> Result<(usize, usize, Vec<[u8; 3]>), SynthError> {
    if is_jpeg(data) {
        decode_jpeg_rgb8(data)
    } else {
        decode_png_rgb8(data)
    }
}

fn decode_jpeg_rgb8(data: &[u8]) -> Result<(usize, usize, Vec<[u8; 3]>), SynthError> {
    if data.is_empty() {
        return Err(SynthError::InvalidJpeg("empty JPEG buffer".into()));
    }
    let options = zune_jpeg::zune_core::options::DecoderOptions::default()
        .jpeg_set_out_colorspace(zune_jpeg::zune_core::colorspace::ColorSpace::RGB)
        .set_max_width(MAX_IMAGE_DIM)
        .set_max_height(MAX_IMAGE_DIM);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(
        zune_jpeg::zune_core::bytestream::ZCursor::new(data),
        options,
    );
    let buf = decoder
        .decode()
        .map_err(|e| SynthError::InvalidJpeg(format!("{e:?}")))?;
    let (w, h) = decoder
        .dimensions()
        .ok_or_else(|| SynthError::InvalidJpeg("missing JPEG dimensions".into()))?;
    if w == 0 || h == 0 || w > MAX_IMAGE_DIM || h > MAX_IMAGE_DIM {
        return Err(SynthError::InvalidJpeg(format!(
            "unsupported dimensions {w}x{h}"
        )));
    }
    if buf.len() < w * h * 3 {
        return Err(SynthError::InvalidJpeg("truncated JPEG pixel buffer".into()));
    }
    let pixels: Vec<[u8; 3]> = buf[..w * h * 3]
        .chunks_exact(3)
        .map(|p| [p[0], p[1], p[2]])
        .collect();
    Ok(match decoder.exif().and_then(|e| turn_of(e)) {
        Some(turn) => turned(w, h, &pixels, turn),
        None => (w, h, pixels),
    })
}

/// How the camera was held: the orientation in a photo's Exif block, 2 to 8; none when it is upright.
fn turn_of(exif: &[u8]) -> Option<u8> {
    let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    let big = match tiff.get(..2)? {
        b"MM" => true,
        b"II" => false,
        _ => return None,
    };
    let number = |at: usize, n: usize| {
        let b = tiff.get(at..at.checked_add(n)?)?;
        let add = |v: usize, x: &u8| v << 8 | usize::from(*x);
        Some(if big { b.iter().fold(0, add) } else { b.iter().rev().fold(0, add) })
    };
    let list = number(4, 4)?;
    let entries = (0..number(list, 2)?).map_while(|i| {
        let at = list.checked_add(2 + i * 12)?;
        Some((number(at, 2)?, number(at + 8, 2)?))
    });
    let turn = entries.into_iter().find(|(tag, _)| *tag == 0x0112)?.1;
    (2..=8).contains(&turn).then_some(turn as u8)
}

/// The picture as it was seen, from how its pixels are stored.
fn turned(w: usize, h: usize, px: &[[u8; 3]], turn: u8) -> (usize, usize, Vec<[u8; 3]>) {
    let (nw, nh) = if turn >= 5 { (h, w) } else { (w, h) };
    let mut out = Vec::with_capacity(px.len());
    for y in 0..nh {
        for x in 0..nw {
            let (sx, sy) = match turn {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                8 => (w - 1 - y, x),
                _ => (x, y),
            };
            out.push(px[sy * w + sx]);
        }
    }
    (nw, nh, out)
}

#[cfg(test)]
mod turn_tests {
    use super::*;

    #[test]
    fn a_photo_held_sideways_stands_up() {
        // red left, blue right, as stored
        let (r, b) = ([200, 0, 0], [0, 0, 200]);
        let px = [r, b];
        // 6: the camera was turned so that what is stored left belongs on top
        assert_eq!(turned(2, 1, &px, 6), (1, 2, vec![r, b]));
        assert_eq!(turned(2, 1, &px, 8), (1, 2, vec![b, r]));
        assert_eq!(turned(2, 1, &px, 3), (2, 1, vec![b, r]));
        // every turn keeps every pixel
        let six: Vec<[u8; 3]> = (0..6).map(|i| [i, 0, 0]).collect();
        for turn in 2..=8 {
            let mut all = turned(3, 2, &six, turn).2;
            all.sort_unstable();
            assert_eq!(all, six, "{turn}");
        }
    }

    #[test]
    fn the_turn_is_read_in_both_byte_orders() {
        let big = b"MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let little = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x08\0\0\0\0\0\0\0";
        assert_eq!(turn_of(big), Some(6));
        assert_eq!(turn_of(little), Some(8));
        // cut short, nonsense or upright: left alone
        for n in 0..20 {
            assert_eq!(turn_of(&big[..n]), None, "{n}");
        }
        assert_eq!(turn_of(b"II*\0\xff\xff\xff\xff"), None);
        assert_eq!(turn_of(b"hello there"), None);
    }

    #[test]
    fn a_tagged_jpeg_comes_out_upright() {
        // 16 x 8 stored, left half bright; tagged 6, so it is 8 x 16 with the bright half on top
        let rgb: Vec<u8> = (0..16 * 8).flat_map(|i| [if i % 16 < 8 { 230u8 } else { 20 }; 3]).collect();
        let plain = reze_tex::picture::encode_jpeg(16, 8, &rgb).unwrap();
        let tiff = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut tagged = plain[..2].to_vec();
        tagged.extend([0xff, 0xe1]);
        tagged.extend((tiff.len() as u16 + 2).to_be_bytes());
        tagged.extend(tiff);
        tagged.extend(&plain[2..]);
        let up = decode_jpeg_linear(&tagged).unwrap();
        assert_eq!((up.width, up.height), (8, 16));
        assert!(up.pixels[0][0] > 0.6 && up.pixels[8 * 15][0] < 0.1);
        assert_eq!(decode_jpeg_linear(&plain).unwrap().width, 16);
    }
}

fn decode_png_rgb8(data: &[u8]) -> Result<(usize, usize, Vec<[u8; 3]>), SynthError> {
    if data.is_empty() {
        return Err(SynthError::InvalidPng("empty PNG buffer".into()));
    }
    let mut decoder = png::Decoder::new(Cursor::new(data));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|e| SynthError::InvalidPng(e.to_string()))?;
    let info_w = reader.info().width as usize;
    let info_h = reader.info().height as usize;
    if info_w == 0 || info_h == 0 || info_w > MAX_IMAGE_DIM || info_h > MAX_IMAGE_DIM {
        return Err(SynthError::InvalidPng(format!(
            "unsupported dimensions {info_w}x{info_h}"
        )));
    }
    let buf_size = reader
        .output_buffer_size()
        .ok_or_else(|| SynthError::InvalidPng("image buffer overflows".into()))?;
    let mut buf = vec![0u8; buf_size];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| SynthError::InvalidPng(e.to_string()))?;
    let w = info.width as usize;
    let h = info.height as usize;
    let ch = info.color_type.samples();
    let frame = &buf[..info.buffer_size()];
    if frame.len() < w * h * ch {
        return Err(SynthError::InvalidPng("truncated frame data".into()));
    }
    let mut pixels = Vec::with_capacity(w * h);
    for px in frame.chunks_exact(ch).take(w * h) {
        let rgb = match ch {
            1 | 2 => [px[0], px[0], px[0]],
            _ => [px[0], px[1], px[2]],
        };
        pixels.push(rgb);
    }
    Ok((w, h, pixels))
}

/// Area-averaged downsample/resize for linear RGB images.
pub fn resize_area(src: &RgbImage, dst_w: usize, dst_h: usize) -> RgbImage {
    if src.width == dst_w && src.height == dst_h {
        return src.clone();
    }
    let mut out = RgbImage::new(dst_w, dst_h);
    let sx = src.width as f32 / dst_w as f32;
    let sy = src.height as f32 / dst_h as f32;
    for y in 0..dst_h {
        let y0 = (y as f32 * sy).floor() as usize;
        let y1 = (((y + 1) as f32 * sy).ceil() as usize).clamp(y0 + 1, src.height);
        for x in 0..dst_w {
            let x0 = (x as f32 * sx).floor() as usize;
            let x1 = (((x + 1) as f32 * sx).ceil() as usize).clamp(x0 + 1, src.width);
            let mut acc = [0.0_f32; 3];
            let mut cnt = 0.0_f32;
            for yy in y0..y1 {
                for xx in x0..x1 {
                    let p = src.get(xx, yy);
                    acc[0] += p[0];
                    acc[1] += p[1];
                    acc[2] += p[2];
                    cnt += 1.0;
                }
            }
            let inv = 1.0 / cnt.max(1.0);
            out.set(x, y, [acc[0] * inv, acc[1] * inv, acc[2] * inv]);
        }
    }
    out
}

pub fn load_png_linear(path: &Path) -> Result<RgbImage, SynthError> {
    let data = std::fs::read(path).map_err(|e| SynthError::Io {
        path: path.display().to_string(),
        source: e,
    })?;
    decode_png_linear(&data)
}

pub fn decode_png_linear(data: &[u8]) -> Result<RgbImage, SynthError> {
    let (w, h, rgb) = decode_png_rgb8(data)?;
    let pixels = rgb
        .into_iter()
        .map(|p| [srgb_u8_to_linear(p[0]), srgb_u8_to_linear(p[1]), srgb_u8_to_linear(p[2])])
        .collect();
    Ok(RgbImage {
        width: w,
        height: h,
        pixels,
    })
}

pub fn save_png_srgb(path: &Path, img: &RgbImage) -> Result<(), SynthError> {
    let mut buf = Vec::with_capacity(img.pixels.len() * 3);
    for &p in &img.pixels {
        buf.push(to_srgb_u8(p[0]));
        buf.push(to_srgb_u8(p[1]));
        buf.push(to_srgb_u8(p[2]));
    }
    let bytes = encode_png_rgb8(img.width as u32, img.height as u32, &buf)?;
    write_file(path, &bytes)
}

pub fn encode_png_rgb8(w: u32, h: u32, data: &[u8]) -> Result<Vec<u8>, SynthError> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::Filter::Adaptive);
        let mut writer = enc
            .write_header()
            .map_err(|e| SynthError::EncodePng(e.to_string()))?;
        writer
            .write_image_data(data)
            .map_err(|e| SynthError::EncodePng(e.to_string()))?;
    }
    Ok(out)
}

pub fn encode_png_gray8(w: u32, h: u32, data: &[u8]) -> Result<Vec<u8>, SynthError> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Fast);
        enc.set_filter(png::Filter::Adaptive);
        let mut writer = enc
            .write_header()
            .map_err(|e| SynthError::EncodePng(e.to_string()))?;
        writer
            .write_image_data(data)
            .map_err(|e| SynthError::EncodePng(e.to_string()))?;
    }
    Ok(out)
}

/// Write a 2x2 diagnostic strip PNG (raw 2x2 | delighted seamless 2x2 | normal 2x2 | ORM or render).
pub fn write_diagnostic_sheet(
    path: &Path,
    raw: &RgbImage,
    result: &SynthResult,
    render_override: Option<&RgbImage>,
    panel_size: usize,
) -> Result<(), SynthError> {
    let p = panel_size;
    let raw_2x2 = resize_nearest(&raw.tile_2x2(), p, p);
    let alb_2x2 = resize_nearest(&result.albedo.tile_2x2(), p, p);

    let mut norm_img = RgbImage::new(result.maps.width, result.maps.height);
    for (i, &nr) in result.maps.normals.iter().enumerate() {
        norm_img.pixels[i] = [nr[0] * 0.5 + 0.5, nr[1] * 0.5 + 0.5, nr[2] * 0.5 + 0.5];
    }
    let norm_2x2 = resize_nearest(&norm_img.tile_2x2(), p, p);

    let (br_img, br_srgb) = match render_override {
        Some(r) => (resize_nearest(r, p, p), true),
        None => {
            let mut orm_img = RgbImage::new(result.maps.width, result.maps.height);
            for i in 0..orm_img.pixels.len() {
                orm_img.pixels[i] = [
                    result.maps.ao[i],
                    result.maps.roughness[i],
                    result.maps.metallic[i],
                ];
            }
            (resize_nearest(&orm_img.tile_2x2(), p, p), false)
        }
    };

    let gap = 8usize;
    let total = p * 2 + gap;
    let mut bytes = vec![24u8; total * total * 3];
    let blit = |dst: &mut [u8], src: &RgbImage, ox: usize, oy: usize, srgb: bool| {
        for y in 0..src.height {
            for x in 0..src.width {
                let c = src.get(x, y);
                let idx = ((oy + y) * total + (ox + x)) * 3;
                if srgb {
                    dst[idx] = to_srgb_u8(c[0]);
                    dst[idx + 1] = to_srgb_u8(c[1]);
                    dst[idx + 2] = to_srgb_u8(c[2]);
                } else {
                    dst[idx] = to_u8(c[0]);
                    dst[idx + 1] = to_u8(c[1]);
                    dst[idx + 2] = to_u8(c[2]);
                }
            }
        }
    };
    blit(&mut bytes, &raw_2x2, 0, 0, true);
    blit(&mut bytes, &alb_2x2, p + gap, 0, true);
    blit(&mut bytes, &norm_2x2, 0, p + gap, false);
    blit(&mut bytes, &br_img, p + gap, p + gap, br_srgb);
    let png = encode_png_rgb8(total as u32, total as u32, &bytes)?;
    write_file(path, &png)
}

/// Write a self-contained glTF 2.0 `.glb` containing a 2x2 tiled wall slab and a lit sphere.
pub fn write_preview_glb(path: &Path, maps: &PbrPngBytes) -> Result<(), SynthError> {
    let glb = build_preview_glb(maps)?;
    write_file(path, &glb)
}

pub fn build_preview_glb(maps: &PbrPngBytes) -> Result<Vec<u8>, SynthError> {
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut tangents: Vec<[f32; 4]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();

    // 2.0m x 2.0m x 0.16m wall slab behind sphere; UVs span [0, 2] to display a 2x2 tile.
    append_box(
        &mut positions,
        &mut normals,
        &mut tangents,
        &mut uvs,
        &mut indices,
        [0.0, 1.0, -0.35],
        [2.0, 2.0, 0.16],
        2.0,
    );
    // Smooth UV sphere seated in front of the wall to reveal normal/roughness response.
    append_sphere(
        &mut positions,
        &mut normals,
        &mut tangents,
        &mut uvs,
        &mut indices,
        [0.0, 0.62, 0.36],
        0.48,
        48,
        32,
        3.0,
    );

    let mut min_p = [f32::INFINITY; 3];
    let mut max_p = [f32::NEG_INFINITY; 3];
    for p in &positions {
        for c in 0..3 {
            min_p[c] = min_p[c].min(p[c]);
            max_p[c] = max_p[c].max(p[c]);
        }
    }

    let mut bin = Vec::new();
    let push_bytes = |dst: &mut Vec<u8>, src: &[u8]| -> (usize, usize) {
        while dst.len() % 4 != 0 {
            dst.push(0);
        }
        let off = dst.len();
        dst.extend_from_slice(src);
        (off, src.len())
    };

    let (pos_off, pos_len) = push_bytes(&mut bin, &f32_3_bytes(&positions));
    let (nrm_off, nrm_len) = push_bytes(&mut bin, &f32_3_bytes(&normals));
    let (tan_off, tan_len) = push_bytes(&mut bin, &f32_4_bytes(&tangents));
    let (uv_off, uv_len) = push_bytes(&mut bin, &f32_2_bytes(&uvs));
    let (idx_off, idx_len) = push_bytes(&mut bin, &u32_bytes(&indices));
    let (alb_off, alb_len) = push_bytes(&mut bin, &maps.albedo);
    let (nor_off, nor_len) = push_bytes(&mut bin, &maps.normal);
    let (orm_off, orm_len) = push_bytes(&mut bin, &maps.orm);
    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let json = serde_json::json!({
        "asset": { "version": "2.0", "generator": "reze-pbr-synth" },
        "scene": 0,
        "scenes": [{ "nodes": [0] }],
        "nodes": [{ "name": "MaterialShowcase", "mesh": 0 }],
        "meshes": [{
            "name": "WallAndSphere",
            "primitives": [{
                "attributes": {
                    "POSITION": 0,
                    "NORMAL": 1,
                    "TANGENT": 2,
                    "TEXCOORD_0": 3
                },
                "indices": 4,
                "material": 0
            }]
        }],
        "samplers": [{
            "magFilter": 9729,
            "minFilter": 9987,
            "wrapS": 10497,
            "wrapT": 10497
        }],
        "images": [
            { "bufferView": 5, "mimeType": "image/png" },
            { "bufferView": 6, "mimeType": "image/png" },
            { "bufferView": 7, "mimeType": "image/png" }
        ],
        "textures": [
            { "sampler": 0, "source": 0 },
            { "sampler": 0, "source": 1 },
            { "sampler": 0, "source": 2 }
        ],
        "materials": [{
            "name": "SynthesizedPBR",
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0 },
                "metallicRoughnessTexture": { "index": 2 },
                "metallicFactor": 1.0,
                "roughnessFactor": 1.0
            },
            "normalTexture": { "index": 1, "scale": 1.0 },
            "occlusionTexture": { "index": 2, "strength": 1.0 }
        }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": pos_off, "byteLength": pos_len, "target": 34962 },
            { "buffer": 0, "byteOffset": nrm_off, "byteLength": nrm_len, "target": 34962 },
            { "buffer": 0, "byteOffset": tan_off, "byteLength": tan_len, "target": 34962 },
            { "buffer": 0, "byteOffset": uv_off, "byteLength": uv_len, "target": 34962 },
            { "buffer": 0, "byteOffset": idx_off, "byteLength": idx_len, "target": 34963 },
            { "buffer": 0, "byteOffset": alb_off, "byteLength": alb_len },
            { "buffer": 0, "byteOffset": nor_off, "byteLength": nor_len },
            { "buffer": 0, "byteOffset": orm_off, "byteLength": orm_len }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": positions.len(), "type": "VEC3", "min": min_p, "max": max_p },
            { "bufferView": 1, "componentType": 5126, "count": normals.len(), "type": "VEC3" },
            { "bufferView": 2, "componentType": 5126, "count": tangents.len(), "type": "VEC4" },
            { "bufferView": 3, "componentType": 5126, "count": uvs.len(), "type": "VEC2" },
            { "bufferView": 4, "componentType": 5125, "count": indices.len(), "type": "SCALAR" }
        ]
    });

    let mut json_bytes = serde_json::to_vec(&json)
        .map_err(|e| SynthError::InvalidParam(e.to_string()))?;
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(0x20);
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(b"glTF");
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn append_box(
    pos: &mut Vec<[f32; 3]>,
    nrm: &mut Vec<[f32; 3]>,
    tan: &mut Vec<[f32; 4]>,
    uv: &mut Vec<[f32; 2]>,
    idx: &mut Vec<u32>,
    center: [f32; 3],
    size: [f32; 3],
    tile_uv: f32,
) {
    let hx = size[0] * 0.5;
    let hy = size[1] * 0.5;
    let hz = size[2] * 0.5;
    let faces: [([f32; 3], [f32; 3], [f32; 3], f32, f32); 6] = [
        ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], hx, hy),
        ([0.0, 0.0, -1.0], [-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], hx, hy),
        ([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 1.0, 0.0], hz, hy),
        ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0], [0.0, 1.0, 0.0], hz, hy),
        ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0], hx, hz),
        ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0.0, 0.0, 1.0], hx, hz),
    ];
    for (n, u_dir, v_dir, su, sv) in faces {
        let depth = if n[0] != 0.0 { hx } else if n[1] != 0.0 { hy } else { hz };
        let base = pos.len() as u32;
        let u_scale = (su / hx.max(hy)) * tile_uv;
        let v_scale = (sv / hx.max(hy)) * tile_uv;
        for (a, b, uu, vv) in [
            (-1.0_f32, -1.0_f32, 0.0, v_scale),
            (1.0, -1.0, u_scale, v_scale),
            (1.0, 1.0, u_scale, 0.0),
            (-1.0, 1.0, 0.0, 0.0),
        ] {
            pos.push([
                center[0] + n[0] * depth + u_dir[0] * su * a + v_dir[0] * sv * b,
                center[1] + n[1] * depth + u_dir[1] * su * a + v_dir[1] * sv * b,
                center[2] + n[2] * depth + u_dir[2] * su * a + v_dir[2] * sv * b,
            ]);
            nrm.push(n);
            tan.push([u_dir[0], u_dir[1], u_dir[2], 1.0]);
            uv.push([uu, vv]);
        }
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

#[allow(clippy::too_many_arguments)]
fn append_sphere(
    pos: &mut Vec<[f32; 3]>,
    nrm: &mut Vec<[f32; 3]>,
    tan: &mut Vec<[f32; 4]>,
    uv: &mut Vec<[f32; 2]>,
    idx: &mut Vec<u32>,
    center: [f32; 3],
    radius: f32,
    segs: usize,
    rings: usize,
    tile_uv: f32,
) {
    let base = pos.len() as u32;
    let stride = (segs + 1) as u32;
    for r in 0..=rings {
        let v = r as f32 / rings as f32;
        let phi = v * PI;
        let sin_p = phi.sin();
        let cos_p = phi.cos();
        for s in 0..=segs {
            let u = s as f32 / segs as f32;
            let theta = u * TAU;
            let sin_t = theta.sin();
            let cos_t = theta.cos();
            let nx = sin_p * sin_t;
            let ny = cos_p;
            let nz = sin_p * cos_t;
            pos.push([
                center[0] + nx * radius,
                center[1] + ny * radius,
                center[2] + nz * radius,
            ]);
            nrm.push([nx, ny, nz]);
            tan.push([cos_t, 0.0, -sin_t, 1.0]);
            uv.push([u * tile_uv, v * tile_uv * 0.5]);
        }
    }
    for r in 0..rings as u32 {
        for s in 0..segs as u32 {
            let a = base + r * stride + s;
            let b = a + stride;
            idx.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
}

/// Deterministic synthetic demo photos (non-tileable, with optional 40% spotlight gradient).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DemoKind {
    Brick,
    Concrete,
    Wood,
    Metal,
}

impl DemoKind {
    pub fn parse(name: &str) -> Result<Self, SynthError> {
        match name.trim().to_ascii_lowercase().as_str() {
            "brick" | "masonry" => Ok(Self::Brick),
            "concrete" => Ok(Self::Concrete),
            "wood" => Ok(Self::Wood),
            "metal" => Ok(Self::Metal),
            other => Err(SynthError::InvalidParam(format!(
                "unknown demo '{other}', expected brick|concrete|wood|metal"
            ))),
        }
    }

    pub fn material_class(self) -> MaterialClass {
        match self {
            Self::Brick => MaterialClass::Masonry,
            Self::Concrete => MaterialClass::Concrete,
            Self::Wood => MaterialClass::Wood,
            Self::Metal => MaterialClass::BareMetal,
        }
    }
}

pub fn generate_demo_photo(kind: DemoKind, size: usize, diagonal_gradient: f32) -> RgbImage {
    let mut img = RgbImage::new(size, size);
    let inv = 1.0 / size.max(1) as f32;
    for y in 0..size {
        for x in 0..size {
            let u = x as f32 * inv;
            let v = y as f32 * inv;
            let base = match kind {
                DemoKind::Brick => synth_brick_pixel(x, y, size),
                DemoKind::Concrete => synth_concrete_pixel(x, y, size),
                DemoKind::Wood => synth_wood_pixel(x, y, size),
                DemoKind::Metal => synth_metal_pixel(x, y, size),
            };
            // Deliberately non-periodic diagonal lighting ramp matching real lit photo crops.
            let light = (1.0 + diagonal_gradient * ((u + v) - 1.0)).max(0.15);
            img.set(
                x,
                y,
                [
                    (base[0] * light).clamp(0.0, 1.0),
                    (base[1] * light).clamp(0.0, 1.0),
                    (base[2] * light).clamp(0.0, 1.0),
                ],
            );
        }
    }
    img
}

fn synth_brick_pixel(x: usize, y: usize, size: usize) -> [f32; 3] {
    let bw = (size as f32 / 4.3).max(20.0);
    let bh = (size as f32 / 8.7).max(10.0);
    let mortar = (bh * 0.14).max(2.0);
    // Deliberate offset shifts courses so raw borders show a stark mismatch.
    let fx = x as f32 + 11.0;
    let fy = y as f32 + 7.0;
    let row = (fy / bh).floor() as i32;
    let ry = fy - row as f32 * bh;
    let stagger = if row % 2 == 0 { 0.0 } else { bw * 0.5 };
    let sx = fx + stagger;
    let col = (sx / bw).floor() as i32;
    let rx = sx - col as f32 * bw;

    let n_hi = fbm2(x as f32 * 0.19, y as f32 * 0.19, 101);
    let n_med = fbm2(x as f32 * 0.045, y as f32 * 0.045, 202);
    let edge_jit = (n_hi - 0.5) * 1.4;
    let in_mortar = rx + edge_jit < mortar * 0.5
        || rx + edge_jit > bw - mortar * 0.5
        || ry + edge_jit < mortar * 0.5
        || ry + edge_jit > bh - mortar * 0.5;

    if in_mortar {
        let m = 0.24 + n_hi * 0.09 + n_med * 0.05;
        return [m, m, m * 0.99];
    }

    let h = hash2(col, row, 17);
    let h2 = hash2(col, row, 53);
    // Authentic kiln-fired clay brick variation in linear RGB.
    let r = 0.34 + h * 0.18 + (n_med - 0.5) * 0.10 + (n_hi - 0.5) * 0.09;
    let g = 0.11 + h * 0.05 + h2 * 0.04 + (n_med - 0.5) * 0.04 + (n_hi - 0.5) * 0.04;
    let b = 0.07 + h2 * 0.035 + (n_med - 0.5) * 0.03 + (n_hi - 0.5) * 0.03;

    // Subtle recessed bevel near mortar line.
    let d_edge = (rx - mortar * 0.5)
        .min(bw - mortar * 0.5 - rx)
        .min(ry - mortar * 0.5)
        .min(bh - mortar * 0.5 - ry);
    let bevel = (d_edge / 3.0).clamp(0.72, 1.0);
    [r * bevel, g * bevel, b * bevel]
}

fn synth_concrete_pixel(x: usize, y: usize, size: usize) -> [f32; 3] {
    let s = size.max(1) as f32;
    let fx = x as f32 + 13.0;
    let fy = y as f32 + 9.0;
    let broad = fbm2(fx * 0.021, fy * 0.021, 303);
    let mid = fbm2(fx * 0.075, fy * 0.075, 404);
    let grit = fbm2(fx * 0.33, fy * 0.33, 505);
    let pore = if hash2(x as i32, y as i32, 606) > 0.985 { -0.10 } else { 0.0 };
    // Non-periodic board formwork seam + slight patch darkening.
    let seam_y = ((fy / (s / 3.4)).fract() - 0.5).abs();
    let form = if seam_y > 0.492 { -0.07 } else { 0.0 };
    let v = (0.31 + (broad - 0.5) * 0.14 + (mid - 0.5) * 0.09 + (grit - 0.5) * 0.12 + pore + form)
        .clamp(0.06, 0.72);
    [v * 1.01, v, v * 0.97]
}

fn synth_wood_pixel(x: usize, y: usize, size: usize) -> [f32; 3] {
    let plank_h = (size as f32 / 5.3).max(16.0);
    let fx = x as f32 + 17.0;
    let fy = y as f32 + 5.0;
    let plank = (fy / plank_h).floor() as i32;
    let py = fy - plank as f32 * plank_h;
    let jx = (fx + hash2(plank, 3, 701) * size as f32) / (size as f32 * 0.77);
    let butt = (jx.fract() * size as f32 * 0.77).min((1.0 - jx.fract()) * size as f32 * 0.77);
    let seam = py < 1.8 || py > plank_h - 1.8 || butt < 1.5;
    if seam {
        return [0.07, 0.05, 0.035];
    }
    let tone = hash2(plank, jx.floor() as i32, 777);
    let warp = fbm2(fx * 0.015, fy * 0.065, 811) * 9.0;
    let ring = ((py * 0.48 + warp).sin() * 0.5 + 0.5).powf(0.8);
    let fiber = fbm2(fx * 0.04, fy * 0.45, 913);
    let base_r = 0.25 + tone * 0.13 + (ring - 0.5) * 0.09 + (fiber - 0.5) * 0.06;
    let base_g = 0.14 + tone * 0.07 + (ring - 0.5) * 0.05 + (fiber - 0.5) * 0.035;
    let base_b = 0.065 + tone * 0.035 + (ring - 0.5) * 0.025 + (fiber - 0.5) * 0.02;
    [base_r.clamp(0.04, 0.75), base_g.clamp(0.02, 0.55), base_b.clamp(0.01, 0.35)]
}

fn synth_metal_pixel(x: usize, y: usize, size: usize) -> [f32; 3] {
    let fx = x as f32 + 7.0;
    let fy = y as f32 + 13.0;
    let rib_period = (size as f32 / 6.6).max(12.0);
    let phase = (fx / rib_period) * TAU;
    let rib = phase.sin() * 0.5 + 0.5;
    let brush = fbm2(fx * 0.03, fy * 0.38, 1201);
    let patina = fbm2(fx * 0.05, fy * 0.05, 1307);
    let v = (0.38 + (rib - 0.5) * 0.22 + (brush - 0.5) * 0.10 + (patina - 0.5) * 0.12)
        .clamp(0.10, 0.85);
    [v * 0.96, v * 0.99, v * 1.04]
}

fn hash2(x: i32, y: i32, seed: u32) -> f32 {
    let mut n = (x as u32).wrapping_mul(374_761_393)
        ^ (y as u32).wrapping_mul(668_265_263)
        ^ seed.wrapping_mul(1_442_695_041);
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    n ^= n >> 16;
    (n as f32) / (u32::MAX as f32)
}

fn value_noise2(x: f32, y: f32, seed: u32) -> f32 {
    let ix = x.floor() as i32;
    let iy = y.floor() as i32;
    let fx = x - ix as f32;
    let fy = y - iy as f32;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let a = hash2(ix, iy, seed);
    let b = hash2(ix + 1, iy, seed);
    let c = hash2(ix, iy + 1, seed);
    let d = hash2(ix + 1, iy + 1, seed);
    (a + (b - a) * ux) + ((c - a) + (a - b - c + d) * ux) * uy
}

fn fbm2(x: f32, y: f32, seed: u32) -> f32 {
    value_noise2(x, y, seed) * 0.55
        + value_noise2(x * 2.03, y * 2.03, seed + 19) * 0.30
        + value_noise2(x * 4.07, y * 4.07, seed + 47) * 0.15
}

fn resize_nearest(src: &RgbImage, dst_w: usize, dst_h: usize) -> RgbImage {
    let mut out = RgbImage::new(dst_w, dst_h);
    for y in 0..dst_h {
        let sy = (y * src.height / dst_h).min(src.height - 1);
        for x in 0..dst_w {
            let sx = (x * src.width / dst_w).min(src.width - 1);
            out.set(x, y, src.get(sx, sy));
        }
    }
    out
}

fn write_file(path: &Path, bytes: &[u8]) -> Result<(), SynthError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| SynthError::Io {
                path: parent.display().to_string(),
                source: e,
            })?;
        }
    }
    std::fs::write(path, bytes).map_err(|e| SynthError::Io {
        path: path.display().to_string(),
        source: e,
    })
}

fn srgb_u8_to_linear(v: u8) -> f32 {
    let c = v as f32 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb_u8(linear: f32) -> u8 {
    let c = linear.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round().clamp(0.0, 255.0) as u8
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn f32_3_bytes(v: &[[f32; 3]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 12);
    for a in v {
        for f in a {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    out
}

fn f32_2_bytes(v: &[[f32; 2]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 8);
    for a in v {
        for f in a {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    out
}

fn f32_4_bytes(v: &[[f32; 4]]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 16);
    for a in v {
        for f in a {
            out.extend_from_slice(&f.to_le_bytes());
        }
    }
    out
}

fn u32_bytes(v: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 4);
    for &x in v {
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}
