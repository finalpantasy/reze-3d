//! `use "file.rz"`: each file keeps its own names, and calls run where the function was written.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::{at_line, motion, run_file, Env, Out, Piece, Res, Run, Shape, Val, LENGTH, PLAIN};
use crate::parse::{self, Def, Expr, Func, Program};

/// Parts that come with Reze, by the name `use` knows them under.
pub const PARTS: [(&str, &str); 15] = [
    ("parts", include_str!("../../lib/parts.rz")),
    ("hardware", include_str!("../../lib/hardware.rz")),
    ("wheels", include_str!("../../lib/wheels.rz")),
    ("lines", include_str!("../../lib/lines.rz")),
    ("building", include_str!("../../lib/building.rz")),
    ("lamps", include_str!("../../lib/lamps.rz")),
    ("stock", include_str!("../../lib/stock.rz")),
    ("fasteners", include_str!("../../lib/fasteners.rz")),
    ("pipes", include_str!("../../lib/pipes.rz")),
    ("machine", include_str!("../../lib/machine.rz")),
    ("vehicle", include_str!("../../lib/vehicle.rz")),
    ("house", include_str!("../../lib/house.rz")),
    ("masonry", include_str!("../../lib/masonry.rz")),
    ("gears", include_str!("../../lib/gears.rz")),
    ("sheet", include_str!("../../lib/sheet.rz")),
];

pub struct File {
    label: String,
    /// Where files it uses are looked up; None for the built-in parts.
    dir: Option<PathBuf>,
    /// Functions and bends with the file they were written in.
    pub fns: HashMap<String, (usize, Func)>,
    pub bends: HashMap<String, (usize, Func)>,
    // A local declaration may have the same name as a built-in warp.
    own_warps: std::collections::HashSet<String>,
    pub globals: HashMap<String, Val>,
}

fn prelude_warps() -> Res<Rc<HashMap<String, Func>>> {
    thread_local! {
        static PRELUDE: OnceCell<Res<Rc<HashMap<String, Func>>>> = const { OnceCell::new() };
    }
    PRELUDE.with(|cell| {
        cell.get_or_init(|| Ok(Rc::new(parse::program(include_str!("../prelude.rz"))?.warps))).clone()
    })
}

impl File {
    /// What messages call this file.
    pub fn label(&self) -> &str {
        &self.label
    }

    /// Where the files this one names are looked up; None for the built-in parts.
    pub fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub fn new(program: &Program, home: usize, label: String, dir: Option<PathBuf>) -> Res<File> {
        let own = |t: &HashMap<String, Func>| -> HashMap<String, (usize, Func)> {
            t.iter().map(|(k, f)| (k.clone(), (home, f.clone()))).collect()
        };
        let mut bends = own(&*prelude_warps()?);
        bends.extend(own(&program.warps));
        Ok(File {
            label,
            dir,
            fns: own(&program.fns),
            bends,
            own_warps: program.warps.keys().cloned().collect(),
            globals: HashMap::new(),
        })
    }
}

/// What a file gave: its place in the list and everything it shows.
type Loaded = (usize, Shape);

#[derive(Default)]
pub struct Imports {
    done: HashMap<String, Loaded>,
    busy: Vec<String>,
}

fn find(path: &str, dir: Option<&Path>) -> Res<(String, String, Option<PathBuf>)> {
    let plain = path.trim_end_matches(".rz");
    if let Some(dir) = dir {
        for file in [dir.join(path), dir.join(format!("{plain}.rz"))] {
            if !file.is_file() {
                continue;
            }
            reze_files::used(&file);
            let text = std::fs::read_to_string(&file)
                .map_err(|e| format!("can't read \"{path}\": {e}"))?;
            let full = file.canonicalize().unwrap_or_else(|_| file.clone());
            return Ok((full.to_string_lossy().into(), text, Some(file.parent().unwrap_or(dir).into())));
        }
    }
    if let Some((name, text)) = PARTS.iter().find(|p| p.0 == plain) {
        return Ok((format!("built-in {name}"), text.to_string(), None));
    }
    Err(format!(
        "there is no file \"{path}\" next to the script (built in: {})",
        PARTS.map(|p| format!("\"{}\"", p.0)).join(", ")
    ))
}

impl Run {
    pub(super) fn globals(&mut self) -> &mut HashMap<String, Val> {
        &mut self.files[self.here].globals
    }

    pub(super) fn pivot(&mut self, at: &[Expr], line: usize, env: &mut Env) -> Res<[f64; 3]> {
        let mut n = Vec::new();
        for x in at {
            match self.eval(x, env)? {
                Val::Num(x, d) if d == LENGTH || (x == 0.0 && d == PLAIN) => n.push(x),
                Val::Spot(p, LENGTH, _) => n.extend(p),
                Val::Spot([0.0, 0.0, 0.0], ..) => n.extend([0.0; 3]),
                _ => return Err(format!("line {line}: 'at' needs three lengths or a point")),
            }
        }
        match n[..] {
            [] => Ok([0.0; 3]),
            [x, y, z] => Ok([x, y, z]),
            _ => Err(format!("line {line}: 'at' needs three lengths or a point")),
        }
    }

    /// Called on the way into another file: notes made there belong to this line of the script.
    pub(super) fn enter(&mut self, line: usize) {
        if self.here == 0 {
            self.used_on = line;
        }
    }

    /// Runs a file and takes over its functions, its bends and, under one name, what it shows.
    pub(super) fn import(
        &mut self,
        path: &str,
        set: &[(String, Expr)],
        alias: Option<&str>,
        line: usize,
    ) -> Res<()> {
        let fail = |e: String| format!("line {line}: {e}");
        let mut settings = HashMap::new();
        let mut sources = HashMap::<&str, &Expr>::new();
        for (name, x) in set {
            if let Some(first) = sources.insert(name.as_str(), x) {
                return Err(fail(format!(
                    "\"{path}\" has duplicate setting '{name}': first {:?}, then {:?}",
                    first.kind, x.kind
                )));
            }
            settings.insert(name.as_str(), self.eval(x, &mut Vec::new())?);
        }
        let (key, text, dir) = find(path, self.files[self.here].dir.as_deref()).map_err(fail)?;
        let label = path.rsplit(['/', '\\']).next().unwrap_or(path).trim_end_matches(".rz").to_string();
        let seen = self.imports.done.get(&key).filter(|_| set.is_empty()).cloned();
        let (file, shape) = match seen {
            Some(done) => done,
            None => {
                if self.imports.busy.contains(&key) {
                    return Err(fail(format!("\"{path}\" uses itself in a circle")));
                }
                let inside = |e: String| fail(format!("in \"{label}.rz\", {e}"));
                let program = parse::program(&text).map_err(inside)?;
                let file = self.files.len();
                self.files.push(File::new(&program, file, format!("{label}.rz"), dir)?);
                self.imports.busy.push(key.clone());
                self.enter(line);
                let back = std::mem::replace(&mut self.here, file);
                let r = run_file(self, &program, settings);
                self.here = back;
                self.imports.busy.pop();
                let (out, moving) = r.map_err(|e| {
                    // an unknown setting reads as a --set problem inside the file
                    match e.strip_prefix("--set ") {
                        Some(e) => fail(format!("\"{path}\" can't be set that way: {e}")),
                        None => inside(e),
                    }
                })?;
                let shape = together(out, moving, &label);
                if set.is_empty() {
                    self.imports.done.insert(key, (file, shape.clone()));
                }
                (file, shape)
            }
        };
        let named = |n: &String| match alias {
            Some(a) => format!("{a}_{n}"),
            None => n.clone(),
        };
        // the prelude's bends are in every file already
        let empty = HashMap::new();
        let prelude = prelude_warps()?;
        let take = |t: &HashMap<String, (usize, Func)>, base: &HashMap<String, Func>| {
            t.iter()
                .filter(|(k, f)| base.get(*k).is_none_or(|p| !same(p, &f.1)))
                .map(|(k, f)| (named(k), f.clone()))
                .collect::<Vec<_>>()
        };
        let (fns, bends) = {
            let f = &self.files[file];
            (take(&f.fns, &empty), take(&f.bends, &*prelude))
        };
        // What this file defines itself wins over what it takes in, and a user's file wins over the
        // built-in parts whatever the order. The parts still call their own: a call runs in its file.
        let here = self.here;
        let built_in: Vec<bool> = self.files.iter().map(|f| f.dir.is_none()).collect();
        // names two user files both define: the later one is used, and that is said
        let mut twice: Vec<(String, usize, usize)> = Vec::new();
        let mut wins = |k: &str, old: Option<&(usize, Func)>, new: &(usize, Func)| {
            let Some(old) = old else { return true };
            if built_in[new.0] != built_in[old.0] {
                return built_in[old.0];
            }
            if !built_in[new.0] && old.0 != new.0 && !same(&old.1, &new.1) {
                twice.push((k.to_string(), old.0, new.0));
            }
            true
        };
        let mine = &mut self.files[here];
        for (k, f) in fns {
            if mine.fns.get(&k).is_none_or(|old| old.0 != here) && wins(&k, mine.fns.get(&k), &f) {
                mine.fns.insert(k, f);
            }
        }
        for (k, f) in bends {
            if !mine.own_warps.contains(&k) && wins(&k, mine.bends.get(&k), &f) {
                mine.bends.insert(k, f);
            }
        }
        twice.sort();
        for (k, old, new) in twice {
            let (old, new) = (self.files[old].label(), self.files[new].label());
            let text = format!("both {old} and {new} define '{k}', the one from {new} is used; rename one, or write use \"file.rz\" as name");
            self.line = line;
            self.note(text);
        }
        // a function of the script and the shape of a file under one name: both work, but look alike
        let given = alias.unwrap_or(&label);
        if !shape.is_empty() && self.files[here].fns.get(given).is_some_and(|f| f.0 == here) {
            let text = format!("'{given}' is two things: {given} is the shape from \"{path}\", {given}(...) is your function; rename the function, or write use \"{path}\" as other_name");
            self.line = line;
            self.note(text);
        }
        let mine = &mut self.files[here];
        if !shape.is_empty() {
            // under its own name, its parts and clips are called NAME_part
            let shape = match alias {
                Some(a) if shape.iter().any(|p| p.rig.is_some()) => Rc::new(
                    shape
                        .iter()
                        .map(|p| Piece { rig: p.rig.clone().map(|r| motion::Rig { alias: Some(a.into()), ..r }), ..p.clone() })
                        .collect(),
                ),
                _ => shape,
            };
            mine.globals.insert(alias.unwrap_or(&label).to_string(), Val::Shape(shape));
        }
        Ok(())
    }

    /// Calls a script function: fills in names and defaults, and runs it in its own file.
    pub(super) fn call(
        &mut self,
        name: &str,
        home: usize,
        f: &Def,
        v: Vec<Val>,
        named: Vec<(&str, Val)>,
        line: usize,
    ) -> Res<Val> {
        let usage = || {
            let list: Vec<String> = f
                .args
                .iter()
                .zip(&f.defaults)
                .map(|(a, d)| if d.is_some() { format!("[{a}]") } else { a.clone() })
                .collect();
            format!("{name}({})", list.join(", "))
        };
        let fail = |e: String| Err(format!("line {line}: {e}; use {}", usage()));
        if v.len() > f.args.len() {
            let (want, got) = (f.args.len(), v.len());
            return fail(format!("{name} takes {want} values, got {got}"));
        }
        let given = v.len();
        let mut slots: Vec<Option<Val>> = v.into_iter().map(Some).collect();
        slots.resize(f.args.len(), None);
        for (n, x) in named {
            match f.args.iter().position(|a| a == n) {
                Some(i) if slots[i].is_none() => slots[i] = Some(x),
                Some(_) => return fail(format!("{name}: '{n}' is given twice")),
                None => return fail(format!("{name} has no '{n}'")),
            }
        }
        self.enter(line);
        let back = std::mem::replace(&mut self.here, home);
        let r = (|| {
            let mut env: Env = Vec::new();
            for ((a, d), slot) in f.args.iter().zip(&f.defaults).zip(slots) {
                let x = match (slot, d) {
                    (Some(x), _) => x,
                    // a default may use the arguments before it
                    (None, Some(d)) => self.eval(d, &mut env)?,
                    (None, None) => return Err(None),
                };
                env.push((a.clone(), x));
            }
            self.eval(&f.body, &mut env).map_err(Some)
        })();
        self.here = back;
        match r {
            Ok(v) => Ok(v),
            Err(None) => {
                let need = f.defaults.iter().filter(|d| d.is_none()).count();
                fail(format!("{name} takes {} values, got {given}", if need == f.args.len() {
                    need.to_string()
                } else {
                    format!("{need} to {}", f.args.len())
                }))
            }
            Err(Some(e)) if home != back => {
                Err(format!("line {line}: {name} (from {}) failed: {e}", self.files[home].label))
            }
            Err(Some(e)) => Err(called(name, line, at_line(line, e))),
        }
    }
}

/// Adds "who called it" to an error from inside a `fn`: the line it starts with is the innermost.
fn called(name: &str, line: usize, e: String) -> String {
    // a few callers show the way in; a fn that calls itself would add hundreds
    if e.matches(" <- ").count() >= 6 { e } else { format!("{e} <- {name}() called on line {line}") }
}

fn same(a: &Func, b: &Func) -> bool {
    a.args == b.args && a.body.line == b.body.line && format!("{:?}", a.body) == format!("{:?}", b.body)
}

/// All parts of a file as one shape; each piece remembers the name of its part.
fn together(out: Vec<Out>, moving: motion::Motion, label: &str) -> Shape {
    let kit = motion::Kit::new(moving, label);
    let mut all: Vec<Piece> = Vec::new();
    for o in out {
        if let Out::Part { name, pieces, .. } = o {
            let rig = kit.as_ref().and_then(|k| k.rig(&name));
            all.extend(pieces.into_iter().map(|p| {
                let p = if name == "body" { p } else { p.named(&name) };
                Piece { rig: rig.clone(), ..p }
            }));
        }
    }
    Rc::new(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prelude_warps_cached_and_overridable() {
        let first = prelude_warps().unwrap();
        let second = prelude_warps().unwrap();
        assert!(Rc::ptr_eq(&first, &second), "prelude warps must be parsed once and reused");
        for name in ["twist", "taper", "wrap", "lump"] {
            assert!(first.contains_key(name), "missing prelude warp {name}");
        }

        let custom = parse::program("warp twist(k) = [x + k, y, z]\n").unwrap();
        let f_custom = File::new(&custom, 0, "custom.rz".into(), None).unwrap();
        assert!(!same(&f_custom.bends["twist"].1, &first["twist"]));
        assert!(f_custom.own_warps.contains("twist"));

        let f_plain = File::new(&Program::default(), 1, "plain.rz".into(), None).unwrap();
        assert!(same(&f_plain.bends["twist"].1, &first["twist"]));
        assert!(!f_plain.own_warps.contains("twist"));
    }

    #[test]
    fn import_skips_unchanged_prelude_warps_and_keeps_overrides() {
        let dir = std::env::temp_dir().join(format!("reze-files-prelude-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let helper = dir.join("helper.rz");
        std::fs::write(&helper, "warp custom_bend(k) = [x + k, y, z]\nwarp twist(k) = [x + k, y, z]\n").unwrap();
        let main = parse::program("use \"helper.rz\"\nshow box(1m, 1m, 1m)\n").unwrap();
        let mut r = Run {
            files: vec![File::new(&main, 0, "main.rz".into(), Some(dir.clone())).unwrap()],
            here: 0,
            ask: Default::default(),
            imports: Default::default(),
            assets: Default::default(),
            placed: Default::default(),
            looks: Vec::new(),
            depth: 0,
            line: 0,
            used_on: 0,
            in_warp: false,
            fine: super::super::fineness::Fine::starting(None),
            notes: Vec::new(),
            printed: Vec::new(),
            motion: None,
            names: Default::default(),
            loop_iterations_left: super::super::MAX_SCRIPT_LOOP_ITERATIONS,
            bakes: Vec::new(),
            atlas: None,
            missed: Default::default(),
        };
        r.import("helper.rz", &[], None, 1).unwrap();
        let prelude = prelude_warps().unwrap();
        assert!(r.files[0].bends.contains_key("custom_bend"));
        assert!(!same(&r.files[0].bends["twist"].1, &prelude["twist"]));
        assert_eq!(r.files[0].bends["taper"].0, 0, "unchanged prelude warp must stay local");
        assert!(
            r.notes.len() == 1 && r.notes[0].1.contains("twist"),
            "expected only twist conflict note, got: {:?}",
            r.notes
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
