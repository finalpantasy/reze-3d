//! Repeating material grids. A worker keeps a bounded set of tables and
//! can share the large immutable stroke tables with other workers.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, Weak};

pub(crate) type Row = [f32; 8];
// Sine, cosine, two offsets, half length and strength.
type Line = [f32; 6];
type Lines = OnceLock<Vec<Line>>;

#[derive(Clone, Copy, PartialEq, Eq)]
struct StrokeKey {
    seed: u64,
    n: i32,
    shape: [u32; 4],
}

enum Entry {
    Local(u64, Rc<[Row]>),
    Strokes(StrokeKey, Arc<Lines>),
}

/// Grids finer than this are cheaper to compute on the spot than to keep.
const LARGEST: i32 = 256;
const LIMIT: usize = 24;

thread_local! {
    static KEPT: RefCell<Vec<Entry>> = const { RefCell::new(Vec::new()) };
}

fn remember(entries: &mut Vec<Entry>, entry: Entry) {
    if entries.len() >= LIMIT {
        entries.remove(0);
    }
    entries.push(entry);
}

/// The cells of an `n` by `n` grid. `key` must name everything `make` depends on.
pub(crate) struct Grid<F, T = Rc<[Row]>> {
    n: i32,
    kept: Option<T>,
    make: F,
}

/// Folds the parts of a key into one number.
pub(crate) fn key(parts: &[u64]) -> u64 {
    parts.iter().fold(0xcbf2_9ce4_8422_2325, |h, &p| crate::noise::splitmix64(h ^ p))
}

pub(crate) fn grid<F: Fn(i32, i32) -> Row>(key: u64, n: i32, make: F) -> Grid<F> {
    let kept = (1..=LARGEST).contains(&n).then(|| {
        KEPT.with(|k| {
            let mut k = k.borrow_mut();
            for entry in k.iter() {
                if let Entry::Local(id, t) = entry {
                    if *id == key {
                        return t.clone();
                    }
                }
            }
            let t: Rc<[Row]> = (0..n * n).map(|c| make(c % n, c / n)).collect();
            remember(&mut k, Entry::Local(key, t.clone()));
            t
        })
    });
    Grid { n, kept, make }
}

// Only a miss in a worker's own cache reaches this table. The mutex
// protects discovery only. Workers can build unrelated grids in parallel,
// and weak entries release the cells as soon as the last worker lets go.
fn stroke_slot(key: StrokeKey) -> Arc<Lines> {
    // Tables smaller than 24 KiB stay local.
    if key.n < 32 {
        return Arc::default();
    }
    static SHARED: Mutex<Vec<(StrokeKey, Weak<Lines>)>> = Mutex::new(Vec::new());
    let mut slots = SHARED.lock().unwrap();
    if let Some(lines) = slots.iter().find(|(k, _)| *k == key).and_then(|(_, w)| w.upgrade()) {
        return lines;
    }
    slots.retain(|(_, w)| w.strong_count() > 0);
    if slots.len() >= LIMIT {
        slots.remove(0);
    }
    let lines = Arc::default();
    slots.push((key, Arc::downgrade(&lines)));
    lines
}

/// Borrow the cells for all the line tests at one texel. A cache hit needs
/// no mutex or Arc clone. Shape parameters use their exact float bits.
#[inline]
pub(crate) fn with_strokes<F: Fn(i32, i32) -> Line, R>(
    seed: u64, n: i32, shape: [f32; 4], make: F, sample: impl FnOnce(Grid<F, &[Line]>) -> R,
) -> R {
    if !(1..=LARGEST).contains(&n) {
        return sample(Grid { n, kept: None, make });
    }
    let key = StrokeKey { seed, n, shape: shape.map(f32::to_bits) };
    KEPT.with(|cache| {
        let mut cache = cache.borrow_mut();
        let index = cache.iter().rposition(|e| matches!(e, Entry::Strokes(k, _) if *k == key))
            .unwrap_or_else(|| {
                remember(&mut cache, Entry::Strokes(key, stroke_slot(key)));
                cache.len() - 1
            });
        let Entry::Strokes(_, slot) = &cache[index] else { unreachable!() };
        let rows = slot.get_or_init(|| (0..n * n).map(|c| make(c % n, c / n)).collect());
        sample(Grid { n, kept: Some(rows), make })
    })
}

impl<F, T> Grid<F, T> {
    /// Cell `(i, j)`, wrapped into the grid.
    #[inline]
    pub(crate) fn at<R: Copy>(&self, i: i32, j: i32) -> R
    where
        F: Fn(i32, i32) -> R,
        T: AsRef<[R]>,
    {
        match &self.kept {
            Some(t) => {
                let wrap = |x: i32| if (0..self.n).contains(&x) { x } else { x.rem_euclid(self.n) };
                t.as_ref()[(wrap(j) * self.n + wrap(i)) as usize]
            }
            None => (self.make)(i, j),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Barrier;
    use std::thread;

    #[test]
    fn workers_build_one_table_and_release_it_on_exit() {
        let calls = AtomicUsize::new(0);
        let ready = Barrier::new(4);
        let slots = thread::scope(|s| {
            let workers: Vec<_> = (0..4).map(|_| s.spawn(|| {
                let value = with_strokes(811, 64, [0.; 4], |i, j| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    [i as f32, j as f32, 0., 0., 0., 0.]
                }, |lines| lines.at(-1, 65));
                // Keep each worker's cache alive until all four sampled it.
                ready.wait();
                assert_eq!(value, [63., 1., 0., 0., 0., 0.]);
                KEPT.with(|cache| match cache.borrow().last().unwrap() {
                    Entry::Strokes(_, slot) => Arc::downgrade(slot),
                    _ => panic!("expected a stroke table"),
                })
            })).collect();
            workers.into_iter().map(|worker| worker.join().unwrap()).collect::<Vec<_>>()
        });
        assert_eq!(calls.load(Ordering::Relaxed), 64 * 64);
        assert!(slots.iter().all(|w| w.upgrade().is_none()));
    }

    #[test]
    fn changed_seed_dimensions_and_shape_bits_cannot_reuse_lines() {
        let read = |seed, n, shape, value| {
            with_strokes(seed, n, shape, |_, _| [value; 6], |lines| lines.at(0, 0)[0])
        };
        let shape = [1.; 4];
        assert_eq!(read(35, 32, shape, 2.), 2.);
        assert_eq!(read(36, 32, shape, 3.), 3.);
        assert_eq!(read(35, 33, shape, 4.), 4.);
        for i in 0..4 {
            let mut changed = shape;
            changed[i] = f32::from_bits(1f32.to_bits() + 1);
            let value = 5. + i as f32;
            assert_eq!(read(35, 32, changed, value), value);
        }
        with_strokes(35, 32, shape, |_, _| panic!("unnecessary rebuild"), |lines| {
            assert_eq!(lines.at(32, -32)[0], 2.);
        });
    }

    #[test]
    fn local_and_shared_grids_use_one_bounded_history() {
        for seed in 0..LIMIT as u64 {
            let _ = grid(seed, 1, |_, _| [0.; 8]);
            with_strokes(seed, 2, [0.; 4], |_, _| [0.; 6], |_| {});
        }
        KEPT.with(|cache| assert_eq!(cache.borrow().len(), LIMIT));
        let calls = AtomicUsize::new(0);
        with_strokes(0, LARGEST + 1, [0.; 4], |_, _| {
            calls.fetch_add(1, Ordering::Relaxed);
            [0.; 6]
        }, |lines| lines.at(0, 0));
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }
}
