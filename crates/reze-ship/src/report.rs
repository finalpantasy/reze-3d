//! Pass or fail per rule, with what to do about a failure.
use serde::Serialize;

#[derive(Serialize, Clone)]
pub struct Rule {
    pub rule: &'static str,
    pub pass: bool,
    pub detail: String,
    /// empty when passing
    pub fix: String,
    /// passes, but `detail` says something the engine will do that the maker may not expect
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub warn: bool,
}

pub fn rule(rules: &mut Vec<Rule>, name: &'static str, pass: bool, detail: String, fix: &str) {
    rules.push(Rule { rule: name, pass, detail, fix: if pass { String::new() } else { fix.to_string() }, warn: false });
}

/// A passing rule with something to say: it does not fail the run.
pub fn warn(rules: &mut Vec<Rule>, name: &'static str, detail: String, fix: &str) {
    rules.push(Rule { rule: name, pass: true, detail, fix: fix.to_string(), warn: true });
}

