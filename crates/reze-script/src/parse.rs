//! Text to tokens to a tree.

use std::collections::HashMap;
use std::rc::Rc;

#[path = "creature_parse.rs"]
mod creature;
pub use creature::CreatureItem;

/// Powers of length and of angle.
pub type Dim = (i8, i8);
pub const PLAIN: Dim = (0, 0);
pub const LENGTH: Dim = (1, 0);
pub const ANGLE: Dim = (0, 1);

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64, String),
    Text(String),
    Name(String),
    Sym(&'static str),
    Raw(String),
    End,
}

impl Tok {
    fn show(&self) -> String {
        match self {
            Tok::Num(n, u) => format!("the number {n}{u}"),
            Tok::Text(s) => format!("the text \"{s}\""),
            Tok::Name(s) => format!("'{s}'"),
            Tok::Sym(s) => format!("'{s}'"),
            Tok::Raw(_) => "an @ command".into(),
            Tok::End => "the end of the script".into(),
        }
    }
}

const SYMBOLS: [&str; 22] = [
    "->",
    "|>", "..", "==", "<=", ">=", "(", ")", "{", "}", ",", "=", "+", "-", "*", "/", "%", "<", ">",
    ":", "[", "]",
];

fn tokens(s: &str) -> Result<Vec<(Tok, usize)>, String> {
    token_ranges(s, |_| {})
}

fn token_ranges(s: &str, mut mark: impl FnMut(std::ops::Range<usize>)) -> Result<Vec<(Tok, usize)>, String> {
    let b = s.as_bytes();
    let (mut i, mut line, mut out) = (0, 1, Vec::new());
    'next: while i < b.len() {
        let start = i;
        let c = b[i];
        if c == b'\n' {
            line += 1;
            i += 1;
            continue;
        } else if c.is_ascii_whitespace() {
            i += 1;
            continue;
        } else if c == b'#' {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        } else if c == b'@' {
            let end = s[i..].find('\n').map_or(s.len(), |e| i + e);
            out.push((Tok::Raw(s[i + 1..end].trim().into()), line));
            i = end;
        } else if c == b'"' {
            let len = s[i + 1..]
                .find(['"', '\n'])
                .filter(|&e| b[i + 1 + e] == b'"')
                .ok_or(format!("line {line}: this text never closes"))?;
            out.push((Tok::Text(s[i + 1..i + 1 + len].into()), line));
            i += len + 2;
        } else if c == b'[' && picks(&b[..i], out.last().map(|t: &(Tok, usize)| &t.0)) {
            out.push((Tok::Sym(PICK), line));
            i += 1;
        } else if c.is_ascii_digit() || c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
            let start = i;
            while i < b.len()
                && (b[i].is_ascii_digit()
                    || (b[i] == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit)))
            {
                i += 1;
            }
            if matches!(b.get(i), Some(b'e' | b'E')) {
                let mut j = i + 1;
                if matches!(b.get(j), Some(b'+' | b'-')) {
                    j += 1;
                }
                if b.get(j).is_some_and(u8::is_ascii_digit) {
                    i = j;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let n: f64 = s[start..i]
                .parse()
                .map_err(|_| format!("line {line}: bad number {}", &s[start..i]))?;
            if !n.is_finite() {
                return Err(format!("line {line}: number {} is too large", &s[start..i]));
            }
            let unit = i;
            while i < b.len() && b[i].is_ascii_alphabetic() {
                i += 1;
            }
            out.push((Tok::Num(n, s[unit..i].into()), line));
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                i += 1;
            }
            out.push((Tok::Name(s[start..i].into()), line));
            // `film --eye 1,2,3`: the rest of the line is for `reze film`, word for word
            let first = s[..start].rsplit('\n').next().is_some_and(|b| b.trim().is_empty());
            if first && &s[start..i] == "film" && s[i..].trim_start_matches([' ', '\t']).starts_with("--") {
                let end = s[i..].find('\n').map_or(s.len(), |e| i + e);
                let told = s[i..end].split(" #").next().unwrap_or_default().trim();
                out.push((Tok::Raw(told.into()), line));
                i = end;
            }
        } else {
            for y in SYMBOLS {
                if s[i..].starts_with(y) {
                    out.push((Tok::Sym(y), line));
                    i += y.len();
                    mark(start..i);
                    continue 'next;
                }
            }
            let odd = s[i..].chars().next().unwrap_or('?');
            return Err(format!("line {line}: I don't know the character '{odd}'"));
        }
        mark(start..i);
    }
    out.push((Tok::End, line));
    Ok(out)
}

#[derive(Clone, Debug)]
pub enum Kind {
    Num(f64, Dim),
    Text(String),
    Name(String),
    Call(String, Vec<Expr>),
    Bin(&'static str, Box<Expr>, Box<Expr>),
    Neg(Box<Expr>),
    If(Box<Expr>, Box<Expr>, Box<Expr>),
    For(String, Box<Expr>, Box<Expr>, Box<Expr>),
    Block(Vec<(String, Expr)>, Box<Expr>),
    Point(Box<[Expr; 3]>),
    /// Any other number of values in [ ].
    List(Vec<Expr>),
    /// `list[i]`
    At(Box<Expr>, Box<Expr>),
    /// `for p in list: ...`
    Each(String, Box<Expr>, Box<Expr>),
    /// A text with `$(value)` in it.
    Fill(Vec<Bit>),
    /// `name: value` in a call.
    Named(String, Box<Expr>),
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: Kind,
    pub line: usize,
}

pub struct Def {
    pub args: Vec<String>,
    /// What an argument is when the call leaves it out.
    pub defaults: Vec<Option<Expr>>,
    pub body: Expr,
}
pub type Func = Rc<Def>;

pub enum Item {
    Let(String, Expr),
    Show(Expr),
    Part {
        name: Vec<Bit>,
        pivot: Vec<Expr>,
        parent: Option<Vec<Bit>>,
        joint: Option<motion::Joint>,
        body: Expr,
        line: usize,
    },
    Motion(motion::Line, usize),
    /// `use "file.rz" (name: value) as name`
    Use(String, Vec<(String, Expr)>, Option<String>, usize),
    /// `change "pattern" |> step`
    Change(String, Expr, usize),
    Raw(Vec<Bit>, usize),
    /// `for` over whole lines.
    For {
        name: String,
        from: Expr,
        to: Option<Expr>,
        items: Vec<Item>,
        line: usize,
    },
    /// `detail 1mm` and the like: a setting for all that follows.
    Setting(String, Expr),
    /// `print name = value`: shows a value in the output of the build.
    Print(String, Expr, usize),
    /// `atlas(size, count, density, ..)`
    Atlas(Vec<Expr>, usize),
    Creature(CreatureItem, usize),
    /// `film --eye 1,2,3 --lens 35`: options for `reze film`; nothing to build.
    Film(String, usize),
}

#[derive(Default)]
pub struct Program {
    pub items: Vec<Item>,
    pub fns: HashMap<String, Func>,
    pub warps: HashMap<String, Func>,
}

mod extra;
mod lists;
pub(crate) mod variant;
pub use extra::IT;
pub use lists::{bits, Bit};
use lists::{picks, PICK};

const MAX_PARSE_DEPTH: usize = 64;

struct Parser {
    toks: Vec<(Tok, usize)>,
    at: usize,
    depth: usize,
}

type Res<T> = Result<T, String>;

#[path = "motion_syntax.rs"]
pub mod motion;

pub fn program(source: &str) -> Res<Program> {
    read_program(tokens(source)?, |_, _| {})
}

fn read_program(toks: Vec<(Tok, usize)>, mut binding: impl FnMut(&str, std::ops::Range<usize>)) -> Res<Program> {
    // A change() step can inject a consumed |> token. The unread tail always
    // corresponds to the original source, even after an insertion.
    let count = toks.len();
    let position = |p: &Parser| count - (p.toks.len() - p.at);
    let mut p = Parser { toks, at: 0, depth: 0 };
    let mut g = Program::default();
    while *p.peek() != Tok::End {
        let line = p.line();
        let start = position(&p);
        if let Some(i) = p.item()? {
            if let Item::Let(name, _) = &i {
                // Skip exactly the three leading tokens: let, name and =.
                binding(name, start + 3..position(&p));
            }
            g.items.push(i);
        } else if p.word("atlas") {
            p.need("(")?;
            let mut args = Vec::new();
            while !p.sym(")") {
                args.push(p.expr()?);
                p.comma()?;
            }
            g.items.push(Item::Atlas(args, line));
        } else if let Some(c) = p.creature_item()? {
            g.items.push(Item::Creature(c, line));
        } else if let Some(m) = p.motion_line()? {
            g.items.push(Item::Motion(m, line));
        } else if let Some(name) = p.setting() {
            g.items.push(Item::Setting(name, p.expr()?));
        } else if p.word("use") {
            g.items.push(p.import(line)?);
        } else if p.word("change") {
            g.items.push(p.change(line)?);
        } else if p.word("film") {
            let Tok::Raw(told) = p.peek().clone() else {
                return Err(format!("line {line}: film needs options of reze film after it: film --eye 4,1.5,9 --look 0,1,0 --lens 35"));
            };
            p.at += 1;
            g.items.push(Item::Film(told, line));
        } else {
            let warp = p.word("warp");
            if !warp && !p.word("fn") {
                return Err(format!(
                    "line {line}: a line starts with let, fn, warp, show, part, for, print, use, change, film, detail, max_edge, max_triangles, atlas, drive, pin, ram, touch, socket, track, skeleton, morph, clip or @, not {}",
                    p.peek().show()
                ));
            }
            let name = p.name()?;
            p.need("(")?;
            let (mut args, mut defaults) = (Vec::new(), Vec::new());
            let mut seen = std::collections::HashSet::new();
            while !p.sym(")") {
                let at = p.line();
                let arg = p.name()?;
                if warp && matches!(arg.as_str(), "x" | "y" | "z") {
                    return Err(format!("line {at}: '{arg}' is a warp coordinate"));
                }
                if !seen.insert(arg.clone()) {
                    return Err(format!("line {at}: duplicate parameter '{arg}' in {name}"));
                }
                args.push(arg);
                defaults.push(if p.sym("=") { Some(p.expr()?) } else { None });
                p.comma()?;
            }
            p.need("=")?;
            let body = p.expr()?;
            let table = if warp { &mut g.warps } else { &mut g.fns };
            if table.insert(name.clone(), Rc::new(Def { args, defaults, body })).is_some() {
                return Err(format!("line {line}: '{name}' is defined twice"));
            }
        }
    }
    Ok(g)
}

/// One expression on its own, for `--set name=value`.
pub fn expression(source: &str) -> Res<Expr> {
    read_expression(tokens(source)?)
}

fn read_expression(toks: Vec<(Tok, usize)>) -> Res<Expr> {
    let mut p = Parser { toks, at: 0, depth: 0 };
    let x = p.expr()?;
    match p.peek() {
        Tok::End => Ok(x),
        t => Err(format!("didn't expect {} here", t.show())),
    }
}

pub fn unit(u: &str) -> Option<(f64, Dim)> {
    Some(match u {
        "" => (1.0, PLAIN),
        "m" => (1.0, LENGTH),
        "cm" => (0.01, LENGTH),
        "mm" => (0.001, LENGTH),
        "ft" => (0.3048, LENGTH),
        "in" => (0.0254, LENGTH),
        "deg" => (std::f64::consts::PI / 180.0, ANGLE),
        "rad" => (1.0, ANGLE),
        "turn" | "turns" => (std::f64::consts::TAU, ANGLE),
        "s" => (1.0, PLAIN),
        _ => return None,
    })
}

impl Parser {
    /// One line that may also stand in a loop: let, show, part, for or @.
    fn item(&mut self) -> Res<Option<Item>> {
        let line = self.line();
        Ok(Some(if let Tok::Raw(text) = self.peek().clone() {
            self.at += 1;
            Item::Raw(lists::bits(&text, line)?, line)
        } else if self.word("let") {
            let name = self.name()?;
            self.need("=")?;
            Item::Let(name, self.expr()?)
        } else if self.word("show") {
            Item::Show(self.expr()?)
        } else if self.word("print") {
            let name = self.name()?;
            self.need("=")?;
            Item::Print(name, self.expr()?, line)
        } else if self.word("for") {
            self.for_lines(line)?
        } else if self.word("part") {
            let name = self.part_name()?;
            let pivot = if self.word("at") {
                if self.sym("(") { self.args(Vec::new())? } else { vec![self.binary(1)?] }
            } else {
                Vec::new()
            };
            let parent = if self.word("on") { Some(self.part_name()?) } else { None };
            let joint = self.joint()?;
            self.need("=")?;
            let body = self.expr()?;
            Item::Part { name, pivot, parent, joint, body, line }
        } else {
            return Ok(None);
        }))
    }
    fn peek(&self) -> &Tok {
        &self.toks[self.at].0
    }
    fn line(&self) -> usize {
        self.toks[self.at].1
    }
    fn sym(&mut self, s: &str) -> bool {
        let hit = matches!(self.peek(), Tok::Sym(x) if *x == s);
        self.at += hit as usize;
        hit
    }
    fn word(&mut self, s: &str) -> bool {
        let hit = matches!(self.peek(), Tok::Name(x) if x == s);
        self.at += hit as usize;
        hit
    }
    fn need(&mut self, s: &str) -> Res<()> {
        if self.sym(s) {
            return Ok(());
        }
        Err(format!(
            "line {}: expected '{s}' but found {}",
            self.line(),
            self.peek().show()
        ))
    }
    fn name(&mut self) -> Res<String> {
        if let Tok::Name(x) = self.peek().clone() {
            self.at += 1;
            return Ok(x);
        }
        Err(format!(
            "line {}: expected a name but found {}",
            self.line(),
            self.peek().show()
        ))
    }
    fn comma(&mut self) -> Res<()> {
        if self.sym(",") || matches!(self.peek(), Tok::Sym(")")) {
            return Ok(());
        }
        if matches!(self.peek(), Tok::Sym("=")) {
            let name = match self.at.checked_sub(1).map(|i| &self.toks[i].0) {
                Some(Tok::Name(n)) => n.clone(),
                _ => "name".into(),
            };
            return Err(format!("line {}: to give a value by name use a colon, `{name}: value`, not `=`", self.line()));
        }
        Err(format!(
            "line {}: missing ',' or ')' before {}",
            self.line(),
            self.peek().show()
        ))
    }
    fn args(&mut self, mut a: Vec<Expr>) -> Res<Vec<Expr>> {
        while !self.sym(")") {
            a.push(self.value()?);
            self.comma()?;
        }
        Ok(a)
    }

    /// `{ shape shape let a = .. shape }`: the shapes inside a blend.
    fn group(&mut self) -> Res<Expr> {
        let line = self.line();
        self.need("{")?;
        let (mut lets, mut items) = (Vec::new(), Vec::new());
        while !self.sym("}") {
            if self.word("let") {
                let name = self.name()?;
                self.need("=")?;
                lets.push((name, self.expr()?));
            } else {
                items.push(self.expr()?);
            }
        }
        let all = Expr { kind: Kind::Call("all of".into(), items), line };
        Ok(Expr { kind: Kind::Block(lets, all.into()), line })
    }

    fn expr(&mut self) -> Res<Expr> {
        self.nested(|p| p.expr_inner())
    }

    fn nested<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(format!(
                "line {}: expression nesting exceeds limit ({MAX_PARSE_DEPTH})",
                self.line()
            ));
        }
        self.depth += 1;
        let out = f(self);
        self.depth -= 1;
        out
    }

    fn expr_inner(&mut self) -> Res<Expr> {
        let line = self.line();
        if self.word("if") {
            let test = self.expr()?;
            if !self.word("then") {
                return Err(format!("line {line}: 'if' needs a 'then'"));
            }
            let yes = self.expr()?;
            if !self.word("else") {
                return Err(format!("line {line}: 'if' needs an 'else'"));
            }
            let no = self.expr()?;
            let kind = Kind::If(test.into(), yes.into(), no.into());
            return Ok(Expr { kind, line });
        }
        if self.word("for") {
            let name = self.name()?;
            if !self.word("in") {
                return Err(format!("line {line}: 'for' needs 'in'"));
            }
            let from = self.binary(1)?;
            let to = if self.sym("..") { Some(self.binary(1)?) } else { None };
            self.need(":")?;
            let body = self.expr()?;
            let Some(to) = to else {
                return Ok(Expr { kind: Kind::Each(name, from.into(), body.into()), line });
            };
            let kind = Kind::For(name, from.into(), to.into(), body.into());
            return Ok(Expr { kind, line });
        }
        let left = self.logic(0)?;
        self.steps(left)
    }

    /// The `|> step` chain after a value.
    fn steps(&mut self, mut left: Expr) -> Res<Expr> {
        while self.sym("|>") {
            let line = self.line();
            let name = self.name()?;
            let args = if self.sym("(") {
                self.call(&name, vec![left])?
            } else {
                vec![left]
            };
            left = Expr {
                kind: Kind::Call(name, args),
                line,
            };
        }
        Ok(left)
    }

    /// `or`, then `and`, then `not`, all looser than the number operators.
    fn logic(&mut self, level: usize) -> Res<Expr> {
        let Some(op) = ["or", "and"].get(level) else {
            let line = self.line();
            if self.word("not") {
                let kind = Kind::Call("not".into(), vec![self.nested(|p| p.logic(2))?]);
                return Ok(Expr { kind, line });
            }
            return self.binary(0);
        };
        let mut left = self.logic(level + 1)?;
        loop {
            let line = self.line();
            if !self.word(op) {
                return Ok(left);
            }
            let right = self.logic(level + 1)?;
            left = Expr {
                kind: Kind::Bin(op, left.into(), right.into()),
                line,
            };
        }
    }

    fn binary(&mut self, level: usize) -> Res<Expr> {
        const LEVELS: [&[&str]; 3] = [
            &["==", "<=", ">=", "<", ">"],
            &["+", "-"],
            &["*", "/", "%"],
        ];
        let Some(ops) = LEVELS.get(level) else {
            return self.unary();
        };
        let mut left = self.binary(level + 1)?;
        'more: loop {
            let line = self.line();
            for op in *ops {
                if self.sym(op) {
                    let right = self.binary(level + 1)?;
                    left = Expr {
                        kind: Kind::Bin(op, left.into(), right.into()),
                        line,
                    };
                    continue 'more;
                }
            }
            return Ok(left);
        }
    }

    fn unary(&mut self) -> Res<Expr> {
        let line = self.line();
        if self.sym("-") {
            return Ok(Expr {
                kind: Kind::Neg(self.nested(|p| p.unary())?.into()),
                line,
            });
        }
        let mut x = self.single()?;
        while self.sym(PICK) {
            let at = self.expr()?;
            self.need("]")?;
            x = Expr { kind: Kind::At(x.into(), at.into()), line };
        }
        Ok(x)
    }

    fn single(&mut self) -> Res<Expr> {
        let line = self.line();
        if self.sym("(") {
            let x = self.expr()?;
            self.need(")")?;
            return Ok(x);
        }
        if self.sym("{") {
            let mut lets = Vec::new();
            while self.word("let") {
                let name = self.name()?;
                self.need("=")?;
                lets.push((name, self.expr()?));
            }
            let last = self.expr()?;
            self.need("}")?;
            return Ok(Expr {
                kind: Kind::Block(lets, last.into()),
                line,
            });
        }
        if self.sym("[") {
            return Ok(Expr { kind: self.list()?, line });
        }
        let t = self.peek().clone();
        let kind = match t {
            Tok::Num(n, u) => {
                self.at += 1;
                let (k, d) = unit(&u).ok_or(format!(
                    "line {line}: unknown unit '{u}' (use m, cm, mm, ft, in, deg, rad, turn, s)"
                ))?;
                Kind::Num(n * k, d)
            }
            Tok::Text(s) => {
                self.at += 1;
                lists::text(s, line)?
            }
            Tok::Name(n) => {
                self.at += 1;
                // a bracket on the next line starts something new
                if self.line() == line && self.sym("(") {
                    {
                        let mut args = self.call(&n, Vec::new())?;
                        if n == "blend" && *self.peek() == Tok::Sym("{") {
                            args.push(self.group()?);
                        }
                        Kind::Call(n, args)
                    }
                } else {
                    Kind::Name(n)
                }
            }
            t => return Err(format!("line {line}: didn't expect {} here", t.show())),
        };
        Ok(Expr { kind, line })
    }
}

#[cfg(test)]
mod depth_tests {
    use super::*;

    #[test]
    fn deeply_nested_expressions_return_error_instead_of_stack_overflow() {
        let parens = format!("{}1{}", "(".repeat(256), ")".repeat(256));
        let err = expression(&parens).unwrap_err();
        assert!(err.contains("nesting"), "expected nesting error, got: {err}");

        let negs = format!("{}1", "-".repeat(256));
        assert!(expression(&negs).is_err());

        let nots = format!("{}true", "not ".repeat(256));
        assert!(expression(&nots).is_err());

        let ok = format!("{}1{}", "(".repeat(32), ")".repeat(32));
        assert!(expression(&ok).is_ok());
    }

    #[test]
    fn scientific_notation_parses_with_and_without_units() {
        let expr = expression("1e-2").expect("1e-2 must parse");
        assert!(matches!(expr.kind, Kind::Num(v, PLAIN) if (v - 0.01).abs() < 1e-12));

        let expr = expression("2.5E+3mm").expect("2.5E+3mm must parse");
        assert!(matches!(expr.kind, Kind::Num(v, LENGTH) if (v - 2.5).abs() < 1e-12));

        let expr = expression("3e2").expect("3e2 must parse");
        assert!(matches!(expr.kind, Kind::Num(v, PLAIN) if (v - 300.0).abs() < 1e-12));

        let overflow = expression("1e400").expect_err("1e400 must fail");
        assert!(overflow.contains("too large") || overflow.contains("bad number"), "got: {overflow}");

        let bad_unit = expression("1em").expect_err("1em is not scientific notation");
        assert!(bad_unit.contains("unknown unit 'em'"), "got: {bad_unit}");
    }
}
