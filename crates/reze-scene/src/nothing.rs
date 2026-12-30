//! Shapes that a cut takes away whole. A script builds without them and says so; a script of which
//! nothing at all is left is a mistake. `make`, the pictures, `ship` and the MCP server share this.
use reze_protocol::Response;
use serde_json::Value;
use std::collections::HashSet;

use crate::SceneStore;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Kind {
    Mesh,
    Texture,
    Material,
}

/// What a field speaks of, if it names something that can be left out.
fn kind(key: &str) -> Option<Kind> {
    match key {
        "mesh_id" | "mesh" => Some(Kind::Mesh),
        "texture_id" | "base_texture_id" => Some(Kind::Texture),
        "material_id" | "material_override" => Some(Kind::Material),
        _ => None,
    }
}

/// What a command makes.
fn makes(c: &Value) -> Option<(Kind, &str)> {
    let (kind, key) = match c["op"].as_str()? {
        "create_mesh" => (Kind::Mesh, "id"),
        "create_material" => (Kind::Material, "id"),
        "create_texture" => (Kind::Texture, "id"),
        "bake_mesh_textures" => (Kind::Texture, "out_texture_id"),
        _ => return None,
    };
    Some((kind, c[key].as_str()?))
}

/// What came out as nothing, and what was to be made from it.
#[derive(Default)]
struct Gone(HashSet<(Kind, String)>);

impl Gone {
    fn has(&self, key: &str, v: &Value) -> bool {
        kind(key).zip(v.as_str()).is_some_and(|(k, id)| self.0.contains(&(k, id.to_string())))
    }

    /// The command without what is gone. A node stays, bare, since others may hang on it. None if
    /// nothing is left to do.
    fn without(&mut self, command: &Value) -> Option<Value> {
        let mut c = command.clone();
        if let (Some("batch"), Some(ops)) = (command["op"].as_str(), command["ops"].as_array()) {
            let ops: Vec<Value> = ops.iter().filter_map(|c| self.without(c)).collect();
            if ops.is_empty() {
                return None;
            }
            c["ops"] = ops.into();
            return Some(c);
        }
        let o = c.as_object_mut()?;
        if !o.iter().any(|(k, v)| self.has(k, v)) {
            // made anew under the same name
            if let Some((k, id)) = makes(command) {
                self.0.remove(&(k, id.to_string()));
            }
            return Some(c);
        }
        if command["op"] == "create_node" {
            o.retain(|k, v| !self.has(k, v));
            return Some(c);
        }
        if let Some((k, id)) = makes(command) {
            self.0.insert((k, id.to_string()));
        }
        None
    }
}

/// Does this command, or one inside it, give something to see?
fn draws(command: &Value) -> bool {
    let op = command["op"].as_str().unwrap_or_default();
    op == "create_mesh" || op == "load_glb" || !command["light"].is_null() || command["ops"].as_array().is_some_and(|ops| ops.iter().any(draws))
}

/// How a run went.
#[derive(Default, Debug)]
pub struct Done {
    /// Remarks, each with the number of its command.
    pub said: Vec<(usize, String)>,
    /// The commands that ran, if any had to be left out or changed.
    pub instead: Option<Vec<String>>,
}

/// Runs the commands of a script; `lines` are the same commands as text. A shape of which its cuts
/// leave nothing is left out, with all that was to be made from it. An error gives the number of
/// the command.
pub fn run(
    store: &mut SceneStore,
    commands: &[Value],
    lines: &[String],
    apply: impl FnMut(&mut SceneStore, &str) -> Response,
) -> Result<Done, (usize, String)> {
    run_beside(store, commands, lines, false, apply)
}

/// [`run`]; with `more`, finished models are put in afterwards, so no shapes of its own is no mistake.
pub fn run_beside(
    store: &mut SceneStore,
    commands: &[Value],
    lines: &[String],
    more: bool,
    mut apply: impl FnMut(&mut SceneStore, &str) -> Response,
) -> Result<Done, (usize, String)> {
    let mut gone = Gone::default();
    let mut first = None;
    let mut done = Done::default();
    let mut inputs = crate::tex_handler::TextureInputs::script();
    let nothing_left = |store: &SceneStore, first: Option<usize>| match first {
        Some(i) if !more && store.state.nodes.values().all(|n| n.mesh_id.is_none()) => {
            Err((i, "nothing is left of the whole model: its cuts take every shape away, so no file is written".to_string()))
        }
        _ => Ok(()),
    };
    for (i, (command, line)) in commands.iter().zip(lines).enumerate() {
        let changed = match first {
            None => None,
            Some(_) => match gone.without(command) {
                None => continue,
                Some(c) => (c != *command).then(|| c.to_string()),
            },
        };
        if command["op"] == "export_glb" {
            nothing_left(store, first)?;
        }
        let line = changed.as_ref().unwrap_or(line);
        std::mem::swap(&mut store.texture_inputs, &mut inputs);
        let r = apply(store, line);
        std::mem::swap(&mut store.texture_inputs, &mut inputs);
        if !r.ok {
            let why = r.message.unwrap_or_else(|| "unknown error".into());
            match command["id"].as_str() {
                Some(id) if command["op"] == "create_mesh" && reze_geom::csg::is_nothing(&why) => {
                    // the mesh name is short; the material says which look went
                    let look = command["material_id"].as_str().map(|m| format!(" ({m})")).unwrap_or_default();
                    gone.0.insert((Kind::Mesh, id.to_string()));
                    first = first.or(Some(i));
                    done.said.push((i, format!("CutWarning: nothing is left of {id}{look} after its cuts, so it is left out")));
                    if done.instead.is_none() {
                        done.instead = Some(lines[..i].to_vec());
                    }
                    continue;
                }
                _ => return Err((i, why)),
            }
        }
        done.said.extend(r.warnings.into_iter().map(|w| (i, w)));
        if let Some(ran) = &mut done.instead {
            ran.push(line.clone());
        }
    }
    nothing_left(store, first)?;
    // shapes that share no room are gone before they become commands
    if let Some(last) = commands.len().checked_sub(1).filter(|_| !more && !commands.iter().any(draws)) {
        return Err((last, "the model is empty, so no file is written: nothing is shown, or common() was asked of shapes that don't share any room".to_string()));
    }
    Ok(done)
}
