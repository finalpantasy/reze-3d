//! `skeleton`, `morph` and `clip` lines.

use super::{Expr, Parser, Res, Tok, PLAIN};
use reze_creature::DeclKind;

pub struct DeclText {
    pub kind: DeclKind,
    pub both: bool,
    pub name: String,
    pub count: Option<Expr>,
    pub on: Option<String>,
    pub points: Vec<[Expr; 3]>,
    pub line: usize,
}

pub struct LayerText {
    pub weight: Option<Expr>,
    pub kind: String,
    pub target: Option<String>,
    pub arms: Option<String>,
    pub ease: Option<String>,
    /// The only bones a played clip moves.
    pub only: Option<String>,
    pub args: Vec<(String, Expr)>,
    pub line: usize,
}

pub enum CreatureItem {
    Skeleton {
        name: String,
        parts: Vec<String>,
        detail: Option<Expr>,
        decls: Vec<DeclText>,
    },
    Morph {
        name: String,
        parts: Vec<String>,
        warp: String,
        args: Vec<Expr>,
    },
    Clip {
        name: String,
        skeleton: Option<String>,
        seconds: Option<Expr>,
        /// It plays one time and may end somewhere else.
        once: bool,
        layers: Vec<LayerText>,
    },
}

impl Parser {
    pub(super) fn creature_item(&mut self) -> Res<Option<CreatureItem>> {
        Ok(Some(if self.word("skeleton") {
            self.skeleton()?
        } else if self.word("morph") {
            let name = self.name()?;
            let parts = self.parts()?;
            self.need("=")?;
            let warp = self.name()?;
            self.need("(")?;
            let args = self.args(Vec::new())?;
            CreatureItem::Morph { name, parts, warp, args }
        } else if !self.keyed_clip() && self.word("clip") {
            self.clip()?
        } else {
            return Ok(None);
        }))
    }

    /// `on a, b`; left out it is the shape from `show`
    fn parts(&mut self) -> Res<Vec<String>> {
        let mut parts = Vec::new();
        if self.word("on") {
            parts.push(self.name()?);
            while self.sym(",") {
                parts.push(self.name()?);
            }
        }
        Ok(parts)
    }

    fn skeleton(&mut self) -> Res<CreatureItem> {
        let name = self.name()?;
        let parts = self.parts()?;
        self.need("{")?;
        let (mut decls, mut detail) = (Vec::new(), None);
        while !self.sym("}") {
            let line = self.line();
            if self.word("detail") {
                detail = Some(self.unary()?);
                continue;
            }
            let both = self.word("both");
            let kind = if self.word("chain") {
                DeclKind::Chain
            } else if self.word("bone") {
                DeclKind::Bone
            } else if self.word("leg") {
                DeclKind::Leg
            } else {
                return Err(format!(
                    "line {line}: a line in a skeleton starts with chain, bone, leg, both or detail, not {}",
                    self.peek().show()
                ));
            };
            let name = self.name()?;
            let count = match self.peek() {
                Tok::Num(..) => Some(self.unary()?),
                Tok::Sym("(") => Some(self.unary()?),
                _ => None,
            };
            let on = if self.word("on") { Some(self.name()?) } else { None };
            self.need("=")?;
            let mut points = Vec::new();
            // points may touch: `[..][..]` picks nothing here
            while self.sym("[") || !points.is_empty() && self.sym(super::PICK) {
                let x = self.expr()?;
                self.need(",")?;
                let y = self.expr()?;
                self.need(",")?;
                let z = self.expr()?;
                self.need("]")?;
                self.sym(",");
                points.push([x, y, z]);
            }
            decls.push(DeclText {
                kind,
                both,
                name,
                count,
                on,
                points,
                line,
            });
        }
        Ok(CreatureItem::Skeleton {
            name,
            parts,
            detail,
            decls,
        })
    }

    fn clip(&mut self) -> Res<CreatureItem> {
        let name = self.name()?;
        let skeleton = if self.word("on") { Some(self.name()?) } else { None };
        let line = self.line();
        let seconds = match self.peek().clone() {
            Tok::Num(n, unit) if unit == "s" || unit == "ms" => {
                self.at += 1;
                let n = if unit == "s" { n } else { n / 1000.0 };
                Some(Expr {
                    kind: super::Kind::Num(n, PLAIN),
                    line,
                })
            }
            Tok::Sym("=") => None,
            _ => Some(self.binary(1)?),
        };
        let once = self.word("once");
        self.need("=")?;
        let mut layers = vec![self.layer()?];
        while self.sym("+") {
            layers.push(self.layer()?);
        }
        if seconds.is_none() && !(layers.len() == 1 && layers[0].kind == "mocap") {
            return Err(format!("line {line}: say how long clip '{name}' lasts, for example clip {name} 1.2s = .."));
        }
        Ok(CreatureItem::Clip {
            name,
            skeleton,
            seconds,
            once,
            layers,
        })
    }

    fn layer(&mut self) -> Res<LayerText> {
        let line = self.line();
        let next = self.toks.get(self.at + 1).map(|t| &t.0);
        let named = matches!((self.peek(), next), (Tok::Name(_), Some(Tok::Sym("("))));
        let weight = if named {
            None
        } else {
            let w = self.unary()?;
            self.need("*")?;
            Some(w)
        };
        let kind = self.name()?;
        self.need("(")?;
        let mut layer = LayerText {
            weight,
            kind,
            target: None,
            arms: None,
            ease: None,
            only: None,
            args: Vec::new(),
            line,
        };
        let mut first = true;
        while !self.sym(")") {
            let line = self.line();
            if first && matches!(self.peek(), Tok::Text(_)) {
                layer.args.push(("file".into(), self.expr()?));
                first = false;
                self.comma()?;
                continue;
            }
            let word = self.name()?;
            if self.sym(":") {
                if word == "arms" {
                    layer.arms = Some(self.name()?);
                } else if word == "ease" {
                    layer.ease = Some(self.name()?);
                } else if word == "only" {
                    layer.only = Some(self.name()?);
                } else if layer.args.iter().any(|a| a.0 == word) {
                    return Err(format!("line {line}: '{word}' is given twice"));
                } else {
                    layer.args.push((word, self.expr()?));
                }
            } else if first {
                layer.target = Some(word);
            } else {
                return Err(format!(
                    "line {line}: after what to move, name every value, for example {}(.., {word}: ..)",
                    layer.kind
                ));
            }
            first = false;
            self.comma()?;
        }
        Ok(layer)
    }
}
