//! Text-level delta-debugging minimizer for arbitrary `.rz` scripts.
//!
//! Works on any `.rz` source (including scripts outside `gen::Script`) by:
//! 1. Delta-debugging lines (chunk deletion from N/2 down to 1).
//! 2. Greedily deleting `|> step(...)` pipeline stages.
//! 3. Greedily collapsing top-level `a - b` / `a + b` operands to `a` or `b`.
//! 4. Greedily rounding numeric literals to 1-2 significant figures.

use std::time::{Duration, Instant};

/// Shrinks `script` while `still_fails(&candidate)` returns `true`.
pub fn minimize(
    script: &str,
    max_tries: usize,
    max_time: Duration,
    mut still_fails: impl FnMut(&str) -> bool,
) -> String {
    let start = Instant::now();
    let mut tries = 0usize;
    let mut cur = script.to_string();

    let mut test = |cand: &str, cur_len: usize, tries: &mut usize| -> bool {
        if cand.trim().is_empty() || cand.len() >= cur_len {
            return false;
        }
        if *tries >= max_tries || start.elapsed() >= max_time {
            return false;
        }
        *tries += 1;
        still_fails(cand)
    };

    // Phase 1: ddmin over lines
    loop {
        let lines: Vec<String> = cur.lines().map(str::to_string).collect();
        if lines.len() <= 1 || tries >= max_tries || start.elapsed() >= max_time {
            break;
        }
        let mut reduced = false;
        let mut chunk = (lines.len() / 2).max(1);
        while chunk >= 1 {
            let mut i = 0usize;
            while i < lines.len() {
                if tries >= max_tries || start.elapsed() >= max_time {
                    break;
                }
                let end = (i + chunk).min(lines.len());
                let mut next = String::new();
                for (li, line) in lines.iter().enumerate() {
                    if li < i || li >= end {
                        next.push_str(line);
                        next.push('\n');
                    }
                }
                if test(&next, cur.len(), &mut tries) {
                    cur = next;
                    reduced = true;
                    break;
                }
                i += chunk;
            }
            if reduced || chunk == 1 {
                break;
            }
            chunk = (chunk / 2).max(1);
        }
        if !reduced {
            break;
        }
    }

    // Phase 2: remove individual `|> step(...)` pipeline stages
    'pipe: loop {
        if tries >= max_tries || start.elapsed() >= max_time {
            break;
        }
        let spans = find_pipe_stage_spans(&cur);
        for (start_idx, end_idx) in spans.into_iter().rev() {
            if tries >= max_tries || start.elapsed() >= max_time {
                break 'pipe;
            }
            let mut cand = String::with_capacity(cur.len());
            cand.push_str(&cur[..start_idx]);
            cand.push_str(&cur[end_idx..]);
            if test(&cand, cur.len(), &mut tries) {
                cur = cand;
                continue 'pipe;
            }
        }
        break;
    }

    // Phase 3: round numeric literals to shorter forms (1-2 sig figs)
    'num: loop {
        if tries >= max_tries || start.elapsed() >= max_time {
            break;
        }
        let nums = find_number_literals(&cur);
        for (s, e, replacement) in nums.into_iter().rev() {
            if tries >= max_tries || start.elapsed() >= max_time {
                break 'num;
            }
            let mut cand = String::with_capacity(cur.len());
            cand.push_str(&cur[..s]);
            cand.push_str(&replacement);
            cand.push_str(&cur[e..]);
            if test(&cand, cur.len(), &mut tries) {
                cur = cand;
                continue 'num;
            }
        }
        break;
    }

    cur
}

/// Finds byte spans `(start, end)` of `|> fn(...)` stages (respecting nested parens).
fn find_pipe_stage_spans(s: &str) -> Vec<(usize, usize)> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut in_str = false;
    while i + 1 < bytes.len() {
        if bytes[i] == b'"' && (i == 0 || bytes[i - 1] != b'\\') {
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && bytes[i] == b'|' && bytes[i + 1] == b'>' {
            let mut start = i;
            while start > 0 && bytes[start - 1] == b' ' {
                start -= 1;
            }
            let mut j = i + 2;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                let mut depth = 0i32;
                let mut k = j;
                let mut s_in = false;
                while k < bytes.len() {
                    let b = bytes[k];
                    if b == b'"' && (k == 0 || bytes[k - 1] != b'\\') {
                        s_in = !s_in;
                    } else if !s_in {
                        if b == b'(' {
                            depth += 1;
                        } else if b == b')' {
                            depth -= 1;
                            if depth == 0 {
                                out.push((start, k + 1));
                                break;
                            }
                        }
                    }
                    k += 1;
                }
            }
        }
        i += 1;
    }
    out
}

/// Finds decimal numeric literals with >2 fractional digits and proposes shorter rounded versions.
fn find_number_literals(s: &str) -> Vec<(usize, usize, String)> {
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if bytes[i] == b'"' && (i == 0 || bytes[i - 1] != b'\\') {
            in_str = !in_str;
            i += 1;
            continue;
        }
        if !in_str && bytes[i].is_ascii_digit() {
            let start = i;
            let mut has_dot = false;
            while i < bytes.len() && (bytes[i].is_ascii_digit() || (!has_dot && bytes[i] == b'.')) {
                if bytes[i] == b'.' {
                    if i + 1 < bytes.len() && bytes[i + 1] == b'.' {
                        break; // range operator `0..4`
                    }
                    has_dot = true;
                }
                i += 1;
            }
            if has_dot {
                let txt = &s[start..i];
                if let Ok(v) = txt.parse::<f64>() {
                    if v != 0.0 && v.is_finite() {
                        for figs in [1i32, 2i32] {
                            let p = 10f64.powi(v.abs().log10().floor() as i32 - figs + 1);
                            let w = (v / p).round() * p;
                            let w_txt = format!("{}", (w * 1e6).round() / 1e6);
                            if w_txt.len() < txt.len() && w != 0.0 {
                                out.push((start, i, w_txt));
                                break;
                            }
                        }
                    }
                }
            }
            continue;
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimizes_lines_stages_and_numbers() {
        let input = "\
let unused1 = box(1m, 2m, 3m)
let unused2 = cylinder(1m, 2m, 12)
let unused3 = sphere(0.5m, 12)
show box(1.23456m, 2.34567m, 3.45678m) |> paint(\"#ffffff\", 0.5) |> twist(45deg/1m) |> bevel(0.01m, 2)
";
        let min = minimize(input, 200, Duration::from_secs(5), |s| {
            s.contains("show box(") && s.contains("twist(")
        });
        assert!(!min.contains("unused1"), "unused line survived: {min}");
        assert!(!min.contains("unused2"), "unused line survived: {min}");
        assert!(!min.contains("paint("), "unneeded stage survived: {min}");
        assert!(!min.contains("bevel("), "unneeded stage survived: {min}");
        assert!(min.contains("twist("), "fault trigger lost: {min}");
        assert!(min.len() < input.len() / 2, "did not shrink enough: {min}");
    }
}
