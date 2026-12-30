//! Mirror wrapping reflects the *height gradient* as well as the sample
//! position. A normal sampler only reflects the position. Find the tile
//! directions actually used by this material before allocating any pixels.

use anyhow::{ensure, Result};
use glam::{DMat2, DVec2, Vec2};

use super::super::{Picture, Transform};
use crate::Prim;

const EVEN: u8 = 1;
const ODD: u8 = 2;
const BOTH: u8 = EVEN | ODD;
const FIRST_HALF: u8 = 4;
const LAST_HALF: u8 = 5;

/// Which mirror seams can cover every mapped triangle using a single
/// half-tile on each side? Keep these hints out of the baked image cache.
#[derive(Default, Clone, Copy)]
pub(super) struct Seams([u8; 2]);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Wrap {
    Repeat,
    Extend,
    Mirror { tiles: [u8; 2], shear: bool },
}

impl Wrap {
    pub(super) fn new(picture: &Picture) -> Self {
        match picture.sampler {
            None => Self::Repeat,
            Some(s) if s.wrap_s == 33648 => Self::Mirror {
                tiles: [0; 2],
                shear: false,
            },
            Some(_) => Self::Extend,
        }
    }

    pub(super) fn include(&mut self, p: &Prim, picture: &Picture, seams: &mut Seams) {
        let Self::Mirror { tiles, shear } = self else {
            return;
        };
        let uv = if picture.tex_coord == 0 {
            &p.uvs
        } else {
            &p.uvs1
        };
        if uv.is_empty() || (*tiles == [BOTH; 2] && seams.0 == [BOTH; 2]) {
            return;
        }
        // Coordinates in the model already have the glTF V orientation.
        let (map, offset, residual) =
            picture
                .transform
                .map_or((DMat2::IDENTITY, DVec2::ZERO, DVec2::ZERO), |t| {
                    let scale = Vec2::from_array(t.scale).as_dvec2();
                    let rotation = DMat2::from_angle(-f64::from(t.rotation));
                    // Scaling one output axis generally introduces shear. Quarter
                    // turns only permute the axes, up to f32 angle rounding.
                    let error = rotation.x_axis.abs().min_element();
                    *shear |= error > 2. * f64::from(f32::EPSILON);
                    (
                        rotation * DMat2::from_diagonal(scale),
                        Vec2::from_array(t.offset).as_dvec2(),
                        scale.abs() * error,
                    )
                });
        for tri in p.indices.chunks_exact(3) {
            let [a, b, c] = [tri[0], tri[1], tri[2]].map(|i| {
                let point = Vec2::from_array(uv[i as usize]).as_dvec2();
                // A very large UV or scale can magnify the rounding. Keep
                // its effect below 1/16 texel even at the largest image size.
                *shear |= (point.abs() * residual).max_element() > 1. / (16. * 16384.);
                map * point + offset
            });
            let lo = a.min(b).min(c);
            let hi = a.max(b).max(c);
            for axis in 0..2 {
                // An interval about an even seam uses the first half of
                // the source tile, an odd seam uses the last half. Leave
                // room for interpolation and for rounding in the UV map.
                if seams.0[axis] != BOTH {
                    let center = lo[axis].round();
                    seams.0[axis] |=
                        if lo[axis] < center - 15. / 32. || hi[axis] > center + 15. / 32. {
                            BOTH
                        } else if center.rem_euclid(2.) == 0. {
                            EVEN
                        } else {
                            ODD
                        };
                }
                let start = lo[axis].floor();
                // Touching the far border does not use the adjacent tile.
                tiles[axis] |= if hi[axis] > start + 1. {
                    BOTH
                } else if start.rem_euclid(2.) == 0. {
                    EVEN
                } else {
                    ODD
                };
            }
            if *tiles == [BOTH; 2] && seams.0 == [BOTH; 2] {
                break;
            }
        }
    }

    pub(super) fn sign(self) -> Vec2 {
        // A rotated lookup can force both full pairs even when only one
        // axis crosses a seam. Both pairs start with a forward tile.
        if self.doubled() == [true; 2] {
            return Vec2::ONE;
        }
        match self {
            Self::Mirror { tiles, .. } => {
                Vec2::from_array(tiles.map(|v| if v == ODD { -1. } else { 1. }))
            }
            _ => Vec2::ONE,
        }
    }

    fn doubled(self) -> [bool; 2] {
        match self {
            Self::Mirror { tiles, shear: true } if tiles.contains(&BOTH) => [true; 2],
            Self::Mirror { tiles, .. } => tiles.map(|v| v == BOTH),
            _ => [false; 2],
        }
    }

    /// Try the complete mirror period first. If that exceeds the PNG
    /// limits, keep the used half and its reflection at full density.
    pub(super) fn bounded(self, seams: Seams, height: &[u8], normal: Option<&[u8]>) -> Self {
        if !self.doubled().contains(&true) || seams.0 == [BOTH; 2] {
            return self;
        }
        let Ok(reader) = super::png_reader(height) else {
            return self;
        };
        let (mut w, mut h) = reader.info().size();
        let mut wide = reader.output_color_type().1 == png::BitDepth::Sixteen;
        if let Some(bytes) = normal.filter(|n| !std::ptr::eq(*n, height)) {
            let Ok(base) = super::png_reader(bytes) else {
                return self;
            };
            w = w.max(base.info().width);
            h = h.max(base.info().height);
            wide |= base.output_color_type().1 == png::BitDepth::Sixteen;
        }
        self.fit(seams, w as usize, h as usize, if wide { 2 } else { 1 })
    }

    pub(super) fn fit(self, seams: Seams, w: usize, h: usize, stride: usize) -> Self {
        let Self::Mirror { mut tiles, shear } = self else {
            return self;
        };
        if self.output(w, h, stride).is_ok() {
            return self;
        }
        for (i, size) in [w, h].into_iter().enumerate() {
            // The safety margin is at least four texels. The split must
            // fall on a texel boundary to avoid resampling the image.
            if tiles[i] == BOTH && size >= 128 && size % 2 == 0 {
                tiles[i] = match seams.0[i] {
                    EVEN => FIRST_HALF,
                    ODD => LAST_HALF,
                    _ => BOTH,
                };
            }
        }
        let candidate = Self::Mirror { tiles, shear };
        if candidate.output(w, h, stride).is_ok() {
            candidate
        } else {
            self
        }
    }

    pub(super) fn span(self, axis: usize, size: usize) -> std::ops::Range<usize> {
        match self {
            Self::Mirror { tiles, .. } if tiles[axis] == FIRST_HALF => 0..size / 2,
            Self::Mirror { tiles, .. } if tiles[axis] == LAST_HALF => size / 2..size,
            _ => 0..size,
        }
    }

    pub(super) fn output(self, w: usize, h: usize, stride: usize) -> Result<(usize, usize)> {
        let [u, v] = self.doubled();
        let (w, h) = (w << usize::from(u), h << usize::from(v));
        ensure!(
            w <= 16384 && h <= 16384 && w * h * 3 * stride <= 512 << 20,
            "normal image too large"
        );
        Ok((w, h))
    }

    /// Each doubled axis stores a complete forward and reflected pair.
    pub(super) fn adjust(self, picture: &mut Picture) {
        let doubled = self.doubled();
        let Self::Mirror { tiles, .. } = self else {
            return;
        };
        if !doubled.contains(&true) && !tiles.contains(&FIRST_HALF) && !tiles.contains(&LAST_HALF) {
            return;
        }
        let t = picture.transform.get_or_insert(Transform {
            offset: [0.; 2],
            scale: [1.; 2],
            rotation: 0.,
            tex_coord: None,
        });
        // glTF applies scale before rotation and offset after it.
        let swap = t.rotation.cos().abs() < std::f32::consts::FRAC_1_SQRT_2;
        let sampler = picture.sampler.get_or_insert_default();
        for (axis, wrap) in [&mut sampler.wrap_s, &mut sampler.wrap_t]
            .into_iter()
            .enumerate()
        {
            if doubled[axis] {
                t.offset[axis] *= 0.5;
                t.scale[if swap { 1 - axis } else { axis }] *= 0.5;
                *wrap = 10497;
            } else if matches!(tiles[axis], FIRST_HALF | LAST_HALF) {
                // The first half meets its reflection at the repeat border.
                // The last half meets it in the middle of the new texture.
                if tiles[axis] == LAST_HALF {
                    t.offset[axis] -= 0.5;
                }
                *wrap = 10497;
            }
        }
    }

    pub(super) fn sample(self, at: i32, size: usize) -> usize {
        let n = size as i32;
        match self {
            Self::Repeat => at.rem_euclid(n) as usize,
            Self::Extend => at.clamp(0, n - 1) as usize,
            Self::Mirror { .. } => {
                let i = at.rem_euclid(2 * n);
                i.min(2 * n - 1 - i) as usize
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_uses_mapped_uvs_and_respects_a_touching_edge() {
        let mut picture = Picture {
            tex_coord: 1,
            index: 0,
            transform: Some(Transform {
                offset: [-1., 0.],
                scale: [1., 1.],
                rotation: 0.,
                tex_coord: None,
            }),
            sampler: None,
        };
        let mut p = Prim {
            uvs1: vec![[0., 0.], [1., 0.], [0., 1.]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let mut wrap = Wrap::Mirror {
            tiles: [0; 2],
            shear: false,
        };
        wrap.include(&p, &picture, &mut Seams::default());
        assert_eq!(wrap.sign(), Vec2::new(-1., 1.));
        assert_eq!(wrap.doubled(), [false, false]);
        // A different island in the adjacent tile requires a full pair.
        for uv in &mut p.uvs1 {
            uv[0] += 1.;
        }
        wrap.include(&p, &picture, &mut Seams::default());
        assert_eq!(wrap.doubled(), [true, false]);
        wrap.adjust(&mut picture);
        let t = picture.transform.unwrap();
        assert_eq!(t.scale, [0.5, 1.]);
        assert_eq!(t.offset, [-0.5, 0.]);
    }

    #[test]
    fn quarter_turns_only_double_the_sampled_axis_at_8k() {
        use std::f32::consts::FRAC_PI_2;
        let p = Prim {
            uvs: vec![[-0.1, -0.1], [0.1, -0.1], [0.1, 0.1]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        for (turns, axis) in [(-1_i32, 1_usize), (1, 0), (2, 1), (3, 1), (4, 0)] {
            let mut offset = [0.5; 2];
            offset[axis] = 1.;
            let scale = [-0.75, 1.25];
            let mut picture = Picture {
                tex_coord: 0,
                index: 0,
                transform: Some(Transform {
                    offset,
                    scale,
                    rotation: turns as f32 * FRAC_PI_2,
                    tex_coord: None,
                }),
                sampler: Some(reze_types::ImportedSampler {
                    wrap_s: 33648,
                    wrap_t: 33648,
                    ..Default::default()
                }),
            };
            let mut wrap = Wrap::new(&picture);
            wrap.include(&p, &picture, &mut Seams::default());
            let (w, h) = wrap.output(8192, 8192, 1).unwrap();
            assert_eq!([w, h][axis], 16384);
            assert_eq!([w, h][1 - axis], 8192);
            wrap.adjust(&mut picture);
            let t = picture.transform.unwrap();
            assert_eq!(t.offset, [0.5, 0.5]);
            let mut expected = scale;
            expected[if turns % 2 == 0 { axis } else { 1 - axis }] *= 0.5;
            assert_eq!(t.scale, expected);
            let sampler = picture.sampler.unwrap();
            let modes = [sampler.wrap_s, sampler.wrap_t];
            assert_eq!(modes[axis], 10497);
            assert_eq!(modes[1 - axis], 33648);
        }
    }

    #[test]
    fn a_large_uv_can_amplify_the_rounding_of_a_quarter_turn() {
        let picture = Picture {
            tex_coord: 0,
            index: 0,
            transform: Some(Transform {
                offset: [1., 0.5],
                scale: [1.; 2],
                rotation: std::f32::consts::FRAC_PI_2,
                tex_coord: None,
            }),
            sampler: Some(reze_types::ImportedSampler {
                wrap_s: 33648,
                wrap_t: 33648,
                ..Default::default()
            }),
        };
        let large = Prim {
            uvs: vec![[1024., 0.1], [1024., 0.2], [1024.125, 0.1]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let mut wrap = Wrap::new(&picture);
        wrap.include(&large, &picture, &mut Seams::default());
        assert_eq!(wrap.doubled(), [false, false]);
        let adjacent = Prim {
            uvs: vec![[0., -0.1], [0., -0.2], [0.125, -0.1]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        wrap.include(&adjacent, &picture, &mut Seams::default());
        assert_eq!(wrap.doubled(), [true, true]);
    }

    #[test]
    fn rotated_mirror_pairs_are_scaled_uniformly_and_stay_bounded() {
        let mut picture = Picture {
            tex_coord: 0,
            index: 0,
            transform: Some(Transform {
                offset: [0.5, 0.4],
                scale: [2., 0.5],
                rotation: 0.125,
                tex_coord: None,
            }),
            sampler: Some(reze_types::ImportedSampler {
                wrap_s: 33648,
                wrap_t: 33648,
                ..Default::default()
            }),
        };
        let p = Prim {
            uvs: vec![[0., 0.], [1., 0.], [0., 0.125]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let mut wrap = Wrap::new(&picture);
        wrap.include(&p, &picture, &mut Seams::default());
        assert_eq!(wrap.output(4096, 4096, 2).unwrap(), (8192, 8192));
        assert!(wrap.output(8192, 8192, 1).is_err());
        assert!(wrap.output(9000, 1, 1).is_err());
        wrap.adjust(&mut picture);
        let t = picture.transform.unwrap();
        assert_eq!(t.scale, [1., 0.25]);
        assert_eq!(t.offset, [0.25, 0.2]);
        assert_eq!(t.rotation, 0.125);
        let sampler = picture.sampler.unwrap();
        assert_eq!([sampler.wrap_s, sampler.wrap_t], [10497; 2]);
    }

    #[test]
    fn visible_seams_fit_within_an_8k_normal_map() {
        let mut picture = Picture {
            tex_coord: 0,
            index: 0,
            transform: Some(Transform {
                offset: [1., 0.],
                scale: [0.75, 1.25],
                rotation: std::f32::consts::FRAC_PI_6,
                tex_coord: None,
            }),
            sampler: Some(reze_types::ImportedSampler {
                wrap_s: 33648,
                wrap_t: 33648,
                ..Default::default()
            }),
        };
        let p = Prim {
            uvs: vec![[-0.1, -0.1], [0.1, -0.1], [0.1, 0.1]],
            indices: vec![0, 1, 2],
            ..Default::default()
        };
        let mut wrap = Wrap::new(&picture);
        let mut seams = Seams::default();
        wrap.include(&p, &picture, &mut seams);
        assert!(wrap.output(8192, 8192, 2).is_err());
        assert_eq!(
            wrap.fit(seams, 4096, 4096, 2)
                .output(4096, 4096, 2)
                .unwrap(),
            (8192, 8192)
        );
        // An odd input dimension would require a half-texel translation.
        assert!(wrap
            .fit(seams, 8191, 8192, 2)
            .output(8191, 8192, 2)
            .is_err());
        // A second mesh using another part of the tile forbids a crop.
        let mut other = wrap;
        let mut all = seams;
        let mut island = p.clone();
        for uv in &mut island.uvs {
            uv[0] += 1.;
        }
        other.include(&island, &picture, &mut all);
        assert!(other.fit(all, 8192, 8192, 2).output(8192, 8192, 2).is_err());
        let wrap = wrap.fit(seams, 8192, 8192, 2);
        assert_eq!(wrap.output(8192, 8192, 2).unwrap(), (8192, 8192));
        wrap.adjust(&mut picture);
        let t = picture.transform.unwrap();
        assert_eq!(t.offset, [0.5, 0.]);
        assert_eq!(t.scale, [0.75, 1.25]);
        let sampler = picture.sampler.unwrap();
        assert_eq!([sampler.wrap_s, sampler.wrap_t], [10497; 2]);
    }

    #[test]
    fn full_rotated_pairs_start_with_the_forward_tile() {
        // A mixed U can force a full V pair even if only odd V was used.
        let wrap = Wrap::Mirror {
            tiles: [BOTH, ODD],
            shear: true,
        };
        assert_eq!(wrap.doubled(), [true; 2]);
        assert_eq!(wrap.sign(), Vec2::ONE);
        let fitted = wrap.fit(Seams([ODD, BOTH]), 8192, 8192, 1);
        assert_eq!(fitted.doubled(), [false; 2]);
        assert_eq!(fitted.sign(), Vec2::new(1., -1.));
    }
}
