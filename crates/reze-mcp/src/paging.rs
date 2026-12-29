//! Line based paging for `check` output.

use serde_json::Value;

use crate::session::Server;
use crate::tools::Answer;

const DEFAULT_LIMIT: usize = 10;
const MAX_LIMIT: usize = 100;

#[derive(Clone, Copy, Debug)]
struct Page {
    offset: usize,
    limit: usize,
}

fn has_page_args(args: &Value) -> bool {
    ["offset", "limit"].iter().any(|key| {
        args.get(*key).is_some_and(|value| !value.is_null())
    })
}

fn integer_arg(args: &Value, key: &str, default: usize) -> Result<usize, String> {
    let Some(value) = args.get(key).filter(|value| !value.is_null()) else {
        return Ok(default);
    };
    value
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or_else(|| format!("{key} must be a nonnegative integer"))
}

fn page_args(args: &Value) -> Result<Option<Page>, String> {
    if !has_page_args(args) {
        return Ok(None);
    }

    let offset = integer_arg(args, "offset", 0)?;
    let limit = integer_arg(args, "limit", DEFAULT_LIMIT)?;
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(format!("limit must be between 1 and {MAX_LIMIT}"));
    }
    Ok(Some(Page { offset, limit }))
}

/// Return a page while accounting for every output line before and after it.
fn page_text(text: &str, label: &str, page: Page) -> String {
    // Count and then stream the selected lines. split_inclusive preserves each
    // line ending and the final unterminated line without retaining all lines.
    let total = text.split_inclusive('\n').count();
    let start = page.offset.min(total);
    let end = start.saturating_add(page.limit).min(total);
    let shown = end - start;
    let omitted_after = total - end;
    let omitted = start + omitted_after;

    let location = if shown == 0 {
        format!("none/{total}")
    } else {
        format!("{}-{end}/{total}", start + 1)
    };
    let requested = if shown == 0 {
        format!(" offset={}", page.offset)
    } else {
        String::new()
    };
    let next = if end < total {
        end.to_string()
    } else {
        "none".to_string()
    };

    let mut out = format!(
        "[{label}{requested} lines {location} omitted={omitted} before={start} after={omitted_after} next={next}]\n"
    );
    for line in text.split_inclusive('\n').skip(start).take(shown) {
        out.push_str(line);
    }
    out
}

fn apply_page(mut answer: Answer, label: &str, page: Page) -> Answer {
    answer.text = page_text(&answer.text, label, page);
    answer
}

impl Server {
    /// Keeps the original check answer untouched unless paging was requested.
    pub(crate) fn paged_check(&mut self, args: &Value) -> Result<Answer, String> {
        let page = page_args(args)?;
        let closer = args["closer"] == true;
        let answer = if closer && page.is_some() {
            self.check_closer_all()?
        } else if closer {
            self.check_closer()?
        } else if page.is_some() {
            self.check_all()?.into()
        } else {
            self.check()?.into()
        };
        Ok(match page {
            Some(page) => apply_page(answer, if closer { "check closer" } else { "check" }, page),
            None => answer,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{apply_page, page_args, page_text, Page};
    use crate::session::Server;
    use crate::tools::Answer;
    use serde_json::json;

    #[test]
    fn flow_pages_output_lines_and_reports_complete_coverage() {
        let got = page_text(
            "first\nsecond\nthird\nfourth\n",
            "check",
            Page { offset: 1, limit: 2 },
        );
        assert_eq!(
            got,
            "[check lines 2-3/4 omitted=2 before=1 after=1 next=3]\nsecond\nthird\n"
        );
    }

    #[test]
    fn flow_final_and_past_end_pages_name_location_and_next_offset() {
        assert_eq!(
            page_text("one\ntwo\nthree", "check", Page { offset: 2, limit: 10 }),
            "[check lines 3-3/3 omitted=2 before=2 after=0 next=none]\nthree"
        );
        assert_eq!(
            page_text("one\ntwo\n", "check", Page { offset: 8, limit: 10 }),
            "[check offset=8 lines none/2 omitted=2 before=2 after=0 next=none]\n"
        );
    }

    #[test]
    fn flow_pages_reassemble_without_dropping_line_endings() {
        let text = "first\r\n\nthird without newline";
        let first = page_text(text, "check", Page { offset: 0, limit: 2 });
        let second = page_text(text, "check", Page { offset: 2, limit: 2 });
        let body = |page: String| page.split_once("\n").unwrap().1.to_owned();
        assert_eq!(body(first) + &body(second), text.to_string());
    }

    #[test]
    fn flow_more_than_one_page_keeps_all_coverage_and_offsets() {
        let text = (1..=12).map(|line| format!("line {line}\n")).collect::<String>();
        let first = page_text(&text, "check", Page { offset: 0, limit: 10 });
        let second = page_text(&text, "check", Page { offset: 10, limit: 10 });
        assert!(first.starts_with("[check lines 1-10/12 omitted=2 before=0 after=2 next=10]"));
        assert!(first.contains("line 10\n"));
        assert!(!first.contains("line 11\n"));
        assert!(second.starts_with("[check lines 11-12/12 omitted=10 before=10 after=0 next=none]"));
        assert!(second.contains("line 11\n"));
        assert!(second.contains("line 12\n"));
    }

    #[test]
    fn flow_paging_preserves_png_and_only_changes_text() {
        let answer = Answer { text: "one\ntwo\n".into(), png: Some(vec![137, 80, 78, 71]) };
        let paged = apply_page(answer, "check closer", Page { offset: 0, limit: 1 });
        assert_eq!(paged.png, Some(vec![137, 80, 78, 71]));
        assert!(paged.text.ends_with("one\n"));
        assert!(paged.text.contains("check closer lines"));
    }

    #[test]
    fn flow_paging_defaults_and_bounds_are_explicit() {
        assert!(page_args(&json!({})).unwrap().is_none());
        assert_eq!(page_args(&json!({"offset": 4})).unwrap().unwrap().limit, 10);
        assert_eq!(page_args(&json!({"limit": 100})).unwrap().unwrap().offset, 0);
        assert!(page_args(&json!({"limit": 0})).unwrap_err().contains("between 1 and 100"));
        assert!(page_args(&json!({"limit": 101})).unwrap_err().contains("between 1 and 100"));
        assert!(page_args(&json!({"offset": -1})).unwrap_err().contains("nonnegative integer"));
    }

    #[test]
    fn flow_default_check_and_closer_errors_are_unchanged() {
        for args in [json!({}), json!({"closer": true})] {
            let error = match Server::default().paged_check(&args) {
                Err(error) => error,
                Ok(_) => panic!("an unbuilt model must return the original check error"),
            };
            assert_eq!(error, "nothing to check yet; call make with a script");
        }
    }
}
