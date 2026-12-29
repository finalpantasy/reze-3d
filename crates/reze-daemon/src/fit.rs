//! Fit named .rz dimensions to registered pictures on CPU. Neither the
//! camera nor any parameter outside the allowlist is an optimization variable.

mod mesh;
mod parameters;
mod search;
mod spec;

use parameters::{Model, Parameter};
use rayon::prelude::*;
use reze_eyes::fit::{Mesh, Score, View};
use search::{Reading, Solution};
use serde_json::{json, Value};
use spec::{Args, Picture, Spec};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

pub use spec::HELP;

pub fn cmd(args: &[String]) -> i32 {
    match run(args) {
        Err(e) => {
            eprintln!("fit: {e}");
            1
        }
        Ok(v) if args.iter().any(|s| s == "--json") => {
            println!("{v}");
            0
        }
        Ok(v) => {
            println!(
                "{} of {} evaluations. Saved {}",
                v["evaluations"], v["budget"], v["variant"]
            );
            for p in v["parameters"].as_array().unwrap() {
                println!(
                    "  {} = {}{} ({})",
                    p["name"].as_str().unwrap(),
                    p["value"],
                    p["unit"].as_str().unwrap(),
                    p["uncertainty"].as_str().unwrap()
                );
            }
            for w in v["warnings"].as_array().unwrap() {
                println!("{}", w.as_str().unwrap());
            }
            println!("Measurements and overlays in {}", v["summary"]);
            0
        }
    }
}

struct Snapshot {
    mesh: Mesh,
    scores: Vec<Score>,
    warnings: usize,
    loss: f64,
}

#[derive(Default)]
struct History {
    initial: Option<Rc<Snapshot>>,
    best: Option<Rc<Snapshot>>,
    attempted: usize,
    built: usize,
    reused: usize,
    checks: usize,
}

/// A view that cannot agree with the others should not dominate the fit.
/// Use a Cauchy loss on each view as a whole. Keep the raw scores for the report.
fn combine(scores: &[Score], weights: &[f64]) -> Result<Reading, String> {
    let mut r = Reading::default();
    for (s, &w) in scores.iter().zip(weights) {
        if let Some(guide) = &s.coarse {
            let residuals = r.coarse.get_or_insert_with(Vec::new);
            let first = residuals.len();
            residuals.extend(guide.iter().map(|x| x * w.sqrt()));
            r.blocks.push(first..residuals.len());
        }
        let (loss, importance) = if scores.len() >= 3 {
            search::robust(s.loss)
        } else {
            (s.loss, 1.)
        };
        r.loss += w * loss;
        r.fine.extend(s.residuals.iter().map(|x| x * w.sqrt()));
        r.weights.resize(r.fine.len(), importance);
    }
    if !r.loss.is_finite() {
        return Err("non-finite visual error. Check camera scale and model units".into());
    }
    Ok(r)
}

fn values(parameters: &[Parameter], start: &[f64], x: &[f64]) -> Vec<f64> {
    parameters
        .iter()
        .zip(x)
        .zip(start)
        .map(|((p, &u), &initial)| {
            let span = p.max - p.min;
            if u == (initial - p.min) / span {
                initial
            } else if u == 0. {
                p.min
            } else if u == 1. {
                p.max
            } else {
                // Keep the script editable. Round to at most one millionth
                // of the allowed span, before building and scoring this value.
                let raw = p.min + u * span;
                let digits = 6 - span.log10().floor() as i32;
                let rounded = if (0..=15).contains(&digits) {
                    let scale = 10_f64.powi(digits);
                    (raw * scale).round() / scale
                } else {
                    raw
                };
                rounded.clamp(p.min, p.max)
            }
        })
        .collect()
}

fn optimize(spec: &Spec, model: &mut Model, views: &[View]) -> Result<(Solution, History), String> {
    let total = spec.views.iter().map(|p| p.weight).sum::<f64>();
    if !total.is_finite() {
        return Err("sum of view weights is too large".into());
    }
    let weights: Vec<_> = spec.views.iter().map(|p| p.weight / total).collect();
    let start: Vec<_> = spec
        .parameters
        .iter()
        .zip(model.start())
        .map(|(p, &v)| (v - p.min) / (p.max - p.min))
        .collect();
    let mut history = History::default();
    let initial = model.start().to_vec();
    let to_units = |x: &[f64]| values(&spec.parameters, &initial, x);
    let solution = search::minimize(&start, spec.budget, to_units, |dims, coarse, cutoff| {
        history.attempted += 1;
        let (store, made) = model.build(dims)?;
        let (built, reused) = store.shape_counts();
        history.built += built;
        history.reused += reused;
        let mesh = mesh::geometry(store)?;
        let scores = views
            .par_iter()
            .map(|v| v.score(&mesh, coarse))
            .collect::<Result<Vec<_>, String>>()?;
        let reading = combine(&scores, &weights)?;
        if reading.loss < cutoff {
            history.checks += 1;
            let warnings = parameters::check(store, &made)?;
            let snapshot = Rc::new(Snapshot {
                mesh,
                scores,
                warnings,
                loss: reading.loss,
            });
            if history.attempted == 1 {
                history.initial = Some(snapshot.clone());
            }
            history.best = Some(snapshot);
        }
        Ok(reading)
    })?;
    Ok((solution, history))
}

fn score_json(s: &Score) -> Value {
    json!({"loss":s.loss, "iou":s.iou, "landmark_px":s.landmark_px, "proportion_error":s.proportion_error})
}

fn fresh(path: &Path) -> Result<(), String> {
    reze_files::check(path).map_err(|e| e.to_string())?;
    if path.symlink_metadata().is_ok() {
        return Err(format!("{} already exists. Choose a new output path", path.display()));
    }
    Ok(())
}

/// Stage all reports before publishing. A bad final landmark or a failed
/// PNG encode must not leave an apparently successful earlier view behind.
#[derive(Default)]
struct Outputs(Vec<(PathBuf, reze_files::Out)>);

impl Outputs {
    fn stage(&mut self, path: &Path) -> Result<&Path, String> {
        fresh(path)?;
        let file = reze_files::Out::new(path).map_err(|e| e.to_string())?;
        self.0.push((path.to_owned(), file));
        Ok(self.0.last().unwrap().1.path())
    }

    fn write(&mut self, path: &Path, bytes: impl AsRef<[u8]>) -> Result<(), String> {
        std::fs::write(self.stage(path)?, bytes).map_err(|e| format!("cannot save {}: {e}", path.display()))
    }

    fn publish(self) -> Result<(), String> {
        // An editor may have created one of these files while other
        // views were being encoded. Check the entire set again first.
        for (path, _) in &self.0 {
            fresh(path)?;
        }
        // Out::done renames over an existing file. Link the adjacent staged
        // file instead so publication atomically fails if the name was taken
        // after preflight. Out drops the temporary name in either case.
        for (path, file) in self.0 {
            std::fs::hard_link(file.path(), &path)
                .or_else(|err| {
                    if err.kind() == std::io::ErrorKind::AlreadyExists {
                        return Err(err);
                    }
                    // Some removable and network volumes lack hard links.
                    // Keep the same no-replace guarantee on those volumes.
                    let mut source = std::fs::File::open(file.path())?;
                    let mut out = std::fs::File::create_new(&path)?;
                    std::io::copy(&mut source, &mut out).map(|_| ())
                })
                .map_err(|e| format!("cannot publish {}: {e}", path.display()))?;
        }
        Ok(())
    }
}

fn report_views(
    pictures: &[Picture],
    views: &[View],
    history: &History,
    out: &Path,
    outputs: &mut Outputs,
    held: bool,
) -> Result<Vec<Value>, String> {
    let mut reports = Vec::new();
    let best = history.best.as_ref().unwrap();
    for (i, (p, view)) in pictures.iter().zip(views).enumerate() {
        let metrics = |s: &Snapshot| {
            if held {
                view.score(&s.mesh, false).map(|v| score_json(&v))
            } else {
                Ok(score_json(&s.scores[i]))
            }
        };
        let prefix = if held { "holdout-" } else { "" };
        let overlay = format!("{prefix}overlay-{}.png", i + 1);
        let before_overlay = format!("{prefix}before-{}.png", i + 1);
        let before = history.initial.as_deref().map(metrics).transpose()?;
        let after = metrics(best)?;
        if let Some(first) = &history.initial {
            view.overlay(&first.mesh)?
                .save(outputs.stage(&out.join(&before_overlay))?)?;
        }
        view.overlay(&best.mesh)?.save(outputs.stage(&out.join(&overlay))?)?;
        reports.push(json!({
            "image":p.image, "size":view.size(), "weight":p.weight, "before":before, "after":after,
            "overlay":overlay, "before_overlay":before.is_some().then_some(before_overlay)
        }));
    }
    Ok(reports)
}

pub fn run(args: &[String]) -> Result<Value, String> {
    // Local use files can be read again on every build. A later candidate
    // or the editable text must not silently use a different model.
    reze_files::start_log();
    let result = prepare(args);
    let files = reze_files::take_log();
    let (report, outputs) = result?;
    if !reze_files::unchanged(&files) {
        return Err("an input changed during the fit. Run again with stable references and model files".into());
    }
    outputs.publish()?;
    Ok(report)
}

fn prepare(args: &[String]) -> Result<(Value, Outputs), String> {
    let started = Instant::now();
    let args = Args::parse(args)?;
    let spec = Spec::read(&args)?;
    let dir = args.spec.parent().unwrap_or(Path::new("."));
    let mut model = Model::new(&args.model, &spec.parameters, &spec.fixed)?;
    let mut warnings = Vec::new();
    let views = spec
        .views
        .iter()
        .map(|p| p.load(dir, &mut warnings))
        .collect::<Result<Vec<_>, _>>()?;
    let summary = args.out.join("summary.json");
    let overrides_path = args.out.join("overrides.json");
    fresh(&args.save)?;
    fresh(&summary)?;
    fresh(&overrides_path)?;

    let (solution, history) = optimize(&spec, &mut model, &views)?;
    let dims = &solution.values;
    let overrides = model.overrides(dims)?.into_iter().collect::<BTreeMap<_, _>>();
    let variant = model
        .variant(dims, &args.save)
        .map_err(|e| format!("{e}. Try --save-as beside the source for relative imports"))?;

    // Holdout pixels, masks, landmarks and camera files are first read here.
    // Neither the optimizer nor its uncertainty analysis can see them.
    let holdout = spec
        .holdout
        .iter()
        .map(|p| p.load(dir, &mut warnings))
        .collect::<Result<Vec<_>, _>>()?;
    let best = history.best.as_ref().unwrap();
    if history.initial.is_none() {
        warnings.push("The starting candidate was invalid. Before measurements are unavailable.".into());
    }
    if best.warnings > 0 {
        warnings.push(format!(
            "Geometry check reported {} warnings. Run reze check on the saved variant for details.",
            best.warnings
        ));
    }
    if spec.budget > 1 && spec.budget < spec.parameters.len() + 2 && spec.parameters.len() > 1 {
        warnings.push(format!(
            "Some dimensions were tried together. Allow at least {} evaluations for a separate probe of each and a joint step.",
            spec.parameters.len() + 2
        ));
    }
    for ((picture, view), score) in spec.views.iter().zip(&views).zip(&best.scores) {
        if score.loss.sqrt() > 0.012 || score.iou < 0.95 {
            warnings.push(format!(
                "{} still differs substantially. Check for inconsistent references, occlusion or a wrong camera.",
                picture.image.display()
            ));
        }
        let (w, h) = view.size();
        let limit = (0.005 * (w as f64).hypot(h as f64)).max(2.);
        if let Some(px) = score.landmark_px.filter(|&px| px > limit) {
            warnings.push(format!(
                "{} has a landmark RMS error of {px:.1} px. Check the marks, camera and part locations across views.",
                picture.image.display()
            ));
        }
    }
    let parameters: Vec<_> = spec
        .parameters
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let uncertainty = solution.uncertainty[i];
            let reason = match uncertainty {
                "unobserved" => Some("The fitted views show no measurable change. Add another angle or a landmark."),
                "ambiguous" => Some("Other dimensions cause nearly the same change. Fix one or add another view."),
                "weak" => Some("Only a small change is visible across its allowed range. Check scale and resolution."),
                "untested" => Some("No independent probe succeeded. Check constraints or increase the budget."),
                _ => None,
            };
            if let Some(reason) = reason {
                warnings.push(format!("{} is {uncertainty}. {reason}", p.name));
            }
            if dims[i] == p.min || dims[i] == p.max {
                warnings.push(format!("{} reached a bound.", p.name));
            }
            json!({"name":p.name,"unit":p.unit,"min":p.min,"max":p.max,
               "start":model.start()[i],"value":dims[i],"uncertainty":uncertainty})
        })
        .collect();

    std::fs::create_dir_all(&args.out).map_err(|e| format!("{}: {e}", args.out.display()))?;
    let mut outputs = Outputs::default();
    outputs.write(&args.save, variant)?;
    outputs.write(&overrides_path, json!(overrides).to_string())?;
    let views = report_views(&spec.views, &views, &history, &args.out, &mut outputs, false)?;
    let holdout = report_views(&spec.holdout, &holdout, &history, &args.out, &mut outputs, true)?;
    let bytes = crate::bench::peak_bytes();
    let report = json!({
        "variant":args.save, "summary":summary, "overrides":overrides,
        "parameters":parameters, "fixed":spec.fixed, "budget":spec.budget,
        "evaluations":solution.evaluations, "invalid":solution.invalid, "loss":solution.loss,
        "initial_loss":history.initial.as_ref().map(|s|s.loss),
        "checks":history.checks, "shapes_built":history.built, "shapes_reused":history.reused,
        "views":views, "holdout":holdout, "warnings":warnings,
        "elapsed_ms":started.elapsed().as_secs_f64() * 1000., "peak_bytes":(bytes != 0).then_some(bytes),
    });
    outputs.write(&summary, report.to_string())?;
    Ok((report, outputs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_cannot_replace_a_file_created_after_the_last_check() {
        let dir = std::env::temp_dir().join(format!("reze-fit-publish-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("best.rz");
        let mut files = Outputs::default();
        // Both entries pass the same preflight. The first publication then
        // plays the role of another writer winning the race for this name.
        files.write(&target, "first").unwrap();
        files.write(&target, "second").unwrap();
        files.write(&dir.join("summary.json"), "summary").unwrap();
        let error = files.publish().unwrap_err();
        assert!(error.contains("best.rz"), "{error}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "first");
        std::fs::remove_file(target).unwrap();
        // No summary or staging files are left behind.
        std::fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn preserve_a_file_created_while_preparing_other_outputs() {
        let dir = std::env::temp_dir().join(format!("reze-fit-output-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let early = dir.join("best.rz");
        let late = dir.join("summary.json");
        let mut files = Outputs::default();
        files.write(&early, "candidate").unwrap();
        files.write(&late, "summary").unwrap();
        std::fs::write(&late, "new work").unwrap();
        assert!(files.publish().is_err());
        assert!(!early.exists());
        assert_eq!(std::fs::read_to_string(&late).unwrap(), "new work");
        std::fs::remove_file(late).unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
