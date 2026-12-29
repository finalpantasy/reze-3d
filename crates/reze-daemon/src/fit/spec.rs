//! The spec is the complete allowlist. Picture, mask and report paths are
//! resolved beside it, even when the command runs in a different directory.

use super::parameters::{Fixed, Parameter};
use reze_eyes::fit::{Landmark, View};
use serde::Deserialize;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub const HELP: &str = "Fit named dimensions of an editable model to fixed cameras. CPU only.
--spec FILE   JSON with parameters, views and optional fixed measurements, budget and holdout
--budget N    maximum candidate builds, including failures (overrides the spec, default 64)
-o DIR        save best.rz, overrides.json, summary.json and overlays here
--save-as RZ  put the editable variant here instead, e.g. beside a relative import
--json        print the complete summary on one line
Use camera reports from compare or measure-ref --origin. See docs/fit.md for the JSON format.";

pub struct Args {
    pub model: PathBuf,
    pub spec: PathBuf,
    pub out: PathBuf,
    pub save: PathBuf,
    pub budget: Option<usize>,
}

impl Args {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let (mut model, mut spec, mut out, mut save, mut budget) = (None, None, None, None, None);
        let mut args = args.iter();
        while let Some(a) = args.next() {
            let mut next = || args.next().ok_or_else(|| format!("{a} needs a value"));
            match a.as_str() {
                "--spec" if spec.is_none() => spec = Some(PathBuf::from(next()?)),
                "-o" | "--out" if out.is_none() => out = Some(PathBuf::from(next()?)),
                "--save-as" if save.is_none() => save = Some(PathBuf::from(next()?)),
                "--budget" if budget.is_none() => {
                    budget = Some(next()?.parse().map_err(|_| "--budget needs a positive integer")?);
                }
                "--json" => (),
                _ if a.starts_with('-') => return Err(format!("unknown or repeated fit option: {a}")),
                _ if model.is_none() => model = Some(PathBuf::from(a)),
                _ => return Err("fit takes one .rz model".into()),
            }
        }
        let out = out.ok_or("fit needs -o DIR")?;
        let save = save.unwrap_or_else(|| out.join("best.rz"));
        if !save.extension().is_some_and(|s| s.eq_ignore_ascii_case("rz")) {
            return Err("--save-as needs a new .rz filename".into());
        }
        Ok(Self {
            model: model.ok_or("fit needs a model.rz")?,
            spec: spec.ok_or("fit needs --spec FILE.json")?,
            out,
            save,
            budget,
        })
    }
}

fn json_file(path: &Path) -> Result<Value, String> {
    reze_files::used(path);
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    reze_types::imported::parse_unique_json(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub parameters: Vec<Parameter>,
    #[serde(default)]
    pub fixed: Vec<Fixed>,
    #[serde(default = "default_budget")]
    pub budget: usize,
    pub views: Vec<Picture>,
    #[serde(default)]
    pub holdout: Vec<Picture>,
}

fn default_budget() -> usize {
    64
}

impl Spec {
    pub fn read(args: &Args) -> Result<Self, String> {
        let mut spec: Self =
            serde_json::from_value(json_file(&args.spec)?).map_err(|e| format!("{}: {e}", args.spec.display()))?;
        if let Some(n) = args.budget {
            spec.budget = n;
        }
        if spec.budget == 0 {
            return Err("fit needs a positive evaluation budget".into());
        }
        if spec.views.is_empty() {
            return Err("provide at least one fitting view with an image and a fixed camera".into());
        }
        Ok(spec)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Picture {
    pub image: PathBuf,
    camera: Value,
    mask: Option<PathBuf>,
    ignore: Option<PathBuf>,
    #[serde(default = "one")]
    pub weight: f64,
    #[serde(default)]
    landmarks: Vec<Mark>,
}

fn one() -> f64 {
    1.
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mark {
    part: String,
    #[serde(default = "center")]
    at: [f32; 3],
    pixel: [f32; 2],
}

fn center() -> [f32; 3] {
    [0.5; 3]
}

impl Picture {
    pub fn load(&self, dir: &Path, warnings: &mut Vec<String>) -> Result<View, String> {
        if !self.weight.is_finite() || self.weight <= 0. {
            return Err(format!("{} needs a positive weight", self.image.display()));
        }
        let report;
        let camera = if let Some(file) = self.camera.as_str() {
            report = json_file(&dir.join(file))?;
            &report
        } else {
            &self.camera
        };
        if camera["camera_sure"] == "weak" {
            warnings.push(format!(
                "{} uses a weak camera. Its calibration affects every fitted dimension.",
                self.image.display()
            ));
        }
        let mask = self.mask.as_ref().map(|p| dir.join(p));
        let ignore = self.ignore.as_ref().map(|p| dir.join(p));
        let marks = self
            .landmarks
            .iter()
            .map(|m| Landmark {
                part: m.part.clone(),
                at: m.at,
                pixel: m.pixel,
            })
            .collect();
        View::load(
            &dir.join(&self.image),
            camera,
            mask.as_deref(),
            ignore.as_deref(),
            marks,
        )
        .map_err(|e| format!("{}: {e}", self.image.display()))
    }
}
