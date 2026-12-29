//! `reze --version`, `reze help` and what to say about a command that does not exist.

/// The version, and when this program file was written: the number alone stays the same between builds.
pub fn version() -> String {
    let written = std::env::current_exe().and_then(std::fs::metadata).and_then(|m| m.modified()).ok();
    let at = written.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
    let built = at.map_or(String::new(), |s| format!(", program file from {} UTC", date(s)));
    format!("reze {}{built}", env!("CARGO_PKG_VERSION"))
}

/// `2026-12-27 13:52` from seconds since 1970 (days to a date as in Howard Hinnant's `civil_from_days`).
fn date(s: u64) -> String {
    let z = s / 86400 + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let (day, month) = (doy - (153 * mp + 2) / 5 + 1, if mp < 10 { mp + 3 } else { mp - 9 });
    let year = yoe + era * 400 + u64::from(month <= 2);
    format!("{year}-{month:02}-{day:02} {:02}:{:02}", s / 3600 % 24, s / 60 % 60)
}

/// Every command in the usage text.
pub fn commands(usage: &str) -> Vec<&str> {
    let mut all: Vec<&str> = usage.lines().filter_map(|l| l.trim().strip_prefix("reze ")?.split(' ').next()).filter(|c| !c.starts_with('-') && *c != "CLI").collect();
    all.dedup();
    all
}

/// One line about a command that does not exist.
pub fn unknown(asked: &str, usage: &str) -> String {
    let more = "`reze help` lists all commands";
    // words that people try for what goes by another name here
    let known = match asked {
        "look" | "render" | "picture" | "screenshot" => Some(("shot", "draws pictures of a model; `reze look-check` looks for faults")),
        "build" | "compile" => Some(("make", "builds a script")),
        "round" => Some(("make --sheet", "builds, checks and draws in one go")),
        _ => None,
    };
    if let Some((name, what)) = known {
        return format!("there is no `reze {asked}`: `reze {name}` {what}. {more}");
    }
    let near = commands(usage).into_iter().map(|c| (steps(asked, c), c)).min();
    match near {
        Some((n, c)) if n <= 1 + asked.len() / 4 => format!("there is no `reze {asked}`: did you mean `reze {c}`? {more}"),
        _ => format!("there is no `reze {asked}`. {more}"),
    }
}

/// How many letters to add, drop, change or swap with their neighbor to get from one word to the other.
fn steps(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.to_lowercase().chars().collect(), b.chars().collect());
    let mut d = vec![vec![0; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            d[i][j] = if i == 0 || j == 0 {
                i + j
            } else {
                let mut n = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    n = n.min(d[i - 2][j - 2] + 1);
                }
                n
            };
        }
    }
    d[a.len()][b.len()]
}

/// `--name=value` as the two words `--name value`, which every command reads.
/// Only the first `=` counts, and `--set height=1m` has none before the space.
pub fn spaced(args: impl Iterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for a in args {
        match a.strip_prefix("--").and_then(|r| r.split_once('=')) {
            Some((name, value))
                if !name.is_empty() && name.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-') =>
            {
                out.push(format!("--{name}"));
                out.push(value.to_string());
            }
            _ => out.push(a),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_option_may_use_an_equals_sign() {
        let say = |s: &str| spaced(s.split(' ').map(String::from)).join(" ");
        assert_eq!(say("shot a.glb --views=-90:5 --size=640x360"), "shot a.glb --views -90:5 --size 640x360");
        assert_eq!(say("make a.rz --set=height=1m"), "make a.rz --set height=1m");
        for same in ["make a.rz --set height=1m", "shot a.glb --views -90:5", "make a=b.rz --json", "x --=1"] {
            assert_eq!(say(same), same);
        }
    }

    #[test]
    fn an_unknown_command_names_the_nearest() {
        let say = |s| unknown(s, crate::USAGE);
        assert!(say("chekc").contains("did you mean `reze check`"), "{}", say("chekc"));
        assert!(say("mesure").contains("`reze measure`"), "{}", say("mesure"));
        assert!(say("look").contains("`reze shot`") && say("look").contains("look-check"));
        assert!(say("frobnicate").starts_with("there is no `reze frobnicate`. ") && !say("frobnicate").contains("mean"));
        assert!(say("chekc").lines().count() == 1);
    }

    #[test]
    fn dates_are_right() {
        assert_eq!(date(0), "1970-01-01 00:00");
        assert_eq!(date(951_782_400), "2000-02-29 00:00");
        assert_eq!(date(1_798_379_520), "2026-12-27 13:52");
    }
}
