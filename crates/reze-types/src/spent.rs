//! Time by kind of work, for `reze make --times`. Work done side by side is added up, so a sum may
//! be longer than the wait.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Work {
    /// Unwrapping shapes.
    Uv,
    /// Making the pictures of materials, before a shape is known.
    Maps,
    /// Laying looks, coats and wear onto a shape.
    Bake,
    /// Writing pictures as PNG or JPEG.
    Encode,
}

pub const KINDS: [(Work, &str); 4] =
    [(Work::Uv, "uv"), (Work::Maps, "maps"), (Work::Bake, "bake"), (Work::Encode, "encode")];
static NS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub fn add(work: Work, took: Duration) {
    NS[work as usize].fetch_add(took.as_nanos() as u64, Relaxed);
}

pub fn on<T>(work: Work, run: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let done = run();
    add(work, start.elapsed());
    done
}

/// Milliseconds of each kind since the program started.
pub fn so_far() -> [(&'static str, f64); 4] {
    KINDS.map(|(w, name)| (name, NS[w as usize].load(Relaxed) as f64 / 1e6))
}
