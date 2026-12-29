//! The moving-part lines of a script: joints, `drive`, `pin`, `ram`, `touch`, `socket` and `clip`.

use super::{Expr, Parser, Res, Tok};

#[derive(Clone, Debug)]
pub enum Axis {
    Unit([f64; 3]),
    Any(Box<[Expr; 3]>),
    /// `from (..) to (..)`: a line through two points; the first is also the pivot.
    Between(Box<[[Expr; 3]; 2]>),
}

/// What follows `part NAME at (..) on PARENT`: `hinge x 0deg..90deg within 4cm`.
pub struct Joint {
    pub kind: &'static str,
    pub axis: Option<Axis>,
    pub range: Option<(Expr, Expr)>,
    pub within: Option<Expr>,
    /// `ride LINE from 12m base 2m`: the line, the start, how far apart the wheels are.
    pub ride: Option<Box<(Expr, Expr, Option<Expr>)>>,
}

impl Joint {
    /// Where `from (..) to (..)` starts.
    pub fn start(&self) -> Option<&[Expr; 3]> {
        match &self.axis {
            Some(Axis::Between(p)) => Some(&p[0]),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Goal {
    One(Expr),
    Three(Box<[Expr; 3]>),
}

#[derive(Clone, Debug)]
pub struct Key {
    pub time: Expr,
    pub goal: Goal,
    pub ease: &'static str,
}

#[derive(Clone, Debug)]
pub enum Track {
    Keys(Vec<Key>),
    Formula(Expr),
    /// `wheel spin 3turn [in 2s]`: a steady turn, over the clip or over that time.
    Spin(Expr, Option<Expr>, &'static str),
    /// `flap 0deg -> 35deg smooth`: once, over the whole clip.
    Once(Goal, Goal, &'static str),
    /// `for i in 0..4 { "wheel_$(i)" spin 1turn }`: name, from, to, and the tracks inside.
    For(Box<(String, Expr, Option<Expr>, Vec<(String, Track, usize)>)>),
}

/// `track NAME on PART AXIS round (x, y, z) radius, .. links 40 [within r] = shape`.
pub struct Links {
    pub name: String,
    pub on: String,
    pub axis: Axis,
    pub wheels: Vec<([Expr; 3], Expr)>,
    pub count: Expr,
    pub within: Option<Expr>,
    pub shape: Expr,
}

pub enum Line {
    Track(Box<Links>),
    Drive { part: String, value: Expr },
    Pin { a: String, b: String, at: [Expr; 3], within: Option<Expr> },
    Ram { barrel: String, rod: String, range: Option<(Expr, Expr)>, within: Option<Expr> },
    Touch { a: String, b: String, near: Option<[Expr; 3]>, within: Option<Expr> },
    Flex { part: String, ends: Box<[(String, [Expr; 3]); 2]>, even: bool, within: Option<Expr> },
    Socket { name: String, at: [Expr; 3], on: String, facing: Option<Axis> },
    Clip { name: String, length: Expr, repeats: bool, tracks: std::rc::Rc<Vec<(String, Track, usize)>> },
}

pub const EASES: [&str; 7] = ["linear", "smooth", "ease", "in", "out", "hold", "over"];
const JOINTS: [&str; 6] = ["hinge", "slide", "spin", "ball", "fixed", "ride"];
/// Words that can follow where a range was left out.
const AFTER_RANGE: [&str; 20] =
    ["within", "let", "fn", "warp", "show", "part", "drive", "pin", "ram", "touch", "socket", "flex", "clip", "track",
     "for", "use", "change", "detail", "max_edge", "max_triangles"];

impl Parser {
    /// The name of a part in a motion line: a word, or a text that may hold `$(i)`.
    fn label(&mut self) -> Res<String> {
        let Tok::Text(s) = self.peek().clone() else { return self.name() };
        let line = self.line();
        super::bits(&s, line)?;
        if s.trim().is_empty() {
            return Err(format!("line {line}: this name is empty"));
        }
        self.at += 1;
        Ok(s)
    }
    fn spot(&mut self) -> Res<[Expr; 3]> {
        self.need("(")?;
        self.three(")")
    }
    fn three(&mut self, close: &str) -> Res<[Expr; 3]> {
        let x = self.expr()?;
        self.need(",")?;
        let y = self.expr()?;
        self.need(",")?;
        let z = self.expr()?;
        self.need(close)?;
        Ok([x, y, z])
    }
    fn axis(&mut self) -> Res<Axis> {
        if self.word("from") {
            let a = self.spot()?;
            if !self.word("to") {
                return Err(format!("line {}: a line through two points is written from (x, y, z) to (x, y, z)", self.line()));
            }
            return Ok(Axis::Between([a, self.spot()?].into()));
        }
        if self.sym("[") {
            return Ok(Axis::Any(self.three("]")?.into()));
        }
        let sign = if self.sym("-") { -1.0 } else { 1.0 };
        // the sides go by the same names as everywhere else
        for (n, i, way) in [("x", 0, 1.0), ("y", 1, 1.0), ("z", 2, 1.0), ("up", 1, 1.0), ("down", 1, -1.0), ("front", 2, 1.0), ("back", 2, -1.0), ("left", 0, 1.0), ("right", 0, -1.0)] {
            if self.word(n) {
                let mut a = [0.0; 3];
                a[i] = sign * way;
                return Ok(Axis::Unit(a));
            }
        }
        Err(format!(
            "line {}: expected an axis (x, y, z, -x, -y, -z, [x, y, z] or from (..) to (..)) but found {}",
            self.line(),
            self.peek().show()
        ))
    }
    fn range(&mut self) -> Res<Option<(Expr, Expr)>> {
        if !matches!(self.peek(), Tok::Num(..) | Tok::Sym("-") | Tok::Sym("("))
            && !(matches!(self.peek(), Tok::Name(n) if !AFTER_RANGE.contains(&n.as_str())))
        {
            return Ok(None);
        }
        let lo = self.binary(1)?;
        self.need("..")?;
        Ok(Some((lo, self.binary(1)?)))
    }
    fn within(&mut self) -> Res<Option<Expr>> {
        Ok(if self.word("within") { Some(self.binary(1)?) } else { None })
    }

    /// The joint of a `part` line, if it has one.
    pub(super) fn joint(&mut self) -> Res<Option<Joint>> {
        let Some(kind) = JOINTS.into_iter().find(|k| self.word(k)) else {
            return Ok(None);
        };
        if kind == "ride" {
            let line = self.binary(1)?;
            if !self.word("from") {
                return Err(format!("line {}: say where on the line it starts: ride track from 12m", self.line()));
            }
            let from = self.binary(1)?;
            let base = if self.word("base") { Some(self.binary(1)?) } else { None };
            return Ok(Some(Joint { kind, axis: None, range: None, within: self.within()?, ride: Some((line, from, base).into()) }));
        }
        let axis = if matches!(kind, "hinge" | "slide" | "spin") { Some(self.axis()?) } else { None };
        let range = match kind {
            "hinge" | "slide" => self.range()?,
            "ball" if matches!(self.peek(), Tok::Num(..)) => {
                let line = self.line();
                let zero = Expr { kind: super::Kind::Num(0.0, super::ANGLE), line };
                Some((zero, self.binary(1)?))
            }
            _ => None,
        };
        Ok(Some(Joint { kind, axis, range, within: self.within()?, ride: None }))
    }

    /// A line that starts with one of the motion words; None if it does not.
    pub(super) fn motion_line(&mut self) -> Res<Option<Line>> {
        if self.word("drive") {
            let part = self.label()?;
            self.need("=")?;
            return Ok(Some(Line::Drive { part, value: self.expr()? }));
        }
        if self.word("pin") {
            let (a, b) = (self.label()?, self.label()?);
            if !self.word("at") {
                return Err(format!(
                    "line {}: pin needs the shared point, as drawn: pin {a} {b} at (x, y, z)",
                    self.line()
                ));
            }
            let at = self.spot()?;
            return Ok(Some(Line::Pin { a, b, at, within: self.within()? }));
        }
        if self.word("ram") {
            let (barrel, rod) = (self.label()?, self.label()?);
            let range = self.range()?;
            return Ok(Some(Line::Ram { barrel, rod, range, within: self.within()? }));
        }
        if self.word("touch") {
            let (a, b) = (self.label()?, self.label()?);
            let (mut near, mut within) = (None, None);
            loop {
                if self.word("near") {
                    near = Some(self.spot()?);
                } else if self.word("within") {
                    within = Some(self.binary(1)?);
                } else {
                    return Ok(Some(Line::Touch { a, b, near, within }));
                }
            }
        }
        if self.word("flex") {
            let line = self.line();
            let part = self.label()?;
            let how = || format!("line {line}: write flex {part} from PART at (x, y, z) to PART at (x, y, z)");
            let mut ends = Vec::new();
            for w in ["from", "to"] {
                if !self.word(w) {
                    return Err(how());
                }
                let on = self.label()?;
                if !self.word("at") {
                    return Err(how());
                }
                ends.push((on, self.spot()?));
            }
            let (Some(b), Some(a)) = (ends.pop(), ends.pop()) else { return Err(how()) };
            let even = self.word("evenly");
            return Ok(Some(Line::Flex { part, ends: Box::new([a, b]), even, within: self.within()? }));
        }
        if self.word("socket") {
            let line = self.line();
            let name = self.label()?;
            let how = || format!("line {line}: write socket {name} at (x, y, z) on PART");
            if !self.word("at") {
                return Err(how());
            }
            let at = self.spot()?;
            if !self.word("on") {
                return Err(how());
            }
            let on = self.label()?;
            let facing = if self.word("facing") { Some(self.axis()?) } else { None };
            return Ok(Some(Line::Socket { name, at, on, facing }));
        }
        if matches!((self.peek(), self.toks.get(self.at + 1).map(|t| &t.0)), (Tok::Name(w), Some(Tok::Name(_) | Tok::Text(_))) if w == "track") {
            self.word("track");
            return self.links().map(Some);
        }
        if self.word("clip") {
            return self.clip_keys().map(Some);
        }
        Ok(None)
    }

    fn links(&mut self) -> Res<Line> {
        let line = self.line();
        let how = |what: &str| format!("line {line}: a track needs {what}: track NAME on PART z round (x, y, z) 20cm, (x, y, z) 20cm links 40 = shape");
        let name = self.label()?;
        if !self.word("on") {
            return Err(how("the part that carries it"));
        }
        let on = self.label()?;
        let axis = self.axis()?;
        if !self.word("round") {
            return Err(how("the wheels it runs round"));
        }
        let mut wheels = Vec::new();
        loop {
            wheels.push((self.spot()?, self.binary(1)?));
            if !self.sym(",") {
                break;
            }
        }
        if wheels.len() < 2 {
            return Err(how("two wheels or more"));
        }
        if !self.word("links") {
            return Err(how("the number of links"));
        }
        let count = self.binary(1)?;
        let within = self.within()?;
        self.need("=")?;
        Ok(Line::Track(Links { name, on, axis, wheels, count, within, shape: self.expr()? }.into()))
    }

    fn ease(&mut self) -> &'static str {
        EASES.into_iter().find(|e| self.word(e)).unwrap_or("linear")
    }
    /// One value, or three in brackets for a ball.
    fn goal(&mut self) -> Res<Goal> {
        let from = self.at;
        if self.sym("(") {
            let x = self.expr()?;
            if self.sym(",") {
                let y = self.expr()?;
                self.need(",")?;
                let z = self.expr()?;
                self.need(")")?;
                return Ok(Goal::Three([x, y, z].into()));
            }
            self.at = from;
        }
        Ok(Goal::One(self.binary(1)?))
    }

    /// `clip name(6s) {` or `clip name(6s) loop {`; the other kind is `clip name 6s = walk() ..`.
    pub(super) fn keyed_clip(&self) -> bool {
        let tok = |k: usize| self.toks.get(self.at + k).map(|t| &t.0);
        if !matches!((tok(0), tok(2)), (Some(Tok::Name(w)), Some(Tok::Sym("("))) if w == "clip") {
            return false;
        }
        let mut deep = 0;
        for k in 2.. {
            match tok(k) {
                Some(Tok::Sym("(")) => deep += 1,
                Some(Tok::Sym(")")) if deep > 1 => deep -= 1,
                Some(Tok::Sym(")")) => return !matches!(tok(k + 1), Some(Tok::Sym(_))) || matches!(tok(k + 1), Some(Tok::Sym("{"))),
                None | Some(Tok::End) => return true,
                _ => {}
            }
        }
        false
    }

    fn clip_keys(&mut self) -> Res<Line> {
        let name = self.label()?;
        self.need("(")?;
        let length = self.expr()?;
        self.need(")")?;
        let repeats = self.word("loop");
        Ok(Line::Clip { name, length, repeats, tracks: self.clip_tracks()?.into() })
    }

    /// `{ part 0s: 0deg, 2s: 90deg .. }`, where `for` repeats what is in its own brackets.
    fn clip_tracks(&mut self) -> Res<Vec<(String, Track, usize)>> {
        self.need("{")?;
        let mut tracks = Vec::new();
        'track: while !self.sym("}") {
            let line = self.line();
            let looped = matches!(self.toks.get(self.at + 2).map(|t| &t.0), Some(Tok::Name(w)) if w == "in");
            if looped && self.word("for") {
                let name = self.name()?;
                self.word("in");
                let from = self.binary(1)?;
                let to = if self.sym("..") { Some(self.binary(1)?) } else { None };
                tracks.push((String::new(), Track::For(Box::new((name, from, to, self.clip_tracks()?))), line));
                continue;
            }
            let part = self.label()?;
            if self.sym("=") {
                tracks.push((part, Track::Formula(self.expr()?), line));
                continue;
            }
            if self.word("spin") {
                let far = self.binary(1)?;
                let every = if self.word("in") { Some(self.binary(1)?) } else { None };
                tracks.push((part, Track::Spin(far, every, self.ease()), line));
                continue;
            }
            let mut keys = Vec::new();
            loop {
                let start = self.at;
                let time = if matches!(self.peek(), Tok::Sym("(")) { self.goal().map(|g| match g { Goal::One(x) => x, Goal::Three(v) => { let [x, _, _] = *v; x } })? } else { self.binary(1)? };
                if keys.is_empty() && matches!(self.peek(), Tok::Sym("->")) {
                    self.at = start;
                    let from = self.goal()?;
                    self.need("->")?;
                    let to = self.goal()?;
                    tracks.push((part, Track::Once(from, to, self.ease()), line));
                    continue 'track;
                }
                if !self.sym(":") {
                    return Err(format!(
                        "line {}: write '{part} 0s: 0deg, 2s: 90deg smooth' or '{part} 0deg -> 90deg smooth'; expected ':' but found {}",
                        self.line(),
                        self.peek().show()
                    ));
                }
                let goal = self.goal()?;
                let ease = self.ease();
                keys.push(Key { time, goal, ease });
                if !self.sym(",") {
                    break;
                }
            }
            tracks.push((part, Track::Keys(keys), line));
        }
        Ok(tracks)
    }
}
