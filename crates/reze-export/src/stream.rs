//! Writes a .glb straight from the meshes in memory, a window at a time, so saving a huge model
//! needs almost no memory of its own. Numbers are converted on all cores while the window before
//! is on its way to the disk.

use crate::textures;
use rayon::prelude::*;
use reze_types::MeshData;
use std::io;
use std::sync::Arc;

/// Bytes prepared at once.
const WINDOW: usize = 32 << 20;
/// Values (4 bytes each) converted by one core at a time.
const STEP: usize = 1 << 16;

/// One stretch of the binary part of the file.
pub(crate) enum Seg<'a> {
    Bytes(Vec<u8>),
    /// Immutable encoded texture bytes borrowed from the scene without copying into `BinBuilder`.
    BorrowedBytes(&'a [u8]),
    /// Immutable encoded imported image kept alive without copying it into the layout.
    SharedBytes(Arc<[u8]>),
    Floats(&'a [f32]),
    Ints(&'a [u32]),
    /// Worked out when the writer gets there, and dropped after.
    Tangents(&'a MeshData),
}

impl Seg<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            Seg::Bytes(b) => b.len(),
            Seg::BorrowedBytes(b) => b.len(),
            Seg::SharedBytes(b) => b.len(),
            Seg::Floats(f) => f.len() * 4,
            Seg::Ints(i) => i.len() * 4,
            Seg::Tangents(m) => m.positions.len() * 16,
        }
    }
}

enum Piece<'a> {
    Bytes(&'a [u8]),
    Floats(&'a [f32]),
    Ints(&'a [u32]),
    Tangents(Arc<Vec<[f32; 4]>>, usize, usize),
}

impl Piece<'_> {
    fn len(&self) -> usize {
        match self {
            Piece::Bytes(b) => b.len(),
            Piece::Floats(f) => f.len() * 4,
            Piece::Ints(i) => i.len() * 4,
            Piece::Tangents(_, from, to) => (to - from) * 4,
        }
    }
    fn put(&self, to: &mut [u8]) {
        // + 0.0 turns -0.0 into 0.0
        let floats = |to: &mut [u8], f: &[f32]| {
            to.chunks_exact_mut(4).zip(f).for_each(|(t, v)| t.copy_from_slice(&(v + 0.0).to_le_bytes()));
        };
        match self {
            Piece::Bytes(b) => to.copy_from_slice(b),
            Piece::Floats(f) => floats(to, f),
            Piece::Ints(i) => {
                to.chunks_exact_mut(4).zip(*i).for_each(|(t, v)| t.copy_from_slice(&v.to_le_bytes()));
            }
            Piece::Tangents(t, a, b) => floats(to, &t.as_flattened()[*a..*b]),
        }
    }
}

fn fill(window: &[Piece<'_>], mut rest: &mut [u8]) {
    // Small headers, fittings and short edits fit in a single work item.
    if rest.len() <= STEP * 4 || window.len() <= 1 {
        for piece in window {
            let (dst, tail) = rest.split_at_mut(piece.len());
            piece.put(dst);
            rest = tail;
        }
        return;
    }
    let mut jobs = Vec::with_capacity(window.len());
    for p in window {
        let (a, b) = rest.split_at_mut(p.len());
        jobs.push((p, a));
        rest = b;
    }
    jobs.into_par_iter().for_each(|(p, to)| p.put(to));
}

type Sink<'a> = dyn FnMut(&[u8]) -> io::Result<()> + Send + 'a;

struct Out<'a> {
    ready: Vec<u8>,
    next: Vec<u8>,
    sink: &'a mut Sink<'a>,
}

impl Out<'_> {
    /// Converts this window while the one before is written.
    fn push(&mut self, window: &[Piece<'_>], size: usize) -> io::Result<()> {
        let Out { ready, next, sink } = self;
        let mut prepare = || {
            next.resize(size, 0);
            fill(window, next);
        };
        if ready.is_empty() {
            prepare();
        } else {
            let (_, sent) = rayon::join(prepare, || sink(ready));
            sent?;
        }
        std::mem::swap(ready, next);
        Ok(())
    }
}

/// Sends the bytes of all stretches, in order, to `sink`.
pub(crate) fn send<'a>(segs: &[Seg<'_>], sink: &'a mut Sink<'a>) -> io::Result<()> {
    let mut out = Out { ready: Vec::new(), next: Vec::new(), sink };
    windows(segs, |pieces, size| out.push(pieces, size))?;
    (out.sink)(&out.ready)
}

/// Keep tangent lifetimes bounded for both streamed and in-memory exports.
fn windows<E>(segs: &[Seg<'_>], mut put: impl FnMut(&[Piece<'_>], usize) -> Result<(), E>) -> Result<(), E> {
    let mut window: Vec<Piece<'_>> = Vec::new();
    let mut size = 0;
    for seg in segs {
        let count = seg.len() / 4;
        let tangents = match seg {
            Seg::Tangents(m) => Some(Arc::new(textures::tangents(m))),
            _ => None,
        };
        let cuts = match seg {
            Seg::Bytes(b) => b.len().div_ceil(STEP * 4),
            Seg::BorrowedBytes(b) => b.len().div_ceil(STEP * 4),
            Seg::SharedBytes(b) => b.len().div_ceil(STEP * 4),
            _ => count.div_ceil(STEP),
        };
        for k in 0..cuts {
            let (a, b) = (k * STEP, ((k + 1) * STEP).min(count));
            window.push(match seg {
                Seg::Bytes(v) => Piece::Bytes(&v[a * 4..((k + 1) * STEP * 4).min(v.len())]),
                Seg::BorrowedBytes(v) => Piece::Bytes(&v[a * 4..((k + 1) * STEP * 4).min(v.len())]),
                Seg::SharedBytes(v) => Piece::Bytes(&v[a * 4..((k + 1) * STEP * 4).min(v.len())]),
                Seg::Floats(f) => Piece::Floats(&f[a..b]),
                Seg::Ints(i) => Piece::Ints(&i[a..b]),
                Seg::Tangents(_) => {
                    Piece::Tangents(Arc::clone(tangents.as_ref().expect("made above")), a, b)
                }
            });
            size += window.last().map_or(0, Piece::len);
            if size >= WINDOW {
                put(&window, size)?;
                window.clear();
                size = 0;
            }
        }
    }
    if size != 0 {
        put(&window, size)?;
    }
    Ok(())
}

/// A finished model: everything but the meshes is laid out, the meshes are still where they were.
pub struct Glb<'a> {
    pub(crate) json: Vec<u8>,
    pub(crate) segs: Vec<Seg<'a>>,
    pub(crate) bin: usize,
}

impl Glb<'_> {
    /// Size of the finished file in bytes.
    pub fn size(&self) -> usize {
        20 + self.json.len() + if self.bin > 0 { 8 + self.bin } else { 0 }
    }

    /// Rewrites only the JSON chunk in place without copying or touching the binary payload.
    pub fn patch_json<E>(
        &mut self,
        patch: impl FnOnce(&[u8]) -> Result<Vec<u8>, E>,
    ) -> Result<(), E> {
        let mut next = patch(&self.json)?;
        while next.len() % 4 != 0 {
            next.push(b' ');
        }
        self.json = next;
        Ok(())
    }

    fn header(&self, head: &mut Vec<u8>) {
        for v in [crate::GLB_MAGIC, crate::GLB_VERSION, self.size() as u32] {
            head.extend_from_slice(&v.to_le_bytes());
        }
        head.extend_from_slice(&(self.json.len() as u32).to_le_bytes());
        head.extend_from_slice(&crate::CHUNK_JSON.to_le_bytes());
        head.extend_from_slice(&self.json);
        if self.bin > 0 {
            head.extend_from_slice(&(self.bin as u32).to_le_bytes());
            head.extend_from_slice(&crate::CHUNK_BIN.to_le_bytes());
        }
    }

    /// Write numeric values and images straight into the final allocation.
    /// The streaming path needs two staging buffers. A resident GLB needs neither.
    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size());
        self.header(&mut out);
        let Ok(()) = windows(&self.segs, |pieces, size| {
            let start = out.len();
            out.resize(start + size, 0);
            fill(pieces, &mut out[start..]);
            Ok::<(), std::convert::Infallible>(())
        });
        debug_assert_eq!(out.len(), self.size());
        out
    }

    /// Writes the file.
    pub fn write(&self, path: &std::path::Path) -> io::Result<()> {
        self.stream(path, |_| {})
    }

    /// Writes the file and gives its SHA-256.
    pub fn save(&self, path: &std::path::Path) -> io::Result<String> {
        use sha2::Digest;
        let mut sha = sha2::Sha256::new();
        self.stream(path, |b| sha.update(b))?;
        Ok(format!("{:x}", sha.finalize()))
    }

    /// `also` sees every byte on its way.
    fn stream(&self, path: &std::path::Path, mut also: impl FnMut(&[u8]) + Send) -> io::Result<()> {
        use std::io::Write;
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        let out = reze_files::Out::new(path)?;
        let mut file = std::fs::File::create(out.path())?;
        let mut head = Vec::with_capacity(self.size() - self.bin);
        self.header(&mut head);
        file.write_all(&head)?;
        also(&head);
        send(&self.segs, &mut |b| {
            if b.len() <= STEP * 4 {
                file.write_all(b)?;
                also(b);
                Ok(())
            } else {
                let (written, _) = rayon::join(|| file.write_all(b), || also(b));
                written
            }
        })?;
        drop(file);
        out.done()
    }
}

/// Lowest and highest value on each axis.
pub(crate) fn reach(points: &[[f32; 3]]) -> ([f32; 3], [f32; 3]) {
    let blocks: Vec<_> = points
        .par_chunks(STEP)
        .map(|b| {
            b.iter().fold(([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]), |(lo, hi), p| {
                ([0, 1, 2].map(|k| lo[k].min(p[k])), [0, 1, 2].map(|k| hi[k].max(p[k])))
            })
        })
        .collect();
    blocks.into_iter().fold(([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]), |(lo, hi), (l, h)| {
        ([0, 1, 2].map(|k| lo[k].min(l[k])), [0, 1, 2].map(|k| hi[k].max(h[k])))
    })
}

#[cfg(test)]
mod imported_shared_image_tests {
    use super::*;
    use crate::BinBuilder;
    #[test]
    fn shared_encoded_image_is_layout_byte_exact_without_a_tail_copy() {
        let image: Arc<[u8]> = (0..STEP*4+3).map(|i|(i%251) as u8).collect::<Vec<_>>().into();
        let mut old=BinBuilder::new();
        old.push_bytes(&[5,6,7],None);
        let old_view=old.push_bytes(&image,None);
        old.push_bytes(&[8,9],None);
        let mut new=BinBuilder::new();
        new.push_bytes(&[5,6,7],None);
        let new_view=new.push_shared_image(image.clone());
        new.push_bytes(&[8,9],None);
        assert_eq!(old_view,new_view);assert_eq!(old.buffer_views,new.buffer_views);
        assert!(new.segs.iter().any(|s|matches!(s,Seg::SharedBytes(b) if Arc::ptr_eq(b,&image))));
        let finish=|mut b:BinBuilder<'_>| {
            b.align4();
            if !b.tail.is_empty(){b.segs.push(Seg::Bytes(b.tail));}
            let mut bytes=Vec::new();
            send(&b.segs,&mut |chunk|{bytes.extend_from_slice(chunk);Ok(())}).unwrap();
            bytes
        };
        assert_eq!(finish(old),finish(new));
    }

    #[test]
    fn borrowed_bytes_and_patch_json_are_byte_exact() {
        let raw: Vec<u8> = (0..STEP * 4 + 5).map(|i| (i % 251) as u8).collect();
        let mut old = BinBuilder::new();
        old.push_bytes(&[1, 2, 3], None);
        let old_view = old.push_bytes(&raw, None);
        old.push_bytes(&[4, 5], None);
        let mut new = BinBuilder::new();
        new.push_bytes(&[1, 2, 3], None);
        let new_view = new.push_borrowed_bytes(&raw, None);
        new.push_bytes(&[4, 5], None);
        assert_eq!(old_view, new_view);
        assert_eq!(old.buffer_views, new.buffer_views);
        assert!(new.segs.iter().any(|s| matches!(s, Seg::BorrowedBytes(b) if b.as_ptr() == raw.as_ptr())));
        let finish = |mut b: BinBuilder<'_>| {
            b.align4();
            if !b.tail.is_empty() {
                b.segs.push(Seg::Bytes(b.tail));
            }
            let mut bytes = Vec::new();
            send(&b.segs, &mut |chunk| {
                bytes.extend_from_slice(chunk);
                Ok(())
            })
            .unwrap();
            bytes
        };
        assert_eq!(finish(old), finish(new));

        let mut glb = Glb {
            json: b"{\"a\":1} ".to_vec(),
            segs: vec![Seg::BorrowedBytes(&raw)],
            bin: raw.len(),
        };
        glb.patch_json(|j| {
            assert_eq!(j, b"{\"a\":1} ");
            Ok::<_, std::convert::Infallible>(b"{\"a\":2}".to_vec())
        })
        .unwrap();
        assert_eq!(glb.json, b"{\"a\":2} ");
    }
}

#[cfg(test)]
mod resident_tests {
    use super::*;

    fn compare(glb: Glb<'_>) {
        let got = glb.to_vec();
        let mut streamed = Vec::new();
        glb.header(&mut streamed);
        send(&glb.segs, &mut |block| {
            streamed.extend_from_slice(block);
            Ok(())
        })
        .unwrap();
        assert_eq!(got.len(), glb.size());
        assert!(got == streamed);
    }

    #[test]
    fn empty_and_mixed_layouts_match_the_stream() {
        compare(Glb { json: b"{}  ".to_vec(), segs: Vec::new(), bin: 0 });
        let floats = [-0.0, -8.75, f32::MIN_POSITIVE, 0.125];
        let ints = [0, 1, u32::MAX];
        let segs = vec![
            Seg::Bytes(vec![1, 2, 3]),
            Seg::SharedBytes(Arc::from([4])),
            Seg::Floats(&floats),
            Seg::Ints(&ints),
        ];
        let glb = Glb { json: b"{}  ".to_vec(), bin: segs.iter().map(Seg::len).sum(), segs };
        let bytes = glb.to_vec();
        assert_eq!(&bytes[32..40], &[1, 2, 3, 4, 0, 0, 0, 0]);
        assert_eq!(&bytes[56..60], &1u32.to_le_bytes());
        compare(glb);
    }

    #[test]
    fn both_sides_of_a_window_boundary_keep_their_bytes() {
        // Reuse the slice so this test only needs one input allocation.
        let data: Arc<[u8]> = (0..STEP * 4).map(|k| (k % 239) as u8).collect::<Vec<_>>().into();
        let mut segs: Vec<_> = (0..WINDOW / data.len()).map(|_| Seg::SharedBytes(data.clone())).collect();
        segs.push(Seg::Bytes(vec![8, 7, 6, 5]));
        let glb = Glb { json: b"{}  ".to_vec(), segs, bin: WINDOW + 4 };
        let got = glb.to_vec();
        let mut offset = 32;
        let mut sizes = Vec::new();
        send(&glb.segs, &mut |block| {
            sizes.push(block.len());
            assert!(block == &got[offset..offset + block.len()]);
            offset += block.len();
            Ok(())
        })
        .unwrap();
        assert_eq!(sizes, [WINDOW, 4]);
        assert_eq!(&got[offset - 4..], &[8, 7, 6, 5]);
    }
}
