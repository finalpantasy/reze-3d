//! Radiance panoramas share film's longitude convention. The shot shader
//! supplies its own ground, so only the upper hemisphere illuminates the model.
use crate::gltf::Res;
use crate::sky::{Sky, FINE};
use glam::{DVec3, Vec3};
use image::{codecs::hdr::HdrDecoder, ImageDecoder};
use std::io::{BufReader, Read};
use std::path::Path;

pub(super) fn load(path: &Path, strength: f32) -> Res<Sky> {
    let file = std::fs::File::open(path)
        .map_err(|e| format!("cannot open sky {}: {e}", path.display()))?;
    // Bound malformed headers, too. A raw 8K RGBE panorama is 128 MiB.
    let pixels = decode(BufReader::new(file.take(192 << 20)), strength)
        .map_err(|e| format!("cannot read sky {}: {e}", path.display()))?;
    Ok(Sky::from_picture(pixels))
}

fn decode(input: impl Read, strength: f32) -> Res<Vec<Vec3>> {
    let decoder = HdrDecoder::new(input).map_err(|e| e.to_string())?;
    let (w, h) = decoder.dimensions();
    if !(8..=8192).contains(&w) || !(4..=4096).contains(&h) {
        return Err("use a latitude/longitude .hdr from 8x4 to 8192x4096".into());
    }
    let (w, h) = (w as usize, h as usize);
    let mut rgb = vec![[0.0_f32; 3]; w * h];
    decoder
        .read_image(bytemuck::cast_slice_mut(&mut rgb))
        .map_err(|e| e.to_string())?;

    // Average footprints in linear light so a small bright source survives
    // reduction. Use doubles until metered, even for extreme RGBE exponents.
    let (tw, th) = FINE;
    let mut sky = vec![DVec3::ZERO; tw * th / 2];
    let mut meter = 0.0;
    let mut weight = 0.0;
    for y in 0..th / 2 {
        let y0 = y * h / th;
        let y1 = ((y + 1) * h / th).max(y0 + 1);
        let angle = (y as f64 + 0.5) * std::f64::consts::PI / th as f64;
        let projected = angle.sin() * angle.cos();
        for x in 0..tw {
            let x0 = x * w / tw;
            let x1 = ((x + 1) * w / tw).max(x0 + 1);
            let mut sum = DVec3::ZERO;
            for row in y0..y1 {
                for px in &rgb[row * w + x0..row * w + x1] {
                    sum += Vec3::from_array(*px).as_dvec3();
                }
            }
            let c = sum / ((y1 - y0) * (x1 - x0)) as f64;
            sky[y * tw + x] = c;
            meter += projected * c.dot(DVec3::new(0.2126, 0.7152, 0.0722));
            weight += projected;
        }
    }
    if !meter.is_finite() || meter <= 0.0 {
        return Err("the upper half of the panorama needs finite, nonzero light".into());
    }
    let gain = strength as f64 * weight / meter;
    let mut picture = vec![Vec3::ZERO; tw * th];
    for (dst, c) in picture.iter_mut().zip(sky) {
        *dst = (c * gain).as_vec3();
    }
    Ok(picture)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Vec<u8> {
        b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 4 +X 8\n".to_vec()
    }

    #[test]
    fn red_left_sky_illuminates_left_facing_surface() {
        let mut data = fixture();
        for _ in 0..4 {
            for x in 0..8 {
                // -X lies at the equirectangular seam. +X is in the middle.
                data.extend(if (2..6).contains(&x) {
                    [0, 0, 128, 129]
                } else {
                    [128, 0, 0, 129]
                });
            }
        }
        let sky = Sky::from_picture(decode(&data[..], 0.5).unwrap());
        let rays = sky.rays(0, 512);
        let irradiance = |normal: Vec3| -> Vec3 {
            rays.iter()
                .filter(|r| r.dir.y > 0.0)
                .map(|r| r.light * r.dir.dot(normal).max(0.0))
                .sum()
        };
        let left = irradiance(-Vec3::X);
        let right = irradiance(Vec3::X);
        assert!(left.x > 10.0 * left.z && right.z > 10.0 * right.x);
        let metered = sky.up.dot(Vec3::new(0.2126, 0.7152, 0.0722));
        assert!((metered - std::f32::consts::FRAC_PI_2).abs() < 0.01);
    }

    #[test]
    fn rejects_truncated_black_and_oversized_skies() {
        let mut data = fixture();
        assert!(decode(&data[..], 1.0).is_err());
        data.extend([0; 8 * 4 * 4]);
        assert!(decode(&data[..], 1.0).unwrap_err().contains("nonzero"));
        let big = b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 4096 +X 9000\n";
        assert!(decode(&big[..], 1.0).unwrap_err().contains("8192"));
    }
}
