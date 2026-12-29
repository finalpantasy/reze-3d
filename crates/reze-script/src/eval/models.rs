//! `model("lantern.glb")`: a finished model placed whole, and its scattered copies.

use reze_types::MeshData;

use super::*;

/// Places tried for each copy before `scatter` says the ground is full.
const TRIES: usize = 60;

impl Run {
    pub(super) fn model_shape(&mut self, v: &[Val]) -> Res<Val> {
        let [Val::Text(file)] = v else {
            return Err("write it as model(\"lantern.glb\")".into());
        };
        let dir = self.files[self.here].dir().ok_or("model: built-in parts can't use files")?;
        let path = dir.join(file);
        let path = std::path::absolute(&path).unwrap_or(path);
        std::fs::metadata(&path).map_err(|e| {
            format!("model: cannot open '{}': {e}; the path is relative to the script file", path.display())
        })?;
        let called: String = path.file_stem().map_or_else(String::new, |s| s.to_string_lossy().into_owned())
            .chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        reze_files::used(&path);
        let glb = match path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
            Some("glb") => path,
            Some("rz") => {
                let build = crate::MODEL_BUILDER.get().ok_or("model: a .rz can't be built here; name its .glb")?;
                build(&path).map_err(|e| format!("model '{file}': {e}"))?
            }
            _ => return Err(format!("model: '{file}' has to be a .glb or a .rz; for others: reze convert IN -o OUT.glb, or import(..)")),
        };
        let stamp = reze_io::stamp(&glb, Default::default()).map_err(|e| format!("model: {e}"))?;
        let path = glb.to_string_lossy();
        // the recipe is only built when the script asks about the shape
        let recipe = json!({"op": "file", "path": path, "stamp": stamp});
        let what = json!({"model": path, "called": called, "asked": file, "line": self.line});
        Ok(Val::Shape(vec![Piece { extra: Some(what.into()), ..Piece::new(recipe, [0.0; 3], [0.0; 3]) }].into()))
    }

    /// `scatter` for models: on faces that look up, by the same seeds, and clear of each other.
    pub(super) fn scatter_models(&mut self, s: &Shape, v: &[Val]) -> Res<Val> {
        const USE: &str = "write it as model |> scatter(surface, count, seed, smallest, largest, tilt)";
        let Some(Val::Shape(on)) = v.first() else { return Err(USE.into()) };
        let num = |i: usize, want: Dim, or: f64| match v.get(i) {
            None | Some(Val::Unset) => Ok(or),
            Some(Val::Num(n, d)) if *d == want || *n == 0.0 => Ok(*n),
            _ => Err(USE.to_string()),
        };
        let (count, seed, small) = (num(1, PLAIN, 0.0)?, num(2, PLAIN, 1.0)?, num(3, PLAIN, 1.0)?);
        let (large, tilt) = (num(4, PLAIN, small)?, num(5, ANGLE, 0.0)?);
        if count < 1.0 || count.fract() != 0.0 || count * s.len() as f64 > 100_000.0 || seed < 0.0 || seed.fract() != 0.0 {
            return Err("scatter: the count is a whole number from 1 to 100000 and the seed a whole number".into());
        }
        let mut ground = MeshData::default();
        self.ask.meshes(on, |t| {
            let n = (t[1] - t[0]).cross(t[2] - t[0]);
            if n.y > 0.7 * n.length() {
                let k = ground.positions.len() as u32;
                ground.positions.extend(t.map(|p| p.to_array().map(|x| x as f32)));
                ground.indices.push([k, k + 1, k + 2]);
            }
        })?;
        if ground.indices.is_empty() {
            return Err("scatter: no face of that surface looks up, so nothing can stand on it".into());
        }
        let spots = reze_geom::modify::Spots::new(&ground, seed as u32, [small, large], tilt).map_err(|e| e.message)?;
        // the circle on the ground that the model needs when it turns
        let b = self.ask.bounds(s)?;
        let reach = b.lo[0].abs().max(b.hi[0].abs()).hypot(b.lo[2].abs().max(b.hi[2].abs()));
        let count = count as usize;
        let mut stand: Vec<(glam::DVec3, f64)> = Vec::new();
        let mut out = Vec::new();
        for i in 0..count * TRIES {
            if stand.len() == count {
                break;
            }
            let (p, q, size) = spots.at(i);
            let r = reach * size;
            if stand.iter().any(|(o, l)| (o.x - p.x).hypot(o.z - p.z) < l + r) {
                continue;
            }
            stand.push((p, r));
            let m = glam::DMat3::from_quat(q) * size;
            let (x, y, z) = (m.x_axis, m.y_axis, m.z_axis);
            let m = [x.x, y.x, z.x, p.x, x.y, y.y, z.y, p.y, x.z, y.z, z.z, p.z];
            out.extend(s.iter().map(|piece| piece.moved(&m)));
        }
        if stand.len() < count {
            self.note(format!("scatter: there was room for {} of {count} copies", stand.len()));
        }
        Ok(Val::Shape(out.into()))
    }
}
