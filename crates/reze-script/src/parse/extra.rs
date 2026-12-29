//! Named arguments, `use` and `change`.

use super::{Expr, Item, Kind, Parser, Res, Tok};

/// Stands for the shape a `change` step works on.
pub const IT: &str = "it";

impl Parser {
    /// One argument: a value, or `name: value`.
    pub(super) fn value(&mut self) -> Res<Expr> {
        let line = self.line();
        if let Tok::Name(name) = self.peek().clone() {
            if matches!(self.toks.get(self.at + 1), Some((Tok::Sym(":"), _))) {
                self.at += 2;
                let kind = Kind::Named(name, self.expr()?.into());
                return Ok(Expr { kind, line });
            }
        }
        self.expr()
    }

    /// The arguments of a call. In `change(shape, "pattern", paint(..))` the steps get the shape
    /// they work on put in front, as after `|>`.
    pub(super) fn call(&mut self, name: &str, given: Vec<Expr>) -> Res<Vec<Expr>> {
        if name != "change" {
            return self.args(given);
        }
        let mut a = given;
        while !self.sym(")") {
            let x = if a.len() < 2 { self.value()? } else { self.step()? };
            a.push(x);
            self.comma()?;
        }
        Ok(a)
    }

    fn step(&mut self) -> Res<Expr> {
        match self.peek() {
            Tok::Name(n) if ![IT, "if", "for"].contains(&n.as_str()) => {
                // read `paint(..)` as if it said `it |> paint(..)`
                let line = self.line();
                self.toks.insert(self.at, (Tok::Sym("|>"), line));
                self.steps(Expr { kind: Kind::Name(IT.into()), line })
            }
            _ => self.expr(),
        }
    }

    pub(super) fn change(&mut self, line: usize) -> Res<Item> {
        let pattern = self.text("change needs a name pattern in quotes: change \"wheel_*\" |> paint(..)")?;
        if *self.peek() != Tok::Sym("|>") {
            return Err(format!("line {line}: change \"{pattern}\" needs a step: |> paint(..)"));
        }
        let it = Expr { kind: Kind::Name(IT.into()), line };
        Ok(Item::Change(pattern, self.steps(it)?, line))
    }

    pub(super) fn import(&mut self, line: usize) -> Res<Item> {
        let path = self.text("use needs a file in quotes: use \"wheel.rz\", or use \"parts\"")?;
        let mut set = Vec::new();
        if self.sym("(") {
            for x in self.args(Vec::new())? {
                match x.kind {
                    Kind::Named(name, v) => set.push((name, *v)),
                    _ => {
                        return Err(format!(
                            "line {line}: name the settings: use \"{path}\" (radius: 40cm)"
                        ))
                    }
                }
            }
        }
        let alias = if self.word("as") { Some(self.name()?) } else { None };
        Ok(Item::Use(path, set, alias, line))
    }

    fn text(&mut self, usage: &str) -> Res<String> {
        if let Tok::Text(s) = self.peek().clone() {
            self.at += 1;
            return Ok(s);
        }
        Err(format!("line {}: {usage}", self.line()))
    }
}
