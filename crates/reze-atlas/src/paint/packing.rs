//! Preserve the next box-filter grid when the sheet has room. The inner
//! patches still decide sharing and guarantee the original mip coverage.
use super::{Image, Patch, pack_unturned};
use reze_uv::charts::Spot;

type Pages = [Vec<u8>; 3];

impl Patch {
    fn draw(&self, pages: &mut Pages, edge: u32, x: u32, y: u32) {
        let [w, h] = self.wh;
        let n = (3 * w) as usize;
        for (page, map) in pages.iter_mut().zip(&self.maps) {
            for row in 0..h {
                let i = (3 * ((y + row) * edge + x)) as usize;
                let j = row as usize * n;
                page[i..i + n].copy_from_slice(&map[j..j + n]);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct Borders {
    boxes: Vec<[u32; 2]>,
    offsets: Vec<[u32; 2]>,
    strips: Vec<(usize, [u32; 2], Patch)>,
    extra_pixels: u64,
}

impl Borders {
    // Store only the extra rows and columns from the first occurrence.
    // The source is decoded one part at a time and can now be dropped.
    pub(super) fn record(&mut self, id: usize, src: &[Image; 3], lo: [i32; 2], wh: [u32; 2], block: u32) -> bool {
        let offset = lo.map(|x| x.rem_euclid(block as i32) as u32);
        if id < self.offsets.len() {
            return self.offsets[id] == offset;
        }
        let [x, y] = offset;
        let [w, h] = wh;
        let width = (x + w).next_multiple_of(block);
        let height = (y + h).next_multiple_of(block);
        self.extra_pixels += u64::from(width * height - w * h);
        // Bound extra pixel data to 9 MiB across the three RGB maps.
        if width > 4096 || height > 4096 || self.extra_pixels > 1024 * 1024 {
            return false;
        }
        self.boxes.push([width, height]);
        self.offsets.push(offset);
        for ([u, v], dims) in [
            ([0, 0], [width, y]),
            ([0, y + h], [width, height - y - h]),
            ([0, y], [x, h]),
            ([x + w, y], [width - x - w, h]),
        ] {
            if !dims.contains(&0) {
                let at = [lo[0] + u as i32 - x as i32, lo[1] + v as i32 - y as i32];
                self.strips.push((id, [u, v], Patch::new(src, at, dims)));
            }
        }
        true
    }
}

// Pack in whole blocks. A gap or a change to the packer cannot shift the
// protected footprint by a fraction of a block.
fn layout(mut boxes: Vec<[u32; 2]>, grid: u32, limit: u64) -> Option<(u32, Vec<Spot>)> {
    let area: u64 = boxes.iter().map(|[w, h]| u64::from(w * h)).sum();
    if area > limit {
        return None;
    }
    for wh in &mut boxes {
        *wh = wh.map(|d| d / grid);
    }
    let min = ((area as f64).sqrt().ceil() as u32).next_multiple_of(grid);
    let (edge, mut spots) = (min..=4096)
        .step_by(grid as usize)
        .take_while(|&e| u64::from(e).pow(2) <= limit)
        .find_map(|e| pack_unturned(&boxes, e / grid).map(|s| (e, s)))?;
    for s in &mut spots {
        s.x *= grid;
        s.y *= grid;
    }
    Some((edge, spots))
}

pub(super) fn render(patches: Vec<Patch>, borders: Option<Borders>, grid: u32, before: u64)
    -> Option<(u32, Vec<Spot>, Pages)>
{
    let tight = layout(patches.iter().map(|p| p.wh).collect(), grid, before.checked_sub(1)? / 3)?;
    // Spend at most 4% more pixels to reduce distant bleed, and only if
    // all three maps together still use at most half the source pixels.
    let limit = (u64::from(tight.0).pow(2) * 104 / 100).min(before / 6);
    let aligned = borders.and_then(|b| {
        let (edge, spots) = layout(b.boxes, grid * 2, limit)?;
        Some((edge, spots, b.strips, b.offsets))
    });
    let (edge, mut spots, strips, offsets) = aligned.unwrap_or_else(|| (tight.0, tight.1, vec![], vec![]));
    let mut pages = [0, 1, 2].map(|k| patches[0].maps[k][..3].repeat((edge as usize).pow(2)));
    for (id, [x, y], strip) in strips {
        strip.draw(&mut pages, edge, spots[id].x + x, spots[id].y + y);
    }
    for (s, [x, y]) in spots.iter_mut().zip(offsets) {
        s.x += x;
        s.y += y;
    }
    for (patch, s) in patches.into_iter().zip(&spots) {
        patch.draw(&mut pages, edge, s.x, s.y);
    }
    Some((edge, spots, pages))
}
