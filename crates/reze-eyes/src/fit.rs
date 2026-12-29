//! Repeated shape comparisons through a fixed camera. Load each view once,
//! then score the same mesh against all views without exporting geometry.
mod camera;
mod matte;
mod outline;
#[cfg(test)]
mod tests;

use crate::image::{self, Img};
use crate::raster::{self, Cam};
use crate::{refpic, scene::NONE};
use glam::{Vec2, Vec3};
use outline::Outline;
use serde_json::Value;
use std::{collections::HashMap, path::Path};

/// A triangle soup with world-space bounds for named landmarks. The same
/// name may span several primitives. No colors or other materials needed.
#[derive(Clone, Default)]
pub struct Mesh {
    positions: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
    parts: HashMap<String, (Vec3, Vec3)>,
}

impl Mesh {
    /// Append world-space vertices in meters and indices local to this call.
    pub fn add_part(&mut self, name: &str, positions: &[[f32; 3]], triangles: &[[u32; 3]]) -> Result<(), String> {
        if triangles.is_empty() {
            return Ok(());
        }
        let offset = self.positions.len();
        if positions.len() > u32::MAX as usize - offset {
            return Err("too many vertices to fit".into());
        }
        if !positions.iter().flatten().all(|v| v.is_finite()) {
            return Err(format!("non-finite vertex in part '{name}'"));
        }
        let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for &i in triangles.iter().flatten() {
            let Some(&p) = positions.get(i as usize) else {
                return Err(format!("triangle outside the vertex array of '{name}'"));
            };
            lo = lo.min(Vec3::from(p));
            hi = hi.max(Vec3::from(p));
        }
        self.positions.extend(positions.iter().copied().map(Vec3::from));
        self.triangles.extend(triangles.iter().map(|t| t.map(|i| i + offset as u32)));
        if let Some((a, b)) = self.parts.get_mut(name) {
            *a = a.min(lo);
            *b = b.max(hi);
        } else {
            self.parts.insert(name.to_owned(), (lo, hi));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub struct Landmark {
    pub part: String,
    /// Fractions along the x, y, z extents of the named world-space bounds.
    pub at: [f32; 3],
    /// Reference pixel, from the top left of the original picture.
    pub pixel: [f32; 2],
}

#[derive(Clone, Debug)]
pub struct Score {
    /// Sum of squares of dimensionless residuals.
    pub loss: f64,
    /// Fixed ordering and length for a given view.
    pub residuals: Vec<f64>,
    /// Optional low-resolution guidance from the same projected spans.
    /// Never changes the fine residuals, reported measurements or loss.
    pub coarse: Option<Vec<f64>>,
    /// Intersection over union of the visible silhouettes, sampled on
    /// horizontal and vertical lines with subpixel interval endpoints.
    pub iou: f64,
    /// Root mean square landmark error in original picture pixels.
    pub landmark_px: Option<f64>,
    /// Difference in visible width:height ratios divided by the larger.
    pub proportion_error: f64,
}

pub struct View {
    size: (usize, usize),
    image: Img,
    cam: Cam,
    scale: f32,
    alpha: Vec<u8>,
    ignore: Vec<bool>,
    landmarks: Vec<Landmark>,
    outline: Outline,
}

const MAX: usize = 1000;

fn mask_channel(img: &Img) -> usize {
    // Transparent background takes priority, as in compare.
    if img.px.iter().any(|p| p[3] < 128) {
        3
    } else {
        1
    }
}

fn background_mask(image: &Img) -> Result<Vec<u8>, String> {
    if let Some(alpha) = matte::extract(image) {
        return Ok(alpha);
    }
    // The background flood stops a few pixels before a hard edge. Use the
    // corrected positions and outward normals from compare's outline instead
    // of treating that margin as part of the object.
    let r = refpic::read(image, None, MAX, true)?;
    let mut alpha: Vec<_> = r.mask.ok_or("no object in the reference")?.into_iter().map(|x| if x { 255 } else { 0 }).collect();
    let mut nearest = vec![4.0 * 4.0; alpha.len()];
    for p in &r.outline.pts {
        let (x, y) = (p.q.x as usize, p.q.y as usize);
        for row in y.saturating_sub(4)..=(y + 4).min(image.h - 1) {
            for col in x.saturating_sub(4)..=(x + 4).min(image.w - 1) {
                let i = row * image.w + col;
                let delta = Vec2::new(col as f32 + 0.5, row as f32 + 0.5) - p.q;
                let d = delta.length_squared();
                if d < nearest[i] {
                    nearest[i] = d;
                    alpha[i] = (255.0 * (0.5 - delta.dot(p.n))).round() as u8;
                }
            }
        }
    }
    Ok(alpha)
}

impl View {
    /// Use a full compare / measure-ref report or an explicit camera with
    /// azimuth_deg, elevation_deg, center_m, px_per_m and optional center_px
    /// and distance_m. Without distance_m the projection is orthographic.
    /// White means foreground for mask, excluded from both shapes for ignore.
    pub fn load(
        picture: &Path,
        camera: &Value,
        mask: Option<&Path>,
        ignore: Option<&Path>,
        landmarks: Vec<Landmark>,
    ) -> Result<Self, String> {
        let full = image::load(picture)?;
        let read = |path: &Path| {
            let m = image::load(path)?;
            if (m.w, m.h) != (full.w, full.h) {
                return Err(format!("{} is {}x{}, expected {}x{} to match the reference", path.display(), m.w, m.h, full.w, full.h));
            }
            Ok(m.shrink(MAX).0)
        };
        let mask = mask.map(read).transpose()?;
        let ignore = ignore.map(read).transpose()?;
        Self::prepare(full, camera, mask, ignore, landmarks)
    }

    fn prepare(full: Img, camera: &Value, mask: Option<Img>, ignore: Option<Img>, landmarks: Vec<Landmark>) -> Result<Self, String> {
        let size = (full.w, full.h);
        let (image, scale) = full.shrink(MAX);
        drop(full);
        let (w, h) = (image.w, image.h);
        if w < 32 || h < 32 {
            return Err("the reference is too small. Use a picture at least 32 pixels on each side".into());
        }
        let cam = camera::read(camera, size.0, size.1)?.scaled(scale);
        let ignore: Vec<bool> = match ignore {
            Some(m) => {
                let channel = mask_channel(&m);
                m.px.iter().map(|p| p[channel] >= 128).collect()
            }
            None => vec![false; w * h],
        };
        let alpha: Vec<u8> = if let Some(m) = mask {
            let channel = mask_channel(&m);
            m.px.iter().map(|p| p[channel]).collect()
        } else if mask_channel(&image) == 3 {
            image.px.iter().map(|p| p[3]).collect()
        } else {
            background_mask(&image)?
        };
        if !alpha.iter().zip(&ignore).any(|(&p, &skip)| p < 128 && !skip) {
            return Err("no visible background in the reference. Check mask and ignore".into());
        }
        for mark in &landmarks {
            if mark.part.is_empty() || !mark.at.iter().all(|a| (0.0..=1.0).contains(a)) {
                return Err("each landmark needs a part and a position within [0,1] on each axis".into());
            }
            let [x, y] = mark.pixel;
            if !(0.0..size.0 as f32).contains(&x) || !(0.0..size.1 as f32).contains(&y) {
                return Err(format!("landmark '{}' falls outside the reference", mark.part));
            }
            if ignore[((y * scale) as usize).min(h - 1) * w + ((x * scale) as usize).min(w - 1)] {
                return Err(format!("landmark '{}' falls in an ignored area", mark.part));
            }
        }
        let outline = Outline::new(w, h, &alpha, &ignore)?;
        Ok(Self { size, image, cam, scale, alpha, ignore, landmarks, outline })
    }

    pub fn size(&self) -> (usize, usize) {
        self.size
    }

    fn project(&self, p: Vec3) -> Result<Vec2, String> {
        let (q, z) = self.cam.project(p);
        if !q.is_finite() || !z.is_finite() || self.cam.w(z) < 0.02 {
            return Err("invalid projection. Check the camera distance and model bounds".into());
        }
        Ok(q)
    }

    fn landmark(&self, mesh: &Mesh, mark: &Landmark) -> Result<(Vec2, Vec2), String> {
        let &(a, b) = mesh.parts.get(&mark.part).ok_or_else(|| format!("no part is called '{}'", mark.part))?;
        let p = a + (b - a) * Vec3::from(mark.at);
        Ok((self.project(p)?, Vec2::from(mark.pixel) * self.scale))
    }

    /// Set `coarse` to include a smoother response for large initial moves.
    pub fn score(&self, mesh: &Mesh, coarse: bool) -> Result<Score, String> {
        if mesh.triangles.is_empty() {
            return Err("no triangles in the model".into());
        }
        let projected = mesh.positions.iter().map(|&p| self.project(p)).collect::<Result<Vec<_>, _>>()?;
        let mut score = self.outline.score(&projected, &mesh.triangles, coarse);
        if !self.landmarks.is_empty() {
            let n = self.landmarks.len() as f64;
            let unit = n.sqrt() * self.outline.diagonal();
            let mut sum = 0.0;
            for mark in &self.landmarks {
                let (got, want) = self.landmark(mesh, mark)?;
                let d = (got - want).as_dvec2();
                sum += d.length_squared();
                let offset = [d.x / unit, d.y / unit];
                score.residuals.extend(offset);
                if let Some(r) = &mut score.coarse {
                    r.extend(offset);
                }
            }
            score.landmark_px = Some((sum / n).sqrt() / f64::from(self.scale));
        }
        score.loss = score.residuals.iter().map(|x| x * x).sum();
        Ok(score)
    }

    /// Green where the two outlines agree within one pixel, red for extra
    /// model and blue for missing model. Gray hatching marks excluded pixels.
    pub fn overlay(&self, mesh: &Mesh) -> Result<Img, String> {
        let mut out = self.image.clone();
        let (w, h) = (out.w, out.h);
        let buf = raster::draw_soup(&mesh.positions, &mesh.triangles, &self.cam, w, h);
        let model = |i| buf.tri[i] != NONE;
        let target = |i| self.alpha[i] >= 128;
        const HIT: [u8; 3] = [20, 170, 90];
        const EXTRA: [u8; 3] = [230, 40, 30];
        const MISSING: [u8; 3] = [30, 90, 220];
        for (i, pixel) in out.px.iter_mut().enumerate() {
            let (x, y) = (i % w, i / w);
            let alpha = f32::from(pixel[3]) * 0.65 / 255.0;
            for channel in &mut pixel[..3] {
                *channel = (255.0 - alpha * (255.0 - f32::from(*channel))) as u8;
            }
            pixel[3] = 255;
            if self.ignore[i] {
                if (x + y) % 8 < 3 {
                    *pixel = [155, 155, 155, 255];
                }
                continue;
            }
            let mut red = false;
            let mut blue = false;
            for yy in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for xx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let j = yy * w + xx;
                    if !self.ignore[j] {
                        red |= model(j) != model(i);
                        blue |= target(j) != target(i);
                    }
                }
            }
            let color = match (red, blue) {
                (true, true) => HIT,
                (true, false) => EXTRA,
                (false, true) => MISSING,
                _ => continue,
            };
            pixel[..3].copy_from_slice(&color);
        }
        for mark in &self.landmarks {
            let (got, want) = self.landmark(mesh, mark)?;
            let (a, b) = (got - 0.5, want - 0.5);
            out.line(a, b, 1.0, [40, 40, 40]);
            out.dot(b.x, b.y, 4.0, MISSING);
            out.dot(a.x, a.y, 3.0, if a.distance(b) <= 1.0 { HIT } else { EXTRA });
        }
        Ok(out)
    }
}
