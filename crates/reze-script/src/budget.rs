//! `max_triangles`: looks for the finest `detail` that keeps a script under a triangle target.

use crate::{compile_at, diag::Given, Compiled};

/// Finest and coarsest detail tried, in meters.
const RANGE: (f64, f64) = (1e-5, 1.0);
const TRIES: usize = 9;

/// Gives `made` back if it keeps the target, else the best coarser version. `count` builds a version
/// and gives its triangles; None when it doesn't build. It may work with other commands, but has to put its own back.
pub fn fit(
    source: &str,
    given: Given,
    mut made: Compiled,
    target: usize,
    mut count: impl FnMut(&mut Compiled) -> Option<usize>,
) -> Compiled {
    // a script that fails as it is should say so itself
    let Some(usual) = count(&mut made).filter(|n| *n > target) else { return made };
    let mut best: Option<(usize, Compiled)> = None;
    let (mut fine, mut coarse) = (RANGE.0.ln(), RANGE.1.ln());
    let mut fewest = usual;
    // the last version over the target, so the same one is not built twice
    let mut over: Option<Vec<serde_json::Value>> = None;
    // whether a version fits; None when it doesn't build
    let mut look = |detail: f64| -> Option<bool> {
        let mut c = compile_at(source, given, detail).ok()?;
        if c.commands == made.commands || over.as_ref() == Some(&c.commands) {
            return Some(false);
        }
        if best.as_ref().is_some_and(|b| b.1.commands == c.commands) {
            return Some(true);
        }
        let n = count(&mut c)?;
        fewest = fewest.min(n);
        if n > target {
            over = Some(c.commands);
            return Some(false);
        }
        if best.as_ref().is_none_or(|b| n > b.0) {
            best = Some((n, c));
        }
        Some(true)
    };
    // when the coarsest is still over, nothing finer fits either
    if look(RANGE.1) != Some(false) {
        for _ in 0..TRIES {
            let mid = (fine + coarse) / 2.0;
            if look(mid.exp()) == Some(true) {
                coarse = mid;
            } else {
                fine = mid;
            }
        }
    }
    match best {
        Some((_, c)) => c,
        None => {
            let coarser = if fewest < usual {
                format!("coarser curves only bring it to {fewest}")
            } else {
                "coarser curves do not make it less".into()
            };
            made.notes.push(format!(
                "max_triangles: this can't be made with {target} triangles; it has {usual}, {} over, and {coarser}. \
                 Leave parts out, or give shapes fewer sides",
                usual - target
            ));
            made
        }
    }
}
