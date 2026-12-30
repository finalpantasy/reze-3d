//! The edge of worn paint, in two steps. The bake first says at every texel where paint is gone;
//! here that mask is blurred by real size, made into a height in meters, and the slopes are taken
//! from that finished height by differences between texels.
use rayon::prelude::*;

/// How thick the film of paint is, and how much further it curls up beside a break, in meters.
const FILM: f32 = 0.00026;
const CURL: f32 = 0.00030;
/// The blur of the mask, a Gaussian's sigma in meters.
const SOFT: f32 = 0.00035;
/// The paint's own step in the height is softened by this, never under one texel: a step over one
/// texel along a ragged outline glints as beads. Color keeps its own mask.
const STEP: f32 = 0.00012;
/// How dark the bare side gets right under the paint.
const CONTACT: f32 = 0.5;
/// The steepest slope written: steeper ones glint as white blocks under a low sun.
const CAP: f32 = 1.8;
/// How many texels past an island the mask is needed, for the blur and the differences after it.
pub(super) const MARGIN: usize = 8;

/// One texel of the first step: paint gone, how far it has lifted here, and which texel size holds
/// (0 where nothing is known, 1 whole, 2 half density).
pub(super) type Texel = [u8; 3];

struct Kernel {
    reach: usize,
    w: [f32; MARGIN],
}

fn kernel(sigma: f32) -> Kernel {
    let reach = ((2.6 * sigma).ceil() as usize).clamp(1, MARGIN - 1);
    let w = std::array::from_fn(|i| (-0.5 * (i as f32 / sigma).powi(2)).exp());
    Kernel { reach, w }
}

/// Adds the film to the finished maps of the covered texels. Returns how many of them hit the cap.
///
/// The sheet is worked through a band of rows at a time, each band's rows in parallel, so the
/// scratch is one band's and not one for every thread.
pub(super) fn run(side: usize, edge: &[Texel], covered: &[bool], albedo: &mut [[u8; 3]], normal: &mut [[u8; 3]], px: [f32; 2]) -> usize {
    let kernels = px.map(|p| [kernel((SOFT / p.max(1e-9)).max(0.3)), kernel((STEP / p.max(1e-9)).max(1.0))]);
    let rows = 256.min(side);
    let (mut across, mut soft, mut height) = (Vec::new(), Vec::new(), Vec::new());
    let mut capped = 0;
    for (band, ((albedo, normal), covered)) in albedo.chunks_mut(rows * side).zip(normal.chunks_mut(rows * side)).zip(covered.chunks(rows * side)).enumerate() {
        let top = band * rows;
        if !covered.contains(&true) {
            continue;
        }
        // rows with a height, one past the band each way, then those the blur reads
        let (lo, hi) = (top.saturating_sub(1), (top + covered.len() / side + 1).min(side));
        let (first, last) = (lo.saturating_sub(MARGIN), (hi + MARGIN).min(side));
        across.resize((last - first) * side, [(0.0, 0.0); 2]);
        across.par_chunks_mut(side).enumerate().for_each(|(y, out)| {
            let row = &edge[(first + y) * side..][..side];
            for x in 0..side {
                out[x] = if row[x][2] == 0 {
                    [(0.0, 0.0); 2]
                } else {
                    kernels[usize::from(row[x][2] - 1)].each_ref().map(|k| {
                        let (mut sum, mut all) = (0.0, 0.0);
                        for i in x.saturating_sub(k.reach)..(x + k.reach + 1).min(side) {
                            if row[i][2] > 0 {
                                let w = k.w[x.abs_diff(i)];
                                sum += w * f32::from(row[i][0]);
                                all += w;
                            }
                        }
                        (sum, all)
                    })
                };
            }
        });
        soft.resize((hi - lo) * side, 0.0);
        height.resize((hi - lo) * side, f32::NAN);
        soft.par_chunks_mut(side).zip(height.par_chunks_mut(side)).enumerate().for_each(|(dy, (soft, height))| {
            let y = lo + dy;
            for x in 0..side {
                let [_, lift, known] = edge[y * side + x];
                height[x] = f32::NAN;
                if known == 0 {
                    continue;
                }
                // the wide blur, which lifts the paint near a break, and the narrow one, its own step
                let [blurred, near] = [0, 1].map(|n| {
                    let k = &kernels[usize::from(known - 1)][n];
                    let (mut sum, mut all) = (0.0, 0.0);
                    for j in y.saturating_sub(k.reach).max(first)..(y + k.reach + 1).min(last) {
                        let (s, a) = across[(j - first) * side + x][n];
                        let w = k.w[y.abs_diff(j)];
                        sum += w * s;
                        all += w * a;
                    }
                    sum / (all.max(1e-9) * 255.0)
                });
                soft[x] = blurred;
                height[x] = (1.0 - near) * (FILM + CURL * (3.0 * blurred).min(1.0) * f32::from(lift) / 255.0);
            }
        });
        let (soft, height) = (&soft, &height);
        capped += albedo.par_chunks_mut(side).zip(normal.par_chunks_mut(side)).zip(covered.par_chunks(side)).enumerate().map(|(dy, ((albedo, normal), covered))| {
            let y = top + dy;
            let mut capped = 0;
            for (x, _) in covered.iter().enumerate().filter(|(_, &c)| c) {
                let [mask, _, known] = edge[y * side + x];
                if known == 0 {
                    continue;
                }
                let at = (y - lo) * side + x;
                let here = height[at];
                let step = px[usize::from(known - 1)];
                // one-sided where the sheet or what is known ends
                let climb = |back: Option<usize>, on: Option<usize>| {
                    let get = |j: Option<usize>| j.map(|j| height[j]).filter(|h: &f32| !h.is_nan());
                    let (a, b) = (get(back), get(on));
                    let n = u8::from(a.is_some()) + u8::from(b.is_some());
                    (b.unwrap_or(here) - a.unwrap_or(here)) / (f32::from(n.max(1)) * step)
                };
                let dx = climb((x > 0).then(|| at - 1), (x + 1 < side).then_some(at + 1));
                let dy = climb((y > lo).then(|| at - side), (y + 1 < hi).then_some(at + side));
                let under = (2.0 * (1.0 - soft[at])).clamp(0.0, 1.0) * f32::from(mask) / 255.0;
                if under > 0.002 {
                    albedo[x] = albedo[x].map(|c| (f32::from(c) * (1.0 - CONTACT * under)).round() as u8);
                }
                if dx == 0.0 && dy == 0.0 {
                    continue;
                }
                let t = normal[x].map(|c| f32::from(c) / 127.5 - 1.0);
                // rows run against the second tangent
                let mut s = [t[0] / t[2].max(0.05) - dx, t[1] / t[2].max(0.05) + dy];
                let steep = s[0].hypot(s[1]);
                if steep > CAP {
                    capped += 1;
                    s = s.map(|v| v * CAP / steep);
                }
                let long = (s[0] * s[0] + s[1] * s[1] + 1.0).sqrt();
                normal[x] = [s[0], s[1], 1.0].map(|v| crate::to_u8(v / long * 0.5 + 0.5));
            }
            capped
        }).sum::<usize>();
    }
    capped
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Flat maps after the film, for a sheet whose texel (x, y) is what `of` says.
    fn laid(side: usize, px: f32, of: impl Fn(usize, usize) -> Texel) -> Vec<[u8; 3]> {
        let edge: Vec<Texel> = (0..side * side).map(|i| of(i % side, i / side)).collect();
        let covered: Vec<bool> = edge.iter().map(|t| t[2] > 0).collect();
        let (mut albedo, mut normal) = (vec![[200; 3]; side * side], vec![[128, 128, 255]; side * side]);
        run(side, &edge, &covered, &mut albedo, &mut normal, [px; 2]);
        normal
    }

    /// Paint gone left of `at` meters, soft over 0.3 mm.
    fn gone(x: f32, at: f32) -> u8 {
        (((at - x) / 0.0003 + 0.5).clamp(0.0, 1.0) * 255.0) as u8
    }

    #[test]
    fn the_slopes_add_up_to_the_height_of_the_edge_at_two_texel_sizes() {
        // a coarse texel rounds the top of the lip off: it reads about 0.36 mm there, 0.41 mm when fine
        for (side, px, least) in [(128, 0.00016, 0.00038), (64, 0.00032, 0.00033)] {
            let normal = laid(side, px, |x, _| [gone((x as f32 + 0.5) * px, 0.01), 255, 1]);
            // From the bare side up to the top of the lip: each texel's slope times its width. Just past
            // the soft mask the blur is near a third, so the top is near FILM + 0.7 CURL, 0.46 mm.
            let (mut high, mut top) = (0.0f32, 0.0f32);
            for n in &normal[side * 8..][..side] {
                let t = n.map(|c| f32::from(c) / 127.5 - 1.0);
                let slope = -t[0] / t[2];
                // the slope that a flat map's 128 reads as
                high += if n[0] == 128 { 0.0 } else { slope * px };
                top = top.max(high);
            }
            assert!((least..0.00052).contains(&top), "{} mm at a {} mm texel", top * 1000.0, px * 1000.0);
            // and far from the edge it settles to the plain film
            assert!((high - FILM).abs() < 0.00006, "{} mm", high * 1000.0);
        }
    }

    #[test]
    fn both_sides_of_a_seam_agree() {
        // one mask over the surface, a function of the place; the second sheet has it cut at column 40
        // into two islands with a gap, each carried on flat past its edge
        let px = 0.00016;
        let at = |x: usize, y: usize| [gone((x as f32 + 0.5) * px, 0.0064 + (y % 7) as f32 * px), 200, 1];
        let whole = laid(128, px, |x, y| if x < 80 { at(x, y) } else { [0; 3] });
        let cut = laid(128, px, |x, y| match x {
            0..48 => at(x, y),
            56..112 => at(x - 24, y),
            _ => [0; 3],
        });
        for y in 0..128 {
            assert_eq!(cut[y * 128 + 39], whole[y * 128 + 39], "row {y}, left of the seam");
            assert_eq!(cut[y * 128 + 40 + 24], whole[y * 128 + 40], "row {y}, right of the seam");
        }
    }
}
