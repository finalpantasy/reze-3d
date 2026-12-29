//! Which script line made what, so an error of the engine can name it.

use serde_json::{Map, Value};

/// The key that carries the line until the commands are handed out.
pub const LINE: &str = "~line";
/// The same for a line inside a file the script uses: "line 4 of file.rz".
pub const FROM: &str = "~from";

/// Vertex and triangle counts used only while planning a file import.
pub(crate) const MESH_COUNTS: &str = "~mesh_counts";

/// Takes the marks out; gives the line of the command itself.
pub fn strip(command: &mut Value) -> usize {
    fn clean(m: &mut Map<String, Value>) -> Option<Value> {
        let line = m.remove(LINE);
        m.remove(FROM);
        m.remove(MESH_COUNTS);
        m.values_mut().for_each(walk);
        line
    }
    fn walk(v: &mut Value) {
        match v {
            Value::Object(m) => {
                clean(m);
            }
            Value::Array(a) => a.iter_mut().filter(|v| v.is_object() || v.is_array()).for_each(walk),
            _ => {}
        }
    }
    let line = command.as_object_mut().and_then(clean);
    line.and_then(|l| l.as_u64()).unwrap_or(0) as usize
}

/// A recipe as text without the places inside other files, which make no difference to it.
pub fn unfiled(recipe: &Value) -> String {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.remove(FROM);
                m.values_mut().for_each(walk);
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    let text = recipe.to_string();
    if !text.contains(FROM) {
        return text;
    }
    let mut v = recipe.clone();
    walk(&mut v);
    v.to_string()
}

/// Where a step was written.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    /// The line of the script; 0 when nobody knows.
    pub line: usize,
    /// The line in a file the script uses, in words.
    pub from: Option<String>,
}

impl Place {
    /// The place of recipe `v`, which lies inside one written here.
    fn within(&self, v: &Value) -> Place {
        let from = v[FROM].as_str().map(String::from);
        match v[LINE].as_u64() {
            Some(line) => Place { line: line as usize, from },
            None => Place { line: self.line, from: from.or_else(|| self.from.clone()) },
        }
    }
}

/// The place of the innermost step that fails, and what is wrong there. `fails` builds one recipe.
pub fn fault(recipe: &Value, fails: &dyn Fn(&Value) -> Option<String>) -> Option<(Place, String)> {
    let mut why = fails(recipe)?;
    let (mut at, mut place) = (recipe, Place::default());
    loop {
        place = place.within(at);
        let next = steps(at).into_iter().find_map(|s| fails(s).map(|w| (s, w)));
        match next {
            Some((s, w)) => (at, why) = (s, w),
            None => return Some((place, why)),
        }
    }
}

/// The recipes a recipe is made of.
fn steps(v: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    let parts = v.as_object().into_iter().flat_map(|m| m.values());
    for x in parts.flat_map(|v| v.as_array().map_or(std::slice::from_ref(v), Vec::as_slice)) {
        if x["op"].is_string() {
            out.push(x);
        } else if x.is_object() {
            // such as {"shape": RECIPE} of an edit
            out.extend(steps(x));
        }
    }
    out
}

/// Places of the steps that `wanted` picks out, each once.
pub fn made_by(recipe: &Value, wanted: &dyn Fn(&Value) -> bool) -> Vec<Place> {
    fn look(v: &Value, wanted: &dyn Fn(&Value) -> bool, place: &Place, out: &mut Vec<Place>) {
        let place = place.within(v);
        if wanted(v) {
            out.push(place.clone());
        }
        steps(v).into_iter().for_each(|s| look(s, wanted, &place, out));
    }
    let mut out = Vec::new();
    look(recipe, wanted, &Place::default(), &mut out);
    out.sort();
    out.dedup();
    out
}

/// Places of the bevels of this width, in meters.
pub fn bevels(recipe: &Value, width: f64) -> Vec<Place> {
    made_by(recipe, &|v| v["op"] == "bevel" && v["width"].as_f64().is_some_and(|w| (w - width).abs() < 1e-6))
}

/// A recipe as text without the marks, to tell whether two are equal.
pub fn text(recipe: &Value) -> String {
    let mut v = recipe.clone();
    strip(&mut v);
    v.to_string()
}

/// A recipe used as a map key. Keep the original, including its locations
/// for diagnostics, without cloning or formatting a potentially large mesh.
#[derive(Clone, Debug)]
pub(crate) struct Geometry(pub std::rc::Rc<Value>);

fn fields(m: &Map<String, Value>) -> impl Iterator<Item = (&String, &Value)> {
    m.iter().filter(|(k, _)| !matches!(k.as_str(), LINE | FROM | "~mesh_counts"))
}

impl PartialEq for Geometry {
    fn eq(&self, other: &Self) -> bool {
        fn same(a: &Value, b: &Value) -> bool {
            match (a, b) {
                (Value::Object(a), Value::Object(b)) => {
                    let mut right = fields(b);
                    fields(a).all(|(k, v)| right.next().is_some_and(|(l, w)| k == l && same(v, w)))
                        && right.next().is_none()
                }
                (Value::Array(a), Value::Array(b)) => {
                    a.len() == b.len() && a.iter().zip(b).all(|(v, w)| same(v, w))
                }
                _ => a == b,
            }
        }
        std::rc::Rc::ptr_eq(&self.0, &other.0) || same(&self.0, &other.0)
    }
}

impl Eq for Geometry {}

impl std::hash::Hash for Geometry {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        fn visit<H: std::hash::Hasher>(v: &Value, h: &mut H) {
            match v {
                Value::Object(m) => {
                    std::mem::discriminant(v).hash(h);
                    for (k, v) in fields(m) {
                        k.hash(h);
                        visit(v, h);
                    }
                    h.write_u8(0);
                }
                Value::Array(a) => {
                    std::mem::discriminant(v).hash(h);
                    a.len().hash(h);
                    for item in a {
                        visit(item, h);
                    }
                }
                _ => v.hash(h),
            }
        }
        visit(&self.0, state);
    }
}
