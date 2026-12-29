//! Extract soft silhouette edges on a solid backdrop. Compression can
//! introduce several pixels of weak ringing outside a much stronger edge.
//! Comparing each transition with its local contrast keeps that fringe
//! outside without erasing lighter parts elsewhere in the picture.
use crate::{image::Img, refpic, scene};
use glam::Vec3;

const FLOOR: f32 = 7.0;
const LUMA: Vec3 = Vec3::new(0.299, 0.587, 0.114);

fn rgb(p: [u8; 4]) -> Vec3 {
    Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)
}

fn solid_border(image: &Img) -> Option<Vec3> {
    let (w, h) = (image.w, image.h);
    let rim = (0..w).flat_map(|x| [x, (h - 1) * w + x]).chain((0..h).flat_map(|y| [y * w, (y + 1) * w - 1]));
    let mut sum = Vec3::ZERO;
    let mut lo = Vec3::splat(255.0);
    let mut hi = Vec3::ZERO;
    for i in rim {
        let c = rgb(image.px[i]);
        lo = lo.min(c);
        hi = hi.max(c);
        sum += c;
    }
    ((hi - lo).max_element() <= 4.0).then(|| (sum / (2 * (w + h)) as f32).round())
}

pub(super) fn extract(image: &Img) -> Option<Vec<u8>> {
    let bg = solid_border(image)?;
    let (w, h) = (image.w, image.h);
    let lut: [f32; 256] = std::array::from_fn(|x| scene::to_linear(x as f32 / 255.0) * 255.0);
    let light = |c: Vec3| Vec3::from_array(c.to_array().map(|v| lut[v as usize])).dot(LUMA);
    let base = light(bg);
    // Measure light in linear RGB for mixed pixels. Compensate for the
    // steeper slope near white. Chroma is often subsampled in JPEG, but a
    // change in hue alone can be the only evidence of a light-colored edge.
    let slope = (2.0 * bg.dot(LUMA) / 255.0).max(1.0);
    let distances: Vec<_> = image
        .px
        .iter()
        .map(|&p| {
            let c = rgb(p);
            let y = (light(c) - base) / slope;
            let d = c - bg;
            let tint = d - d.element_sum() / 3.0;
            (y * y + tint.length_squared() / 6.0).sqrt()
        })
        .collect();
    let contrast = distances.as_slice();
    let mut alpha = vec![0; w * h];
    let mut solid = 0;
    let mut weak = 0;
    for (i, &c) in contrast.iter().enumerate() {
        if c < 1.0 {
            continue;
        }
        let (x, y) = (i % w, i / w);
        let around = |r: usize| {
            (y.saturating_sub(r)..=(y + r).min(h - 1))
                .flat_map(move |j| contrast[j * w + x.saturating_sub(r)..=j * w + (x + r).min(w - 1)].iter().copied())
        };
        if (FLOOR * 0.5..FLOOR * 2.0).contains(&c) {
            weak += 1;
        }
        // Only adjust transitions close to the backdrop. Interior changes
        // in material should not punch holes in the silhouette.
        if around(2).any(|v| v < FLOOR) {
            let peak = around(1).fold(2.0 * FLOOR, f32::max);
            alpha[i] = (255.0 * c / peak).round() as u8;
        } else {
            solid += 1;
            alpha[i] = 255;
        }
    }
    // Use compare's full background analysis for ambiguous photos, soft
    // shadows, and line drawings without substantial foreground interiors.
    let count = alpha.iter().filter(|&&v| v >= 128).count();
    if count < w * h / 300 || count > w * h * 93 / 100 || solid * 2 < count || weak * 4 > count {
        return None;
    }
    // Suppress isolated compression specks and fill tiny pinholes.
    for foreground in [true, false] {
        let on: Vec<_> = alpha.iter().map(|&v| (v >= 128) == foreground).collect();
        let (labels, sizes) = refpic::label(&on, w, h);
        for (i, &label) in labels.iter().enumerate() {
            if on[i] && sizes[label as usize] < (w * h / 4000).max(2) {
                alpha[i] = if foreground { 0 } else { 255 };
            }
        }
    }
    Some(alpha)
}
