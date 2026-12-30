//! Argument names of the built-in functions, and names given to shapes.

use std::rc::Rc;

use super::{at_line, Env, Out, Piece, Res, Run, Val, PLAIN};
use crate::parse::{Expr, Kind, IT};

/// `name?` may be left out; `name=1` has that value when a later one is given by name.
const OLD: &[(&str, &str)] = &[
    ("box", "w h d pieces=1"),
    ("cylinder", "r h sides?"),
    ("cone", "r1 r2 h sides?"),
    ("sphere", "r sides?"),
    ("torus", "r tube around=48 across?"),
    ("move", "shape x=0 y=0 z=0"),
    ("rotate_x", "shape angle"),
    ("rotate_y", "shape angle"),
    ("rotate_z", "shape angle"),
    ("scale", "shape x=1 y=1 z=1"),
    ("paint", "shape color rough=0.7 metal=0"),
    ("lacquer", "shape color rough=0.35 metal=0"),
    ("powder_coat", "shape color rough?"),
    ("enamel_paint", "shape color rough?"),
    ("gauge_dial", "diameter value=0.65 unit? max_val=100 label?"),
    ("warning_placard", "w h title? subtitle? bg? fg?"),
    ("decal_plate", "w h text? bg? fg?"),
    ("glass", "shape color see=0.35 rough=0.02"),
    ("glow", "shape color strength=3"),
    ("mirror", "shape axis"),
    ("still", "shape"),
    ("import", "file unit? up? rig?"),
    ("model", "file"),
    ("bevel", "shape size steps?"),
    ("texture", "shape kind repeat? color1? color2?"),
    ("texture_uv", "shape kind repeat color1? color2?"),
    ("finish", "shape kind color? rough? metal?"),
    ("scan", "shape name tint? relief?"),
    ("cut", "shape by"),
    ("common", "shape by"),
    ("sin", "angle"),
    ("cos", "angle"),
    ("sqrt", "number"),
    ("rand", "number"),
    ("prism", "depth edge=0 ..."),
    ("hull", "depth edge=0 ..."),
    ("lathe", "sides ..."),
    ("tube", "r bend ..."),
    ("oval", "w h squareness=2"),
    ("outline", "bow ..."),
    ("half", "bow ..."),
    ("airfoil", "code chord"),
    ("crease", "outline"),
    ("skin", "start end ..."),
    ("wing", "code span root tip sweep=0 dihedral=0 twist=0 tip_code?"),
    ("cage", "steps faces sharp ..."),
    ("panel", "body outline gap depth"),
    ("opening", "body outline gap depth"),
    ("shell", "body thickness"),
    ("potted_plant", "height=0.85 seed=1 pot_style?"),
    ("branch_shrub", "height=0.90 spread? seed=1"),
    ("noren_curtain", "wide=1.55 drop=0.68 panels=4 seed=1"),
    ("chochin_lantern", "height=0.52 radius? ribbed=1"),
    ("wooden_bench", "wide=1.50 seat_h=0.44"),
    ("guard_bollard", "height=0.82 color?"),
    ("arch_building", "kind? wide=12 floors=3 seed=42 deep=10"),
    ("arch_block", "count=10 seed=2026"),
    ("kawara_roof", "wide=8.6 deep=7.4 ridge_h=2.35 sori=0.34"),
    ("threaded_rod", "spec length left_hand=0 starts=1 sides=48"),
    ("thread_bolt", "spec length head? head_height? drive? left_hand=0"),
    ("thread_nut", "spec height? left_hand=0"),
    ("relief_sticker", "kind w h text? depth_mm=2.2 color? metal?"),
    ("svg_prism", "svg width depth bevel=0"),
    ("svg_relief", "svg width height depth"),
    ("weight_paint", "shape bone weight where? mode? falloff?"),
    ("weight_smooth", "shape iters=2 strength=0.5 bone? kernel?"),
    ("weight_limit", "shape max_influences=4 min_weight=0.01"),
    ("weight_mirror", "shape side_pairs? from?"),
    ("face_shape", "shape preset strength=1 name?"),
    ("blendshape", "shape name deformed"),
];

const NEW: &[(&str, &str)] = &[
    ("terrain", "wide high deep seed=1 cells=48 pad? x? z? falloff? grass? soil?"),
    ("refuse", "message value?"),
    ("width", "shape"),
    ("height", "shape"),
    ("depth", "shape"),
    ("size", "shape"),
    ("center", "shape"),
    ("min_x", "shape"),
    ("min_y", "shape"),
    ("min_z", "shape"),
    ("max_x", "shape"),
    ("max_y", "shape"),
    ("max_z", "shape"),
    ("spot", "shape x=0.5 y=0.5 z=0.5"),
    ("on", "shape direction from?"),
    ("nearest", "shape to"),
    ("distance", "a b"),
    ("x", "point"),
    ("y", "point"),
    ("z", "point"),
    ("length", "point"),
    ("facing", "point"),
    ("place", "part on at? facing? gap? turn? by?"),
    ("rest_on", "part on gap?"),
    ("slide", "part direction to gap?"),
    ("align", "part to sides inset?"),
    ("stack", "... toward? gap?"),
    ("mount", "part side?"),
    ("aim", "part from to"),
    ("name", "shape name number?"),
    ("pick", "shape pattern"),
    ("without", "shape pattern"),
    ("coil", "r wire h turns sides? strands?"),
    ("strand", "r from to sag?"),
    ("bulb", "color power range?"),
    ("spot_light", "color power angle? range? from? to?"),
    ("sun", "color power from? to?"),
    ("camera", "from to angle? name?"),
    ("min", "a b"),
    ("max", "a b"),
    ("abs", "number"),
    ("floor", "number"),
    ("round", "number"),
    ("atan", "number"),
    ("touches", "a b"),
    ("change", "shape pattern ..."),
    ("mid", "a b share=0.5"),
    ("route", "..."),
    ("rail", "line radius x=0 y=0 from? to?"),
    ("sweep", "line outline from? to?"),
    ("ride", "shape line at base?"),
    ("point_on", "line at x=0 y=0"),
    ("coast", "line from=0 lift? brake? start=0 train=0 roll=0.012 air=0.0004"),
    ("coast_at", "trip t"),
    ("coast_speed", "trip t"),
    ("coast_time", "trip"),
];

pub fn is_new(name: &str) -> bool {
    NEW.iter().any(|s| s.0 == name)
}

/// Puts named values in their places. New functions get every place, `Unset` where nothing was
/// given; the older ones only see what they always saw.
pub fn fill(name: &str, v: Vec<Val>, named: Vec<(&str, Val)>) -> Res<Vec<Val>> {
    // a point counts as its three numbers
    let mut v = v;
    if ["move", "tube", "along", "bend_along"].contains(&name) && v.iter().any(|x| matches!(x, Val::Spot(..))) {
        v = v
            .into_iter()
            .flat_map(|x| match x {
                Val::Spot(p, d, _) => p.map(|n| Val::Num(n, d)).to_vec(),
                x => vec![x],
            })
            .collect();
    }
    let new = is_new(name);
    if named.is_empty() && !new {
        return Ok(v);
    }
    let Some((_, sig)) = OLD.iter().chain(NEW).find(|s| s.0 == name) else {
        // A misspelled word gets the message that suggests the right one.
        return Err(if crate::diag::SIGNATURES.iter().any(|s| s.0 == name) {
            format!("{name} takes its values in order, without names")
        } else {
            format!("I don't know how to '{name}', with or without names")
        });
    };
    let slots: Vec<&str> = sig.split(' ').collect();
    if slots[0] == "..." {
        // a list first, then only names
        let mut out = v;
        for s in &slots[1..] {
            let at = named.iter().position(|n| n.0 == s.trim_end_matches('?'));
            out.push(at.map_or(Val::Unset, |i| named[i].1.clone()));
        }
        return check_names(name, &slots, &named).map(|_| out);
    }
    check_names(name, &slots, &named)?;
    let open = slots.last() == Some(&"...");
    let fixed = slots.len() - open as usize;
    let usage = || {
        let list: Vec<String> = slots
            .iter()
            .map(|s| match s.split(['=', '?']).next() {
                Some(n) if n.len() < s.len() => format!("[{n}]"),
                _ => s.to_string(),
            })
            .collect();
        format!("{name}({})", list.join(", "))
    };
    if v.len() > fixed && !open {
        return Err(format!("{name} takes {fixed} values, got {}; use {}", v.len(), usage()));
    }
    let mut v = v.into_iter();
    let mut out = Vec::new();
    // in a function with a list the names stand for the first values and the list follows
    let mut left: Vec<(&str, Val)> = named;
    for s in &slots[..fixed] {
        let word = s.split(['=', '?']).next().unwrap_or(s);
        if let Some(i) = left.iter().position(|n| n.0 == word) {
            if !open && v.len() > 0 {
                return Err(format!("{name}: '{word}' is given twice; use {}", usage()));
            }
            out.push(left.remove(i).1);
        } else if let Some(x) = v.next() {
            out.push(x);
        } else if let Some((_, d)) = s.split_once('=') {
            out.push(Val::Num(d.parse().unwrap_or(0.0), PLAIN));
        } else if s.ends_with('?') {
            out.push(Val::Unset);
        } else {
            return Err(format!("{name} needs '{word}'; use {}", usage()));
        }
    }
    out.extend(v);
    while !new && matches!(out.last(), Some(Val::Unset)) {
        out.pop();
    }
    Ok(out)
}

fn check_names(name: &str, slots: &[&str], named: &[(&str, Val)]) -> Res<()> {
    let known: Vec<&str> =
        slots.iter().filter(|s| **s != "...").filter_map(|s| s.split(['=', '?']).next()).collect();
    for (i, (n, _)) in named.iter().enumerate() {
        if !known.contains(n) {
            return Err(format!("{name} has no '{n}'; it knows {}", known.join(", ")));
        }
        if named[..i].iter().any(|m| m.0 == *n) {
            return Err(format!("{name}: '{n}' is given twice"));
        }
    }
    Ok(())
}

/// A sweep follows a variable-length list of (radius, height) pairs. Only a
/// named argument can specify it, so a missing coordinate stays an error.
pub(super) fn take_sweep(named: &mut Vec<(&str, Val)>) -> Res<Option<f64>> {
    if named.is_empty() {
        return Ok(None);
    }
    check_names("lathe", &["sides", "angle?"], named)?;
    let Some(i) = named.iter().position(|n| n.0 == "angle") else {
        return Ok(None);
    };
    let Val::Num(a, super::ANGLE) = named.remove(i).1 else {
        return Err("lathe: give angle in deg, rad or turns, as in angle: 120deg".into());
    };
    if !a.is_finite() || a <= 0.0 || a > std::f64::consts::TAU {
        return Err("lathe: angle must be more than 0deg and at most 360deg".into());
    }
    Ok(Some(a))
}

/// The radius a tube ends with, by name only for the same reason.
pub(super) fn take_end(named: &mut Vec<(&str, Val)>) -> Res<Option<f64>> {
    check_names("tube", &["r", "bend", "end?"], named)?;
    let Some(i) = named.iter().position(|n| n.0 == "end") else {
        return Ok(None);
    };
    match named.remove(i).1 {
        Val::Num(r, super::LENGTH) if r.is_finite() && r > 0.0 => Ok(Some(r)),
        Val::Num(_, super::LENGTH) => Err("tube: end must be more than zero".into()),
        _ => Err("tube: end is the radius at the last point, a length such as end: 1cm".into()),
    }
}

/// The same for a bend, whose first value is the shape.
pub fn fill_bend(name: &str, args: &[String], v: Vec<Val>, named: Vec<(&str, Val)>) -> Res<Vec<Val>> {
    if named.is_empty() || v.is_empty() || v.len() > args.len() + 1 {
        return Ok(v); // bend checks for the shape and excess positional values
    }
    let mut out = v;
    out.resize(args.len() + 1, Val::Unset);
    for (key, value) in named {
        let Some(i) = args.iter().position(|a| a == key) else {
            return Err(format!("{name} has no '{key}'; it knows {}", args.join(", ")));
        };
        if !matches!(out[i + 1], Val::Unset) {
            return Err(format!("{name}: '{key}' is given twice"));
        }
        out[i + 1] = value;
    }
    Ok(out)
}

// ---------- names on shapes ----------

/// `*` stands for any text, `?` for one letter; several patterns are split by commas.
pub fn fits(patterns: &str, name: &str) -> bool {
    fn one(pattern: &str, name: &str) -> bool {
        // On a mismatch, let the most recent star consume one more character.
        let (mut p, mut n) = (pattern.chars(), name.chars());
        let mut star = None;
        while !n.as_str().is_empty() {
            match p.next() {
                Some('*') => star = Some((p.clone(), n.clone())),
                Some(c) if c == '?' || n.as_str().starts_with(c) => {
                    n.next();
                }
                _ => {
                    let Some((rest, start)) = &mut star else { return false };
                    if start.next().is_none() {
                        return false;
                    }
                    p = rest.clone();
                    n = start.clone();
                }
            }
        }
        p.all(|c| c == '*')
    }
    patterns.split(',').any(|p| one(p.trim(), name))
}

fn nothing(pattern: &str, names: impl Iterator<Item = String>) -> String {
    let mut all: Vec<String> = names.collect();
    all.sort();
    all.dedup();
    if all.is_empty() {
        return format!("no name fits \"{pattern}\": nothing here has a name yet; give one with |> name(\"wheel\", i)");
    }
    format!("no name fits \"{pattern}\"; the names here are {}", all.join(", "))
}

impl Piece {
    pub fn named(&self, name: &str) -> Piece {
        let mut p = self.clone();
        if !p.names.iter().any(|n| n == name) {
            Rc::make_mut(&mut p.names).push(name.into());
        }
        p
    }
    /// Every name the piece was given, the outermost first: `wheel_nut_0`. A name that the one
    /// around it already says is left out.
    pub(crate) fn label(&self) -> Option<String> {
        let mut all: Vec<&str> = Vec::new();
        for n in self.names.iter().rev() {
            if !all.last().is_some_and(|a| a.starts_with(&format!("{n}_"))) {
                all.push(n);
            }
        }
        (!all.is_empty()).then(|| all.join("_"))
    }
    /// The outermost name that fits.
    fn fits(&self, pattern: &str) -> Option<&String> {
        self.names.iter().rev().find(|n| fits(pattern, n))
    }
}

/// Pieces whose name fits, or the others.
pub fn pick(s: &[Piece], pattern: &str, keep: bool) -> Res<Vec<Piece>> {
    let some: Vec<Piece> =
        s.iter().filter(|p| p.fits(pattern).is_some() == keep).cloned().collect();
    if some.len() == if keep { 0 } else { s.len() } {
        return Err(nothing(pattern, s.iter().flat_map(|p| p.names.to_vec())));
    }
    Ok(some)
}

impl Run {
    /// `change(shape, "pattern", step, ...)`: every named group on its own goes through the steps.
    pub(super) fn change(&mut self, args: &[Expr], env: &mut Env) -> Res<Val> {
        let usage = "change needs (shape, \"name pattern\", step, ...)";
        if args.len() < 3 || args.iter().any(|a| matches!(a.kind, Kind::Named(..))) {
            return Err(usage.into());
        }
        let (Val::Shape(s), Val::Text(pattern)) = (self.eval(&args[0], env)?, self.eval(&args[1], env)?)
        else {
            return Err(usage.into());
        };
        let done = self.change_groups(s.to_vec(), &pattern, None, &args[2..], env)?;
        match done {
            Some(all) => Ok(Val::Shape(all.into())),
            None => Err(nothing(&pattern, s.iter().flat_map(|p| p.names.to_vec()))),
        }
    }

    /// `whole`: the name of the part all pieces belong to. None: no name fits.
    fn change_groups(
        &mut self,
        pieces: Vec<Piece>,
        pattern: &str,
        whole: Option<&str>,
        steps: &[Expr],
        env: &mut Env,
    ) -> Res<Option<Vec<Piece>>> {
        let part = whole.filter(|w| fits(pattern, w));
        let mut groups: Vec<(Option<String>, Vec<Piece>)> = Vec::new();
        for p in pieces {
            let name = part.map(String::from).or_else(|| p.fits(pattern).cloned());
            match groups.iter_mut().find(|g| g.0 == name && (name.is_some() || g.0.is_none())) {
                Some(g) => g.1.push(p),
                None => groups.push((name, vec![p])),
            }
        }
        if groups.iter().all(|g| g.0.is_none()) {
            return Ok(None);
        }
        let mut out = Vec::new();
        for (name, group) in groups {
            let Some(name) = name else {
                out.extend(group);
                continue;
            };
            let mut it = Val::Shape(group.into());
            for step in steps {
                env.push((IT.into(), it));
                let r = self.eval(step, env);
                env.pop();
                it = r?;
                if !matches!(it, Val::Shape(_)) {
                    return Err(at_line(step.line, "a change step must give a shape".into()));
                }
            }
            if let Val::Shape(s) = it {
                out.extend(s.iter().map(|p| if part.is_some() { p.clone() } else { p.named(&name) }));
            }
        }
        Ok(Some(out))
    }

    /// The line `change "pattern" |> step`: works on all parts and names so far.
    pub(super) fn change_all(
        &mut self,
        pattern: &str,
        step: &Expr,
        out: &mut [Out],
        shown: &mut Vec<Piece>,
    ) -> Res<()> {
        let steps = std::slice::from_ref(step);
        let mut hit = false;
        let mut names = Vec::new();
        names.extend(shown.iter().flat_map(|p| p.names.to_vec()));
        if let Some(new) =
            self.change_groups(shown.clone(), pattern, None, steps, &mut Vec::new())?
        {
            *shown = new;
            hit = true;
        }
        for o in out {
            let Out::Part { name, pieces, .. } = o else { continue };
            names.push(name.clone());
            names.extend(pieces.iter().flat_map(|p| p.names.to_vec()));
            if let Some(new) =
                self.change_groups(pieces.clone(), pattern, Some(name), steps, &mut Vec::new())?
            {
                *pieces = new;
                let v = Val::Shape(pieces.clone().into());
                self.globals().insert(name.clone(), v);
                hit = true;
            }
        }
        if hit { Ok(()) } else { Err(nothing(pattern, names.into_iter())) }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_word_is_in_the_help_list() {
        let missing: Vec<&str> = super::OLD
            .iter()
            .map(|w| w.0)
            .filter(|w| !crate::diag::SIGNATURES.iter().any(|s| s.0 == *w))
            .collect();
        assert!(missing.is_empty(), "add these to diag::SIGNATURES: {missing:?}");
    }
}
