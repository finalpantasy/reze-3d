//! A square tile at a known scale: a texture tile is square, but the best repeat of a photo is
//! seldom as wide as it is high.

use crate::{delight, maps, resize_area, tile, RgbImage, SynthConfig, SynthError, SynthResult, TileParams};

#[derive(Clone, Debug)]
pub struct SquareTile {
    pub maps: SynthResult,
    /// Share of the photo's width that the tile is wide.
    pub share: f32,
    /// How much wider than high the piece of photo in the tile was; 1 is not stretched at all.
    pub stretch: f32,
}

/// Side of the small copy on which the piece of the photo is chosen.
const SMALL: usize = 512;

/// Makes a seamless tile of `side` pixels at most (a power of two) out of the middle of the photo,
/// choosing a piece whose repeats across and down are the same length.
pub fn synthesize_square(photo: &RgbImage, cfg: &SynthConfig, side: usize) -> Result<SquareTile, SynthError> {
    let short = photo.width.min(photo.height);
    if short < 64 || photo.pixels.len() != photo.width * photo.height {
        return Err(SynthError::InvalidParam(format!(
            "photo too small ({}x{}), need at least 64x64",
            photo.width, photo.height
        )));
    }
    if !side.is_power_of_two() || side < 64 {
        return Err(SynthError::InvalidParam(format!("tile side {side} is not a power of two from 64 up")));
    }
    // a tile is some 0.7 of the photo, so more pixels than this are lost anyway
    let photo = &shrunk(photo, side + side / 2);
    // tar and old wood are darker than the usual least: leave them so
    let (lit, delight_report) = delight::delight(photo, delight::DelightParams { min_mean: 0.02, ..cfg.delight });
    let [across, down] = choose(&lit);
    let piece = middle(&lit, across.span, down.span);
    // colors blend over a fortieth of the photo, or a stain ends in a line where two pieces meet
    let feather_low = cfg.tile.feather_low.max(piece.width.min(piece.height) / 40);
    let params = TileParams { preserve_size: false, feather_low, ..cfg.tile };
    let (tiled, tile_report) = tile::make_seamless_near(&piece, params, [across.overlap, down.overlap]);

    let (w, h) = (tiled.width as f32, tiled.height as f32);
    let near = (w * h).sqrt();
    let up = (near.ceil() as usize).next_power_of_two();
    let px = if near < up as f32 * 0.7 { up / 2 } else { up }.min(side);
    let albedo = if px < tiled.width.min(tiled.height) {
        // resampling skips pixels when it shrinks, so blur over the edges first
        tile::resample_periodic(&tile::soften_periodic(&tiled, near / px as f32), px, px)
    } else {
        tile::resample_periodic(&tiled, px, px)
    };
    // a slope is a step from one pixel to the next, and those get smaller as the picture gets larger;
    // the root of the size keeps joints as deep as in a scan and grain from growing with them
    let mut profile = cfg.class.profile().clone();
    profile.normal_strength *= (px as f32 / 512.0).max(1.0).sqrt();
    let maps = maps::synthesize_maps(&albedo, &profile);
    Ok(SquareTile {
        maps: SynthResult { albedo, maps, delight_report, tile_report },
        share: near / photo.width as f32,
        stretch: w / h,
    })
}

fn shrunk(img: &RgbImage, short: usize) -> RgbImage {
    let now = img.width.min(img.height);
    if now <= short {
        return img.clone();
    }
    let to = |v: usize| (v * short + now / 2) / now;
    resize_area(img, to(img.width), to(img.height))
}

fn middle(img: &RgbImage, w: usize, h: usize) -> RgbImage {
    tile::extract_strip(img, (img.width - w) / 2, (img.height - h) / 2, w, h)
}

#[derive(Clone, Copy)]
struct Cut {
    /// Pixels of the photo used along this side, and how many of them the two ends share.
    span: usize,
    overlap: usize,
    /// How badly the ends match.
    error: f64,
}

impl Cut {
    fn length(&self) -> f64 {
        (self.span - self.overlap) as f64
    }
}

/// The piece of the photo to use, across and down: ends that match, equal lengths, and large.
fn choose(photo: &RgbImage) -> [Cut; 2] {
    let small = shrunk(photo, SMALL);
    let short = small.width.min(small.height);
    let cuts = |across: bool| -> Vec<Cut> {
        let whole = if across { small.width } else { small.height };
        let (from, to) = (short * 7 / 10, whole.min(short * 5 / 4));
        (0..=24)
            .flat_map(|k| {
                let span = from + (to - from) * k / 24;
                let piece = if across { middle(&small, span, short) } else { middle(&small, short, span) };
                (span / 5..=span * 2 / 5)
                    .map(move |overlap| Cut { span, overlap, error: tile::overlap_error(&piece, across, overlap, 1.0) })
            })
            .collect()
    };
    let (wide, high) = (cuts(true), cuts(false));
    let least = |c: &[Cut]| c.iter().map(|c| c.error).fold(f64::INFINITY, f64::min).max(1e-6);
    let (e0, e1) = (least(&wide), least(&high));
    let cost = |a: &Cut, b: &Cut| {
        // 4 percent of stretch weighs as much as ends that match twice as badly
        (a.length() / b.length()).ln().abs() * 35.0 + (a.error / e0).ln() * 2.0 + (b.error / e1).ln() * 2.0
            - (a.length() * b.length()).sqrt() / short as f64 * 2.0
    };
    let mut best = (f64::INFINITY, wide[0], high[0]);
    for a in &wide {
        for b in &high {
            let c = cost(a, b);
            if c < best.0 {
                best = (c, *a, *b);
            }
        }
    }
    let up = photo.width.min(photo.height) as f64 / short as f64;
    let full = |c: Cut, whole: usize| Cut {
        span: ((c.span as f64 * up).round() as usize).min(whole),
        overlap: (c.overlap as f64 * up).round() as usize,
        ..c
    };
    [full(best.1, photo.width), full(best.2, photo.height)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MaterialClass;

    /// Bricks 60 by 24 pixels, every other course half a brick over, cut off anywhere.
    fn bricks(w: usize, h: usize) -> RgbImage {
        let mut img = RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let (px, py) = (x + 17, y + 9);
                let over = if py / 24 % 2 == 0 { 0 } else { 30 };
                let joint = py % 24 < 4 || (px + over) % 60 < 4;
                let grain = ((x * 7919 + y * 104_729) % 101) as f32 / 101.0 * 0.04;
                let light = 0.7 + 0.3 * x as f32 / w as f32;
                let c = if joint { [0.55, 0.52, 0.48] } else { [0.35, 0.13, 0.08] };
                img.set(x, y, c.map(|v| (v + grain) * light));
            }
        }
        img
    }

    #[test]
    fn a_tile_is_square_seamless_and_keeps_its_scale() {
        for (w, h) in [(520, 400), (400, 520), (440, 440)] {
            let made = synthesize_square(&bricks(w, h), &SynthConfig::for_class(MaterialClass::Masonry), 512).unwrap();
            let tile = &made.maps.albedo;
            assert!(tile.width == tile.height && tile.width.is_power_of_two(), "{}", tile.width);
            assert!((made.stretch - 1.0).abs() < 0.08, "{w}x{h}: stretch {}", made.stretch);
            // whole bricks across, courses in pairs down
            let across = made.share * w as f32 * made.stretch.sqrt() / 60.0;
            let down = made.share * w as f32 / made.stretch.sqrt() / 48.0;
            assert!((across - across.round()).abs() < 0.07, "{w}x{h}: {across} bricks");
            assert!((down - down.round()).abs() < 0.09, "{w}x{h}: {down} pairs of courses");
            let seam = tile::boundary_wrap_metrics(tile).1;
            assert!(seam < 2.0, "{w}x{h}: seam {seam}");
        }
    }

    #[test]
    fn a_dark_surface_stays_dark() {
        let mut img = bricks(300, 300);
        img.pixels.iter_mut().for_each(|p| *p = p.map(|v| v * 0.2));
        let mean = |i: &RgbImage| i.pixels.iter().map(|p| delight::luminance(*p)).sum::<f32>() / i.pixels.len() as f32;
        let made = synthesize_square(&img, &SynthConfig::for_class(MaterialClass::Soil), 256).unwrap();
        let by = mean(&made.maps.albedo) / mean(&img);
        assert!((0.8..1.25).contains(&by), "{by} times as bright");
    }

    #[test]
    fn a_tiny_photo_or_odd_side_is_refused() {
        let cfg = SynthConfig::for_class(MaterialClass::Soil);
        assert!(synthesize_square(&bricks(40, 400), &cfg, 512).is_err());
        assert!(synthesize_square(&bricks(400, 400), &cfg, 500).is_err());
    }
}
