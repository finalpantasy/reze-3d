//! Lists, loops over statements, settings, and `$(value)` inside texts and @ lines.

use super::{tokens, Expr, Item, Kind, Parser, Res, Tok};

/// A stretch of text, or a value to put there.
#[derive(Clone, Debug)]
pub enum Bit {
    Text(String),
    Value(Expr),
}

/// `[` straight after a name, `)` or `]` picks from a list; anywhere else it starts one.
pub const PICK: &str = "[ ";

pub fn picks(before: &[u8], last: Option<&Tok>) -> bool {
    let touching = before.last().is_some_and(|c| c.is_ascii_alphanumeric() || b"_)]".contains(c));
    let keyword = matches!(last, Some(Tok::Name(n)) if ["then", "else", "in", "show"].contains(&n.as_str()));
    touching && !keyword
}

/// Splits a text at its `$( )` places.
pub fn bits(s: &str, line: usize) -> Res<Vec<Bit>> {
    let (mut out, mut rest) = (Vec::new(), s);
    while let Some(i) = rest.find("$(") {
        let (mut depth, mut quoted, mut end) = (0, false, None);
        for (k, c) in rest[i + 1..].char_indices() {
            match c {
                '"' => quoted = !quoted,
                '(' if !quoted => depth += 1,
                ')' if !quoted => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                end = Some(i + 1 + k);
                break;
            }
        }
        let end = end.ok_or(format!("line {line}: $( is missing its ')'"))?;
        let mut p = Parser { toks: tokens(&rest[i + 2..end])?, at: 0, depth: 0 };
        // the text sits on one line of the script
        p.toks.iter_mut().for_each(|t| t.1 = line);
        out.push(Bit::Text(rest[..i].into()));
        out.push(Bit::Value(p.expr()?));
        if *p.peek() != Tok::End {
            return Err(format!("line {line}: didn't expect {} inside $( )", p.peek().show()));
        }
        rest = &rest[end + 1..];
    }
    out.push(Bit::Text(rest.into()));
    Ok(out)
}

pub fn text(s: String, line: usize) -> Res<Kind> {
    Ok(if s.contains("$(") { Kind::Fill(bits(&s, line)?) } else { Kind::Text(s) })
}

impl Parser {
    /// The name of a part: a word, or a text that may hold `$(i)`.
    pub(super) fn part_name(&mut self) -> Res<Vec<Bit>> {
        if let Tok::Text(s) = self.peek().clone() {
            let line = self.line();
            self.at += 1;
            return bits(&s, line);
        }
        Ok(vec![Bit::Text(self.name()?)])
    }

    /// The name of a setting line, which has a value straight after it.
    pub(super) fn setting(&mut self) -> Option<String> {
        const SETTINGS: [&str; 3] = ["detail", "max_edge", "max_triangles"];
        match self.peek() {
            Tok::Name(n) if SETTINGS.contains(&n.as_str()) => self.name().ok(),
            _ => None,
        }
    }

    /// `[a, b, ...]`, after the bracket.
    pub(super) fn list(&mut self) -> Res<Kind> {
        let mut v = Vec::new();
        while !self.sym("]") {
            v.push(self.expr()?);
            if !self.sym(",") && !matches!(self.peek(), Tok::Sym("]")) {
                return Err(format!("line {}: missing ',' or ']' before {}", self.line(), self.peek().show()));
            }
        }
        Ok(match <[Expr; 3]>::try_from(v) {
            Ok(p) => Kind::Point(p.into()),
            Err(v) => Kind::List(v),
        })
    }

    /// `for i in 0..3: part ...` or `for i in 0..3 { let ... part ... }`, after the `for`.
    pub(super) fn for_lines(&mut self, line: usize) -> Res<Item> {
        let name = self.name()?;
        if !self.word("in") {
            return Err(format!("line {line}: 'for' needs 'in'"));
        }
        let from = self.binary(1)?;
        let to = if self.sym("..") { Some(self.binary(1)?) } else { None };
        let mut items = Vec::new();
        let block = if self.sym(":") { self.sym("{") } else { self.need("{").map(|_| true)? };
        loop {
            if block && self.sym("}") {
                break;
            }
            let at = self.line();
            if let Some(i) = self.item()? {
                items.push(i);
            } else if let Some(m) = self.motion_line()? {
                items.push(Item::Motion(m, at));
            } else {
                return Err(format!(
                    "line {at}: a loop on its own line repeats let, show, part, for, @, drive, pin, ram, touch, \
                     socket, track and clip lines, not {}; for a shape write show for i in ..",
                    self.peek().show()
                ));
            }
            if !block {
                break;
            }
        }
        Ok(Item::For { name, from, to, items, line })
    }
}
