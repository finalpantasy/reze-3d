//! The line of the script being worked on, for a message while a long script is read.
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

static LINE: AtomicUsize = AtomicUsize::new(0);

/// The line of the main script reached so far, 0 before the first. With several scripts read side
/// by side it is a line of any of them.
pub fn line_now() -> usize {
    LINE.load(Relaxed)
}

pub fn forget_line() {
    at(0);
}

pub(crate) fn at(line: usize) {
    LINE.store(line, Relaxed);
}
