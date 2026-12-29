//! Named easing curves: 0 at 0, 1 at 1.
//!
//! The curve formulas are adapted from Rust3D 0.1.0 (commit 086a3a6, crates/r3d-anim/src/curve.rs),
//! MIT or Apache-2.0; see THIRD-PARTY.md.

use std::f64::consts::{PI, TAU};

const SHAPES: [&str; 13] = [
    "smooth", "linear", "step", "sine", "quad", "cubic", "quart", "quint", "expo", "circ", "back", "bounce", "elastic",
];

/// A curve and where it is slow: `cubic_in` starts slow, `cubic_out` ends slow, `cubic` does both.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ease {
    shape: &'static str,
    side: i8,
}

impl Default for Ease {
    fn default() -> Self {
        Ease { shape: "smooth", side: 0 }
    }
}

fn bounce(s: f64) -> f64 {
    let (n, d) = (7.5625, 2.75);
    if s < 1.0 / d {
        n * s * s
    } else if s < 2.0 / d {
        n * (s - 1.5 / d).powi(2) + 0.75
    } else if s < 2.5 / d {
        n * (s - 2.25 / d).powi(2) + 0.9375
    } else {
        n * (s - 2.625 / d).powi(2) + 0.984375
    }
}

impl Ease {
    pub fn named(name: &str) -> Result<Ease, String> {
        let (base, side) = match (name.strip_suffix("_in"), name.strip_suffix("_out")) {
            (Some(b), _) => (b, -1),
            (_, Some(b)) => (b, 1),
            _ => (name, 0),
        };
        match SHAPES.iter().find(|s| **s == base) {
            Some(shape) => Ok(Ease { shape, side }),
            None => Err(format!(
                "I don't know the ease '{name}' (there is {}; add _in or _out for one side)",
                SHAPES.join(", ")
            )),
        }
    }

    pub fn at(&self, s: f64) -> f64 {
        let s = s.clamp(0.0, 1.0);
        if s == 0.0 || s == 1.0 {
            return s;
        }
        match self.shape {
            "smooth" if self.side == 0 => return s * s * s * (s * (s * 6.0 - 15.0) + 10.0),
            "linear" => return s,
            "step" => return 0.0,
            _ => {}
        }
        let f = |s: f64| match self.shape {
            "smooth" | "sine" => 1.0 - (s * PI / 2.0).cos(),
            "quad" => s * s,
            "cubic" => s.powi(3),
            "quart" => s.powi(4),
            "quint" => s.powi(5),
            "expo" => ((10.0 * (s - 1.0)).exp2() - 1.0 / 1024.0) / (1.0 - 1.0 / 1024.0),
            "circ" => 1.0 - (1.0 - s * s).max(0.0).sqrt(),
            "back" => {
                let b = 1.70158 * if self.side == 0 { 1.525 } else { 1.0 };
                s * s * ((b + 1.0) * s - b)
            }
            "bounce" => 1.0 - bounce(1.0 - s),
            // a spring that settles
            _ => (10.0 * (s - 1.0)).exp2() * ((1.0 - s) * TAU / 0.3).cos() - (-10f64).exp2() * (1.0 - s) * (TAU / 0.3).cos(),
        };
        match self.side {
            -1 => f(s),
            1 => 1.0 - f(1.0 - s),
            _ if s < 0.5 => 0.5 * f(2.0 * s),
            _ => 1.0 - 0.5 * f(2.0 - 2.0 * s),
        }
    }
}

#[test]
fn every_ease_runs_from_0_to_1_without_a_jump() {
    for shape in SHAPES.iter().filter(|s| **s != "step") {
        for end in ["", "_in", "_out"] {
            let e = Ease::named(&format!("{shape}{end}")).unwrap();
            assert_eq!((e.at(0.0), e.at(1.0)), (0.0, 1.0));
            for k in 0..2000 {
                let (a, b) = (e.at(k as f64 / 2000.0), e.at((k + 1) as f64 / 2000.0));
                assert!((a - b).abs() < 0.05, "{shape}{end} jumps at {k}: {a} {b}");
            }
        }
    }
    assert!(Ease::named("bouncy").unwrap_err().contains("bounce"));
}
