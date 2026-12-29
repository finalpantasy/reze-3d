//! Joints and motion lines inside loops. Their formulas run later, when the loops around them are
//! gone, so every turn of a loop gets its own copy of the line with the values of that turn.

use super::*;
use crate::parse::motion::Links;
use crate::parse::Bit;

type Entry = (String, Track, usize);

/// What stands in for each loop name while one line is copied.
struct Fill<'a> {
    parts: &'a [Body],
    values: HashMap<String, Kind>,
    /// Names the formula itself defines.
    own: Vec<String>,
    /// A text that names a part stands for that part's number.
    drive: bool,
}

impl Fill<'_> {
    fn new<'a>(r: &mut Run, parts: &'a [Body], env: &Env) -> Fill<'a> {
        let mut values = HashMap::new();
        for (name, v) in env {
            let kind = match v {
                Val::Num(n, d) => Kind::Num(*n, *d),
                Val::Text(s) => Kind::Text(s.clone()),
                // anything larger is kept under a name no script can write
                v => {
                    let hidden = format!("{name}@{}", r.globals().len());
                    r.globals().insert(hidden.clone(), v.clone());
                    Kind::Name(hidden)
                }
            };
            values.insert(name.clone(), kind);
        }
        Fill { parts, values, own: Vec::new(), drive: false }
    }

    /// `amount`: a number has to come out here, so a text has to be a part.
    fn go(&mut self, r: &mut Run, env: &mut Env, x: &Expr, amount: bool) -> Res<Expr> {
        let line = x.line;
        let mut sub = |f: &mut Self, x: &Expr, amount| f.go(r, env, x, amount);
        let kind = match &x.kind {
            Kind::Num(..) => x.kind.clone(),
            Kind::Name(n) if self.own.contains(n) => x.kind.clone(),
            Kind::Name(n) => self.values.get(n).unwrap_or(&x.kind).clone(),
            Kind::Text(_) | Kind::Fill(_) if self.drive && self.own.is_empty() => {
                let name = match &x.kind {
                    Kind::Fill(bits) => r.text(bits, env).map_err(|e| super::super::at_line(line, e))?,
                    Kind::Text(s) => s.clone(),
                    _ => String::new(),
                };
                if self.parts.iter().any(|b| b.name == name) {
                    Kind::Name(name)
                } else if amount {
                    return Err(format!("line {line}: there is no part '{name}' above this line"));
                } else {
                    Kind::Text(name)
                }
            }
            Kind::Text(_) => x.kind.clone(),
            Kind::Fill(bits) => {
                let mut out = Vec::new();
                for b in bits {
                    out.push(match b {
                        Bit::Text(s) => Bit::Text(s.clone()),
                        Bit::Value(x) => Bit::Value(sub(self, x, false)?),
                    });
                }
                Kind::Fill(out)
            }
            Kind::Call(n, v) => Kind::Call(n.clone(), v.iter().map(|x| sub(self, x, false)).collect::<Res<_>>()?),
            Kind::Bin(op, a, b) => Kind::Bin(op, sub(self, a, true)?.into(), sub(self, b, true)?.into()),
            Kind::Neg(a) => Kind::Neg(sub(self, a, true)?.into()),
            Kind::If(a, b, c) => {
                Kind::If(sub(self, a, true)?.into(), sub(self, b, amount)?.into(), sub(self, c, amount)?.into())
            }
            Kind::For(n, a, b, body) => {
                let (a, b) = (sub(self, a, true)?, sub(self, b, true)?);
                self.own.push(n.clone());
                let body = sub(self, body, false);
                self.own.pop();
                Kind::For(n.clone(), a.into(), b.into(), body?.into())
            }
            Kind::Each(n, list, body) => {
                let list = sub(self, list, false)?;
                self.own.push(n.clone());
                let body = sub(self, body, false);
                self.own.pop();
                Kind::Each(n.clone(), list.into(), body?.into())
            }
            Kind::Block(lets, last) => {
                let n = self.own.len();
                let mut out = Vec::new();
                for (name, x) in lets {
                    out.push((name.clone(), sub(self, x, false)?));
                    self.own.push(name.clone());
                }
                let last = sub(self, last, amount);
                self.own.truncate(n);
                Kind::Block(out, last?.into())
            }
            Kind::Point(p) => {
                let [a, b, c] = &**p;
                Kind::Point([sub(self, a, true)?, sub(self, b, true)?, sub(self, c, true)?].into())
            }
            Kind::List(v) => Kind::List(v.iter().map(|x| sub(self, x, false)).collect::<Res<_>>()?),
            Kind::At(a, b) => Kind::At(sub(self, a, false)?.into(), sub(self, b, true)?.into()),
            Kind::Named(n, a) => Kind::Named(n.clone(), sub(self, a, false)?.into()),
        };
        Ok(Expr { kind, line })
    }
}

/// One line and the loops around it.
struct Copier<'a, 'r> {
    fill: Fill<'a>,
    r: &'r mut Run,
    env: &'r mut Env,
    line: usize,
}

impl Copier<'_, '_> {
    fn one(&mut self, x: &Expr) -> Res<Expr> {
        self.fill.go(self.r, self.env, x, true)
    }
    fn maybe(&mut self, x: &Option<Expr>) -> Res<Option<Expr>> {
        x.as_ref().map(|x| self.one(x)).transpose()
    }
    fn three(&mut self, p: &[Expr; 3]) -> Res<[Expr; 3]> {
        Ok([self.one(&p[0])?, self.one(&p[1])?, self.one(&p[2])?])
    }
    fn range(&mut self, p: &Option<(Expr, Expr)>) -> Res<Option<(Expr, Expr)>> {
        p.as_ref().map(|(a, b)| Ok((self.one(a)?, self.one(b)?))).transpose()
    }
    fn axis(&mut self, a: &Axis) -> Res<Axis> {
        Ok(match a {
            Axis::Unit(a) => Axis::Unit(*a),
            Axis::Any(p) => Axis::Any(self.three(p)?.into()),
            Axis::Between(p) => Axis::Between([self.three(&p[0])?, self.three(&p[1])?].into()),
        })
    }
    fn goal(&mut self, g: &Goal) -> Res<Goal> {
        Ok(match g {
            Goal::One(x) => Goal::One(self.one(x)?),
            Goal::Three(p) => Goal::Three(self.three(p)?.into()),
        })
    }
    /// A name as written, with its `$( )` filled in.
    fn name(&mut self, s: &str) -> Res<String> {
        if !s.contains("$(") {
            return Ok(s.into());
        }
        let line = self.line;
        let bits = crate::parse::bits(s, line)?;
        let name = self.r.text(&bits, self.env).map_err(|e| super::super::at_line(line, e))?;
        if name.trim().is_empty() {
            return Err(format!("line {line}: this name is empty"));
        }
        Ok(name)
    }
    fn tracks(&mut self, tracks: &[Entry], out: &mut Vec<Entry>) -> Res<()> {
        for (part, t, line) in tracks {
            self.line = *line;
            let t = match t {
                Track::For(around) => {
                    let (name, from, to, inner) = &**around;
                    let turns = self.r.turns(from, to.as_ref(), self.env).map_err(|e| super::super::at_line(*line, e))?;
                    for v in turns {
                        self.env.push((name.clone(), v));
                        let turn = Fill::new(self.r, self.fill.parts, self.env);
                        let outer = std::mem::replace(&mut self.fill, turn);
                        let done = self.tracks(inner, out);
                        self.fill = outer;
                        self.env.pop();
                        done?;
                    }
                    continue;
                }
                Track::Keys(keys) => {
                    let mut all = Vec::new();
                    for k in keys {
                        all.push(Key { time: self.one(&k.time)?, goal: self.goal(&k.goal)?, ease: k.ease });
                    }
                    Track::Keys(all)
                }
                Track::Formula(x) => {
                    // `t` is the time of the clip, whatever the loops call theirs
                    self.fill.own.push("t".into());
                    let x = self.one(x);
                    self.fill.own.pop();
                    Track::Formula(x?)
                }
                Track::Spin(far, every, ease) => Track::Spin(self.one(far)?, self.maybe(every)?, ease),
                Track::Once(a, b, ease) => Track::Once(self.goal(a)?, self.goal(b)?, ease),
            };
            out.push((self.name(part)?, t, *line));
        }
        Ok(())
    }
}

impl Motion {
    /// The line as it reads in this turn of the loops around it.
    pub fn filled(&self, r: &mut Run, m: &Line, env: &mut Env, line: usize) -> Res<Line> {
        let fill = Fill::new(r, &self.bodies, env);
        let mut c = Copier { fill, r, env, line };
        Ok(match m {
            Line::Drive { part, value } => {
                c.fill.drive = true;
                Line::Drive { part: c.name(part)?, value: c.one(value)? }
            }
            Line::Pin { a, b, at, within } => {
                Line::Pin { a: c.name(a)?, b: c.name(b)?, at: c.three(at)?, within: c.maybe(within)? }
            }
            Line::Ram { barrel, rod, range, within } => Line::Ram {
                barrel: c.name(barrel)?,
                rod: c.name(rod)?,
                range: c.range(range)?,
                within: c.maybe(within)?,
            },
            Line::Touch { a, b, near, within } => Line::Touch {
                a: c.name(a)?,
                b: c.name(b)?,
                near: near.as_ref().map(|p| c.three(p)).transpose()?,
                within: c.maybe(within)?,
            },
            Line::Flex { part, ends, even, within } => {
                let [a, b] = &**ends;
                Line::Flex {
                    part: c.name(part)?,
                    ends: Box::new([(c.name(&a.0)?, c.three(&a.1)?), (c.name(&b.0)?, c.three(&b.1)?)]),
                    even: *even,
                    within: c.maybe(within)?,
                }
            }
            Line::Socket { name, at, on, facing } => Line::Socket {
                name: c.name(name)?,
                at: c.three(at)?,
                on: c.name(on)?,
                facing: facing.as_ref().map(|a| c.axis(a)).transpose()?,
            },
            Line::Track(t) => {
                let mut wheels = Vec::new();
                for (at, radius) in &t.wheels {
                    wheels.push((c.three(at)?, c.one(radius)?));
                }
                Line::Track(Box::new(Links {
                    name: c.name(&t.name)?,
                    on: c.name(&t.on)?,
                    axis: c.axis(&t.axis)?,
                    wheels,
                    count: c.one(&t.count)?,
                    within: c.maybe(&t.within)?,
                    shape: c.one(&t.shape)?,
                }))
            }
            Line::Clip { name, length, repeats, tracks } => {
                let (name, length) = (c.name(name)?, c.one(length)?);
                let mut all = Vec::new();
                c.tracks(tracks, &mut all)?;
                Line::Clip { name, length, repeats: *repeats, tracks: all.into() }
            }
        })
    }

    pub fn filled_joint(&self, r: &mut Run, j: &Joint, env: &mut Env, line: usize) -> Res<Joint> {
        let fill = Fill::new(r, &self.bodies, env);
        let mut c = Copier { fill, r, env, line };
        Ok(Joint {
            kind: j.kind,
            // worked out before the part was drawn
            ride: None,
            axis: j.axis.as_ref().map(|a| c.axis(a)).transpose()?,
            range: c.range(&j.range)?,
            within: c.maybe(&j.within)?,
        })
    }
}
