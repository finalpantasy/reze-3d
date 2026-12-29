//! Neutral judge: everything is read from the .glb file and the task's rule file.

pub mod checks;
pub mod mesh;
pub mod model;
pub mod sheet;
pub mod spec;
mod xlines;
mod xscene;

pub use checks::{Fail, Report};

/// Judge one file's bytes against a task.
pub fn judge(glb: &[u8], task: &spec::Spec) -> Report {
    if let Some(report) = checks::invalid_task_report(task) {
        return report;
    }
    match model::load(glb) {
        Ok(m) => checks::run(&checks::Ctx::new(&m, task)),
        Err(e) => {
            let mut r = Report::default();
            r.fail("C1", e, "a loadable glTF 2.0 binary", "file");
            r
        }
    }
}
