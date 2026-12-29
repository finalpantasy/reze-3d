//! Seeded random `.rz` scripts, kept as a tree so failures can be shrunk.

pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x2545_F491_4F6C_DD1D) ^ 0x9E37_79B9_7F4A_7C15)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }
    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Unit {
    M,
    Deg,
    Plain,
    PerM,
}

/// A piece of a call: fixed text or a number that shrinking may round.
#[derive(Clone)]
pub enum Arg {
    Text(String),
    Num(f64, Unit),
}

fn show_num(v: f64, u: Unit) -> String {
    let v = (v * 1e6).round() / 1e6;
    let v = if v == 0.0 { 0.0 } else { v };
    match u {
        Unit::M => format!("{v}m"),
        Unit::Deg => format!("{v}deg"),
        Unit::Plain => format!("{v}"),
        Unit::PerM => format!("{v}deg/1m"),
    }
}

fn show_args(a: &[Arg]) -> String {
    a.iter()
        .map(|a| match a {
            Arg::Text(s) => s.clone(),
            Arg::Num(v, u) => show_num(*v, *u),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Clone)]
pub enum Node {
    Shape(&'static str, Vec<Arg>),
    Step(Box<Node>, &'static str, Vec<Arg>),
    /// `a - b`, `a + b` or `a |> common(b)`
    Bin(char, Box<Node>, Box<Node>),
}

impl Node {
    pub fn text(&self) -> String {
        match self {
            Node::Shape(n, a) => format!("{n}({})", show_args(a)),
            Node::Step(x, n, a) => format!("{} |> {n}({})", x.text(), show_args(a)),
            Node::Bin('&', a, b) => format!("({}) |> common({})", a.text(), b.text()),
            Node::Bin(op, a, b) => format!("({}) {op} ({})", a.text(), b.text()),
        }
    }
}

#[derive(Clone)]
pub struct Script {
    /// The first is `show`; the rest are parts with their pivot.
    pub parts: Vec<Node>,
    pub reorder: bool,
}

impl Script {
    pub fn text(&self) -> String {
        let order: Vec<usize> = (1..self.parts.len()).collect();
        self.text_in(order)
    }
    /// The same scene with the `part` lines the other way round.
    pub fn reordered(&self) -> Option<String> {
        (self.parts.len() > 2).then(|| self.text_in((1..self.parts.len()).rev().collect()))
    }
    fn text_in(&self, order: Vec<usize>) -> String {
        let mut s = format!("show {}\n", self.parts[0].text());
        for i in order {
            s += &format!("part p{i} at ({i}m, 0m, 0m) = {}\n", self.parts[i].text());
        }
        s
    }
}

fn m(v: f64) -> Arg {
    Arg::Num(v, Unit::M)
}
fn n(v: f64) -> Arg {
    Arg::Num(v, Unit::Plain)
}
fn deg(v: f64) -> Arg {
    Arg::Num(v, Unit::Deg)
}
fn t(s: &str) -> Arg {
    Arg::Text(s.into())
}

struct Gen {
    r: Rng,
    /// Overall size of this script.
    s: f64,
    /// Snap sizes and places to a coarse grid, so faces touch and cuts are coplanar.
    grid: bool,
}

impl Gen {
    fn size(&mut self) -> f64 {
        if self.r.chance(6) {
            return self.s * self.r.between(0.002, 0.02);
        }
        if self.grid {
            self.s * 0.25 * (1 + self.r.below(6)) as f64
        } else {
            self.s * self.r.between(0.1, 1.5)
        }
    }
    fn offset(&mut self) -> f64 {
        if self.grid {
            self.s * 0.125 * (self.r.below(13) as f64 - 6.0)
        } else {
            self.s * self.r.between(-0.7, 0.7)
        }
    }
    fn angle(&mut self) -> f64 {
        match self.r.below(4) {
            0 => 90.0,
            1 => 45.0,
            2 => 15.0 * self.r.below(24) as f64,
            _ => self.r.between(-180.0, 180.0).round(),
        }
    }
    fn sides(&mut self) -> f64 {
        [3, 4, 5, 6, 8, 12, 16, 24, 32, 48][self.r.below(10) as usize] as f64
    }

    fn shape(&mut self) -> Node {
        match self.r.below(9) {
            0 | 1 => {
                let a = vec![m(self.size()), m(self.size()), m(self.size())];
                Node::Shape("box", a)
            }
            2 => Node::Shape("cylinder", vec![m(self.size() / 2.0), m(self.size()), n(self.sides())]),
            3 => {
                let r2 = if self.r.chance(35) { 0.0 } else { self.size() / 2.0 };
                Node::Shape("cone", vec![m(self.size() / 2.0), m(r2), m(self.size()), n(self.sides())])
            }
            4 => Node::Shape("sphere", vec![m(self.size() / 2.0), n(self.sides().max(6.0))]),
            5 => {
                let r = self.size() / 2.0;
                let tube = r * self.r.between(0.05, 0.6);
                Node::Shape("torus", vec![m(r), m(tube), n(self.sides().max(6.0)), n(self.sides().min(16.0))])
            }
            6 => self.prism(),
            7 => self.lathe(),
            _ => self.tube(),
        }
    }

    fn prism(&mut self) -> Node {
        let depth = self.size();
        let edge = if self.r.chance(50) { 0.0 } else { depth * self.r.between(0.02, 0.3) };
        let k = 3 + self.r.below(5);
        let base = self.size() / 2.0 + self.s * 0.1;
        let notched = self.r.chance(40);
        let mut a = vec![m(depth), m(edge)];
        for i in 0..k {
            let turn = std::f64::consts::TAU * i as f64 / k as f64;
            let reach = if notched && k >= 5 && i % 2 == 1 {
                base * self.r.between(0.4, 0.8)
            } else {
                base * self.r.between(0.85, 1.15)
            };
            let corner = if self.r.chance(50) { 0.0 } else { base * self.r.between(0.02, 0.4) };
            a.push(m(reach * turn.cos()));
            a.push(m(reach * turn.sin()));
            a.push(m(corner));
        }
        Node::Shape(if self.r.chance(15) && self.s < 3.0 { "hull" } else { "prism" }, a)
    }

    fn lathe(&mut self) -> Node {
        let sides = self.sides();
        let mut a = vec![n(sides)];
        let (r, h) = (self.size() / 2.0, self.size());
        if self.r.chance(30) {
            // a closed ring profile
            let inner = r * self.r.between(0.3, 0.8);
            for (x, y) in [(inner, 0.0), (r, 0.0), (r, h), (inner, h), (inner, 0.0)] {
                a.push(m(x));
                a.push(m(y));
            }
        } else {
            let k = 2 + self.r.below(4);
            for i in 0..k {
                let x = if (i == 0 || i == k - 1) && self.r.chance(30) {
                    0.0
                } else {
                    r * self.r.between(0.2, 1.0)
                };
                a.push(m(x));
                a.push(m(h * i as f64 / (k - 1) as f64));
            }
        }
        Node::Shape("lathe", a)
    }

    fn tube(&mut self) -> Node {
        let r = self.size() * self.r.between(0.02, 0.15);
        let bend = r * self.r.between(1.3, 4.0);
        let step = self.s.max(bend * 2.5);
        let mut a = vec![m(r), m(bend)];
        let k = 2 + self.r.below(3);
        let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
        for i in 0..k {
            a.extend([m(x), m(y), m(z)]);
            // always forward in x, so the path never comes back on itself
            x += step * self.r.between(0.6, 1.2);
            if i % 2 == 0 {
                y += step * self.r.between(-0.5, 1.0);
            } else {
                z += step * self.r.between(-1.0, 1.0);
            }
        }
        Node::Shape("tube", a)
    }

    fn placed(&mut self, mut x: Node) -> Node {
        if self.r.chance(30) {
            let axis = ["rotate_x", "rotate_y", "rotate_z"][self.r.below(3) as usize];
            x = Node::Step(x.into(), axis, vec![deg(self.angle())]);
        }
        if self.r.chance(75) {
            let a = vec![m(self.offset()), m(self.offset()), m(self.offset())];
            x = Node::Step(x.into(), "move", a);
        }
        x
    }

    fn step(&mut self, x: Node) -> Node {
        let x = Box::new(x);
        let s = self.s;
        match self.r.below(16) {
            0 => {
                let k = if self.r.chance(50) {
                    vec![n(self.r.between(0.3, 2.0))]
                } else {
                    let mut v = || n(self.r.between(0.2, 2.5) * if self.r.chance(10) { -1.0 } else { 1.0 });
                    vec![v(), v(), v()]
                };
                Node::Step(x, "scale", k)
            }
            1 => {
                let axis = ["\"x\"", "\"y\"", "\"z\""][self.r.below(3) as usize];
                Node::Step(x, "mirror", vec![t(axis)])
            }
            2 | 3 => {
                let w = s * self.r.between(0.005, 0.15);
                Node::Step(x, "bevel", vec![m(w), n((1 + self.r.below(4)) as f64)])
            }
            4 => Node::Step(x, "twist", vec![Arg::Num((self.r.between(-90.0, 90.0) / s).round(), Unit::PerM)]),
            5 => {
                let k = self.r.between(-0.4, 0.4) / s;
                // a per-length number has no unit of its own
                Node::Step(x, "taper", vec![Arg::Text(format!("{}/1m", (k * 1e4).round() / 1e4))])
            }
            6 => Node::Step(x, "wrap", vec![m(s * self.r.between(1.5, 6.0))]),
            7 => Node::Step(x, "lump", vec![m(s * self.r.between(0.005, 0.05)), m(s * self.r.between(0.5, 2.0))]),
            8 => Node::Step(x, "paint", vec![t("\"#c04030\""), n(0.5), n(0.0)]),
            9 => match self.r.below(3) {
                0 => Node::Step(x, "glass", vec![t("\"#80a0ff\""), n(0.3)]),
                1 => Node::Step(x, "glow", vec![t("\"#ffcc00\""), n(2.0)]),
                _ => Node::Step(x, "lacquer", vec![t("\"#203060\"")]),
            },
            10 => {
                let kind = ["\"wood\"", "\"brick\"", "\"metal\"", "\"checker\"", "\"tread\""]
                    [self.r.below(5) as usize];
                Node::Step(x, "texture", vec![t(kind), m(s * self.r.between(0.2, 1.0)), t("\"#806040\"")])
            }
            _ => self.placed(*x),
        }
    }

    fn solid(&mut self) -> Node {
        let mut x = self.shape();
        for _ in 0..self.r.below(3) {
            x = self.step(x);
        }
        self.placed(x)
    }

    fn tree(&mut self, depth: u32) -> Node {
        let mut x = if depth == 0 || self.r.chance(30) {
            self.solid()
        } else {
            let a = self.tree(depth - 1);
            match self.r.below(10) {
                0..=4 => {
                    // many cuts in a row
                    let count = if self.r.chance(8) { 4 + self.r.below(8) } else { 1 };
                    let mut x = a;
                    for _ in 0..count {
                        x = Node::Bin('-', x.into(), self.solid().into());
                    }
                    x
                }
                5 | 6 => Node::Bin('+', a.into(), self.tree(depth - 1).into()),
                _ => Node::Bin('&', a.into(), self.solid().into()),
            }
        };
        if self.r.chance(35) {
            x = self.step(x);
        }
        x
    }
}

pub fn script(seed: u64) -> Script {
    let mut r = Rng::new(seed);
    let s = [0.002, 0.03, 0.4, 1.0, 1.0, 1.0, 4.0, 200.0][r.below(8) as usize];
    let grid = r.chance(45);
    let mut g = Gen { r, s, grid };
    let count = match g.r.below(10) {
        0 => 3,
        1 => 2,
        _ => 1,
    };
    let parts = (0..count).map(|_| g.tree(2)).collect();
    Script { parts, reorder: true }
}

/// Every script one small change away that is simpler than `s`.
pub fn smaller(s: &Script) -> Vec<Script> {
    let mut out = Vec::new();
    for i in (0..s.parts.len()).rev() {
        if s.parts.len() > 1 {
            let mut c = s.clone();
            c.parts.remove(i);
            out.push(c);
        }
    }
    for (i, p) in s.parts.iter().enumerate() {
        for q in variants(p) {
            let mut c = s.clone();
            c.parts[i] = q;
            out.push(c);
        }
    }
    out
}

fn variants(x: &Node) -> Vec<Node> {
    let mut out = Vec::new();
    match x {
        Node::Shape(name, a) => {
            if *name != "box" && *name != "nothing" {
                out.push(Node::Shape("box", vec![m(1.0), m(1.0), m(1.0)]));
            }
            out.extend(rounded(a).into_iter().map(|a| Node::Shape(name, a)));
        }
        Node::Step(inner, name, a) => {
            out.push((**inner).clone());
            out.extend(variants(inner).into_iter().map(|q| Node::Step(q.into(), name, a.clone())));
            out.extend(rounded(a).into_iter().map(|a| Node::Step(inner.clone(), name, a)));
        }
        Node::Bin(op, a, b) => {
            out.push((**a).clone());
            out.push((**b).clone());
            out.extend(variants(a).into_iter().map(|q| Node::Bin(*op, q.into(), b.clone())));
            out.extend(variants(b).into_iter().map(|q| Node::Bin(*op, a.clone(), q.into())));
        }
    }
    out
}

/// Numbers rounded to one or two figures, one at a time.
fn rounded(a: &[Arg]) -> Vec<Vec<Arg>> {
    let mut out = Vec::new();
    for (i, x) in a.iter().enumerate() {
        let Arg::Num(v, u) = x else { continue };
        for figures in [1, 2] {
            if *v == 0.0 {
                break;
            }
            let p = 10f64.powi(v.abs().log10().floor() as i32 - figures + 1);
            let w = (v / p).round() * p;
            if show_num(w, *u) != show_num(*v, *u) && show_num(w, *u).len() < show_num(*v, *u).len() {
                let mut c = a.to_vec();
                c[i] = Arg::Num(w, *u);
                out.push(c);
                break;
            }
        }
    }
    out
}
