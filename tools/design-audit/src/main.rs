use serde_json::Value;
use std::{
    env, fs,
    io::Write,
    ops::Range,
    path::Path,
    process::{Command, ExitCode},
};

const USAGE: &str = "design-audit MODEL.rz [--reze PATH]";

// Follow reze-script's tokens, including ranges (1..3), names like pin2 and
// fractional lengths (.5mm). A minus is a separate operator in the grammar.
fn numbers(source: &str) -> Result<Vec<Range<usize>>, String> {
    let b = source.as_bytes();
    let mut spans = vec![];
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'#' => i += source[i..].find('\n').unwrap_or(b.len() - i),
            b'@' => return Err("raw @ commands are unsupported".into()),
            b'"' => {
                i += 1;
                let end = source[i..].find(['"', '\n']).ok_or("unclosed text")? + i;
                if b[end] != b'"' {
                    return Err("unclosed text".into());
                }
                if source[i..end].contains("$(") {
                    return Err("text interpolation is unsupported".into());
                }
                i = end + 1;
            }
            b'.' if b.get(i + 1) == Some(&b'.') => i += 2,
            c if c.is_ascii_alphabetic() || c == b'_' => {
                while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
                    i += 1;
                }
            }
            c if c.is_ascii_digit()
                || c == b'.' && b.get(i + 1).is_some_and(u8::is_ascii_digit) =>
            {
                let start = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if b.get(i) == Some(&b'.') && b.get(i + 1).is_some_and(u8::is_ascii_digit) {
                    i += 1;
                    while i < b.len() && b[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                spans.push(start..i);
            }
            _ => i += 1,
        }
    }
    Ok(spans)
}

// Decimal arithmetic avoids displaying 55 * 1.1 as 60.50000000000001.
fn scale(raw: &str, factor: u8) -> String {
    let mut digits = Vec::new();
    let mut carry = 0;
    for d in raw.bytes().rev().filter(|d| *d != b'.') {
        let v = (d - b'0') * factor + carry;
        digits.push(v % 10 + b'0');
        carry = v / 10;
    }
    while carry > 0 {
        digits.push(carry % 10 + b'0');
        carry /= 10;
    }
    let places = 1 + raw.split_once('.').map_or(0, |(_, f)| f.len());
    while digits.len() <= places {
        digits.push(b'0');
    }
    digits.insert(places, b'.');
    let s: String = digits.into_iter().rev().map(char::from).collect();
    let s = s
        .trim_start_matches('0')
        .trim_end_matches('0')
        .trim_end_matches('.');
    if s.is_empty() {
        "0".into()
    } else if s.starts_with('.') {
        format!("0{s}")
    } else {
        s.into()
    }
}

fn check(reze: &str, path: &Path) -> Result<Vec<String>, String> {
    let out = Command::new(reze)
        .arg("check")
        .arg(path)
        .arg("--json")
        .output()
        .map_err(|e| format!("{reze}: {e}"))?;
    let report: Value = serde_json::from_slice(&out.stdout).map_err(|e| {
        format!(
            "invalid checker response ({}): {e} {}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        )
    })?;
    if out.status.code() == Some(2) {
        let cause = report["error"]["cause"]
            .as_str()
            .ok_or_else(|| format!("checker failed: {report}"))?;
        return Ok(vec![format!("could not rebuild/check: {cause}")]);
    }
    let findings = report["findings"].as_array().ok_or("missing findings")?;
    let skipped = report["not_checked"]
        .as_array()
        .ok_or("missing not_checked")?;
    let mut result = vec![];
    for f in findings {
        result.push(format!(
            "{} {}: {}",
            f["severity"].as_str().ok_or("missing severity")?,
            f["kind"].as_str().ok_or("missing kind")?,
            f["message"].as_str().ok_or("missing message")?
        ));
    }
    if report["ok"].as_bool() != Some(out.status.success())
        || !matches!(out.status.code(), Some(0 | 1))
        || (!out.status.success() && result.is_empty())
    {
        return Err(format!("inconsistent checker response: {report}"));
    }
    result.extend(skipped.iter().map(|v| format!("not checked: {v}")));
    Ok(result)
}

fn audit(file: &Path, reze: &str) -> Result<bool, String> {
    if !file
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("rz"))
    {
        return Err(USAGE.into());
    }
    let file = std::path::absolute(file).map_err(|e| e.to_string())?;
    let src = fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let spans = numbers(&src)?;
    let baseline = check(reze, &file)?;
    if !baseline.is_empty() {
        return Err(format!(
            "resolve baseline findings first:\n{}",
            baseline.join("\n")
        ));
    }
    let (mut runs, mut flagged, mut zeros) = (0, 0, 0);
    for span in spans {
        let raw = &src[span.clone()];
        if raw.bytes().all(|c| matches!(c, b'0' | b'.')) {
            zeros += 1;
            continue;
        }
        let prefix = &src[..span.start];
        let line = 1 + prefix.matches('\n').count();
        let col = 1 + prefix.rsplit('\n').next().unwrap().chars().count();
        let context = src.lines().nth(line - 1).unwrap().trim();
        let unit: String = src[span.end..]
            .chars()
            .take_while(char::is_ascii_alphabetic)
            .collect();
        for factor in [9, 11] {
            let new = scale(raw, factor);
            let mut model = src.clone();
            model.replace_range(span.clone(), &new);
            // A fresh sibling preserves relative imports and cannot overwrite an existing model.
            let mut tmp = tempfile::Builder::new()
                .prefix("design-audit-")
                .suffix(".rz")
                .tempfile_in(file.parent().unwrap())
                .map_err(|e| format!("cannot create sibling: {e}"))?;
            tmp.write_all(model.as_bytes()).map_err(|e| e.to_string())?;
            let path = tmp.into_temp_path();
            let result = check(reze, &path);
            path.close()
                .map_err(|e| format!("cannot remove trial: {e}"))?;
            runs += 1;
            let issues = result?;
            if !issues.is_empty() {
                flagged += 1;
                println!(
                    "{}:{line}:{col} {raw}{unit} -> {new}{unit} | {context}",
                    file.display()
                );
                for issue in issues {
                    println!("  {issue}");
                }
            }
        }
    }
    if runs == 0 {
        return Err("no nonzero numeric literals to test".into());
    }
    println!("{flagged}/{runs} trials flagged; {zeros} zero literals unchanged");
    Ok(flagged > 0)
}

fn main() -> ExitCode {
    let args: Vec<_> = env::args().skip(1).collect();
    let run = match args.as_slice() {
        [help] if help == "--help" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        [file] => audit(Path::new(file), "reze"),
        [file, flag, reze] if flag == "--reze" => audit(Path::new(file), reze),
        _ => Err(USAGE.into()),
    };
    match run {
        Ok(flagged) => ExitCode::from(flagged as u8),
        Err(e) => {
            eprintln!("design-audit: {e}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tokens() {
        let s = "let pin2 = -.5mm # 30mm\r\nfor i in 1..3: paint(\"#123456\", 0.25)";
        assert_eq!(
            numbers(s)
                .unwrap()
                .into_iter()
                .map(|r| &s[r])
                .collect::<Vec<_>>(),
            [".5", "1", "3", "0.25"]
        );
        assert!(numbers("@raw 3").is_err());
        assert!(numbers("\"item $(i+1)\"").is_err());
    }
    #[test]
    fn decimal() {
        assert_eq!(scale("55", 11), "60.5");
        assert_eq!(scale("0100.00", 9), "90");
        assert_eq!(scale(".005", 11), "0.0055");
        assert_eq!(scale("0.0", 11), "0");
        assert_eq!(scale("999", 11), "1098.9");
    }
}
