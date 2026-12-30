//! Write disjoint bands in the final maps. A cache hit fills the band in
//! place. A rejected or incomplete page leaves the whole band for shading.
use super::{grow_islands, raster};
use crate::recipes::{compute_stats, RawMaps};
use rayon::prelude::*;
use reze_types::MeshData;

pub(super) struct Output {
    side: usize,
    grain: usize,
    bins: raster::Index,
    done: Vec<bool>,
    covered: Vec<bool>,
    albedo: Vec<[u8; 3]>,
    normal: Vec<[u8; 3]>,
    orm: Vec<[u8; 3]>,
    /// Empty unless the paint is worn.
    pub edge: Vec<[u8; 3]>,
}

pub(super) struct Strip<'a> {
    covered: &'a mut [bool],
    albedo: &'a mut [[u8; 3]],
    normal: &'a mut [[u8; 3]],
    orm: &'a mut [[u8; 3]],
    pub edge: &'a mut [[u8; 3]],
}

impl Strip<'_> {
    #[inline]
    pub fn write(&mut self, i: usize, [r, g, b, x, y, z, ao, rough, metal]: [u8; 9]) {
        self.albedo[i] = [r, g, b];
        self.normal[i] = [x, y, z];
        self.orm[i] = [ao, rough, metal];
        self.covered[i] = true;
    }
}

fn grain(side: usize) -> usize { (side * side / 64).clamp(256, 16 * 1024) }

pub(super) fn count(side: usize) -> u32 { (side * side).div_ceil(grain(side)) as u32 }

impl Output {
    pub fn new(mesh: &MeshData, side: usize, worn: bool) -> Self {
        // A power of two in 64..=4096. Every strip contains whole rows
        // and has the same stable number as its paint cache page.
        let pixels = side * side;
        let grain = grain(side);
        Self {
            side, grain, bins: raster::bins(mesh, side, grain / side),
            done: vec![false; pixels.div_ceil(grain)],
            covered: vec![false; pixels],
            albedo: vec![[128; 3]; pixels],
            normal: vec![[128, 128, 255]; pixels],
            orm: vec![[255, 180, 0]; pixels],
            edge: vec![[0; 3]; if worn { pixels } else { 0 }],
        }
    }

    pub fn complete(&self) -> bool { self.done.iter().all(|&d| d) }

    /// Return the number of nonempty bands accepted on this pass.
    pub fn visit(&mut self, mesh: &MeshData,
        fill: impl Fn(u32, &[raster::Hit], &mut Strip<'_>) -> bool + Sync,
    ) -> usize {
        let (side, grain, bins) = (self.side, self.grain, &self.bins);
        let count = self.done.len();
        let bands = (self.done.par_iter_mut(), self.covered.par_chunks_mut(grain),
            self.albedo.par_chunks_mut(grain), self.normal.par_chunks_mut(grain), self.orm.par_chunks_mut(grain));
        let mut edges: Vec<&mut [[u8; 3]]> = self.edge.chunks_mut(grain).collect();
        edges.resize_with(count, Default::default);
        bands.into_par_iter().zip(edges).enumerate().map_init(Vec::new, |hits, (index, ((done, covered, albedo, normal, orm), edge))| {
            if *done { return 0; }
            if !bins.render(mesh, side, grain / side, index, covered.len(), hits)
                || hits.iter().all(|h| h.0 == u32::MAX) {
                *done = true;
                return 0;
            }
            *done = fill(index as u32, hits, &mut Strip { covered, albedo, normal, orm, edge });
            usize::from(*done)
        }).sum()
    }

    /// Lays the film of worn paint over what the bake wrote; `px` is a texel, whole and half density.
    pub fn film(&mut self, px: [f32; 2]) -> usize {
        // done with the mask once the film is laid, before the maps are put together and encoded
        super::film::run(self.side, &std::mem::take(&mut self.edge), &self.covered, &mut self.albedo, &mut self.normal, px)
    }

    pub fn finish(self) -> RawMaps {
        debug_assert!(self.complete());
        let Self { side, bins, mut covered, mut albedo, mut normal, mut orm, .. } = self;
        drop(bins);
        grow_islands(&mut covered, side, |i, j| {
            albedo[j] = albedo[i];
            normal[j] = normal[i];
            orm[j] = orm[i];
        });
        drop(covered);
        let albedo_rgb = albedo.into_flattened();
        let normal_rgb = normal.into_flattened();
        let orm_rgb = orm.into_flattened();
        let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
        RawMaps { albedo_rgb, normal_rgb, orm_rgb, stats }
    }
}
