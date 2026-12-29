//! Compare one texel with eight segments at a time. Independent of hit order.
//! Small lists and grids over budget use the existing scalar distances.

use super::{Segment, V};

pub(super) const WIDTH: usize = 8;
const MAX_BYTES: usize = 1536 * 1024;
type Lanes = [f32; WIDTH];

struct Block {
    start: [Lanes; 3],
    direction: [Lanes; 3],
    length_sq: Lanes,
}

impl Block {
    fn new(segments: &[Segment], ids: &[u32]) -> Self {
        // Repeating the last distance cannot change a minimum.
        let lines: [Segment; WIDTH] = std::array::from_fn(|i| {
            segments[ids[i.min(ids.len() - 1)] as usize]
        });
        Self {
            start: [0, 1, 2].map(|k| lines.map(|line| line.0[k])),
            direction: [0, 1, 2].map(|k| lines.map(|line| line.1[k])),
            length_sq: lines.map(|line| line.2),
        }
    }
}

pub(super) struct Packed {
    spans: Vec<u16>,
    blocks: Vec<Block>,
}

impl Packed {
    pub(super) fn new(offsets: &[u32], ids: &[u32], segments: &[Segment]) -> Option<Self> {
        if !is_x86_feature_detected!("avx2") { return None; }
        // The compact grid already bounds these sums by 65,537 offsets and
        // 442,368 ids. Count before allocating so there is no growth peak.
        let count: usize = offsets.windows(2).map(|pair| {
            let n = (pair[1] - pair[0]) as usize;
            if n >= WIDTH { n.div_ceil(WIDTH) } else { 0 }
        }).sum();
        if count == 0 || count > u16::MAX as usize
            || offsets.len() * size_of::<u16>() + count * size_of::<Block>() > MAX_BYTES
        {
            return None;
        }
        let mut spans = Vec::with_capacity(offsets.len());
        let mut blocks = Vec::with_capacity(count);
        spans.push(0);
        for pair in offsets.windows(2) {
            let list = &ids[pair[0] as usize..pair[1] as usize];
            if list.len() >= WIDTH {
                for group in list.chunks(WIDTH) {
                    blocks.push(Block::new(segments, group));
                }
            }
            spans.push(blocks.len() as u16);
        }
        Some(Self { spans, blocks })
    }

    #[inline]
    pub(super) fn nearest_sq(&self, i: usize, p: V, limit: f32) -> f32 {
        let list = &self.blocks[self.spans[i] as usize..self.spans[i + 1] as usize];
        // SAFETY: Packed can only be constructed after the AVX2 check in new.
        unsafe { minimum(list, p, limit) }
    }
}

#[target_feature(enable = "avx2")]
fn minimum(list: &[Block], p: V, limit: f32) -> f32 {
    let mut best = [limit; WIDTH];
    for block in list {
        // Keep the order of each dot product and projection identical to Edges::near.
        for i in 0..WIDTH {
            // Direct loads let the fast profile vectorize the inner loop.
            let ax = block.start[0][i];
            let ay = block.start[1][i];
            let az = block.start[2][i];
            let dx = block.direction[0][i];
            let dy = block.direction[1][i];
            let dz = block.direction[2][i];
            let dot = (p[0] - ax) * dx + (p[1] - ay) * dy + (p[2] - az) * dz;
            let t = (dot / block.length_sq[i]).clamp(0.0, 1.0);
            let x = p[0] - (ax + dx * t);
            let y = p[1] - (ay + dy * t);
            let z = p[2] - (az + dz * t);
            let sq = x * x + y * y + z * z;
            if sq < best[i] { best[i] = sq; }
        }
    }
    best.into_iter().fold(limit, |a, b| if a < b { a } else { b })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_lists_and_oversized_tables_allocate_no_blocks() {
        let segments = [([0.0; 3], [0.0; 3], 1e-20)];
        assert!(Packed::new(&[0, 7, 9], &[0; 9], &segments).is_none());
        let n = (MAX_BYTES / size_of::<Block>() + 1) * WIDTH;
        assert!(Packed::new(&[0, n as u32], &vec![0; n], &segments).is_none());
    }
}
