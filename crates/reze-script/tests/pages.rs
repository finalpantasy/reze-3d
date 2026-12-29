//! The short examples in the guide pages must build when copied.

const PAGES: [&str; 14] = [
    include_str!("../GUIDE.md"),
    include_str!("../../../docs/words.md"),
    include_str!("../../../docs/looks.md"),
    include_str!("../../../docs/organic.md"),
    include_str!("../../../docs/motion.md"),
    include_str!("../../../docs/sim.md"),
    include_str!("../../../docs/materials.md"),
    include_str!("../../../docs/modifiers.md"),
    include_str!("../../../docs/surfaces.md"),
    include_str!("../../../docs/creatures.md"),
    include_str!("../../../docs/export.md"),
    include_str!("../../../docs/scene.md"),
    include_str!("../../../docs/paint.md"),
    include_str!("../../../docs/atlas.md"),
];

/// A whole line for an example written between backticks, or None for a pattern or a single word.
fn line_of(t: &str) -> Option<String> {
    let pattern = t.contains("...") || t.contains("(..") || t.contains("..)") || t.contains('?') || t.contains("shape");
    if pattern || !t.contains('(') || !t.contains("|>") {
        return None;
    }
    let first = t.split('(').next().unwrap();
    Some(match first {
        "paint" | "lacquer" | "texture" => format!("show box(60cm,40cm,30cm) |> {t}"),
        _ if t.starts_with("|> ") => format!("show box(60cm,40cm,30cm) |> paint(\"#8899aa\", 0.5) {t}"),
        _ if t.starts_with("show ") => t.into(),
        _ if first.chars().all(|c| c.is_ascii_lowercase() || c == '_') => format!("show {t}"),
        _ => return None,
    })
}

#[test]
fn short_examples_build_when_copied() {
    let (mut tried, mut bad) = (0, Vec::new());
    for page in PAGES {
        let prose: String = page.split("```").step_by(2).collect();
        for t in prose.lines().flat_map(|l| l.split('`').skip(1).step_by(2)) {
            let Some(line) = line_of(t) else { continue };
            tried += 1;
            let Err(e) = reze_script::compile(&line, &[]) else { continue };
            // names and files that stand for the reader's own; `res` wants a texture before it
            if !["I don't know the name", "can't open", "res: works on"].iter().any(|own| e.contains(own)) {
                bad.push(format!("{t}\n  {e}"));
            }
        }
    }
    assert!(tried > 25, "only {tried} examples found");
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
