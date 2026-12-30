//! `formula_warp`: move every point of a mesh by formulas for x, y and z.
//!
//! Formulas are compiled once to postfix code and then run over all points.

use crate::normals_uv::crease_normals_with_source;
use glam::DVec3;
use rayon::prelude::*;
use reze_types::{MeshData, RezeError, RezeResult};
use std::collections::HashMap;

const MAX_DEPTH: usize = 64;
/// Longest formula text. A warp writes out a `fn` or `let` wherever it is used, so these grow fast.
pub const MAX_LEN: usize = 65_536;
pub(crate) const MAX_TRIS: usize = 4_000_000;

#[derive(Debug, Clone, Copy)]
enum Instr {
    Var(u8),
    Const(f64),
    Add,
    Sub,
    Mul,
    Div,
    Neg,
    Sin,
    Cos,
    Sqrt,
    Abs,
    Min,
    Max,
    Pow,
}

/// One compiled formula of the variables `x`, `y`, `z` (meters).
#[derive(Debug, Clone)]
pub struct Formula {
    code: Vec<Instr>,
}

struct Parser<'a> {
    src: &'a str,
    at: usize,
    depth: usize,
    code: Vec<Instr>,
}

impl Parser<'_> {
    fn fail(&self, what: impl std::fmt::Display) -> RezeError {
        RezeError::invalid(format!("formula_warp: {what} in '{}'", self.src))
    }

    fn peek(&mut self) -> Option<char> {
        let rest = &self.src[self.at..];
        let trimmed = rest.trim_start();
        self.at += rest.len() - trimmed.len();
        trimmed.chars().next()
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        if hit {
            self.at += c.len_utf8();
        }
        hit
    }

    fn take_while(&mut self, f: impl Fn(char) -> bool) -> &str {
        let start = self.at;
        let rest = &self.src[start..];
        self.at += rest.find(|c| !f(c)).unwrap_or(rest.len());
        &self.src[start..self.at]
    }

    fn sum(&mut self) -> RezeResult<()> {
        self.product()?;
        loop {
            let op = if self.eat('+') {
                Instr::Add
            } else if self.eat('-') {
                Instr::Sub
            } else {
                return Ok(());
            };
            self.product()?;
            self.code.push(op);
        }
    }

    fn product(&mut self) -> RezeResult<()> {
        self.unary()?;
        loop {
            let op = if self.eat('*') {
                Instr::Mul
            } else if self.eat('/') {
                Instr::Div
            } else {
                return Ok(());
            };
            self.unary()?;
            self.code.push(op);
        }
    }

    // Every recursion goes through here, so this bounds the stack.
    fn unary(&mut self) -> RezeResult<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.fail("nesting too deep"));
        }
        if self.eat('-') {
            self.unary()?;
            self.code.push(Instr::Neg);
        } else {
            self.atom()?;
        }
        self.depth -= 1;
        Ok(())
    }

    fn close(&mut self) -> RezeResult<()> {
        if self.eat(')') {
            Ok(())
        } else {
            Err(self.fail("unbalanced parentheses: missing ')'"))
        }
    }

    fn atom(&mut self) -> RezeResult<()> {
        let Some(c) = self.peek() else {
            return Err(self.fail("unexpected end of formula"));
        };
        if self.eat('(') {
            self.sum()?;
            return self.close();
        }
        if c.is_ascii_digit() || c == '.' {
            let start = self.at;
            self.take_while(|c| c.is_ascii_digit() || c == '.');
            if matches!(self.src[self.at..].chars().next(), Some('e' | 'E')) {
                self.at += 1;
                if matches!(self.src[self.at..].chars().next(), Some('+' | '-')) {
                    self.at += 1;
                }
                self.take_while(|c| c.is_ascii_digit());
            }
            let text = &self.src[start..self.at];
            match text.parse::<f64>() {
                Ok(v) if v.is_finite() => self.code.push(Instr::Const(v)),
                _ => return Err(self.fail(format!("invalid number '{text}'"))),
            }
            return Ok(());
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let name = self
                .take_while(|c| c.is_ascii_alphanumeric() || c == '_')
                .to_string();
            let (op, args) = match name.as_str() {
                "x" => (Instr::Var(0), 0),
                "y" => (Instr::Var(1), 0),
                "z" => (Instr::Var(2), 0),
                "pi" => (Instr::Const(std::f64::consts::PI), 0),
                "sin" => (Instr::Sin, 1),
                "cos" => (Instr::Cos, 1),
                "sqrt" => (Instr::Sqrt, 1),
                "abs" => (Instr::Abs, 1),
                "min" => (Instr::Min, 2),
                "max" => (Instr::Max, 2),
                "pow" => (Instr::Pow, 2),
                _ => return Err(self.fail(format!("unknown name '{name}'"))),
            };
            if args > 0 {
                if !self.eat('(') {
                    return Err(self.fail(format!("'{name}' needs '('")));
                }
                self.sum()?;
                if args == 2 {
                    if !self.eat(',') {
                        return Err(self.fail(format!("'{name}' needs two arguments")));
                    }
                    self.sum()?;
                }
                self.close()?;
            }
            self.code.push(op);
            return Ok(());
        }
        Err(self.fail(format!("unexpected '{c}'")))
    }
}

impl Formula {
    pub fn compile(src: &str) -> RezeResult<Self> {
        let mut p = Parser {
            src,
            at: 0,
            depth: 0,
            code: Vec::new(),
        };
        if src.len() > MAX_LEN {
            return Err(RezeError::invalid(format!("formula_warp: formula is {} letters long, the limit is {MAX_LEN}", src.len())));
        }
        p.sum()?;
        match p.peek() {
            None => {}
            Some(')') => return Err(p.fail("unbalanced parentheses: extra ')'")),
            Some(c) => return Err(p.fail(format!("unexpected '{c}'"))),
        }
        let code = p.code;
        // Value stack needed at run time.
        let (mut n, mut top) = (0usize, 0usize);
        for op in &code {
            match op {
                Instr::Var(_) | Instr::Const(_) => n += 1,
                Instr::Add | Instr::Sub | Instr::Mul | Instr::Div | Instr::Min | Instr::Max | Instr::Pow => {
                    n -= 1
                }
                _ => {}
            }
            top = top.max(n);
        }
        if top > MAX_DEPTH {
            return Err(RezeError::invalid("formula_warp: nesting too deep"));
        }
        Ok(Self { code })
    }

    #[inline]
    pub fn eval(&self, v: [f64; 3]) -> f64 {
        let mut s = [0.0f64; MAX_DEPTH];
        let mut n = 0usize;
        for op in &self.code {
            match *op {
                Instr::Var(i) => {
                    s[n] = v[i as usize];
                    n += 1;
                }
                Instr::Const(c) => {
                    s[n] = c;
                    n += 1;
                }
                Instr::Neg => s[n - 1] = -s[n - 1],
                Instr::Sin => s[n - 1] = s[n - 1].sin(),
                Instr::Cos => s[n - 1] = s[n - 1].cos(),
                Instr::Sqrt => s[n - 1] = s[n - 1].sqrt(),
                Instr::Abs => s[n - 1] = s[n - 1].abs(),
                two => {
                    n -= 1;
                    let (a, b) = (s[n - 1], s[n]);
                    s[n - 1] = match two {
                        Instr::Add => a + b,
                        Instr::Sub => a - b,
                        Instr::Mul => a * b,
                        Instr::Div => a / b,
                        Instr::Pow => a.powf(b),
                        // f64::min/max would hide a NaN argument.
                        _ if a.is_nan() || b.is_nan() => f64::NAN,
                        Instr::Min => a.min(b),
                        _ => a.max(b),
                    };
                }
            }
        }
        s[0]
    }
}

/// Compile the three axes; an omitted axis leaves that coordinate unchanged.
pub fn compile_axes(axes: [Option<&str>; 3]) -> RezeResult<[Option<Formula>; 3]> {
    let mut out = [None, None, None];
    for (slot, src) in out.iter_mut().zip(axes) {
        *slot = src.map(Formula::compile).transpose()?;
    }
    Ok(out)
}

fn warp_point(f: &[Option<Formula>; 3], v: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| f[i].as_ref().map_or(v[i], |f| f.eval(v)))
}

/// Recognize the prelude rotation after compilation, including saved recipes.
/// A name alone would also match a user-defined warp. Both rows must rotate
/// about the unchanged y axis at exactly the same signed rate.
fn twist_rate([x, y, z]: &[Option<Formula>; 3]) -> Option<f64> {
    use Instr::*;
    if y.as_ref().is_some_and(|f| !matches!(f.code.as_slice(), [Var(1)])) {
        return None;
    }
    let rate = |code: &[Instr]| match code {
        [Const(k)] => Some(*k),
        [Const(k), Neg] => Some(-*k),
        // Script arguments serialize a negative number as (0-k).
        [Const(0.0), Const(k), Sub] => Some(-*k),
        _ => None,
    };
    let row = |f: &Formula, u, v| {
        let (op, terms) = f.code.split_last()?;
        if !matches!((u, op), (0, Add) | (2, Sub)) {
            return None;
        }
        let (cos, sin) = terms.split_at(terms.len() / 2);
        let [Var(a), Var(1), k @ .., Mul, Cos, Mul] = cos else {
            return None;
        };
        let [Var(b), Var(1), l @ .., Mul, Sin, Mul] = sin else {
            return None;
        };
        let k = rate(k)?;
        ((*a, *b) == (u, v) && rate(l)? == k).then_some(k)
    };
    let k = row(x.as_ref()?, 0, 2)?;
    (row(z.as_ref()?, 2, 0)? == k).then_some(k)
}

/// Split every edge longer than `max_edge` until none is left. The choice depends
/// only on the two end positions, so both sides of an edge split alike.
pub(crate) fn split_long_edges(m: &mut MeshData, max_edge: f64) -> RezeResult<()> {
    m.validate_uv1()?;
    weld_positions(m, 1e5);
    halve_long_edges(m, max_edge)
}

fn halve_long_edges(m: &mut MeshData, max_edge: f64) -> RezeResult<()> {
    let limit = max_edge * max_edge;
    let too_many = || {
        RezeError::invalid(format!(
            "formula_warp: max_edge {max_edge} m needs more than {MAX_TRIS} triangles"
        ))
    };
    let precision = || {
        RezeError::invalid(format!(
            "formula_warp: max_edge {max_edge} m cannot split a face at this coordinate precision. \
             Move closer to the origin or increase max_edge"
        ))
    };
    let mut first = true;
    loop {
        let mut marks = Vec::with_capacity(m.indices.len());
        let mut next = m.indices.len();
        let mut area = 0.0;
        let mut shifted = Vec::new();
        for t in &m.indices {
            let p = t.map(|i| DVec3::from_array(m.positions[i as usize].map(f64::from)));
            let long = [0, 1, 2].map(|i| p[i].distance_squared(p[(i + 1) % 3]) > limit);
            marks.push(long);
            if !long.contains(&true) {
                continue;
            }
            // A triangle gains exactly one child per marked side. Reject an
            // over-budget pass before inserting its vertices or attributes.
            next += long.iter().filter(|&&cut| cut).count();
            if next > MAX_TRIS {
                return Err(too_many());
            }
            if first {
                // Each final triangle covers at most max_edge² in doubled
                // area. Even just the faces being split can exceed the budget.
                area += (p[1] - p[0]).cross(p[2] - p[0]).length();
                if area > MAX_TRIS as f64 * limit {
                    return Err(too_many());
                }
            }
            for i in 0..3 {
                if !long[i] {
                    continue;
                }
                let (a, b, c) = (p[i], p[(i + 1) % 3], p[(i + 2) % 3]);
                if first && a.distance_squared(b) > (MAX_TRIS as f64 * max_edge).powi(2) {
                    return Err(too_many());
                }
                if !can_bisect(a, b, c, (t[i], t[(i + 1) % 3]), &mut shifted) {
                    return Err(precision());
                }
            }
        }
        // A displaced diagonal must be shared, in opposite directions.
        if !shifted.is_empty() {
            shifted.sort_unstable_by_key(|&(a, b)| (a.min(b), a.max(b)));
            for pair in shifted.chunks(2) {
                if pair.len() != 2 || pair[0] != (pair[1].1, pair[1].0) {
                    return Err(precision());
                }
            }
        }
        if next == m.indices.len() {
            return Ok(());
        }
        split_pass(m, &marks, next);
        first = false;
    }
}

// A midpoint can round back to its endpoint, leaving the same long edge
// forever. It can also land on the opposite side, collapsing one child.
#[inline]
fn can_bisect(
    a: DVec3,
    b: DVec3,
    c: DVec3,
    (i, j): (u32, u32),
    shifted: &mut Vec<(u32, u32)>,
) -> bool {
    let mid = (a + b) * 0.5;
    let stored = mid.as_vec3().as_dvec3();
    if stored == a || stored == b {
        return false;
    }
    if stored == mid {
        return true;
    }
    let normal = (b - a).cross(c - a);
    // Moving the midpoint by delta changes the face's doubled area
    // vector by (b-a) cross delta. Match the 1e-4 relative area bound
    // already used when re-triangulating flat faces.
    let error = (b - a).cross(stored - mid);
    if normal == DVec3::ZERO {
        return true;
    }
    if normal.dot((stored - a).cross(c - a)) <= 0.0
        || normal.dot((b - stored).cross(c - stored)) <= 0.0
    {
        return false;
    }
    if error.length_squared() <= normal.length_squared() * 1e-8 {
        return true;
    }
    // An internal diagonal may slide within a flat face. The adjacent
    // triangle takes exactly the area we lost, or vice versa.
    shifted.push((i, j));
    normal.dot(stored - mid) == 0.0
}

/// Give coincident vertices (uv seams, hard edges) bit-identical positions, on a grid of
/// `per_meter` steps.
pub(crate) fn weld_positions(m: &mut MeshData, per_meter: f64) {
    // Use the same first-in-cell rule as crease normals. A representative
    // always refers to itself, so each source remains intact during the pass.
    if m.positions.len() <= u32::MAX as usize {
        for (i, first) in crate::bulk::weld(&m.positions, per_meter).into_iter().enumerate() {
            m.positions[i] = m.positions[first as usize];
        }
        return;
    }
    let mut first: HashMap<[i64; 3], [f32; 3]> = HashMap::new();
    for p in &mut m.positions {
        *p = *first
            .entry(p.map(|v| (v as f64 * per_meter).round() as i64))
            .or_insert(*p);
    }
}

/// Cuts the marked edges in half (`marks` holds edges ab, bc, ca of each triangle). Both triangles
/// at an edge must mark it alike.
pub(crate) fn split_marked_edges(m: &mut MeshData, marks: &[[bool; 3]]) {
    let next = m.indices.len() + marks.iter().flatten().filter(|&&cut| cut).count();
    split_pass(m, marks, next);
}

fn split_pass(m: &mut MeshData, marks: &[[bool; 3]], next: usize) {
    // Most marked edges are shared by two triangles.
    let edges = (next - m.indices.len())
        .div_ceil(2)
        .min(m.positions.len().saturating_mul(3));
    let mut mids: HashMap<(u32, u32), u32> = HashMap::with_capacity(edges);
    let mut tris = Vec::with_capacity(next);
    let mut slots = Vec::with_capacity(next);
    let old = std::mem::take(&mut m.indices);
    for (ti, t) in old.iter().enumerate() {
        let mut mid = [None; 3];
        for e in 0..3 {
            let (a, b) = (t[e], t[(e + 1) % 3]);
            if marks[ti][e] {
                let key = (a.min(b), a.max(b));
                mid[e] = Some(match mids.get(&key) {
                    Some(&i) => i,
                    None => {
                        let i = push_midpoint(m, key.0 as usize, key.1 as usize);
                        mids.insert(key, i);
                        i
                    }
                });
            }
        }
        let before = tris.len();
        // Rotate so the pattern starts at a known corner.
        match mid.iter().filter(|e| e.is_some()).count() {
            0 => tris.push(*t),
            3 => {
                let [ab, bc, ca] = mid.map(Option::unwrap);
                tris.extend([[t[0], ab, ca], [ab, t[1], bc], [ca, bc, t[2]], [ab, bc, ca]]);
            }
            n => {
                // one split edge: it is ab; two: ab and bc
                let r = (0..3)
                    .find(|&r| mid[r].is_some() && (n == 1 || mid[(r + 1) % 3].is_some()))
                    .unwrap_or(0);
                let [a, b, c] = [t[r], t[(r + 1) % 3], t[(r + 2) % 3]];
                let ab = mid[r].unwrap();
                if let Some(bc) = mid[(r + 1) % 3] {
                    tris.push([ab, b, bc]);
                    // cut the remaining quad a-ab-bc-c along its shorter diagonal
                    let d = |i: u32, j: u32| {
                        DVec3::from_array(m.positions[i as usize].map(f64::from)).distance(
                            DVec3::from_array(m.positions[j as usize].map(f64::from)),
                        )
                    };
                    if d(a, bc) <= d(ab, c) {
                        tris.extend([[a, ab, bc], [a, bc, c]]);
                    } else {
                        tris.extend([[a, ab, c], [ab, bc, c]]);
                    }
                } else {
                    tris.extend([[a, ab, c], [ab, b, c]]);
                }
            }
        }
        let slot = m.mat_slots.get(ti).copied().unwrap_or(0);
        slots.extend(std::iter::repeat_n(slot, tris.len() - before));
    }
    m.indices = tris;
    m.mat_slots = slots;
}

fn push_midpoint(m: &mut MeshData, a: usize, b: usize) -> u32 {
    let i = m.positions.len();
    let half = |p: f32, q: f32| ((f64::from(p) + f64::from(q)) * 0.5) as f32;
    let (p, q) = (m.positions[a], m.positions[b]);
    m.positions.push(std::array::from_fn(|k| half(p[k], q[k])));
    if m.uvs.len() == i {
        let (p, q) = (m.uvs[a], m.uvs[b]);
        m.uvs.push(std::array::from_fn(|k| half(p[k], q[k])));
    }
    interpolate_corner(m, a, b, 0.5);
    i as u32
}

/// After appending position and UV, carry the other corner channels along edge a → b.
pub(crate) fn interpolate_corner(m: &mut MeshData, a: usize, b: usize, t: f64) {
    let i = m.positions.len() - 1;
    let mix = |p: f32, q: f32| (f64::from(p) * (1. - t) + f64::from(q) * t) as f32;
    if m.normals.len() == i {
        let n = |i: usize| DVec3::from_array(m.normals[i].map(f64::from));
        let dir = (n(a) * (1. - t) + n(b) * t).normalize_or_zero();
        m.normals.push(dir.to_array().map(|v| v as f32));
    }
    if m.uvs1.len() == i {
        let (p, q) = (m.uvs1[a], m.uvs1[b]);
        m.uvs1.push(std::array::from_fn(|k| mix(p[k], q[k])));
    }
    if m.colors.len() == i {
        let (p, q) = (m.colors[a], m.colors[b]);
        m.colors.push(std::array::from_fn(|k| mix(p[k], q[k])));
    }
    if m.joints.len() == i && m.weights.len() == i {
        // Blend the two skins and keep the four strongest joints.
        let mut all: Vec<(u16, f32)> = Vec::with_capacity(8);
        for (v, amount) in [(a, (1. - t) as f32), (b, t as f32)] {
            for (&j, &w) in m.joints[v].iter().zip(&m.weights[v]) {
                match all.iter_mut().find(|e| e.0 == j) {
                    Some(e) => e.1 += w * amount,
                    None => all.push((j, w * amount)),
                }
            }
        }
        all.sort_by(|a, b| b.1.total_cmp(&a.1));
        all.resize(4, (0, 0.0));
        let sum: f32 = all.iter().map(|e| e.1).sum();
        let scale = if sum > 0.0 { 1.0 / sum } else { 0.0 };
        m.joints.push(std::array::from_fn(|k| all[k].0));
        m.weights.push(std::array::from_fn(|k| all[k].1 * scale));
    }
}

/// True when the formulas turn space inside out (for example `x = -x`).
fn mirrors(f: &[Option<Formula>; 3], m: &MeshData) -> bool {
    let step = (m.indices.len() / 64).max(1);
    let mut score = 0i32;
    for t in m.indices.iter().step_by(step) {
        let c: [f64; 3] = std::array::from_fn(|k| {
            t.iter().map(|&i| m.positions[i as usize][k] as f64).sum::<f64>() / 3.0
        });
        let at = DVec3::from_array(warp_point(f, c));
        let col = |k: usize| {
            let mut q = c;
            q[k] += 1e-6;
            DVec3::from_array(warp_point(f, q)) - at
        };
        let det = col(0).dot(col(1).cross(col(2)));
        score += i32::from(det < 0.0) - i32::from(det > 0.0);
    }
    score > 0
}

/// Bend `base` by the formulas, then rebuild normals (and tangents, if it had them).
pub fn formula_warp_mesh(
    base: &MeshData,
    axes: [Option<&str>; 3],
    max_edge: Option<f64>,
    crease_deg: f64,
) -> RezeResult<MeshData> {
    warp_owned(base.clone(), axes, max_edge, None, None, crease_deg, &Default::default())
}

/// The same; `max_bend` also splits edges that would stray further than that from the bent shape
/// (0, or neither given: automatic).
pub fn bend_mesh_by_formulas(
    base: &MeshData,
    axes: [Option<&str>; 3],
    max_edge: Option<f64>,
    max_bend: Option<f64>,
    crease_deg: f64,
) -> RezeResult<MeshData> {
    warp_owned(base.clone(), axes, max_edge, max_bend, None, crease_deg, &Default::default())
}

/// `coarse` gets the edge length it would take, if the triangles can't show the waves of the bend.
pub(crate) fn warp_owned(
    mut m: MeshData,
    axes: [Option<&str>; 3],
    max_edge: Option<f64>,
    max_bend: Option<f64>,
    enough: Option<usize>,
    crease_deg: f64,
    coarse: &std::cell::Cell<Option<f64>>,
) -> RezeResult<MeshData> {
    m.validate_uv1()?;
    let f = compile_axes(axes)?;
    if let Some(e) = max_edge {
        if !e.is_finite() || e <= 0.0 {
            return Err(RezeError::invalid("formula_warp: max_edge must be positive"));
        }
        weld_positions(&mut m, 1e5);
        crate::flats::even_out(&mut m, e);
        halve_long_edges(&mut m, e)?;
    }
    if let Some(rate) = twist_rate(&f) {
        crate::ops::sample_script_twist(&mut m, rate)?;
    }
    // without a word about it, faces follow the bend closely enough to look smooth
    if let Some(e) = max_bend.or(max_edge.is_none().then_some(0.0)) {
        if !e.is_finite() || e < 0.0 {
            return Err(RezeError::invalid("formula_warp: max_bend can't be negative"));
        }
        crate::bend_split::split_for_bend(&mut m, |v| warp_point(&f, v), e, enough)?;
    }
    let flip = mirrors(&f, &m);
    let bent: Vec<[f32; 3]> = m
        .positions
        .par_iter()
        .with_min_len(4096)
        .map(|p| warp_point(&f, p.map(f64::from)).map(|c| c as f32))
        .collect();
    if let Some(i) = bent.par_iter().position_first(|p| p.iter().any(|c| !c.is_finite())) {
        let k = bent[i].iter().position(|c| !c.is_finite()).unwrap_or(0);
        let v = m.positions[i];
        let powers = f[k].as_ref().is_some_and(|f| f.code.iter().any(|op| matches!(op, Instr::Pow)));
        let hint = if bent[i][k].is_nan() && powers {
            "; pow with a power that is not whole needs a base of 0 or more, such as pow(abs(x), 2.4)"
        } else {
            ""
        };
        return Err(RezeError::invalid(format!(
            "formula_warp: {} formula gives a non-finite value at point ({}, {}, {}){hint}",
            ["x", "y", "z"][k], v[0], v[1], v[2]
        )));
    }
    coarse.set(crate::coarse::wanted_edge(&m, &bent, |v| warp_point(&f, v), flip));
    // an angle of one's own asks for shading by that angle
    // and so does a warp that moves nothing
    let carries = (crease_deg - 38.0).abs() < 1e-9 && m.normals.len() == m.positions.len() && bent != m.positions;
    let rest = carries.then(|| MeshData {
        positions: m.positions.clone(),
        indices: m.indices.clone(),
        normals: std::mem::take(&mut m.normals),
        ..Default::default()
    });
    m.positions = bent;
    if flip {
        for t in &mut m.indices {
            t.swap(1, 2);
        }
    }
    let (mut out, mut source) = crease_normals_with_source(&m, crease_deg)?;
    if let Some(rest) = &rest {
        crate::carry::carry(rest, &mut out, &mut source, |v| warp_point(&f, v), flip);
    }
    let pick = |i: &u32| *i as usize;
    if m.colors.len() == m.positions.len() {
        out.colors = source.iter().map(|i| m.colors[pick(i)]).collect();
    }
    if m.joints.len() == m.positions.len() && m.weights.len() == m.positions.len() {
        out.joints = source.iter().map(|i| m.joints[pick(i)]).collect();
        out.weights = source.iter().map(|i| m.weights[pick(i)]).collect();
    }
    if !m.tangents.is_empty() {
        out.tangents = crate::uv_adapter::compute_lengyel_tangents(
            &out.positions,
            &out.normals,
            &out.uvs,
            &out.indices,
        );
    }
    Ok(out)
}
