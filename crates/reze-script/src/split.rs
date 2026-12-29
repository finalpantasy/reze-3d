//! Cuts a script into its top-level statements, so one can be reported, dropped or replaced.

/// One `let`, `fn`, `warp`, `show`, `part` or `@` statement. `start..end` are byte offsets and
/// leave out the blank and comment lines that follow.
#[derive(Debug, Clone, PartialEq)]
pub struct Statement {
    pub kind: &'static str,
    /// The name it defines; empty for `show` and `@`.
    pub name: String,
    pub start: usize,
    pub end: usize,
    /// First and last line, counted from 1.
    pub line: usize,
    pub last_line: usize,
}

const KINDS: [&str; 23] = [
    "let", "fn", "warp", "show", "part", "use", "change", "skeleton", "morph", "clip", "drive", "pin",
    "ram", "touch", "socket", "flex", "track", "detail", "max_edge", "max_triangles", "for", "atlas", "print",
];
/// Kinds from here on only count as the first word of a line; they are common names too.
const FIRST_WORD_ONLY: usize = 5;

fn word_at(b: &[u8], i: usize) -> &str {
    let mut j = i;
    while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
        j += 1;
    }
    std::str::from_utf8(&b[i..j]).unwrap_or("")
}

pub fn statements(source: &str) -> Vec<Statement> {
    let b = source.as_bytes();
    // (start, kind)
    let mut starts: Vec<(usize, &'static str)> = Vec::new();
    // the last byte of code seen before each start, and at the end
    let mut ends: Vec<usize> = Vec::new();
    let (mut i, mut depth, mut code_end): (usize, Vec<u8>, usize) = (0, Vec::new(), 0);
    while i < b.len() {
        match b[i] {
            b'#' => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' && b[i] != b'\n' {
                    i += 1;
                }
                i = (i + 1).min(b.len());
                code_end = i;
                continue;
            }
            b'@' => {
                // inside `for .. { }` it belongs to the loop
                if starts.last().is_some_and(|s| s.1 == "for") && depth.contains(&b'{') {
                    while i < b.len() && b[i] != b'\n' {
                        i += 1;
                    }
                    code_end = i;
                    continue;
                }
                starts.push((i, "@"));
                ends.push(code_end);
                depth.clear();
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                code_end = i;
                continue;
            }
            c @ (b'(' | b'{' | b'[') => depth.push(c),
            b')' | b'}' | b']' => {
                depth.pop();
            }
            c if c.is_ascii_alphanumeric() || c == b'_' => {
                let w = word_at(b, i);
                let first = b[..i].iter().rev().take_while(|c| **c != b'\n').all(u8::is_ascii_whitespace);
                // `change(` or `clip =` is an expression or a name, not the start of a statement
                let called = b[i + w.len()..]
                    .iter()
                    .find(|c| !matches!(c, b' ' | b'\t'))
                    .is_some_and(|c| matches!(c, b'(' | b'=' | b',' | b')'));
                let kind = KINDS
                    .iter()
                    .position(|k| *k == w)
                    .filter(|&n| {
                        // `atlas(..)` is a whole line
                        let sheet = w == "atlas" && (i == 0 || b[i - 1] == b'\n') && depth.is_empty();
                        n < FIRST_WORD_ONLY || (first && !called) || sheet
                    });
                if let Some(k) = kind.map(|n| &KINDS[n]) {
                    // at the start of a line a new statement begins even if a bracket was left open
                    let column0 = i == 0 || b[i - 1] == b'\n';
                    let open_block = depth.contains(&b'{');
                    // `for i in 0..3: part ...` is one statement
                    let looped = starts.last().is_some_and(|s| s.1 == "for")
                        && ((open_block && !column0) || source[..i].trim_end().ends_with(':'));
                    // a `for` at the start of a line may also be the value of the line above
                    let value = *k == "for"
                        && (!column0 || source[..i].trim_end().ends_with(['=', '(', ',', ':', '{', '+', '-']));
                    if looped || value {
                        // stays in the statement
                    } else if depth.is_empty() || (column0 && (*k != "let" || !open_block)) {
                        starts.push((i, k));
                        ends.push(code_end);
                        depth.clear();
                    }
                }
                i += w.len().max(1);
                code_end = i;
                continue;
            }
            _ => {}
        }
        if !b[i].is_ascii_whitespace() {
            code_end = i + 1;
        }
        i += 1;
    }
    ends.push(code_end);
    let (mut line_cursor, mut current_line) = (0, 1);
    let mut line_of = |at: usize| {
        let target = at.min(b.len());
        debug_assert!(target >= line_cursor, "statement line offsets must be ordered");
        while line_cursor < target {
            if b[line_cursor] == b'\n' {
                current_line += 1;
            }
            line_cursor += 1;
        }
        current_line
    };
    starts
        .iter()
        .enumerate()
        .map(|(n, &(start, kind))| {
            let mut end = ends[n + 1].max(start);
            while !source.is_char_boundary(end) {
                end += 1;
            }
            let unnamed = ["show", "@", "for", "print", "detail", "max_edge", "max_triangles", "drive", "pin", "ram", "touch"];
            let name = if unnamed.contains(&kind) {
                String::new()
            } else {
                let rest = source[start + kind.len()..].trim_start();
                word_at(rest.as_bytes(), 0).to_string()
            };
            Statement {
                kind,
                name,
                start,
                end,
                line: line_of(start),
                last_line: line_of(end.saturating_sub(1).max(start)),
            }
        })
        .collect()
}

/// Where the `=` that introduces a statement's value is: the first one outside any bracket, so a
/// default such as `fn leg(h, r = 3cm)` is not mistaken for it.
fn value_at(statement: &str) -> Option<usize> {
    let mut depth = 0i32;
    statement.bytes().enumerate().find_map(|(i, c)| {
        match c {
            b'(' | b'{' | b'[' => depth += 1,
            b')' | b'}' | b']' => depth -= 1,
            b'=' if depth == 0 => return Some(i),
            _ => {}
        }
        None
    })
}

/// Replaces the statement called `name` with `code`, or adds it at the end. `code` may be a whole
/// statement or only the part after `=`. An empty `code` removes it. `show`, `use` and `change`
/// name those lines, `show:2` the second one; `clip walk` picks by kind and name.
pub fn replace(source: &str, name: &str, code: &str) -> Result<String, String> {
    replace_with_setting(source, name, code).map(|(text, _)| text)
}

/// As [`replace`], also returning the setting displaced by an edit to the
/// first let of that name. Selectors without a kind count other statements too.
pub fn replace_with_setting(source: &str, name: &str, code: &str) -> Result<(String, Option<String>), String> {
    let all = statements(source);
    let (name, nth) = name.split_once(':').unwrap_or((name, "1"));
    let nth: usize = nth.parse().map_err(|_| format!("'{nth}' is not a count"))?;
    let (kind, name) = name.split_once(' ').map_or((None, name), |(k, n)| (Some(k), n));
    let found = all
        .iter()
        .filter(|s| match (kind, name) {
            (Some(k), n) => s.kind == k && s.name == n,
            (None, "show" | "use" | "change") => s.kind == name,
            // `touch`, `pin`, .. unless something goes by that name
            (None, n) if s.name.is_empty() && s.kind == n && n != "@" => all.iter().all(|s| s.name != n),
            (None, n) => s.name == n,
        })
        .nth(nth.saturating_sub(1));
    let code = code.trim();
    let whole = code.starts_with('@')
        || KINDS
            .iter()
            .any(|k| code.strip_prefix(k).is_some_and(|r| r.starts_with([' ', '\t'])));
    // `for i in 0..3: box(..)` is a value; a loop of statements names their kind after the colon
    let loops_a_shape = code.starts_with("for ")
        && code.split_once(':').is_some_and(|(_, r)| !r.trim_start().starts_with('@') && !KINDS.contains(&word_at(r.trim_start().as_bytes(), 0)));
    let whole = whole && !(loops_a_shape && found.is_some_and(|s| s.kind == "let"));
    let Some(old) = found else {
        if !whole {
            let names: Vec<&str> =
                all.iter().map(|s| s.name.as_str()).filter(|n| !n.is_empty()).collect();
            let near = crate::diag::closest(name, names.iter().copied())
                .map(|n| format!("; did you mean '{n}'?"))
                .unwrap_or_default();
            return Err(format!(
                "there is no statement called '{name}'{near} (have: {}). To add one, give the whole statement, such as 'let {name} = ...'",
                names.join(", ")
            ));
        }
        return Ok((format!("{}\n{code}\n", source.trim_end()), None));
    };
    let text = if code.is_empty() || whole {
        code.to_string()
    } else {
        let was = &source[old.start..old.end];
        let head = match old.kind {
            "show" => "show ".to_string(),
            "@" => "@ ".to_string(),
            "use" | "change" | "skeleton" => {
                return Err(format!("give the whole '{}' statement, starting with that word", old.kind))
            }
            _ => match value_at(was) {
                Some(at) => format!("{} ", &was[..=at]),
                None => return Err(format!("'{name}' has no '='; give the whole statement")),
            },
        };
        head + code
    };
    let first = old.kind == "let" && !all.iter().take_while(|s| s.start < old.start)
        .any(|s| s.kind == "let" && s.name == old.name);
    let new = format!("{}{text}{}", &source[..old.start], &source[old.end..]);
    Ok((new, first.then(|| old.name.clone())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow_reference_line_of(bytes: &[u8], at: usize) -> usize {
        1 + bytes[..at.min(bytes.len())].iter().filter(|c| **c == b'\n').count()
    }

    #[test]
    fn flow_spans_and_lines_keep_utf8_crlf_at_loop_and_malformed_text_exact() {
        let source = concat!(
            "show \"café\"\r\n",
            "\r\n",
            "# note λ\r\n",
            "@key \"é\"\r\n",
            "for i in 0..2 {\r\n",
            "  @nested\r\n",
            "  let a = \"🧵\"\r\n",
            "}\r\n",
            "let broken = \"open\r\n",
            "show end\r\n",
        );
        let got = statements(source);
        let expected = [
            ("show", "", "show \"café\"", 1, 1),
            ("@", "", "@key \"é\"\r", 4, 4),
            (
                "for",
                "",
                "for i in 0..2 {\r\n  @nested\r\n  let a = \"🧵\"\r\n}",
                5,
                8,
            ),
            ("let", "broken", "let broken = \"open\r\n", 9, 9),
            ("show", "", "show end", 10, 10),
        ];
        assert_eq!(got.len(), expected.len(), "{got:?}");
        for (statement, (kind, name, span, line, last_line)) in got.iter().zip(expected) {
            let start = source.find(span).expect("expected span in source");
            assert_eq!(statement.kind, kind);
            assert_eq!(statement.name, name);
            assert_eq!(statement.start, start);
            assert_eq!(statement.end, start + span.len());
            assert_eq!(&source[statement.start..statement.end], span);
            assert_eq!((statement.line, statement.last_line), (line, last_line));
            assert_eq!(statement.line, flow_reference_line_of(source.as_bytes(), statement.start));
            assert_eq!(
                statement.last_line,
                flow_reference_line_of(source.as_bytes(), statement.end.saturating_sub(1).max(statement.start)),
            );
        }
    }

    #[test]
    #[ignore = "slow reference comparison probe for 10K statements"]
    fn flow_line_cursor_matches_reference_for_10k_statements() {
        let mut source = String::with_capacity(160_000);
        for n in 0..10_000 {
            source.push_str(&format!("show item_{n}\r\n"));
        }
        let got = statements(&source);
        assert_eq!(got.len(), 10_000);
        for statement in &got {
            assert_eq!(
                statement.line,
                flow_reference_line_of(source.as_bytes(), statement.start),
            );
            assert_eq!(
                statement.last_line,
                flow_reference_line_of(
                    source.as_bytes(),
                    statement.end.saturating_sub(1).max(statement.start),
                ),
            );
        }
    }

    #[test]
    fn lines_without_a_name_go_by_their_kind() {
        let src = "part a = box(1m, 1m, 1m)\ntouch a b near (0m, 0m, 0m) within 3cm\ntouch a c near (0m, 0m, 0m) within 3cm\n";
        let new = replace(src, "touch:2", "touch a c near (0m, 0m, 0m) within 1cm").unwrap();
        assert!(new.contains("a b near (0m, 0m, 0m) within 3cm") && new.contains("a c near (0m, 0m, 0m) within 1cm") && !new.contains("a c near (0m, 0m, 0m) within 3cm"), "{new}");
        assert!(!replace(src, "touch", "").unwrap().contains("touch a b"));
        // a name comes first
        let new = replace("let pin = 1cm\npin a b\n", "pin", "2cm").unwrap();
        assert_eq!(new, "let pin = 2cm\npin a b\n");
    }

    #[test]
    fn a_loop_can_be_the_value_of_a_let() {
        let src = "let ribs = box(1m, 1m, 1m)\nshow ribs\n";
        let new = replace(src, "ribs", "for z in 0..3: (box(1m, 1m, 1m) |> move(0m, 0m, z*2m))").unwrap();
        assert!(new.starts_with("let ribs = for z in 0..3: ("), "{new}");
        crate::compile(&new, &[]).unwrap();
        // a loop of statements still takes the place of the whole one
        let new = replace(src, "ribs", "for z in 0..3: let r{z} = box(1m, 1m, 1m)").unwrap();
        assert!(new.starts_with("for z in 0..3: let"), "{new}");
    }

    const RIG: &str = "use \"parts\"\nfn leg(h, r = 3cm) = cylinder(r, h)\nshow sphere(30cm)\nchange \"x*\" |> paint(\"#222222\")\nskeleton s on body {\n  chain spine 2 = [0m,0m,0m] [0m,0m,1m]\n}\nmorph fat = wide(0.1)\nclip swim 1s = swim(spine)\n";

    fn kinds(source: &str) -> Vec<(&'static str, String)> {
        statements(source).into_iter().map(|s| (s.kind, s.name)).collect()
    }

    #[test]
    fn every_statement_is_cut_out() {
        let got = kinds(RIG);
        let want = [("use", ""), ("fn", "leg"), ("show", ""), ("change", ""), ("skeleton", "s"), ("morph", "fat"), ("clip", "swim")];
        assert_eq!(got.len(), want.len(), "{got:?}");
        for (g, w) in got.iter().zip(want) {
            assert_eq!((g.0, g.1.as_str()), w);
        }
    }

    #[test]
    fn the_new_words_are_ordinary_names_elsewhere() {
        // not first on their line, or used as a name or a call
        let s = "let a = box(1m, 1m, 1m)\nlet use = 2\nshow a |>\n  change(\"q\", move(y: 1cm)) + pick(a, \"clip\") + morph\nshow a + skeleton\n";
        assert_eq!(kinds(s).iter().map(|k| k.0).collect::<Vec<_>>(), ["let", "let", "show", "show"]);
    }

    #[test]
    fn replace_keeps_defaults_and_finds_lines_by_word() {
        let s = replace(RIG, "leg", "box(r, h, r)").unwrap();
        assert!(s.contains("fn leg(h, r = 3cm) = box(r, h, r)\n"), "{s}");
        let s = replace(RIG, "clip swim", "clip swim 2s = swim(spine)").unwrap();
        assert!(s.contains("clip swim 2s") && !s.contains("swim 1s"));
        let s = replace(RIG, "change", "change \"y*\" |> paint(\"#000000\")").unwrap();
        assert!(s.contains("change \"y*\"") && !s.contains("\"x*\""));
        assert!(replace(RIG, "s", "[0m,0m,0m]").unwrap_err().contains("whole 'skeleton'"));
    }
}
