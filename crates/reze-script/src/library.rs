//! The list of built-in parts, read from the files themselves.

use crate::eval::PARTS;

/// The head of a `fn` line as a call writes it: `name(size: 2m`, without the closing bracket.
fn head(line: &str) -> Option<String> {
    let (head, _) = line.strip_prefix("fn ")?.split_once(") =")?;
    Some(head.replace(" = ", ": "))
}

/// One line for each function that `use "parts"` brings: how to call it and what it makes.
pub fn library() -> String {
    let mut out = String::from("use \"parts\" brings all of these, each with its default values; give others by place or by name with a colon.\n");
    for (file, text) in PARTS.iter().skip(1) {
        out += &format!("\n{file}\n");
        let mut about = "";
        for line in text.lines() {
            if line.is_empty() {
                about = "";
            } else if let Some(c) = line.strip_prefix("# ") {
                about = c;
            } else if let Some(head) = head(line) {
                if !about.is_empty() {
                    out += &format!("  {head}) - {about}\n");
                }
                about = "";
            }
        }
    }
    out
}

/// The help of the one built-in part called `name`.
pub fn part_help(name: &str) -> Option<String> {
    for (_, text) in PARTS.iter().skip(1) {
        let mut about = Vec::new();
        for line in text.lines() {
            if line.is_empty() {
                about.clear();
            } else if let Some(c) = line.strip_prefix('#') {
                // `#:` marks notes on the workings
                if !c.starts_with(':') {
                    about.push(c.trim());
                }
            } else if let Some(head) = head(line) {
                if head.split_once('(').is_some_and(|h| h.0 == name) {
                    let about: String = about.iter().map(|c| format!("{c}\n")).collect();
                    return Some(format!(
                        "{head})\n{about}A built-in part: put use \"parts\" first. The values shown are the defaults; give others in order, or by name with a colon (not =)."
                    ));
                }
                about.clear();
            }
        }
    }
    None
}
