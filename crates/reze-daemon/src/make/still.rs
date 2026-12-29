//! Says what a long build is doing, so that a slow line of a script can be told from a hang.
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The first word comes after this long, each next one after twice the time.
const FIRST: Duration = Duration::from_secs(5);

/// Speaks until it is dropped.
pub(super) struct Still {
    last: Arc<Mutex<String>>,
    _end: Sender<()>,
}

impl Still {
    pub(super) fn start() -> Still {
        Still::every(FIRST, |s| eprintln!("{s}"))
    }

    fn every(first: Duration, say: impl Fn(String) + Send + 'static) -> Still {
        reze_script::forget_line();
        let last = Arc::new(Mutex::new(String::new()));
        let (end, ended) = channel();
        let seen = last.clone();
        std::thread::spawn(move || {
            let (start, mut next) = (Instant::now(), first);
            while ended.recv_timeout(next.saturating_sub(start.elapsed())) == Err(RecvTimeoutError::Timeout) {
                let step = seen.lock().map(|s| doing(&s)).unwrap_or_default();
                say(format!("still working after {:.0} s: {step}", start.elapsed().as_secs_f64()));
                next *= 2;
            }
        });
        Still { last, _end: end }
    }

    /// `step` is finished.
    pub(super) fn after(&self, step: &str) {
        if let Ok(mut last) = self.last.lock() {
            *last = step.into();
        }
    }
}

/// What comes after a step of the clock.
fn doing(last: &str) -> String {
    match last {
        "" | "cache" => match reze_script::line_now() {
            0 => "reading the script".into(),
            n => format!("reading the script, at line {n}"),
        },
        "target" => "getting the script's commands ready".into(),
        "read" => "making the shapes and their UVs".into(),
        "shapes" => "baking textures".into(),
        "bakes" => "putting the parts together".into(),
        "write" => "measuring the exported file".into(),
        "output" | "check_input" => "checking the model".into(),
        "check" => "measuring the scene".into(),
        "bounds" => "checking script assertions".into(),
        "expect" => "preparing the build report".into(),
        "report" => "finishing the cache".into(),
        _ => format!("finishing the file (last step done: {last})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_build_says_what_it_does_until_it_ends() {
        let (tell, told) = channel();
        let still = Still::every(Duration::from_millis(20), move |s| {
            let _ = tell.send(s);
        });
        still.after("shapes");
        let first = told.recv_timeout(Duration::from_secs(20)).expect("it speaks");
        assert!(first.starts_with("still working after 0 s: "), "{first}");
        let next = told.recv_timeout(Duration::from_secs(20)).expect("it speaks again");
        assert!(next.ends_with("baking textures"), "{next}");
        drop(still);
        // the thread ends, and with it the sender
        while told.recv_timeout(Duration::from_secs(20)).is_ok() {}
        assert!(matches!(told.recv_timeout(Duration::from_secs(20)), Err(RecvTimeoutError::Disconnected)));
    }
}
