//! Bounded, numbered excerpts of the script currently held by the server.

use serde_json::Value;

use crate::session::Server;
use crate::tools::Answer;

const DEFAULT_LIMIT: usize = 12;
const MAX_LINES: usize = 100;
const MAX_RESPONSE_BYTES: usize = 16 * 1024;
const MIN_RESPONSE_BYTES: usize = 512;
const MAX_LINE_BYTES: usize = 8 * 1024;
const FOOTER_RESERVE_BYTES: usize = 512;
const BODY_BUDGET_BYTES: usize = MAX_RESPONSE_BYTES - FOOTER_RESERVE_BYTES;

impl Server {
    /// Return numbered lines from the current in-memory script, without opening any files.
    pub(crate) fn excerpt(&mut self, args: &Value) -> Result<Answer, String> {
        let start = match args.get("start") {
            None | Some(Value::Null) => 1,
            Some(value) => {
                let number = value
                    .as_u64()
                    .ok_or("start must be a positive whole line number")?;
                if number == 0 {
                    return Err("start must be a positive whole line number".into());
                }
                usize::try_from(number).unwrap_or(usize::MAX)
            }
        };

        let requested_limit = match args.get("limit") {
            None | Some(Value::Null) => DEFAULT_LIMIT as u64,
            Some(value) => value
                .as_u64()
                .ok_or("limit must be a whole number from 1 to 100")?,
        };
        if requested_limit == 0 {
            return Err("limit must be a whole number from 1 to 100".into());
        }
        let limit = requested_limit.min(MAX_LINES as u64) as usize;
        let limit_note = if requested_limit > MAX_LINES as u64 {
            format!(" (requested {requested_limit}; capped at {MAX_LINES})")
        } else {
            String::new()
        };

        // `column` is a one-based UTF-8 byte offset on the first matching line. Find is still
        // evaluated against each complete line, so a match before this column remains eligible.
        let requested_column = match args.get("column") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let number = value
                    .as_u64()
                    .ok_or("column must be a positive whole UTF-8 byte column")?;
                if number == 0 {
                    return Err("column must be a positive whole UTF-8 byte column".into());
                }
                Some(usize::try_from(number).unwrap_or(usize::MAX))
            }
        };

        let requested_byte_budget = match args.get("byte_budget") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let number = value
                    .as_u64()
                    .ok_or("byte_budget must be a whole number from 512 to 16384")?;
                if number < MIN_RESPONSE_BYTES as u64 {
                    return Err("byte_budget must be a whole number from 512 to 16384".into());
                }
                Some(number)
            }
        };
        let response_budget = requested_byte_budget
            .unwrap_or(MAX_RESPONSE_BYTES as u64)
            .min(MAX_RESPONSE_BYTES as u64) as usize;
        let footer_reserve = FOOTER_RESERVE_BYTES.min(response_budget / 2);
        let body_budget = if requested_byte_budget.is_none() {
            BODY_BUDGET_BYTES
        } else {
            response_budget.saturating_sub(footer_reserve)
        };
        let budget_note = requested_byte_budget.map_or_else(String::new, |requested| {
            if requested > MAX_RESPONSE_BYTES as u64 {
                format!(
                    " byte_budget={response_budget} (requested {requested}; capped at {MAX_RESPONSE_BYTES})"
                )
            } else {
                format!(" byte_budget={response_budget}")
            }
        });

        let find = match args.get("find") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) if !value.is_empty() => Some(value.as_str()),
            Some(Value::String(_)) => None,
            Some(_) => return Err("find must be a literal string".into()),
        };

        let Some(source) = self.source.as_deref() else {
            return Ok("No current script. Call make with script text first.".to_string().into());
        };
        // Retain a single extra match for the next page, so even a filtered
        // excerpt only needs to scan the script once.
        let mut total_lines = 0;
        let mut matching = Vec::with_capacity(limit + 1);
        let mut matching_count = 0usize;
        for line in source.lines() {
            total_lines += 1;
            if total_lines >= start && find.map_or(true, |needle| line.contains(needle)) {
                matching_count += 1;
                if matching.len() <= limit {
                    matching.push((total_lines, line));
                }
            }
        }
        if total_lines == 0 {
            return Ok("The current script is empty (0 lines).".to_string().into());
        }
        if start > total_lines {
            return Ok(format!(
                "No lines at or after start={start}; the current script has {total_lines} lines."
            )
            .into());
        }

        let eligible_lines = total_lines - (start - 1);
        if matching_count == 0 {
            return Ok(format!(
                "No lines matched the literal find filter from start={start}; the current script has {total_lines} lines."
            )
            .into());
        }

        let mut text = if find.is_some() {
            format!(
                "Script has {total_lines} lines; start={start}; literal find matched {matching_count} of {eligible_lines} remaining lines; limit={limit}{limit_note}{budget_note}.\n"
            )
        } else {
            format!(
                "Script has {total_lines} lines; start={start}; {matching_count} lines remain; limit={limit}{limit_note}{budget_note}.\n"
            )
        };

        let mut shown = 0usize;
        let mut partial_line = None;
        for (line_number, line) in matching.iter().take(limit) {
            let byte_start = if shown == 0 {
                match requested_column {
                    Some(column) => {
                        let offset = column - 1;
                        if offset > line.len() {
                            return Err(format!(
                                "column {column} is past the end of line {line_number}; that line has {} UTF-8 bytes",
                                line.len()
                            ));
                        }
                        if !line.is_char_boundary(offset) {
                            return Err(format!(
                                "column {column} falls inside a UTF-8 code point on line {line_number}"
                            ));
                        }
                        offset
                    }
                    None => 0,
                }
            } else {
                0
            };
            let segment = &line[byte_start..];
            let prefix = format!("{line_number:>6} | ");
            let available = body_budget.saturating_sub(text.len());
            let full_cost = prefix.len() + segment.len() + 1;

            if segment.len() <= MAX_LINE_BYTES && full_cost <= available {
                text.push_str(&prefix);
                text.push_str(segment);
                text.push('\n');
                shown += 1;
                continue;
            }

            // With the old options, a short line that cannot fit stays intact and the page stops
            // before it. A caller that asks for a smaller byte budget may instead receive a short,
            // resumable prefix of that line.
            if segment.len() <= MAX_LINE_BYTES && requested_byte_budget.is_none() {
                break;
            }

            let Some((body, marker)) = truncated_segment(segment, MAX_LINE_BYTES, &prefix, available)
            else {
                break;
            };
            text.push_str(&prefix);
            text.push_str(body);
            text.push_str(&marker);
            text.push('\n');
            shown += 1;
            partial_line = Some((*line_number, byte_start + body.len() + 1));

            // Stop at the first partial line so its continuation cursor never skips over later
            // rows that were already returned in this response.
            break;
        }

        let omitted_lines = matching_count.saturating_sub(shown);
        if let Some((line_number, byte_column)) = partial_line {
            text.push_str(&format!(
                "Line {line_number} continues at UTF-8 byte column {byte_column}; resume with start={line_number},column={byte_column}.\n"
            ));
            if omitted_lines > 0 {
                text.push_str(&format!(
                    "Omitted {omitted_lines} later matching line(s) from this excerpt.\n"
                ));
            }
        } else if omitted_lines > 0 {
            let resume = matching[shown].0;
            text.push_str(&format!(
                "Omitted {omitted_lines} matching line(s); resume with start={resume}.\n"
            ));
        }

        Ok(text.into())
    }
}

fn utf8_prefix(text: &str, byte_limit: usize) -> &str {
    let mut end = byte_limit.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Return a nonempty, UTF-8-safe line prefix and a marker that fits in the available body bytes.
fn truncated_segment<'a>(
    line: &'a str,
    max_body_bytes: usize,
    prefix: &str,
    available: usize,
) -> Option<(&'a str, String)> {
    let first_character_bytes = line.chars().next()?.len_utf8();
    if prefix.len().saturating_add(first_character_bytes + 1) >= available {
        return None;
    }

    let mut body_limit = max_body_bytes.min(line.len().saturating_sub(1));
    if body_limit < first_character_bytes {
        return None;
    }
    loop {
        let body = utf8_prefix(line, body_limit);
        if body.is_empty() {
            return None;
        }
        let omitted_bytes = line.len() - body.len();
        let marker = format!(" … [{omitted_bytes} UTF-8 bytes omitted]");
        let used = prefix.len() + body.len() + marker.len() + 1;
        if used <= available {
            return Some((body, marker));
        }

        let overflow = used - available;
        if body_limit <= first_character_bytes {
            return None;
        }
        let reduced = body_limit.saturating_sub(overflow.max(1));
        if reduced < first_character_bytes {
            return None;
        }
        body_limit = reduced;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn flow_excerpt_reports_no_source_and_empty_script_separately() {
        let mut server = Server::default();
        assert_eq!(
            server.excerpt(&json!({})).unwrap().text,
            "No current script. Call make with script text first."
        );

        server.source = Some(String::new());
        assert_eq!(
            server.excerpt(&json!({})).unwrap().text,
            "The current script is empty (0 lines)."
        );
    }

    #[test]
    fn flow_excerpt_numbers_filter_matches_and_gives_resume_line() {
        let mut server = Server::default();
        server.source = Some("skip this\nmatch one\nno hit\nmatch two\nmatch three".to_string());

        let answer = server
            .excerpt(&json!({"start": 2, "limit": 1, "find": "match"}))
            .unwrap();
        assert!(answer.text.contains("literal find matched 3 of 4 remaining lines"));
        assert!(answer.text.contains("     2 | match one"));
        assert!(!answer.text.contains("     1 | skip this"));
        assert!(answer.text.contains("Omitted 2 matching line(s); resume with start=4."));
    }

    #[test]
    fn flow_excerpt_caps_limit_and_reports_omissions() {
        let mut server = Server::default();
        server.source = Some(
            (1..=120)
                .map(|n| format!("line {n}"))
                .collect::<Vec<_>>()
                .join("\n"),
        );

        let answer = server.excerpt(&json!({"limit": 120})).unwrap();
        assert!(answer.text.contains("limit=100 (requested 120; capped at 100)"));
        assert!(answer.text.contains("   100 | line 100"));
        assert!(!answer.text.contains("line 101"));
        assert!(answer.text.contains("Omitted 20 matching line(s); resume with start=101."));
    }

    #[test]
    fn flow_excerpt_bounds_utf8_bytes_without_changing_source() {
        let long_line = "é界🙂".repeat(3_000);
        let source = format!("before\n{long_line}\nafter");
        let mut server = Server::default();
        server.source = Some(source.clone());

        let answer = server.excerpt(&json!({"limit": 3})).unwrap();
        assert!(answer.text.len() <= MAX_RESPONSE_BYTES);
        assert!(!answer.text.contains("     3 | after"), "later rows must not be repeated on resume");
        assert_eq!(server.source.as_deref(), Some(source.as_str()));
        let line = answer
            .text
            .lines()
            .find(|line| line.starts_with("     2 | "))
            .expect("the long second line is included");
        let body = line
            .strip_prefix("     2 | ")
            .unwrap()
            .split(" … [")
            .next()
            .unwrap();
        assert!(long_line.starts_with(body));
        assert!(body.len() <= MAX_LINE_BYTES);
        assert!(long_line.is_char_boundary(body.len()));
        let next = long_line[body.len()..]
            .chars()
            .next()
            .expect("the oversized source line has a suffix");
        assert!(body.len() + next.len_utf8() > MAX_LINE_BYTES);
        assert!(line.contains("UTF-8 bytes omitted"));
        let next_column = resume_column(&answer.text).expect("a partial line has a cursor");
        assert_eq!(next_column, body.len() + 1);

        let resumed = server
            .excerpt(&json!({"start": 2, "column": next_column, "limit": 1}))
            .unwrap();
        let resumed_line = resumed
            .text
            .lines()
            .find(|line| line.starts_with("     2 | "))
            .expect("the resumed line is included");
        let resumed_body = resumed_line
            .strip_prefix("     2 | ")
            .unwrap()
            .split(" … [")
            .next()
            .unwrap();
        assert!(long_line[body.len()..].starts_with(resumed_body));
        assert_eq!(server.source.as_deref(), Some(source.as_str()));
    }

    #[test]
    fn flow_excerpt_byte_budget_and_column_resume_recover_utf8_tail() {
        let tail = "é界🙂a".repeat(250);
        let line = format!("needle{tail}");
        let source = format!("{line}\nstop");
        let mut server = Server::default();
        server.source = Some(source.clone());

        // The complete line matches even though the literal is before the requested column.
        let mut column = "needle".len() + 1;
        let mut recovered = String::new();
        loop {
            let answer = server
                .excerpt(&json!({
                    "start": 1,
                    "column": column,
                    "find": "needle",
                    "limit": 1,
                    "byte_budget": 512
                }))
                .unwrap();
            assert!(answer.text.len() <= 512);
            let row = answer
                .text
                .lines()
                .find(|row| row.starts_with("     1 | "))
                .expect("the full line matched the find filter");
            let row_body = row.strip_prefix("     1 | ").unwrap();
            let (body, truncated) = match row_body.split_once(" … [") {
                Some((body, _)) => (body, true),
                None => (row_body, false),
            };
            assert!(!body.is_empty());
            recovered.push_str(body);
            if !truncated {
                break;
            }

            let next_column = resume_column(&answer.text).expect("a partial line has a cursor");
            assert!(next_column > column, "resume cursor must advance");
            column = next_column;
        }

        assert_eq!(recovered, tail);
        assert_eq!(server.source.as_deref(), Some(source.as_str()));
    }

    #[test]
    fn flow_excerpt_traverses_multiple_long_lines_with_small_budget_and_large_limit() {
        let lines = vec![
            format!("first {}", "é界🙂a".repeat(80)),
            format!("second {}", "🙂é界b".repeat(80)),
            "done".to_string(),
        ];
        let source = lines.join("\n");
        let mut server = Server::default();
        server.source = Some(source.clone());
        let mut recovered = vec![String::new(); lines.len()];
        let mut start = 1usize;
        let mut column = None;
        let mut pages = 0usize;

        loop {
            pages += 1;
            assert!(pages <= 100, "continuation must keep making progress");
            let mut args = json!({
                "start": start,
                "limit": u64::MAX,
                "byte_budget": 512
            });
            if let Some(column) = column {
                args["column"] = json!(column);
            }
            let answer = server.excerpt(&args).unwrap();
            assert!(answer.text.len() <= 512);
            assert!(answer.text.contains("requested 18446744073709551615; capped at 100"));

            let mut bytes_added = 0usize;
            for row in answer.text.lines().filter(|row| row.contains(" | ")) {
                let (number, row_body) = row.split_once(" | ").unwrap();
                let line_number: usize = number.trim().parse().unwrap();
                let body = row_body
                    .split_once(" … [")
                    .map_or(row_body, |(body, _)| body);
                recovered[line_number - 1].push_str(body);
                bytes_added += body.len();
            }
            assert!(bytes_added > 0, "each page must return new source bytes");

            match resume_position(&answer.text) {
                Some((next_start, next_column)) => {
                    start = next_start;
                    column = next_column;
                }
                None => break,
            }
        }

        assert!(pages > 1);
        assert_eq!(recovered, lines);
        assert_eq!(server.source.as_deref(), Some(source.as_str()));
    }

    #[test]
    fn flow_excerpt_rejects_invalid_utf8_columns_and_small_budgets() {
        let mut server = Server::default();
        server.source = Some("é🙂".to_string());

        let bad_zero = server.excerpt(&json!({"column": 0})).err().unwrap();
        assert!(bad_zero.contains("positive whole UTF-8 byte column"));
        let bad_boundary = server.excerpt(&json!({"column": 2})).err().unwrap();
        assert!(bad_boundary.contains("inside a UTF-8 code point"));
        let bad_budget = server.excerpt(&json!({"byte_budget": 511})).err().unwrap();
        assert!(bad_budget.contains("512 to 16384"));
        let empty_budget = server.excerpt(&json!({"byte_budget": 0})).err().unwrap();
        assert!(empty_budget.contains("512 to 16384"));
    }

    #[test]
    fn flow_excerpt_leaves_a_row_intact_when_only_part_would_fit() {
        let row = "x".repeat(8_000);
        let source = format!("{row}\n{row}");
        let mut server = Server::default();
        server.source = Some(source);

        let answer = server.excerpt(&json!({})).unwrap();
        assert!(answer.text.len() <= MAX_RESPONSE_BYTES);
        assert!(answer.text.contains(&format!("     1 | {row}\n")));
        assert!(!answer.text.contains("     2 | "));
        assert!(!answer.text.contains("UTF-8 bytes omitted"));
        assert!(answer.text.contains("Omitted 1 matching line(s); resume with start=2."));
    }

    fn resume_column(text: &str) -> Option<usize> {
        let resume = text
            .lines()
            .find(|line| line.contains("; resume with start="))?;
        resume
            .split_once(",column=")?
            .1
            .split('.')
            .next()?
            .parse()
            .ok()
    }

    fn resume_position(text: &str) -> Option<(usize, Option<usize>)> {
        let resume = text
            .lines()
            .find(|line| line.contains("; resume with start="))?;
        let position = resume.split_once("resume with start=")?.1;
        let (start, column) = match position.split_once(",column=") {
            Some((start, column)) => {
                let start = start.parse().ok()?;
                let column = column.split('.').next()?.parse().ok()?;
                (start, Some(column))
            }
            None => (position.split('.').next()?.parse().ok()?, None),
        };
        Some((start, column))
    }
}
