//! Unit-checked settings and in-memory candidate builds for `reze fit`.

use reze_scene::SceneStore;
use reze_script::{Compiled, Share};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub name: String,
    pub unit: String,
    pub min: f64,
    pub max: f64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fixed {
    pub name: String,
    pub unit: String,
    pub value: f64,
}

pub struct Model {
    source: String,
    dir: PathBuf,
    parameters: Vec<Parameter>,
    fixed: Vec<(String, String)>,
    start: Vec<f64>,
    store: SceneStore,
    warm_triangles: usize,
}

impl Model {
    pub fn new(path: &Path, parameters: &[Parameter], fixed: &[Fixed]) -> Result<Self, String> {
        if !path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rz")) {
            return Err("fit needs an editable .rz model".into());
        }
        reze_files::used(path);
        let source = std::fs::read_to_string(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new("."));
        Self::prepare(source, dir, parameters, fixed)
    }

    fn prepare(source: String, dir: &Path, parameters: &[Parameter], fixed: &[Fixed]) -> Result<Self, String> {
        if parameters.is_empty() {
            return Err("fit needs at least one parameter to vary".into());
        }
        let requested: Vec<_> = parameters
            .iter()
            .map(|p| (p.name.as_str(), p.unit.as_str()))
            .chain(fixed.iter().map(|p| (p.name.as_str(), p.unit.as_str())))
            .collect();
        let mut start = reze_script::fit_values(&source, &requested)?;
        start.truncate(parameters.len());
        for (x, p) in start.iter_mut().zip(parameters) {
            if !(p.max - p.min).is_finite() || p.min >= p.max {
                return Err(format!("'{}' needs finite bounds with min < max", p.name));
            }
            *x = x.clamp(p.min, p.max);
        }
        let mut constants = Vec::with_capacity(fixed.len());
        for p in fixed {
            if !p.value.is_finite() {
                return Err(format!("'{}' needs a finite value", p.name));
            }
            constants.push((p.name.clone(), format!("{}{}", p.value, p.unit)));
        }
        Ok(Self {
            source,
            dir: dir.into(),
            parameters: parameters.to_vec(),
            fixed: constants,
            start,
            store: SceneStore::new(),
            warm_triangles: 0,
        })
    }

    /// Starting point in the units and order chosen by the user.
    pub fn start(&self) -> &[f64] {
        &self.start
    }

    /// The same `(name, value)` settings as `vary` and `make --set`. Fixed settings
    /// have no coordinate, so an optimizer cannot accidentally move them.
    pub fn overrides(&self, values: &[f64]) -> Result<Vec<(String, String)>, String> {
        if values.len() != self.parameters.len() {
            return Err("wrong number of fit parameters".into());
        }
        let mut settings = Vec::with_capacity(values.len() + self.fixed.len());
        for (&x, p) in values.iter().zip(&self.parameters) {
            if !(p.min..=p.max).contains(&x) {
                return Err(format!("'{}' is outside its bounds", p.name));
            }
            settings.push((p.name.clone(), format!("{x}{}", p.unit)));
        }
        settings.extend_from_slice(&self.fixed);
        Ok(settings)
    }

    pub fn build(&mut self, values: &[f64]) -> Result<(&SceneStore, Compiled), String> {
        let settings = self.overrides(values)?;
        // Keep unchanged geometry, never nodes or transforms from the previous
        // candidate. Recycle even below keep_warm's recipe limit for dense models.
        let mut next = SceneStore::new();
        // Each trial is disposable. No command log or history is needed.
        next.record_op_log = false;
        next.undo_ring.set_max_len(1);
        if self.warm_triangles >= 1_000_000 {
            self.warm_triangles = 0;
            next.keep_warm(None);
        } else {
            next.keep_warm(Some(&mut self.store));
        }
        let (store, made) = crate::make::built_with(&self.source, &settings, &self.dir, true, next, false)?;
        self.store = store;
        let triangles = self.store.stats().total_triangles;
        self.warm_triangles = self.warm_triangles.saturating_add(triangles);
        if triangles == 0 {
            return Err("the candidate has no visible geometry".into());
        }
        if let Some(limit) = made.max_triangles.filter(|&limit| triangles > limit) {
            return Err(format!(
                "the candidate has {triangles} triangles, over max_triangles {limit}"
            ));
        }
        if let Some(report) = reze_mcp::expect::report(&self.source, &self.store).filter(|r| r.failed > 0) {
            return Err(report.text);
        }
        Ok((&self.store, made))
    }

    /// Use `vary --pick`'s checked rewrite. It needs the original commands,
    /// before fitting max_triangles or substituting inexpensive textures.
    pub fn variant(&self, values: &[f64], save: &Path) -> Result<String, String> {
        let settings = self.overrides(values)?;
        let given = (&settings[..], self.dir.as_path(), (Share::Off, false, false));
        reze_script::fit_variant(&self.source, given, save)
    }
}

/// Run the ordinary geometry and motion checks before accepting a new best.
/// A score alone cannot tell whether a joint moved clear of its parent.
pub fn check(store: &SceneStore, made: &Compiled) -> Result<usize, String> {
    let plain = crate::check::plain(store, made.motion.as_ref())?;
    let report = reze_check::check(&plain, &Default::default())?;
    if let Some(error) = report.findings.iter().find(|f| !f.warning) {
        return Err(error.text());
    }
    if let Some(skipped) = report.skipped.first() {
        return Err(format!("candidate check incomplete: {skipped}"));
    }
    Ok(report.findings.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn width() -> Parameter {
        Parameter {
            name: "width".into(),
            unit: "cm".into(),
            min: 25.0,
            max: 80.0,
        }
    }

    fn known() -> Fixed {
        Fixed {
            name: "depth".into(),
            unit: "mm".into(),
            value: 510.0,
        }
    }

    fn model(source: &str) -> Model {
        Model::prepare(source.into(), Path::new("."), &[width()], &[known()]).unwrap()
    }

    const MODEL: &str = concat!(
        "# café: preserve comments and formatting\r\n",
        "let width = 1m # wider than allowed\r\n",
        "let depth = 70cm let h = depth / 2\r\n",
        "# expect body: size z 510mm\r\n",
        "show box(width, h, depth)\r\n"
    );

    #[test]
    fn same_settings_on_disk_and_in_memory() {
        let model = model(MODEL);
        assert_eq!(model.start(), [80.0]);
        let changes = model.overrides(&[48.25]).unwrap();
        assert_eq!(
            changes,
            [("width".into(), "48.25cm".into()), ("depth".into(), "510mm".into())]
        );
        let variant = model.variant(&[48.25], Path::new("variant.rz")).unwrap();
        assert_eq!(variant, MODEL.replace("1m #", "48.25cm #").replace("70cm", "510mm"));
        assert_eq!(
            reze_script::compile(MODEL, &changes).unwrap(),
            reze_script::compile(&variant, &[]).unwrap()
        );
        assert_eq!(model.source, MODEL);
        for value in [25.0, 80.0] {
            assert_eq!(model.overrides(&[value]).unwrap()[1].1, "510mm");
        }
        for value in [24.9, 80.1, f64::NAN, f64::INFINITY] {
            assert!(model.overrides(&[value]).is_err());
        }
        assert!(model.overrides(&[50.0, 20.0]).is_err());
        assert!(model.overrides(&[]).is_err());
    }

    #[test]
    fn malformed_domains_and_contradictory_settings_fail_before_building() {
        let rejected = |free: &[Parameter], constants: &[Fixed]| {
            Model::prepare(MODEL.into(), Path::new("."), free, constants).is_err()
        };
        assert!(rejected(&[], &[known()]));
        assert!(rejected(&[width(), width()], &[]));
        assert!(rejected(&[width()], &[known(), known()]));
        assert!(rejected(
            &[width()],
            &[Fixed {
                name: "width".into(),
                ..known()
            }]
        ));
        assert!(rejected(
            &[width()],
            &[Fixed {
                unit: "deg".into(),
                ..known()
            }]
        ));
        assert!(rejected(
            &[width()],
            &[Fixed {
                value: f64::NAN,
                ..known()
            }]
        ));
        for (min, max) in [(1.0, 1.0), (2.0, 1.0), (0.0, f64::INFINITY), (-f64::MAX, f64::MAX)] {
            assert!(rejected(&[Parameter { min, max, ..width() }], &[]));
        }
        assert!(serde_json::from_str::<Parameter>(r#"{"name":"a","unit":"m","min":0,"max":1,"fixed":true}"#).is_err());
        assert!(serde_json::from_str::<Fixed>(r#"{"name":"a","unit":"m","value":1,"min":0}"#).is_err());
    }

    #[test]
    fn reuses_static_shapes_and_rejects_model_specific_failures() {
        let source =
            format!("{MODEL}part foot = box(20cm, h, depth) |> move(0m, -h, 0m)\n# expect body: size x 50cm +-2cm");
        let mut model = model(&source);
        let failure = model.build(&[60.0]).err().unwrap();
        assert!(failure.contains("expect body: size x"), "{failure}");
        let (store, made) = model.build(&[50.0]).unwrap();
        let (new, reused) = store.shape_counts();
        assert!(new > 0 && reused > 0, "built {new}, reused {reused}");
        assert_eq!(check(store, &made).unwrap(), 0);
        let (store, _) = model.build(&[50.0]).unwrap();
        assert_eq!(store.shape_counts().0, 0, "same shapes were built twice");
        assert!(store.shape_counts().1 > 0);
    }

    #[test]
    fn atlas_and_expensive_texture_work_remain_in_the_editable_script() {
        let source = r##"let width = 50cm
let depth = 1m
atlas(2048, 1, 256)
show box(width,1m,depth) |> paint("#287875",0.42) |> coat(in_ball(0m,0m,0.5m,0.2m),wear(0.7)) |> res(2048)"##;
        let mut model = model(source);
        let (store, made) = model.build(&[43.0]).unwrap();
        assert_eq!(made.plan["atlas"]["size"], 2048);
        assert!(made.commands.iter().all(|c| c["op"] != "bake_mesh_textures"));
        assert!(!store.state.textures.is_empty());
        assert!(store.state.textures.values().all(|(_, texture, _)| texture.size == 64));
        check(store, &made).unwrap();
        assert_eq!(
            model.variant(&[43.0], Path::new("variant.rz")).unwrap(),
            source.replace("50cm", "43cm").replace("1m\natlas", "510mm\natlas")
        );
    }

    #[test]
    fn visual_matches_still_have_to_pass_motion_and_triangle_checks() {
        let source = format!("{MODEL}part arm at (0m,0m,0m) on body spin x = cylinder(3cm,1m) |> rotate_z(-90deg)");
        let mut colliding = model(&source);
        let (store, made) = colliding.build(&[50.0]).unwrap();
        let failure = check(store, &made).unwrap_err();
        assert!(failure.contains("crossing"), "{failure}");

        let mut over = model(&format!("max_triangles 1\n{MODEL}"));
        let failure = over.build(&[50.0]).err().unwrap();
        assert!(failure.contains("max_triangles"), "{failure}");
    }

    #[test]
    fn relative_files_stay_relative_and_search_never_writes_them() {
        let dir = std::env::temp_dir().join(format!("reze-fit-params-{}", std::process::id()));
        let script = dir.join("model.rz");
        let part = dir.join("piece.rz");
        let save = dir.join("variant.rz");
        let other = dir.join("other");
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(&other).unwrap();
        let source = "let width = 50cm\nuse \"piece\" (w: width)\nshow piece";
        let side_effect = dir.join("unwanted.json");
        let component = format!(
            "let w = 1m\nshow box(w,1m,1m)\n@ {}",
            serde_json::json!({"op":"save_scene", "path":side_effect})
        );
        std::fs::write(&script, source).unwrap();
        std::fs::write(&part, &component).unwrap();
        let mut model = Model::new(&script, &[width()], &[]).unwrap();
        model.build(&[40.0]).unwrap();
        assert_eq!(model.variant(&[40.0], &save).unwrap(), source.replace("50cm", "40cm"));
        assert!(model.variant(&[40.0], &other.join("model.rz")).is_err());
        assert!(model.variant(&[40.0], &part).is_err());
        assert!(!side_effect.exists());
        assert!(!save.exists());
        assert_eq!(std::fs::read_to_string(script).unwrap(), source);
        assert_eq!(std::fs::read_to_string(part).unwrap(), component);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
