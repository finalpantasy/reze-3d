//! The language page by topic, and the example scripts, both searchable.

use reze_script::diag::SIGNATURES;

macro_rules! examples {
    ($($name:literal),+ $(,)?) => {
        pub const EXAMPLES: &[(&str, &str)] =
            &[$(($name, include_str!(concat!("../../reze-script/examples/", $name, ".rz")))),+];
    };
}

examples!(
    "barrel",
    "bench",
    "bookshelf",
    "bottle",
    "bucket",
    "car_wheel",
    "cart_wheel",
    "chair",
    "column",
    "crate",
    "desk_lamp",
    "drawer_unit",
    "door",
    "fence",
    "fish",
    "garden_rail",
    "gear",
    "hammer",
    "mug",
    "pipe_elbow",
    "pipe_manifold",
    "planter",
    "porch",
    "rock_garden",
    "screwdriver",
    "shop_sign",
    "sofa",
    "stairs",
    "stool",
    "stool_circle",
    "street_sign",
    "table",
    "walking_table",
    "window",
    "wrench",
);

fn words(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(|w| if w.len() > 3 { w.trim_end_matches('s') } else { w }.to_string())
        .collect()
}

/// Whole pages kept off the front page: (words that ask for it, its text).
const PAGES: &[(&[&str], &str)] = &[
    (&["scene file", "scenefile", "finished model", "many model", "whole model"], include_str!("../../../docs/scenefile.md")),
    (&["ship", "profile", "lod", "collision shape", "game", "game file", "detail level"], include_str!("../../../docs/gameready.md")),
    (&["expect", "expectation", "acceptance", "requirement"], include_str!("../../../docs/expect.md")),
    (&["paint", "painting", "coat", "mask", "streak", "stencil", "worn"], include_str!("../../../docs/paint.md")),
    (&["headlamp", "headlight", "head lamp", "head light", "car lamp", "fog lamp", "taillight", "tail lamp"], include_str!("../../../docs/headlamp.md")),
    (&["word", "words", "all word", "every word", "vocabulary", "index"], include_str!("../../../docs/words.md")),
    (&["look", "looks", "real", "realistic", "realism"], include_str!("../../../docs/looks.md")),
    (&["organic", "blend", "melt", "sculpt", "tree", "rock", "grass"], include_str!("../../../docs/organic.md")),
    (&["loop", "list", "detail", "fineness", "triangle", "smooth bend"], include_str!("../../../docs/scriptfix.md")),
    (&["motion", "joint", "hinge", "clip", "drive", "linkage", "moving parts"], include_str!("../../../docs/motion.md")),
    (&["physic", "physics", "sim", "cloth", "rope", "chain", "flag", "drop"], include_str!("../../../docs/sim.md")),
    (&["material", "materials", "glass", "lettering", "texture", "wear", "dirt", "grime", "rust", "wet", "weathering", "layer", "scan", "shade", "occlusion"], include_str!("../../../docs/materials.md")),
    (&["modifier", "modify", "deform", "copie", "copy", "edit face"], include_str!("../../../docs/modifiers.md")),
    (&["terrain", "land", "landscape", "ground", "hill", "grading"], include_str!("../../../docs/terrain.md")),
    (&["surface", "surfaces", "wrap_on", "knurl", "emboss", "height_grid", "skin", "panel", "opening", "wing", "car body", "hull", "patch", "loft"], include_str!("../../../docs/surfaces.md")),
    (&["creature", "skeleton", "rig", "walk", "animal", "morph", "shape key"], include_str!("../../../docs/creatures.md")),
    (&["gear", "gears", "bevel gear", "worm", "helical", "ring gear"], include_str!("../../../docs/gears.md")),
    (&["export", "zstd", "ktx2", "pack", "compres", "compress", "small", "size", "small file", "file size"], include_str!("../../../docs/export.md")),
    (&["placing", "place", "scene", "contact", "measure", "light", "night", "dusk", "camera", "reuse", "file", "name"], include_str!("../../../docs/scene.md")),
];

/// Other words people ask with, and the word the pages use.
const ALIASES: [(&[&str], &str); 8] = [
    (&["tire", "tyre", "rim"], "wheel"),
    (&["stripe", "band", "gradient", "image", "picture", "logo", "mask", "project", "pattern"], "decal"),
    (&["sweep", "pipe", "path"], "tube"),
    (&["symmetry", "flip"], "mirror"),
    (&["edit", "vertex", "vertice"], "edit face"),
    (&["overlap", "gap", "collision"], "contact"),
    (&["illuminate", "lamp", "lighting", "lit", "spotlight"], "light"),
    (&["smaller", "compression", "megabyte", "mb", "optimize"], "export"),
];

/// What to ask instead, when no page has the word.
const TOPICS: &str = "words (every word by purpose), looks, motion, placing, parts, organic, surfaces, modifiers, materials, creatures, physics, light, headlamp, export, ship";

/// Short, runnable answers for agents and readers working one operation at a time.
fn quick(topic: &str) -> Option<String> {
    if matches!(topic, "parts" | "part") {
        let parts = reze_script::library();
        let mut out = String::from("use \"parts\"\nAsk reze guide NAME for arguments. Full list with defaults in reze guide parts.\n");
        for line in parts.lines().skip(1).filter(|l| !l.is_empty()) {
            if let Some((name, _)) = line.trim_start().split_once('(') {
                out.push(' ');
                out.push_str(name);
            } else {
                out.push('\n');
                out.push_str(line);
                out.push_str(" —");
            }
        }
        return Some(out);
    }
    let key = match topic {
        "" => "start",
        "modifier" => "modifiers",
        "painting" | "mask" => "paint",
        "look" => "looks",
        "word" | "index" => "words",
        "surface" => "surfaces",
        "material" => "materials",
        "creature" => "creatures",
        other => other,
    };
    for section in include_str!("../../../docs/quick.md").split("\n## ").skip(1) {
        let (title, example) = section.split_once('\n')?;
        if title == key {
            let more = if key == "start" { "reze guide".to_string() } else { format!("reze guide {key}") };
            return Some(format!("{}\n\nMore in {more}.", example.trim()));
        }
    }
    None
}

pub fn guide(topic: &str) -> String {
    let exact = topic.trim().to_lowercase();
    if let Some(rest) = exact.strip_prefix("quick").filter(|s| s.is_empty() || s.starts_with(char::is_whitespace)) {
        let word = rest.trim();
        return quick(word).unwrap_or_else(|| full_guide(word));
    }
    full_guide(topic)
}

/// The whole page without a topic; a subject's own page; else the paragraphs and built-ins that
/// mention the words.
fn full_guide(topic: &str) -> String {
    let page = reze_script::GUIDE.trim_end().to_string();
    let exact = topic.trim().to_lowercase();
    let name = exact.strip_suffix("()").unwrap_or(&exact).trim_end();
    let signature = SIGNATURES.iter().find(|s| s.0 == name);
    // Search folds plurals. A known name like torus or streaks must keep its spelling.
    let want = if signature.is_some() { vec![name.to_string()] } else { words(topic) };
    if want.is_empty() {
        return page;
    }
    let asked = want.join(" ");
    if let Some(&(_, call)) = signature {
        // Parentheses ask for the arguments alone. Keep the import warning
        // about units even for this spelling.
        if name != exact && name != "import" {
            return call.to_string();
        }
        // Some operations also lead to a full topic. Answer with the section
        // that teaches the operation and keep the topic itself available.
        if let Some((names, text)) = PAGES.iter().find(|p| p.0.contains(&name) && p.0[0] != name) {
            let pattern = format!("{name}(");
            let refers = |line: &str| line.match_indices(&pattern).any(|(at, _)| {
                !line[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_')
            });
            let mut sections = text.split("\n## ");
            if let Some(section) = sections.find(|s| refers(s)) {
                let title = if section.starts_with('#') { "" } else { "## " };
                let topic = names.get(1).filter(|w| w.strip_suffix('s') == Some(names[0])).unwrap_or(&names[0]);
                return format!("{call}\n\n{title}{}\n\nSee reze guide {topic} for the full page.", section.trim_end());
            }
            return format!("{call}\n\n{}", text.trim_end());
        }
    } else if let Some(mut help) = reze_script::part_help(&exact) {
        // a part can also be a word of a wider subject
        if let Some((_, ours)) = ALIASES.iter().find(|a| a.0.contains(&exact.as_str())) {
            help += &format!("\nAlso see: reze guide {ours}");
        }
        if let Some((_, page)) = PAGES.iter().find(|p| p.0.contains(&asked.as_str())) {
            help = format!("{help}\n\n{}", page.trim_end());
        }
        return help;
    }
    // a word from another tool: say ours first
    if let [word] = want.as_slice() {
        if let Some((ours, example)) = reze_script::foreign::here(word) {
            let more = reze_script::diag::SIGNATURES.iter().find(|s| s.0 == ours).map(|s| format!("\n{}", s.1)).unwrap_or_default();
            let page = ALIASES.iter().any(|a| a.0.contains(&word.as_str())) || PAGES.iter().any(|p| p.0.contains(&word.as_str()));
            if !page {
                return format!("'{word}' is `{ours}` here, as in: {example}{more}\nEvery word by purpose: `reze guide words`");
            }
        }
    }
    let is = |words: &[&str]| words.contains(&asked.as_str());
    if is(&["part", "library", "parts library", "part library", "use part"]) {
        return reze_script::library();
    }
    if let Some((_, text)) = PAGES.iter().find(|p| is(p.0)) {
        return text.trim_end().to_string();
    }
    // a stray mention of the word on some page must not hide the page about the thing
    if let [word] = want.as_slice() {
        if !SIGNATURES.iter().any(|s| s.0 == word) {
            if let Some((_, ours)) = ALIASES.iter().find(|a| a.0.contains(&word.as_str())) {
                return format!("'{topic}' is under '{ours}':\n{}", guide(ours));
            }
        }
    }
    // The word index mentions "import" in a long list. Show how to keep a
    // supplied GLB at its authored scale instead of printing that whole list.
    if exact.strip_suffix("()").unwrap_or(&exact).trim_end() == "import" {
        if let Some(&(_, signature)) = SIGNATURES.iter().find(|s| s.0 == "import") {
            return format!(
                "{signature}\npart scan = import(\"model.glb\")\n\
                 Paths are relative to the script. GLB uses meters, Y up. Omit overrides to keep its size. \
                 Giving 1mm for a GLB shrinks it to 1/1000 scale.\n\
                 For a Z-up OBJ measured in millimeters use import(\"part.obj\", 1mm, \"z\"). \
                 The unit is a length per file unit. Paint replaces the imported finish.\n\
                 For animated or skinned GLB/glTF files, import keeps the node hierarchy, textures, skins and transform clips by default. \
                 For a static copy use import(\"model.glb\", rig: false) or append |> still(). \
                 Script imports do not support morph targets or their weight tracks."
            );
        }
    }
    // the word itself counts double, so "bevel" ranks above "bevel_edges"
    let score = |text: &str| {
        let low = text.to_lowercase();
        let whole = words(text);
        want.iter().filter(|w| low.contains(w.as_str())).map(|w| 1 + whole.contains(w) as usize).sum::<usize>()
    };
    let index = include_str!("../../../docs/words.md");
    let all = PAGES.iter().filter(|p| p.1 != index).fold(page.clone(), |all, p| format!("{all}\n\n{}", p.1));
    // the index names every word, so it only answers when no page does
    let search = |text: &str| -> Vec<String> {
        // a heading starts a block of its own, so lake() does not come along with weathered()
        let text = text.replace("\n## ", "\n\n## ");
        let mut found: Vec<String> = text
            .split("\n\n")
            .flat_map(|p| {
                // lists are long enough to search line by line
                if p.starts_with("Shapes:") || p.starts_with("**") || p.contains("\n- ") {
                    p.split('\n').collect::<Vec<_>>()
                } else {
                    vec![p]
                }
            })
            .filter(|p| score(p) > 0)
            .map(|p| only_lines_with(p, &want))
            .collect();
        // the section about the word comes first
        let titled = |p: &str| p.starts_with("## ") && score(p.lines().next().unwrap_or_default()) > 0;
        found.sort_by_key(|p| std::cmp::Reverse((titled(p), score(p))));
        found.truncate(4);
        let mut room = 2400usize;
        let mut first = true;
        found.retain(|p| {
            let fits = std::mem::take(&mut first) || p.len() <= room;
            if fits {
                room = room.saturating_sub(p.len());
            }
            fits
        });
        found
    };
    let mut found = search(&all);
    if found.is_empty() {
        found = search(index);
    }
    let calls: Vec<&str> = SIGNATURES.iter().filter(|s| want.iter().any(|w| s.0 == w)).map(|s| s.1).collect();
    let mut out = calls.join("\n");
    if !found.is_empty() {
        out = format!("{out}\n\n{}", found.join("\n\n")).trim().to_string();
    }
    if out.is_empty() {
        let other = want.iter().find_map(|w| ALIASES.iter().find(|a| a.0.contains(&w.as_str())));
        if let Some((_, word)) = other {
            return format!("nothing under '{topic}'; this is '{word}':\n{}", guide(word));
        }
        return format!("nothing about '{topic}'. Topics: {TOPICS}. Or ask with a built-in's name.");
    }
    out
}

/// A long example cut down to the lines that use the asked words, and the `use` lines they need. A long
/// section keeps its heading and the lines about the words, each to the end of its sentence.
fn only_lines_with(paragraph: &str, want: &[String]) -> String {
    let lines: Vec<&str> = paragraph.lines().collect();
    if !paragraph.starts_with("```") && paragraph.len() > 1500 {
        let mut open = false;
        let keep = |line: &&&str| {
            let low = line.to_lowercase();
            open = open || want.iter().any(|w| low.contains(w.as_str()));
            let kept = open || line.starts_with("## ");
            open &= !line.trim_end().ends_with(['.', ':', ';', '`']);
            kept
        };
        return lines.iter().filter(keep).copied().collect::<Vec<_>>().join("\n");
    }
    if !paragraph.starts_with("```") || lines.len() <= 8 {
        return paragraph.to_string();
    }
    let keep = |line: &&&str| {
        let low = line.to_lowercase();
        line.starts_with("```") || line.starts_with("use ") || want.iter().any(|w| low.contains(w.as_str()))
    };
    lines.iter().filter(keep).copied().collect::<Vec<_>>().join("\n")
}

fn head(source: &str) -> &str {
    source.lines().next().unwrap_or_default().trim_start_matches('#').trim()
}

/// The best example in full and the names of the next ones; every example when nothing is asked.
pub fn examples(find: &str) -> String {
    let want = words(find);
    let listing = || EXAMPLES.iter().map(|(n, s)| format!("{n}: {}", head(s))).collect::<Vec<_>>().join("\n");
    if want.is_empty() {
        return listing();
    }
    let mut ranked: Vec<(usize, &str, &str)> = EXAMPLES
        .iter()
        .map(|&(name, source)| {
            let (title, body) = (head(source).to_lowercase(), source.to_lowercase());
            let score = want
                .iter()
                .map(|w| {
                    let w = w.as_str();
                    100 * name.contains(w) as usize + 10 * title.contains(w) as usize + body.contains(w) as usize
                })
                .sum();
            (score, name, source)
        })
        .filter(|r| r.0 > 0)
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(b.1)));
    let Some(best) = ranked.first() else {
        return format!("nothing matches '{find}'. All of them:\n{}", listing());
    };
    let others: Vec<&str> = ranked.iter().skip(1).take(5).map(|r| r.1).collect();
    format!("{}.rz\n{}\nalso: {}", best.1, best.2.trim_end(), others.join(", "))
}

#[cfg(test)]
mod import_guide {
    use super::*;

    #[test]
    fn direct_import_help_explains_scale_and_units() {
        let text = guide("import");
        assert_eq!(text, guide("  IMPORT() "));
        assert_eq!(text, guide("import ()"));
        assert!(text.starts_with("import(\"file\", unit?, up?, rig?)\n"));
        assert!(text.contains("part scan = import(\"model.glb\")"));
        assert!(text.contains("meters") && text.contains("1/1000"));
        assert!(text.contains("import(\"part.obj\", 1mm, \"z\")"));
        assert!(text.contains("skins and transform clips") && text.contains("rig: false") && text.contains("still()"));
        assert!(text.contains("do not support morph targets"));
        assert!(text.chars().count() < 650);
    }

    #[test]
    fn one_word_gets_a_short_answer() {
        for word in ["bevel", "weathered", "chips", "scale", "shell", "crease"] {
            let text = guide(word);
            assert!(text.contains(word), "{word}: {text}");
            assert!(!text.contains("**Start a shape:**"), "{word} brings the whole index");
            assert!(text.len() < 3000, "{word}: {} bytes", text.len());
        }
        // a word only the index has is still found, by its own line
        assert!(guide("drop_slivers").contains("close_holes"));
    }

    #[test]
    fn other_guide_queries_keep_their_context() {
        assert_ne!(guide("import glb"), guide("import"));
        assert_ne!(guide("import(file)"), guide("import"));
        assert!(guide("panel").contains("opening("));
        assert!(guide("pipe").starts_with("'pipe' is under 'tube':"));
        assert!(guide("donut").contains("torus("));
        assert!(guide("small files").contains("etc1s"));
        assert_eq!(guide(""), reze_script::GUIDE.trim_end());
    }

    #[test]
    fn exact_names_keep_their_arguments_including_trailing_s() {
        for (name, signature) in SIGNATURES {
            if name.ends_with('s') {
                assert!(guide(name).starts_with(signature), "{name}");
            }
        }
        for name in ["wear", "glass", "torus", "paint", "res", "skin", "move"] {
            let text = guide(&format!("  {} () ", name.to_uppercase()));
            let signature = SIGNATURES.iter().find(|s| s.0 == name).unwrap().1;
            assert!(text.starts_with(signature) && text.len() < 350, "{name}: {} bytes", text.len());
        }
    }

    #[test]
    fn a_named_operation_gets_the_relevant_section_and_a_route_to_the_page() {
        for (word, example, topic) in [
            ("wear", "wear(0.6)", "materials"),
            ("dirt", "fills", "materials"),
            ("glass", "clear_glass(", "materials"),
            ("panel", "opening(", "surfaces"),
            ("skin", "outline", "surfaces"),
            ("cloth", "cloth(", "physics"),
        ] {
            let text = guide(word);
            let full = guide(topic);
            assert!(text.len() < 2600 && text.len() < full.len(), "{word}: {} bytes", text.len());
            assert!(text.contains(example) && text.contains(&format!("reze guide {topic}")), "{text}");
        }
        assert_eq!(guide("materials"), include_str!("../../../docs/materials.md").trim_end());
        assert_eq!(guide("paint"), include_str!("../../../docs/paint.md").trim_end());
    }

    #[test]
    fn quick_pages_include_checked_examples_and_keep_the_full_topic() {
        for topic in ["", "materials", "paint", "motion", "placing", "modifiers", "organic", "surfaces", "physics", "creatures", "looks", "words"] {
            let short = guide(&format!("  QUICK   {topic}  "));
            assert!(short.len() <= 1300 && short.len() < guide(topic).len(), "{topic}: {} bytes", short.len());
            let code = short.split_once("```rz\n").unwrap().1.split_once("\n```").unwrap().0;
            reze_script::compile(code, &[]).unwrap_or_else(|e| panic!("{topic}: {e}"));
            assert!(short.contains(format!("reze guide {topic}").trim_end()), "{topic}");
        }
        assert_eq!(guide("quick materials"), guide("quick material"));
        assert_eq!(guide("quick wear()"), guide("wear()"));
        assert_eq!(guide("quick import"), guide("import"));
        assert_eq!(guide("quick unknown_topic"), guide("unknown_topic"));
        assert_eq!(guide(""), reze_script::GUIDE.trim_end());
    }

    #[test]
    fn quick_parts_lists_all_calls_without_the_long_descriptions() {
        let text = guide("quick parts");
        assert!(text.starts_with("use \"parts\"") && text.len() < 1800, "{} bytes", text.len());
        for line in reze_script::library().lines().filter(|l| l.starts_with("  ")) {
            let name = line.trim().split_once('(').unwrap().0;
            assert!(text.split_whitespace().any(|w| w == name), "{name}");
        }
    }
}
