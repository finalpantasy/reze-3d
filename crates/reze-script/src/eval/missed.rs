//! Cuts that remove nothing and `common`s that leave nothing, because the two shapes never meet.
//! Both build without an error, so a hole in the wrong place would go unnoticed.
use super::{Bounds, Piece, Run};
use std::collections::BTreeMap;

/// What one line did, over all its turns in loops and functions.
#[derive(Default)]
struct Line {
    turns: usize,
    idle: usize,
    /// The script's own line that led here.
    used_on: usize,
    say: String,
}

#[derive(Default)]
pub(super) struct Missed(BTreeMap<(usize, usize), Line>);

fn around(s: &[Piece]) -> Option<Bounds> {
    s.iter().map(Piece::bounds).filter(|b| b.lo[0] <= b.hi[0]).reduce(|a, b| Bounds {
        lo: [0, 1, 2].map(|i| a.lo[i].min(b.lo[i])),
        hi: [0, 1, 2].map(|i| a.hi[i].max(b.hi[i])),
    })
}

fn length(m: f64) -> String {
    let (x, unit) = if m < 0.01 { (m * 1e3, "mm") } else if m < 1.0 { (m * 1e2, "cm") } else { (m, "m") };
    let text = format!("{x:.1}");
    format!("{}{unit}", text.strip_suffix(".0").unwrap_or(&text))
}

/// Where `b` stands as seen from `a`, along the axis on which they are farthest apart.
fn apart(a: &Bounds, b: &Bounds) -> String {
    let gaps = (0..3).flat_map(|i| [(b.lo[i] - a.hi[i], '+', i), (a.lo[i] - b.hi[i], '-', i)]);
    match gaps.max_by(|p, q| p.0.total_cmp(&q.0)) {
        Some((far, side, i)) if far > 1e-5 => format!("it is {} away toward {side}{}", length(far), ["x", "y", "z"][i]),
        Some((far, side, i)) if far > -1e-5 => format!("it only touches the {side}{} side", ["x", "y", "z"][i]),
        _ => "it falls between the pieces".into(),
    }
}

impl Run {
    /// Notes whether `b` meets `a` at all in this `cut` or `common`.
    pub(super) fn meets(&mut self, cut: bool, a: &[Piece], b: &[Piece], line: usize) {
        // what a library page does inside is not the script's to mend
        if self.files[self.here].dir().is_none() {
            return;
        }
        let (Some(whole), Some(other)) = (around(a), around(b)) else { return };
        let mine: Vec<Bounds> = a.iter().map(Piece::bounds).collect();
        let idle = !b.iter().any(|p| { let p = p.bounds(); mine.iter().any(|m| m.shares(&p)) });
        let l = self.missed.0.entry((self.here, line)).or_insert_with(|| Line { used_on: self.used_on, ..Default::default() });
        l.turns += 1;
        if idle {
            l.idle += 1;
            if l.say.is_empty() {
                let place = apart(&whole, &other);
                l.say = if cut {
                    format!("this cut removes nothing: the cutter never meets the shape, {place}")
                } else {
                    format!("common leaves nothing: the second shape never meets the first, {place}")
                };
            }
        }
    }

    /// Lines of which no turn did anything.
    pub(super) fn tell_missed(&mut self) {
        for ((here, line), l) in std::mem::take(&mut self.missed.0) {
            if l.idle == 0 || l.idle < l.turns {
                continue;
            }
            self.notes.push(match here {
                0 => (line, l.say),
                _ => (l.used_on, format!("{} (line {line} of {})", l.say, self.files[here].label())),
            });
        }
    }
}
