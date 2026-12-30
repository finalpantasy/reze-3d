//! Scanned surfaces (CC0 photo scans) from a library folder outside the source tree.
//!
//! The folder holds `manifest.json` and one folder of JPEG or PNG maps per material. It is
//! `REZE_SCANS`, or a `scans` folder beside the tool or one level up.

use crate::noise::height_to_normals;
use crate::picture::{encode_jpeg, jpeg_frame, Picture};
use crate::png_enc;
use crate::recipes::{compute_stats, RawMaps};
use crate::to_u8;
use rayon::prelude::*;
use reze_types::{Course, Courses, RezeError, RezeResult, TextureRecipe};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

mod area;
mod fits;
pub use fits::Fits;
mod plane;
use plane::{Plane, Samples};

pub struct Scan {
    pub name: String,
    /// The material word it answers to: brick, asphalt, rust and so on.
    pub word: String,
    pub source_url: String,
    pub licence: String,
    /// Real width and height of one tile, metres.
    pub size_m: [f32; 2],
    pub size_estimated: bool,
    pub px: u32,
    pub maps: BTreeMap<String, String>,
}

impl Scan {
    /// Metres covered by one square texture tile.
    pub fn side(&self) -> f32 {
        self.size_m[0].max(self.size_m[1]).clamp(0.005, 50.0)
    }
}

/// The library folder, if there is one.
pub fn library_dir() -> RezeResult<PathBuf> {
    if let Some(d) = std::env::var_os("REZE_SCANS") {
        return Ok(PathBuf::from(d));
    }
    let exe = std::env::current_exe().unwrap_or_default();
    exe.ancestors()
        .skip(1)
        .take(2)
        .map(|d| d.join("scans"))
        .find(|d| d.join("manifest.json").is_file())
        .ok_or_else(|| RezeError::texture("no scan library: set REZE_SCANS to the folder that holds manifest.json"))
}

pub fn list() -> RezeResult<Vec<Scan>> {
    list_in(&library_dir()?)
}

/// The folder and the name there. A recipe names a scan of the library by its name alone, and one
/// beside a script by its whole path, `C:/job/scans/my_brick`.
fn place(query: &str) -> RezeResult<(PathBuf, &str)> {
    match query.rsplit_once('/') {
        Some((dir, name)) if Path::new(query).is_absolute() => Ok((PathBuf::from(dir), name)),
        _ => Ok((library_dir()?, query)),
    }
}

/// The scans in the `scans` folder in `folder`; none without one, or when that is the library.
/// Looking is noted either way, so what is kept from a build is dropped when the folder comes or goes.
fn beside(folder: &Path) -> RezeResult<(PathBuf, Vec<Scan>)> {
    let dir = folder.join("scans");
    let dir = std::path::absolute(&dir).unwrap_or(dir);
    let manifest = dir.join("manifest.json");
    reze_files::used(&manifest);
    let library = || library_dir().ok()?.canonicalize().ok();
    let own = manifest.is_file() && dir.canonicalize().ok() != library();
    let all = if own { list_in(&dir)? } else { Vec::new() };
    Ok((dir, all))
}

/// The scan a script in `folder` means, and the name a recipe has for it: the very name in `scans`
/// beside the script, then whatever the library gives, then a loose name or word beside the script.
pub fn find_beside(folder: Option<&Path>, query: &str) -> RezeResult<(Scan, String)> {
    let (dir, mut near) = folder.map(beside).transpose()?.unwrap_or_default();
    let take = |near: &mut Vec<Scan>, i: usize| {
        let scan = near.swap_remove(i);
        let path = dir.join(&scan.name).to_string_lossy().replace('\\', "/");
        (scan, path)
    };
    if let Some(i) = near.iter().position(|s| s.name == query) {
        return Ok(take(&mut near, i));
    }
    let missing = match find(query) {
        Ok(scan) => {
            let name = scan.name.clone();
            return Ok((scan, name));
        }
        Err(e) => e,
    };
    if let Some(i) = position(&near, query) {
        return Ok(take(&mut near, i));
    }
    if near.is_empty() {
        return Err(missing);
    }
    let names: Vec<&str> = near.iter().map(|s| s.name.as_str()).take(12).collect();
    Err(RezeError::texture(format!("{missing}; beside the script: {}", names.join(", "))))
}

fn list_in(dir: &Path) -> RezeResult<Vec<Scan>> {
    let path = dir.join("manifest.json");
    let bad = |why: String| RezeError::texture(format!("scan library {}: {why}", path.display()));
    reze_files::used(&path);
    let data = std::fs::read(&path).map_err(|e| bad(e.to_string()))?;
    let v: Value = serde_json::from_slice(&data).map_err(|e| bad(e.to_string()))?;
    let items = v["materials"].as_array().ok_or_else(|| bad("no materials list".into()))?;
    Ok(items.iter().filter_map(entry).collect())
}

/// A name or map file that stays inside its folder.
fn plain(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('.') && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn entry(v: &Value) -> Option<Scan> {
    let text = |k: &str| v[k].as_str().unwrap_or("").to_string();
    let size = |i: usize| v["size_m"][i].as_f64().filter(|x| *x > 0.0).unwrap_or(1.0) as f32;
    let name = text("name");
    let maps = v["maps"]
        .as_object()?
        .iter()
        .filter_map(|(k, f)| f.as_str().filter(|f| plain(f)).map(|f| (k.clone(), f.to_string())))
        .collect();
    plain(&name).then(|| Scan {
        name,
        word: text("word"),
        source_url: text("source_url"),
        licence: text("licence"),
        size_m: [size(0), size(1)],
        size_estimated: v["size_estimated"].as_bool().unwrap_or(false),
        px: v["px"].as_u64().unwrap_or(2048) as u32,
        maps,
    })
}

/// Lower case words without a plural "s", run together: `Red_Bricks_04` is `redbrick04`.
fn key(s: &str) -> String {
    s.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .map(|w| w.strip_suffix('s').unwrap_or(w))
        .collect()
}

/// By name (case, underscores and plurals don't matter), or the first scan of a material word.
pub fn find(query: &str) -> RezeResult<Scan> {
    let (dir, name) = place(query)?;
    find_in(&dir, name)
}

fn position(all: &[Scan], query: &str) -> Option<usize> {
    let k = key(query);
    all.iter()
        .position(|s| s.name == query)
        .or_else(|| all.iter().position(|s| key(&s.name) == k))
        .or_else(|| all.iter().position(|s| key(&s.word) == k))
}

fn find_in(dir: &Path, query: &str) -> RezeResult<Scan> {
    let mut all = list_in(dir)?;
    if let Some(i) = position(&all, query) {
        return Ok(all.swap_remove(i));
    }
    let near: Vec<&str> = all
        .iter()
        .filter(|s| query.split('_').any(|w| w.len() > 2 && (s.name.contains(w) || s.word.contains(w))))
        .map(|s| s.name.as_str())
        .take(12)
        .collect();
    let hint = if near.is_empty() { "run: reze scans".to_string() } else { format!("try {}", near.join(", ")) };
    Err(RezeError::texture(format!("I don't have a scan called \"{query}\" ({hint})")))
}


/// The file of the map `map` of the scan `query`.
pub(crate) fn map_path(query: &str, map: &str) -> RezeResult<PathBuf> {
    let (library, name) = place(query)?;
    let scan = find_in(&library, name)?;
    let file = scan.maps.get(map).ok_or_else(|| RezeError::texture(format!("scan {} has no {map} map", scan.name)))?;
    Ok(library.join(&scan.name).join(file))
}

/// Name used to group uncolored source planes for direct scan maps.
/// Composites run their own generator and cannot join this path.
pub fn group_name(recipe: &TextureRecipe) -> Option<&str> {
    if is_scan(recipe) { name_of(recipe) } else { None }
}

/// Whether a recipe is a scan, or layers over one.
pub(crate) fn is_scan(recipe: &TextureRecipe) -> bool {
    match recipe {
        TextureRecipe::Mat { name, .. } => name == "scan",
        TextureRecipe::Finish { base, .. } => is_scan(base),
        _ => false,
    }
}

/// The scan a recipe is made of, below its layers and labels.
pub(crate) fn name_of(recipe: &TextureRecipe) -> Option<&str> {
    match recipe {
        TextureRecipe::Mat { name, path, .. } if name == "scan" => Some(path.as_deref().unwrap_or("")),
        TextureRecipe::Finish { base, .. } | TextureRecipe::Composite { base, .. } => name_of(base),
        _ => None,
    }
}

/// Adds what the scan is now: its tile size, its word and what is in each of its map files.
pub(crate) fn hash_files(query: &str, h: &mut sha2::Sha256) -> RezeResult<()> {
    let (library, name) = place(query)?;
    let scan = find_in(&library, name)?;
    hash_files_in(&library.join(&scan.name), &scan, h)
}

fn hash_files_in(dir: &Path, scan: &Scan, h: &mut sha2::Sha256) -> RezeResult<()> {
    use sha2::Digest;
    // Smaller tiles now include threads that used to fall between taps.
    h.update(format!("scan 3 {:?} {:?} {:?}", scan.name, scan.word, scan.size_m));
    let files: Vec<_> = scan.maps.par_iter().map(|(k, f)| (k, f, crate::file_digest(&dir.join(f)))).collect();
    for (k, f, digest) in files {
        let digest = digest.map_err(|e| RezeError::texture(format!("scan {}: can't read {f} ({e})", scan.name)))?;
        h.update(format!("{k:?}"));
        h.update(digest);
    }
    // Earlier scan entries may contain gray or flat replacements for a
    // source which could not be decoded, even with identical file bytes.
    h.update(b"checked-scan-maps-v1");
    Ok(())
}

/// How many times the picture repeats across and down the square tile.
fn copies(scan: &Scan) -> (f32, f32) {
    let n = |m: f32| (scan.side() / m.max(0.005)).round().clamp(1.0, 16.0);
    (n(scan.size_m[0]), n(scan.size_m[1]))
}

/// The word of the scans that are dirt on a clear pane: their colour map says where the dirt is.
pub const GLASS_DIRT: &str = "glass_dirt";

/// Where the dirt is, 0..1: the mask stretched so its dirtiest hundredth is 1.
fn smudge(dir: &Path, scan: &Scan, size: usize) -> RezeResult<Vec<f32>> {
    let (ru, rv) = copies(scan);
    let mask: Vec<f32> = scan
        .maps
        .get("color")
        .map(|f| Picture::load(&dir.join(f).to_string_lossy())).transpose()?
        .map_or_else(|| vec![0.0; size * size], |p| fit(&p, size, ru, rv).iter().map(|c| lum(*c)).collect());
    let mut sorted = mask.clone();
    let at = sorted.len() * 99 / 100;
    let top = (*sorted.select_nth_unstable_by(at, f32::total_cmp).1).max(0.02);
    Ok(mask.iter().map(|v| (v / top).min(1.0)).collect())
}

/// Shifts the scan's mean colour to `tint` by scaling luminance and rotating/scaling
/// zero-luminance chroma, so neutral pixels (like mortar) stay neutral instead of picking up
/// the complementary hue of the dominant colour. Neutral/achromatic scans blend smoothly into
/// proportional tinting so grey surfaces still take on the requested tint.
fn tinted<T: Send>(
    color: &[[f32; 3]], tint: [f32; 3], pack: impl Fn([f32; 3]) -> T + Sync + Send,
) -> Vec<T> {
    if color.is_empty() {
        return Vec::new();
    }
    let mut sum = [0.0f64; 3];
    for &[r, g, b] in color {
        sum[0] += f64::from(r);
        sum[1] += f64::from(g);
        sum[2] += f64::from(b);
    }
    let mean = sum.map(|s| (s / color.len() as f64) as f32);
    let mean_l = lum(mean);
    let tint_l = lum(tint);
    let denom_l = mean_l.max(0.02);
    let k_l = (tint_l / denom_l).clamp(0.25, 2.5);

    let chroma = |c: [f32; 3], l: f32| [c[0] - l, c[1] - l, c[2] - l];
    let mean_d = chroma(mean, mean_l);
    let tint_d = chroma(tint, tint_l);

    // Orthonormal basis (e1, e2) of the zero-luminance plane 0.3*r + 0.6*g + 0.1*b = 0.
    let dot3 = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let n_inv = 1.0f32 / (0.3f32 * 0.3 + 0.6 * 0.6 + 0.1 * 0.1).sqrt();
    let n = [0.3 * n_inv, 0.6 * n_inv, 0.1 * n_inv];
    let e1_inv = 1.0f32 / 10.0f32.sqrt();
    let e1 = [e1_inv, 0.0, -3.0 * e1_inv];
    let e2 = [
        n[1] * e1[2] - n[2] * e1[1],
        n[2] * e1[0] - n[0] * e1[2],
        n[0] * e1[1] - n[1] * e1[0],
    ];

    let (mx, my) = (dot3(mean_d, e1), dot3(mean_d, e2));
    let m_mag = mx.hypot(my);
    let (tx, ty) = (dot3(tint_d, e1), dot3(tint_d, e2));
    let t_mag = tx.hypot(ty);

    let wt = ((m_mag - 0.01) / 0.05).clamp(0.0, 1.0);
    let w = wt * wt * (3.0 - 2.0 * wt);

    let (cos_a, sin_a, s_c) = if m_mag > 1e-6 && t_mag > 1e-6 {
        let (umx, umy) = (mx / m_mag, my / m_mag);
        let (utx, uty) = (tx / t_mag, ty / t_mag);
        (umx * utx + umy * uty, umx * uty - umy * utx, (t_mag / m_mag).clamp(0.0, 2.5))
    } else {
        (1.0, 0.0, 0.0)
    };

    color.par_iter().map(|&c| {
        let l = lum(c);
        let d = chroma(c, l);
        let d_rot = if w > 0.0 && s_c > 0.0 {
            let (dx, dy) = (dot3(d, e1), dot3(d, e2));
            let rx = (dx * cos_a - dy * sin_a) * s_c;
            let ry = (dx * sin_a + dy * cos_a) * s_c;
            [0, 1, 2].map(|i| rx * e1[i] + ry * e2[i])
        } else {
            [0.0; 3]
        };
        let d_prop = if w < 1.0 {
            let l_scale = (l / denom_l).clamp(0.25, 2.5);
            [0, 1, 2].map(|i| tint_d[i] * l_scale + (d[i] - mean_d[i]) * k_l)
        } else {
            [0.0; 3]
        };
        let l_out = l * k_l;
        pack([0, 1, 2].map(|i| (l_out + d_prop[i] * (1.0 - w) + d_rot[i] * w).clamp(0.0, 1.0)))
    }).collect()
}

/// The colour, normal and packed pictures of a scan as files. A map that nothing changed is the
/// library's own JPEG, byte for byte; other colour and packed maps are JPEG, other normals PNG.
pub(crate) fn encode(size: u32, recipe: &TextureRecipe, raw: &RawMaps) -> RezeResult<[Vec<u8>; 3]> {
    let mut found = None;
    let mut tinted = false;
    let mut adjusted = false;
    let mut deeper = false;
    if let TextureRecipe::Mat { colors, rough, metal, path, relief, .. } = recipe {
        let (library, name) = place(path.as_deref().unwrap_or(""))?;
        let scan = find_in(&library, name)?;
        tinted = !colors.is_empty();
        adjusted = rough.is_some() || metal.is_some();
        deeper = relief.is_some();
        let dir = library.join(&scan.name);
        found = Some((scan, dir));
    }
    let original = |k: &str| {
        let (scan, dir) = found.as_ref()?;
        if copies(scan) != (1.0, 1.0) || scan.word == GLASS_DIRT && k != "normal" {
            return None;
        }
        let bytes = std::fs::read(dir.join(scan.maps.get(k)?)).ok()?;
        (jpeg_frame(&bytes) == Some((size, size, 3))).then_some(bytes)
    };
    let (albedo, (normal, orm)) = rayon::join(
        || match &found {
            Some((scan, dir)) if scan.word == GLASS_DIRT => {
                // thin grime: a few percent where clean, half where dirtiest
                let rgba: Vec<u8> = raw
                    .albedo_rgb
                    .chunks_exact(3)
                    .zip(smudge(dir, scan, size as usize)?)
                    .flat_map(|(c, m)| [c[0], c[1], c[2], to_u8(0.02 + 0.3 * m)])
                    .collect();
                png_enc::encode_rgba8_png(size, &rgba)
            }
            _ => match (!tinted).then(|| original("color")).flatten() {
                Some(bytes) => Ok(bytes),
                None => encode_jpeg(size, size, &raw.albedo_rgb),
            },
        },
        || {
            rayon::join(
                || (!deeper).then(|| original("normal")).flatten().map_or_else(|| png_enc::encode_rgb8_png(size, &raw.normal_rgb), Ok),
                || match (!adjusted).then(|| original("arm")).flatten() {
                    Some(bytes) => Ok(bytes),
                    None => encode_jpeg(size, size, &raw.orm_rgb),
                },
            )
        },
    );
    Ok([albedo?, normal?, orm?])
}

/// The pictures of a scan after a bake onto a mesh. Every texel has moved and may have worn, so
/// the library's own files are never the answer here.
pub(crate) fn encode_baked(size: u32, recipe: &TextureRecipe, raw: &RawMaps) -> RezeResult<[Vec<u8>; 3]> {
    let glass = find(name_of(recipe).unwrap_or(""))?.word == GLASS_DIRT;
    let (albedo, (normal, orm)) = rayon::join(
        || {
            if !glass {
                return encode_jpeg(size, size, &raw.albedo_rgb);
            }
            // thin grime is as rough as it is thick, and the bake moved the roughness with it
            let thick = raw.orm_rgb.chunks_exact(3).map(|o| o[1]);
            let rgba: Vec<u8> =
                raw.albedo_rgb.chunks_exact(3).zip(thick).flat_map(|(c, a)| [c[0], c[1], c[2], a]).collect();
            png_enc::encode_rgba8_png(size, &rgba)
        },
        || {
            rayon::join(
                || png_enc::encode_rgb8_png(size, &raw.normal_rgb),
                || encode_jpeg(size, size, &raw.orm_rgb),
            )
        },
    );
    Ok([albedo?, normal?, orm?])
}

pub(crate) fn has_scan(recipe: &TextureRecipe) -> bool {
    match recipe {
        TextureRecipe::Composite { base, .. } => has_scan(base),
        TextureRecipe::Finish { base, layers, .. } => {
            has_scan(base) || layers.iter().filter_map(|l| l.coat.as_ref()?.look.as_deref()).any(has_scan)
        }
        _ => is_scan(recipe),
    }
}

/// Every map file of a scan can be read, so a broken library is an error and not magenta.
pub(crate) fn check(recipe: &TextureRecipe) -> RezeResult<()> {
    if name_of(recipe).is_some() || has_scan(recipe) {
        check_in(None, recipe)
    } else {
        Ok(())
    }
}

/// `library` stands in for the library folder.
fn check_in(library: Option<&Path>, recipe: &TextureRecipe) -> RezeResult<()> {
    match recipe {
        TextureRecipe::Mat { name, path, .. } if name == "scan" => {
            let query = path.as_deref().unwrap_or("");
            let (library, query) = library.map_or_else(|| place(query), |l| Ok((l.to_path_buf(), query)))?;
            let s = find_in(&library, query)?;
            let dir = library.join(&s.name);
            for f in s.maps.values() {
                reze_files::used(dir.join(f));
                std::fs::File::open(dir.join(f))
                    .map_err(|e| RezeError::texture(format!("scan {}: can't open {f} ({e})", s.name)))?;
            }
            Ok(())
        }
        TextureRecipe::Composite { base, .. } => check_in(library, base),
        TextureRecipe::Finish { base, layers, .. } => {
            check_in(library, base)?;
            layers.iter().filter_map(|l| l.coat.as_ref()?.look.as_deref()).try_for_each(|r| check_in(library, r))
        }
        _ => Ok(()),
    }
}

/// Where a line of samples falls on a side of `len` pixels: the two pixels and the share of the
/// second, as `Picture::sample` works them out.
fn taps(size: usize, n: usize, copies: f32, len: usize) -> Vec<(usize, usize, f32)> {
    (0..size * n)
        .map(|k| {
            let x = (k / n) as f32 + ((k % n) as f32 + 0.5) / n as f32;
            let x = (x / size as f32 * copies).rem_euclid(1.0) * len as f32 - 0.5;
            let x0 = x.floor();
            let at = |d: i64| (x0 as i64 + d).rem_euclid(len as i64) as usize;
            (at(0), at(1), x - x0)
        })
        .collect()
}

/// One map resampled to the square tile, `ru` by `rv` copies of the picture.
fn fit(p: &Picture, size: usize, ru: f32, rv: f32) -> Vec<[f32; 3]> {
    fit_channels::<3>(p, size, ru, rv)
}

// Height, ambient occlusion, roughness and metal use just red. Keep the
// original accumulation order for both the grid and bilinear samplers.
fn fit_channels<const N: usize>(p: &impl Samples, size: usize, ru: f32, rv: f32) -> Vec<[f32; N]> {
    fit_into(p, size, ru, rv, |c| c)
}

// Write the final representation as we sample. Keep floats only for
// operations that need the whole image, like tinting and height gradients.
fn fit_into<const N: usize, T: Send>(
    p: &impl Samples, size: usize, ru: f32, rv: f32, pack: impl Fn([f32; N]) -> T + Send + Sync,
) -> Vec<T> {
    let (w, h) = p.dimensions();
    if size > 0 && ru == 1.0 && rv == 1.0 && w.min(h) >= size && w.max(h) > size.saturating_mul(16) {
        return area::fit(p, size, pack);
    }
    // enough samples a texel that shrinking a picture doesn't shimmer
    let n = ((w as f32 * ru).max(h as f32 * rv) / size as f32).ceil().clamp(1.0, 8.0) as usize;
    // Here every bilinear lookup lands exactly at a pixel center. Keep the original
    // a-then-b accumulation and division order, including the 1/255 conversion.
    if ru == 1.0 && rv == 1.0 && w == h && w.is_power_of_two()
        && w <= 1 << 23 && size.checked_mul(n) == Some(w)
    {
        let unit = std::array::from_fn::<_, 256, _>(|i| i as f32 / 255.0);
        if n == 1 {
            return (0..size * size).into_par_iter().with_min_len(size).map(|i| {
                let rgba = p.pixel(i);
                pack(std::array::from_fn(|k| unit[rgba[k] as usize]))
            }).collect();
        }
        return (0..size * size)
            .into_par_iter()
            .with_min_len(size)
            .map(|i| {
                let start = ((i / size) * w + i % size) * n;
                let mut sum = [0.0; N];
                for a in 0..n {
                    for b in 0..n {
                        let c = p.pixel(start + b * w + a);
                        for k in 0..N {
                            sum[k] += unit[c[k] as usize];
                        }
                    }
                }
                pack(sum.map(|x| x / (n * n) as f32))
            })
            .collect();
    }
    filtered(p, size, ru, rv, n, pack)
}

#[cfg(test)]
fn fit_bilinear<const N: usize>(p: &impl Samples, size: usize, ru: f32, rv: f32, n: usize) -> Vec<[f32; N]> {
    filtered(p, size, ru, rv, n, |c| c)
}

fn filtered<const N: usize, T: Send>(
    p: &impl Samples, size: usize, ru: f32, rv: f32, n: usize, pack: impl Fn([f32; N]) -> T + Send + Sync,
) -> Vec<T> {
    let (w, h) = p.dimensions();
    let (across, down) = (taps(size, n, ru, w), taps(size, n, rv, h));
    (0..size * size)
        .into_par_iter()
        .with_min_len(size)
        .map(|i| {
            let mut sum = [0.0f32; N];
            for &(i0, i1, tx) in &across[i % size * n..][..n] {
                for &(j0, j1, ty) in &down[i / size * n..][..n] {
                    let (a, b) = (p.pixel(j0 * w + i0), p.pixel(j0 * w + i1));
                    let (c, d) = (p.pixel(j1 * w + i0), p.pixel(j1 * w + i1));
                    for k in 0..N {
                        let top = a[k] as f32 * (1.0 - tx) + b[k] as f32 * tx;
                        let bot = c[k] as f32 * (1.0 - tx) + d[k] as f32 * tx;
                        sum[k] += (top * (1.0 - ty) + bot * ty) / 255.0;
                    }
                }
            }
            pack(sum.map(|x| x / (n * n) as f32))
        })
        .collect()
}

fn lum(c: [f32; 3]) -> f32 {
    c[0] * 0.3 + c[1] * 0.6 + c[2] * 0.1
}

/// The colour, normal and occlusion/roughness/metal maps of one tile of a scan.
pub(crate) fn maps_with(
    size: u32, recipe: &TextureRecipe, shared: Option<&Fits>,
) -> RezeResult<RawMaps> {
    let TextureRecipe::Mat { colors, rough, metal, path, relief, .. } = recipe else {
        return Err(RezeError::texture("expected a scan material"));
    };
    let (library, name) = place(path.as_deref().unwrap_or(""))?;
    let scan = find_in(&library, name)?;
    let dir = library.join(&scan.name);
    let s = size as usize;
    let side = scan.side();
    let (ru, rv) = copies(&scan);
    // Loading guards a source against being written over. The maps left out below are sources too.
    for f in scan.maps.values() {
        reze_files::used(dir.join(f));
    }
    let tile = fits::Tile { size: s, ru, rv, shared };
    let path = |key: &str| Some(dir.join(scan.maps.get(key)?));
    let scalar = |key: &str| tile.read::<1, _>(&path(key)?, |[v]| v);
    let depth = relief.unwrap_or(1.0);
    let color = || {
        if let Some(tint) = colors.first().filter(|_| scan.word != GLASS_DIRT) {
            return tile.tinted(path("color").as_deref(), *tint);
        }
        path("color").and_then(|p| tile.read::<3, _>(&p, |c| c.map(to_u8)))
            .map(Vec::into_flattened)
    };
    let normal = || {
        Some(tile.read::<3, _>(&path("normal")?, |c| {
            let v = c.map(|x| x * 2.0 - 1.0);
            let v = [v[0] * depth, v[1] * depth, v[2]];
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
            v.map(|x| to_u8(x / len * 0.5 + 0.5))
        })?.into_flattened())
    };
    let pack = |[occ, mut r, m]: [f32; 3]| {
        if let Some(want) = rough { r = want + (r - 0.55) * 0.4; }
        [to_u8(occ), to_u8(r.clamp(0.03, 0.98)), to_u8(metal.unwrap_or(m))]
    };
    let material = || {
        if let Some(p) = path("arm") {
            return (tile.read(&p, pack).map(Vec::into_flattened), None, None, None);
        }
        let (ao, (rough_map, metal_map)) = rayon::join(
            || scalar("ao"),
            || rayon::join(|| scalar("rough"), || if metal.is_some() { None } else { scalar("metal") }),
        );
        (None, ao, rough_map, metal_map)
    };
    // Convert full-color planes to bytes before waiting for the other maps.
    // Load fallback height only once even when both normal and AO need it.
    let has = |key: &str| scan.maps.contains_key(key);
    let needs_height = !has("normal") || !(has("arm") || has("ao"));
    let ((albedo, normal), ((arm, ao, rough_map, metal_map), height)) =
        rayon::join(|| rayon::join(color, normal), || rayon::join(material, || {
            if needs_height { scalar("height") } else { None }
        }));
    // Missing roles have defaults. A chosen source that failed to load is
    // different: report it before deriving normals or caching the tile.
    let check = |key: &str, loaded: bool| -> RezeResult<()> {
        if let Some(file) = scan.maps.get(key).filter(|_| !loaded) {
            return Err(RezeError::texture(format!(
                "scan {}: cannot decode {key} map '{}'", scan.name, dir.join(file).display()
            )));
        }
        Ok(())
    };
    check("color", albedo.is_some())?;
    check("normal", normal.is_some())?;
    check("arm", arm.is_some())?;
    if arm.is_none() {
        check("ao", ao.is_some())?;
        check("rough", rough_map.is_some())?;
        if metal.is_none() { check("metal", metal_map.is_some())?; }
    }
    if needs_height { check("height", height.is_some())?; }
    let mut albedo_rgb = albedo.unwrap_or_else(|| vec![128; s * s * 3]);
    let pick = |m: &Option<Vec<f32>>, i: usize| m.as_ref().map(|m| m[i]);
    // no occlusion map: hollows of the height map darken
    let hollow = |i: usize| {
        let Some(h) = &height else { return 1.0 };
        let (x, y) = ((i % s) as i64, (i / s) as i64);
        let step = (s / 128).max(1) as i64 * 2;
        let at = |dx: i64, dy: i64| {
            h[((y + dy).rem_euclid(s as i64) * s as i64 + (x + dx).rem_euclid(s as i64)) as usize]
        };
        let around = (at(step, 0) + at(-step, 0) + at(0, step) + at(0, -step)) / 4.0;
        (1.0 - (around - h[i]).max(0.0) * 1.5).clamp(0.5, 1.0)
    };
    let mut orm_rgb = arm.unwrap_or_else(|| {
        (0..s * s).into_par_iter().map(|i| {
            let occ = pick(&ao, i).unwrap_or_else(|| hollow(i));
            pack([occ, pick(&rough_map, i).unwrap_or(0.6), pick(&metal_map, i).unwrap_or(0.0)])
        }).collect::<Vec<_>>().into_flattened()
    });
    drop((ao, rough_map, metal_map));
    if scan.word == GLASS_DIRT {
        // a flat grime colour (or the tint); the dirt shows as haze and as roughness
        let grime = colors.first().copied().unwrap_or([0.55, 0.52, 0.46]);
        let dirt = smudge(&dir, &scan, s)?;
        for (i, m) in dirt.iter().enumerate() {
            albedo_rgb[i * 3..i * 3 + 3].copy_from_slice(&grime.map(to_u8));
            orm_rgb[i * 3..i * 3 + 3].copy_from_slice(&[255, to_u8(0.02 + 0.3 * m), 0]);
        }
    }
    let normal_rgb = normal.unwrap_or_else(|| match height {
        // About 3 mm of relief, if the scan has depth information.
        Some(h) => height_to_normals(&h, size, 0.003 * depth * size as f32 / side),
        // A flat height field has no gradient. Skip the 64 MiB scratch
        // plane and the Sobel pass over all 16 million texels at 4K.
        None => [128, 128, 255].repeat(s * s),
    });
    let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
    Ok(RawMaps { albedo_rgb, normal_rgb, orm_rgb, stats })
}

/// The infallible preview alone can display a placeholder on error.
pub(crate) fn missing(size: u32) -> RawMaps {
    let n = (size * size) as usize;
    let albedo_rgb = [255, 0, 255].repeat(n);
    let normal_rgb = [128u8, 128, 255].repeat(n);
    let orm_rgb = [255u8, 128, 0].repeat(n);
    let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
    RawMaps { albedo_rgb, normal_rgb, orm_rgb, stats }
}

/// `reze scans [search]`: the scans beside the scripts in `folder` and the library, or the part of
/// them matching every search word.
pub fn listing(folder: &Path, search: &[String]) -> RezeResult<String> {
    let (dir, near) = beside(folder)?;
    let library = library_dir().and_then(|l| Ok((list_in(&l)?, l)));
    let mut out = String::new();
    if !near.is_empty() {
        out += &table(&near, &dir, search);
        if library.is_err() {
            return Ok(out);
        }
    }
    let (all, dir) = library?;
    Ok(out + &table(&all, &dir, search))
}

fn table(all: &[Scan], dir: &Path, search: &[String]) -> String {
    let mut out = String::new();
    let mut n = 0;
    for s in all {
        let hay = format!("{} {}", s.name, s.word).to_ascii_lowercase();
        if !search.iter().all(|w| hay.contains(&w.to_ascii_lowercase())) {
            continue;
        }
        n += 1;
        let about = if s.size_estimated { "about " } else { "" };
        out += &format!(
            "{:<28} {:<14} {about}{:.2} x {:.2} m  {}K  {}\n",
            s.name,
            s.word,
            s.size_m[0],
            s.size_m[1],
            s.px / 1024,
            s.licence
        );
    }
    out + &format!("{n} of {} scans in {}\n", all.len(), dir.display())
}

/// The brick courses of a brick scan, read from its height map: a bed joint is a line that is
/// low nearly all the way across, an upright joint one low through its course. `None` for other
/// materials and for bricks laid too unevenly to read.
pub fn courses(name: &str) -> Option<Courses> {
    // by what is in the files, so a changed scan is read again
    static SEEN: OnceLock<Mutex<BTreeMap<[Vec<u8>; 2], Option<Courses>>>> = OnceLock::new();
    let (library, name) = place(name).ok()?;
    let scan = find_in(&library, name).ok().filter(|s| s.word == "brick" && copies(s) == (1.0, 1.0))?;
    let dir = library.join(&scan.name);
    let files = [dir.join(scan.maps.get("height")?), dir.join(scan.maps.get("color")?)];
    let key = [&files[0], &files[1]].map(|f| crate::file_digest(f).map_or(Vec::new(), |d| d.to_vec()));
    let mut seen = SEEN.get_or_init(Default::default).lock().ok()?;
    seen.entry(key)
        .or_insert_with(|| {
            let load = |f: &Path| Some(fit(&Picture::load(&f.to_string_lossy()).ok()?, COURSE_PX, 1.0, 1.0));
            let (height, color) = rayon::join(|| load(&files[0]), || load(&files[1]));
            let height: Vec<f32> = height?.iter().map(|c| c[0]).collect();
            read_courses(&height, &color?, COURSE_PX)
        })
        .clone()
}

const COURSE_PX: usize = 1024;

/// Otsu's split of the heights into mortar and brick.
fn split(height: &[f32]) -> f32 {
    let mut count = [0.0f64; 256];
    for h in height {
        count[usize::from(to_u8(*h))] += 1.0;
    }
    let total: f64 = height.len() as f64;
    let sum: f64 = count.iter().enumerate().map(|(i, c)| i as f64 * c).sum();
    let (mut low, mut low_sum, mut best, mut at) = (0.0, 0.0, 0.0, 128);
    for (i, c) in count.iter().enumerate() {
        low += c;
        low_sum += i as f64 * c;
        if low == 0.0 || low == total {
            continue;
        }
        let gap = low_sum / low - (sum - low_sum) / (total - low);
        let score = low * (total - low) * gap * gap;
        if score > best {
            (best, at) = (score, i);
        }
    }
    (at as f32 + 0.5) / 255.0
}

/// Middles of the runs of a ring where `share` passes `need`.
fn runs(share: &[f32], need: f32) -> Vec<f32> {
    let n = share.len();
    let Some(start) = (0..n).find(|&i| share[i] <= need) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut from = None;
    for k in 0..=n {
        let on = k < n && share[(start + k) % n] > need;
        match (on, from) {
            (true, None) => from = Some(k),
            (false, Some(a)) => {
                out.push(((start as f32 + (a + k) as f32 / 2.0) % n as f32) / n as f32);
                from = None;
            }
            _ => {}
        }
    }
    out.sort_by(f32::total_cmp);
    out
}

fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// The heights without the slow bulges of the wall: each less the mean around it, about 0.5.
fn level(height: &[f32], n: usize) -> Vec<f32> {
    let r = (n / 64).max(1);
    let pass = |from: &[f32], step: usize, line: usize| {
        let mut out = vec![0.0f32; n * n];
        for l in 0..n {
            let at = |i: usize| from[l * line + (i % n) * step];
            let mut sum: f32 = (0..2 * r + 1).map(|i| at(i + n - r)).sum();
            for i in 0..n {
                out[l * line + i * step] = sum / (2 * r + 1) as f32;
                sum += at(i + r + 1) - at(i + n - r);
            }
        }
        out
    };
    let around = pass(&pass(height, 1, n), n, 1);
    height.iter().zip(&around).map(|(h, m)| (h - m + 0.5).clamp(0.0, 1.0)).collect()
}

/// Which pixels look like the bed joints more than like the brick faces, by colour and height
/// together, each weighted by how well it tells them apart.
fn mortar(height: &[f32], color: &[[f32; 3]], n: usize, rows: &[(f32, f32)]) -> Vec<bool> {
    let pixel = |i: usize| [color[i][0], color[i][1], color[i][2], height[i]];
    // sums, sums of squares and count: [bed joints, brick faces]
    let mut seen = [([0.0f64; 4], [0.0f64; 4], 0.0f64); 2];
    for &(v0, gap) in rows {
        for (at, kind) in [(v0, 0), (v0 + gap * 0.5, 1)] {
            let y = (at * n as f32) as usize % n;
            for i in y * n..(y + 1) * n {
                let (sum, square, count) = &mut seen[kind];
                for (k, v) in pixel(i).into_iter().enumerate() {
                    sum[k] += f64::from(v);
                    square[k] += f64::from(v) * f64::from(v);
                }
                *count += 1.0;
            }
        }
    }
    let mean = |kind: usize, k: usize| seen[kind].0[k] / seen[kind].2.max(1.0);
    let spread = |kind: usize, k: usize| seen[kind].1[k] / seen[kind].2.max(1.0) - mean(kind, k).powi(2);
    let weight = [0, 1, 2, 3].map(|k| (mean(0, k) - mean(1, k)) / (spread(0, k) + spread(1, k)).max(1e-4));
    let middle = [0, 1, 2, 3].map(|k| (mean(0, k) + mean(1, k)) / 2.0);
    (0..n * n)
        .map(|i| pixel(i).iter().enumerate().map(|(k, v)| (f64::from(*v) - middle[k]) * weight[k]).sum::<f64>() > 0.0)
        .collect()
}

fn read_courses(height: &[f32], color: &[[f32; 3]], n: usize) -> Option<Courses> {
    let height = &level(height, n)[..];
    let t = split(height);
    let low: Vec<bool> = height.iter().map(|h| *h < t).collect();
    let share: Vec<f32> =
        (0..n).map(|y| low[y * n..(y + 1) * n].iter().filter(|x| **x).count() as f32 / n as f32).collect();
    let beds = runs(&share, 0.55);
    if beds.len() < 4 {
        return None;
    }
    let gaps: Vec<f32> = (0..beds.len()).map(|i| (beds[(i + 1) % beds.len()] - beds[i]).rem_euclid(1.0)).collect();
    let pitch = median(gaps.clone());
    if gaps.iter().any(|g| (g - pitch).abs() > pitch * 0.35) {
        return None;
    }
    let mut rows = Vec::new();
    let mut lengths = Vec::new();
    let is_mortar = mortar(height, color, n, &beds.iter().copied().zip(gaps.iter().copied()).collect::<Vec<_>>());
    for (&v0, &gap) in beds.iter().zip(&gaps) {
        // the middle of the course, clear of the bed joints
        let (a, b) = (((v0 + gap * 0.25) * n as f32) as usize, ((v0 + gap * 0.75) * n as f32) as usize);
        let column: Vec<f32> = (0..n)
            .map(|x| (a..b).filter(|y| (0..5).any(|d| is_mortar[y % n * n + (x + n + d - 2) % n])).count() as f32 / (b - a).max(1) as f32)
            .collect();
        // the clearest first; pits in a brick face are not joints, and two joints are at least a
        // brick end apart
        let mut found = runs(&column, 0.65);
        let clear = |j: f32| column[(j * n as f32) as usize % n];
        found.sort_by(|a, b| clear(*b).total_cmp(&clear(*a)));
        let mut joints: Vec<f32> = Vec::new();
        for j in found {
            if joints.iter().all(|k| ((j - k + 0.5).rem_euclid(1.0) - 0.5).abs() >= pitch * 1.4) {
                joints.push(j);
            }
        }
        joints.sort_by(f32::total_cmp);
        if joints.len() >= 2 {
            let k = joints.len();
            lengths.extend((0..k).map(|j| (joints[(j + 1) % k] - joints[j]).rem_euclid(1.0)));
            rows.push(Course { v0, v1: v0 + gap, joints });
        }
    }
    if rows.len() < 4 {
        return None;
    }
    // the longer half of the gaps between joints are whole bricks
    lengths.sort_by(f32::total_cmp);
    let stretcher = median(lengths[lengths.len() / 2..].to_vec());
    Some(Courses { rows, stretcher, header: stretcher / 2.0 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_channel_fit_keeps_red_exactly() {
        let rgba = (0..64 * 64).map(|i| [(i * 73) as u8, (i * 11 / 7) as u8, 45, 255]).collect();
        let p = Picture { w: 64, h: 64, rgba };
        for (s, ru, rv) in [(64, 1.0, 1.0), (16, 1.0, 1.0), (3, 1.0, 1.0), (13, 2.0, 3.0)] {
            let red = fit_channels::<1>(&p, s, ru, rv).into_flattened();
            let rgb = fit(&p, s, ru, rv);
            let packed = fit_into(&p, s, ru, rv, |c: [f32; 3]| c.map(to_u8));
            assert_eq!(packed, rgb.iter().map(|c| c.map(to_u8)).collect::<Vec<_>>());
            assert_eq!(red.len(), rgb.len());
            assert!(red.iter().zip(rgb).all(|(x, c)| x.to_bits() == c[0].to_bits()));
        }
    }

    #[test]
    fn shrinking_by_whole_pixels_gives_the_bits_of_the_general_way() {
        let rgba = (0..64 * 64).map(|i| [(i * 43) as u8, (i * 17 + i / 31) as u8, (i / 19) as u8, 255]).collect();
        let p = Picture { w: 64, h: 64, rgba };
        for n in [1, 2, 4, 8] {
            let s = p.w / n;
            assert_eq!(fit(&p, s, 1.0, 1.0), fit_bilinear(&p, s, 1.0, 1.0, n));
        }
        for (s, ru, rv, n) in [(4, 1.0, 1.0, 8), (15, 1.0, 1.0, 5), (32, 2.0, 1.0, 4)] {
            assert_eq!(fit(&p, s, ru, rv), fit_bilinear(&p, s, ru, rv, n));
        }
    }

    #[test]
    fn fitting_a_picture_gives_the_bits_that_sampling_gives() {
        let (w, h) = (37usize, 20usize);
        let rgba = (0..w * h).map(|i| [(i * 7) as u8, (i * 31) as u8, (i * i) as u8, 255]).collect();
        let p = Picture { w, h, rgba };
        for (size, ru, rv) in [(16usize, 1.0f32, 1.0f32), (16, 3.0, 2.0), (64, 1.0, 5.0)] {
            let n = ((w as f32 * ru).max(h as f32 * rv) / size as f32).ceil().clamp(1.0, 8.0) as usize;
            for (i, got) in fit(&p, size, ru, rv).into_iter().enumerate() {
                let mut sum = [0.0f32; 3];
                for a in 0..n {
                    for b in 0..n {
                        let x = (i % size) as f32 + (a as f32 + 0.5) / n as f32;
                        let y = (i / size) as f32 + (b as f32 + 0.5) / n as f32;
                        let c = p.sample(x / size as f32 * ru, y / size as f32 * rv);
                        sum = [sum[0] + c[0], sum[1] + c[1], sum[2] + c[2]];
                    }
                }
                assert_eq!(got.map(f32::to_bits), sum.map(|x| x / (n * n) as f32).map(f32::to_bits), "{size} {i}");
            }
        }
    }

    #[test]
    fn names_forgive_case_underscores_and_plurals() {
        assert_eq!(key("Red_Bricks_04"), key("red_brick_04"));
        assert_ne!(key("red_brick_04"), key("red_brick_03"));
    }

    fn recolor(color: &mut [[f32; 3]], tint: [f32; 3]) {
        color.copy_from_slice(&tinted(color, tint, |c| c));
    }

    #[test]
    fn direct_tint_matches_the_previous_two_pass_bytes() {
        let pixels = [[0.6, 0.3, 0.2], [0.4, 0.3, 0.4], [0.63; 3], [0.1, 0.9, 0.04], [0.003; 3]];
        for (tint, expected) in [
            ([0.2, 0.4, 0.3], [[83, 96, 4], [96, 64, 67], [138; 3], [0, 211, 173], [1; 3]]),
            ([0.8, 0.1, 0.04], [[181, 1, 213], [34, 78, 116], [127; 3], [255, 27, 0], [1; 3]]),
            ([0.5; 3], [[126; 3], [112; 3], [208; 3], [190; 3], [1; 3]]),
        ] {
            assert_eq!(tinted(&pixels, tint, |c| c.map(to_u8)), expected);
        }
    }

    #[test]
    fn tint_keeps_differences_in_colour() {
        let mut c = vec![[0.6, 0.3, 0.2], [0.4, 0.3, 0.4]];
        recolor(&mut c, [0.2, 0.4, 0.3]);
        for k in 0..3 {
            let mean = (c[0][k] + c[1][k]) / 2.0;
            assert!((mean - [0.2, 0.4, 0.3][k]).abs() < 1e-5);
        }
        // Distinct colours stay distinct after hue-rotating to the tint.
        let dist = ((c[0][0] - c[1][0]).powi(2) + (c[0][1] - c[1][1]).powi(2) + (c[0][2] - c[1][2]).powi(2)).sqrt();
        assert!(dist > 0.1, "colour difference collapsed: {c:?} (dist={dist})");
    }

    #[test]
    fn red_bricks_mortar_stays_neutral_under_yellow_brown_tint() {
        // 80% red brick + 20% neutral/warm-grey mortar, tinted London-stock yellow-brown (#6b5c41).
        let mut c = vec![[0.55, 0.22, 0.16]; 80];
        c.extend(std::iter::repeat([0.58, 0.56, 0.53]).take(10));
        c.extend(std::iter::repeat([0.55, 0.55, 0.55]).take(10));
        let tint = [107.0 / 255.0, 92.0 / 255.0, 65.0 / 255.0];
        recolor(&mut c, tint);

        let brick = c[0];
        let warm_mortar = c[80];
        let grey_mortar = c[90];

        // Brick should become warm yellow-brown (R > G > B).
        assert!(brick[0] > brick[1] && brick[1] > brick[2], "brick should be yellow-brown, got {brick:?}");
        // Mortar must NOT turn blue-green (G or B noticeably above R).
        assert!(
            warm_mortar[1] - warm_mortar[0] <= 0.02 && warm_mortar[2] - warm_mortar[0] <= 0.02,
            "warm mortar turned blue-green: {warm_mortar:?}"
        );
        assert!(
            grey_mortar[1] - grey_mortar[0] <= 0.02 && grey_mortar[2] - grey_mortar[0] <= 0.02,
            "grey mortar turned blue-green: {grey_mortar:?}"
        );

        // Neutral grey scan (e.g. concrete) must still take on the tint.
        let mut concrete = vec![[0.45, 0.45, 0.45], [0.65, 0.65, 0.65]];
        recolor(&mut concrete, tint);
        let mean = [0, 1, 2].map(|k| (concrete[0][k] + concrete[1][k]) * 0.5);
        for k in 0..3 {
            assert!((mean[k] - tint[k]).abs() < 1e-4, "concrete mean[{k}] = {}, expected {}", mean[k], tint[k]);
        }
        assert!(concrete[0][0] > concrete[0][2] && concrete[1][0] > concrete[1][2]);
    }

    fn recipe(name: &str) -> TextureRecipe {
        serde_json::from_value(serde_json::json!({"kind": "mat", "name": "scan", "repeat": 1.0, "path": name})).unwrap()
    }

    #[test]
    fn a_tiny_library_is_found_and_its_gaps_are_errors() {
        let dir = std::env::temp_dir().join(format!("reze_scan_fixture_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("test_brick_01")).unwrap();
        let jpg = encode_jpeg(4, 4, &[120; 48]).unwrap();
        std::fs::write(dir.join("test_brick_01/color.jpg"), &jpg).unwrap();
        std::fs::write(
            dir.join("manifest.json"),
            r#"{"materials":[{"name":"test_brick_01","word":"brick","size_m":[2,1],"px":4,"maps":{"color":"color.jpg"}},
                {"name":"holes","word":"rock","size_m":[1,1],"px":4,"maps":{"color":"color.jpg","normal":"normal.jpg"}}]}"#,
        )
        .unwrap();

        // found by name, loosely, and by material word
        for q in ["test_brick_01", "Test_Bricks_01", "brick"] {
            assert_eq!(find_in(&dir, q).unwrap().name, "test_brick_01", "{q}");
        }
        assert_eq!(find_in(&dir, "brick").unwrap().side(), 2.0);
        assert!(check_in(Some(&dir), &recipe("test_brick_01")).is_ok());

        let unknown = find_in(&dir, "marble_09").err().unwrap().to_string();
        assert!(unknown.contains("marble_09"), "{unknown}");
        let gap = check_in(Some(&dir), &recipe("holes")).err().unwrap().to_string();
        assert!(gap.contains("can't open"), "{gap}");
        let none = find_in(&dir.join("nowhere"), "brick").err().unwrap().to_string();
        assert!(none.contains("scan library"), "{none}");

        assert_eq!(jpeg_frame(&jpg), Some((4, 4, 3)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The order of lookup, without the library: that is a setting of the whole process, so the
    /// tests of the command cover it.
    #[test]
    fn a_scan_beside_the_script_goes_by_its_whole_path() {
        let dir = std::env::temp_dir().join(format!("reze_scan_beside_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("scans/my_brick")).unwrap();
        std::fs::write(dir.join("scans/my_brick/color.jpg"), encode_jpeg(4, 4, &[120; 48]).unwrap()).unwrap();
        std::fs::write(
            dir.join("scans/manifest.json"),
            r#"{"materials":[{"name":"my_brick","word":"masonry","size_m":[1.5,1.5],"px":4,"maps":{"color":"color.jpg"}}]}"#,
        )
        .unwrap();
        let (scan, path) = find_beside(Some(&dir), "my_brick").unwrap();
        assert_eq!(scan.name, "my_brick");
        assert!(path.ends_with("/scans/my_brick") && !path.contains('\\'), "{path}");
        assert_eq!(find(&path).unwrap().side(), 1.5);
        assert!(check(&recipe(&path)).is_ok());

        // its files are in the hash, by what they hold
        let hash = || {
            use sha2::Digest;
            let mut h = sha2::Sha256::new();
            hash_files(&path, &mut h).unwrap();
            h.finalize()
        };
        let before = hash();
        std::fs::write(dir.join("scans/my_brick/color.jpg"), encode_jpeg(4, 4, &[90; 48]).unwrap()).unwrap();
        assert_ne!(before, hash());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn courses_read_from_a_drawn_wall() {
        let n = 256;
        // 8 courses of 4 bricks, half a brick over every other course
        let wall: Vec<f32> = (0..n * n)
            .map(|i| {
                let (x, y) = (i % n, i / n);
                let shift = if (y / 32) % 2 == 0 { 0 } else { 32 };
                if y % 32 < 4 || (x + shift) % 64 < 4 { 0.1 } else { 0.8 }
            })
            .collect();
        let grey: Vec<[f32; 3]> = wall.iter().map(|h| [1.0 - h; 3]).collect();
        let c = read_courses(&wall, &grey, n).unwrap();
        assert_eq!(c.rows.len(), 8);
        assert!(c.rows.iter().all(|r| r.joints.len() == 4));
        assert!((c.stretcher - 0.25).abs() < 0.01);
    }

    /// Draws what was read over the colour map into `REZE_OVERLAY`.
    fn overlay(s: &Scan, c: &Courses) {
        let Some(out) = std::env::var_os("REZE_OVERLAY") else { return };
        let n = COURSE_PX;
        let file = library_dir().unwrap().join(&s.name).join(&s.maps["color"]);
        let mut rgb: Vec<u8> = fit(&Picture::load(&file.to_string_lossy()).unwrap(), n, 1.0, 1.0).iter().flat_map(|c| c.map(to_u8)).collect();
        let mut dot = |x: usize, y: usize, c: [u8; 3]| rgb[(y % n * n + x % n) * 3..][..3].copy_from_slice(&c);
        for r in &c.rows {
            let (a, b) = ((r.v0 * n as f32) as usize, (r.v1 * n as f32) as usize);
            (0..n).for_each(|x| dot(x, a, [0, 255, 0]));
            for j in &r.joints {
                (a..b).for_each(|y| dot((j * n as f32) as usize, y, [0, 255, 255]));
            }
        }
        std::fs::write(Path::new(&out).join(format!("{}.png", s.name)), png_enc::encode_rgb8_png(n as u32, &rgb).unwrap()).unwrap();
    }

    /// What is read from the real library: `REZE_SCANS=... cargo test -p reze-tex read_library -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn read_library() {
        for s in list().unwrap().iter().filter(|s| s.word == "brick") {
            let mm = |v: f32| (v * s.side() * 1000.0).round();
            match courses(&s.name) {
                Some(c) => {
                    let h = median(c.rows.iter().map(|r| r.v1 - r.v0).collect());
                    let joints: usize = c.rows.iter().map(|r| r.joints.len()).sum();
                    overlay(s, &c);
                    println!("{}: {} courses, {joints} joints, pitch {} mm, stretcher {} mm", s.name, c.rows.len(), mm(h), mm(c.stretcher));
                }
                None => println!("{}: not read", s.name),
            }
        }
    }
}
