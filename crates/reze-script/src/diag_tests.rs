//! Tests of the suggestions, kept apart from [`super`].

use super::*;

const DOCS: [&str; 3] = [
    include_str!("../../../docs/modifiers.md"),
    include_str!("../../../docs/creatures.md"),
    include_str!("../../../docs/scene.md"),
];

/// Words written as calls between backticks or in code blocks.
fn called(doc: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for code in doc.split('`').skip(1).step_by(2) {
        for (at, _) in code.match_indices('(') {
            let head = &code[..at];
            let from = head.rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_').map_or(0, |i| i + 1);
            if head[from..].starts_with(|c: char| c.is_ascii_lowercase()) {
                out.push(&head[from..]);
            }
        }
    }
    out
}

#[test]
fn every_documented_word_has_a_signature() {
    // names the examples make up for themselves
    const THEIRS: [&str; 11] = ["step", "leg_", "big_leg", "chest", "ladder", "door", "hose", "bolt", "check", "fish", "ladder1"];
    let known = |w: &str| SIGNATURES.iter().any(|s| s.0 == w) || part_named(w).is_some();
    let missing: Vec<&str> = DOCS.iter().flat_map(|d| called(d)).filter(|w| !known(w) && !THEIRS.contains(w)).collect();
    assert!(missing.is_empty(), "no signature for {missing:?}");
}

#[test]
fn a_slip_in_a_new_word_is_put_right() {
    for (bad, good) in [
        ("show box(1m,1m,1m) |> rign(6, 2m)", "ring"),
        ("show box(1m,1m,1m) |> remseh(20cm)", "remesh"),
        ("let a = box(1m,1m,1m)\nshow a + plcae(a, on: a)", "place"),
    ] {
        let all = check(bad, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
        assert!(all[0].problem.contains(&format!("did you mean '{good}'")), "{}", all[0]);
    }
}

#[test]
fn a_part_without_its_use_line_says_so() {
    let all = check("show bolt(10mm, 40mm)", (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
    assert!(all[0].to_string().contains("use \"parts\""), "{}", all[0]);
}

#[test]
fn a_function_written_with_let_is_told_to_use_fn() {
    for (bad, good) in [
        ("let brass = paint(\"#b08d57\", 0.3, 1)\nshow box(1m,1m,1m) |> brass", "fn brass(s) = s |> paint("),
        ("let arm(x) = box(1m,1m,1m) |> move(x,0m,0m)\nshow arm(1m)", "fn arm(x) = box("),
    ] {
        let all = check(bad, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
        assert!(all[0].to_string().contains(good), "{}", all[0]);
    }
}

/// A page that says "no" to something the language has sends a builder the wrong way.
/// If the word means something else, the row's proof says so: not `word`.
#[test]
fn coverage_page_does_not_deny_a_word() {
    let page = include_str!("../../../docs/coverage.md");
    let plain = |w: &str| w.to_lowercase().trim_end_matches('s').to_string();
    let mut rows = 0;
    for line in page.lines().filter(|l| l.starts_with("| ")) {
        let cells: Vec<&str> = line.split(" | ").collect();
        if cells.len() < 3 {
            continue;
        }
        rows += 1;
        if !cells[1].trim().starts_with("no") {
            continue;
        }
        for word in cells[0].split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| w.len() > 3).map(plain) {
            for (name, _) in SIGNATURES {
                let same = name.split('_').any(|part| plain(part) == word);
                assert!(!same || cells[2].contains(&format!("not `{name}`")), "docs/coverage.md says no to '{}', but there is `{name}`", cells[0]);
            }
        }
    }
    assert!(rows > 80, "{rows}");
}

/// The page of words by purpose holds every word, and the ones other tools use lead to it.
#[test]
fn the_word_page_is_complete() {
    let page = include_str!("../../../docs/words.md");
    let words: HashSet<&str> = page.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').collect();
    let missing: Vec<&str> = SIGNATURES.iter().map(|s| s.0).filter(|w| !words.contains(w)).collect();
    assert!(missing.is_empty(), "docs/words.md lacks {missing:?}");
}

#[test]
fn radians_are_told_how_to_become_an_angle() {
    for bad in [
        "warp wind(r) = [(r + x)*cos(z/r), y, (r + x)*sin(z/r)]\nshow box(1m,1m,1m) |> wind(2m)",
        "warp wind(r, a) = [(r + x)*cos(z/r + a), y, z]\nshow box(1m,1m,1m) |> wind(2m, 90deg)",
    ] {
        let all = check(bad, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
        let text = all[0].to_string();
        assert!(text.contains("times 57.3deg") && !text.contains("form:"), "{text}");
    }
}

/// A tight bend given as a sum of its own is mended whole, and one mistake is told once.
#[test]
fn a_tight_bend_is_mended_in_one_go() {
    let s = "let r = 1cm\nshow tube(r*2, r*0.5, 0m,0m,0m, 0m,50cm,0m, 40cm,50cm,0m)";
    let e = check(s, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0].fixed.as_deref(), Some("show tube(r*2, r*2*1.5, 0m,0m,0m, 0m,50cm,0m, 40cm,50cm,0m)"));
    let s = "let r = 1cm\nshow prism(r*2, r*4, 0m,0m,1cm, 60cm,0m,1cm, 0m,40cm,1cm)";
    let e = check(s, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].fixed.as_deref().is_some_and(|f| f.starts_with("show prism(r*2, 0m, ")), "{e:?}");
}

#[test]
fn a_loop_count_never_gets_a_unit() {
    let s = "show for i in 0..4: box(0.2, 1m, 1m) |> move(30cm*i, 0m, 0m)";
    let e = check(s, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
    assert_eq!(e.len(), 1, "{e:?}");
    assert_eq!(e[0].fixed.as_deref(), Some("show for i in 0..4: box(0.2m, 1m, 1m) |> move(30cm*i, 0m, 0m)"));
}

/// `scale` takes factors: the suggestion for lengths keeps the sizes and builds as pasted.
#[test]
fn lengths_given_to_scale_become_sizes() {
    let given = (&[][..], std::path::Path::new("."), (crate::Share::Off, false, false));
    for s in [
        "show scale(sphere(1m, 48), 11.5cm, 6.6cm, 7cm)",
        "show sphere(1m, 48) |> scale(11.5cm, 6.6cm, 7cm)",
        "let egg = sphere(1m, 48)\nshow scale(egg, 2m)",
    ] {
        let all = check(s, given).err().expect("an error");
        assert_eq!(all.len(), 1, "{all:?}");
        let fixed = all[0].fixed.clone().unwrap_or_else(|| panic!("no suggestion: {}", all[0]));
        assert!(fixed.contains("/width(") && !fixed.contains("48m"), "{fixed}");
        let mended = s.replace(s.lines().last().unwrap(), &fixed);
        assert!(check(&mended, given).is_ok(), "{mended}");
    }
}

/// After a `use` that fails, the names it would have brought are not each reported as a fault.
#[test]
fn a_failed_use_is_told_once() {
    let s = "use \"not-there.rz\"\nshow ext + broken\npart a at (0m,0m,0m) on body = mounts\ntouch body a\ntouch body a";
    let e = check(s, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
    assert_eq!(e.len(), 1, "{e:?}");
    let text = e[0].to_string();
    assert!(e[0].line == 1 && text.contains("not-there.rz") && text.contains("held back: 4 later errors"), "{text}");
}

/// A suggestion equal to the line is none, and a loop counter in a sum gets no unit.
#[test]
fn a_line_is_never_its_own_suggestion() {
    let found = |s: &str| check(s, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
    let e = found("fn o(h) = outline(0, for i in 0..12: [5cm*cos(i*30deg), i*30deg, 0mm]) |> move(0m, 0m, h)\nshow skin(0m, 0m, o(0m), o(10cm))");
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e.iter().all(|d| d.fixed.as_deref().map(str::trim) != Some(d.text.trim())), "{e:?}");
    let (sound, other) = candidates("let a = for i in 0..9: box(161 - i, 2, 3cm)", "box: value 1 should be a length", &[]);
    assert!(!sound.is_empty() && sound.iter().chain(&other).all(|c| !c.contains("161m")), "{sound:?}");
}

fn faults(s: &str) -> Vec<Diagnostic> {
    check(s, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error")
}

/// The form and the suggestion belong to the call that failed, not to the first one on the line.
#[test]
fn an_error_points_at_its_own_call() {
    let e = faults("show box(30cm,30cm,10cm) |> bevel(5mm,3) |> texture(\"checker\", \"#b3804d\", \"#663b1f\")");
    let text = e[0].to_string();
    assert!(e.len() == 1 && text.contains("texture: value 2 should be a length"), "{text}");
    assert!(text.contains("form: shape |> texture(") && !text.contains("3m"), "{text}");
    let text = faults("show box(30cm,30cm,10cm) |> bevel(5mm,3) |> texture(\"checker\")")[0].to_string();
    assert!(text.contains("\"checker\" needs the length of one repeat") && text.contains("form: shape |> texture("), "{text}");
    let text = faults("show box(30cm,30cm,10cm) |> bevel(5mm,3) |> texture()")[0].to_string();
    assert!(text.contains("texture takes 1 to 4 values after the shape, got 0") && text.contains("form: shape |> texture("), "{text}");
    let text = faults("show box(30cm,30cm,10cm) |> texture(\"wod\")")[0].to_string();
    assert!(text.contains("wod") && text.contains("try: show box(30cm,30cm,10cm) |> texture(\"wood\")"), "{text}");
    // not piped: the shape is a value like the others
    let text = faults("show paint(box(1m,1m,1m))")[0].to_string();
    assert!(text.contains("paint takes 2 to 4 values, got 1") && text.contains("form: shape |> paint("), "{text}");
    let text = faults("let a = 3\nshow box(1m,1m,1m) + (a |> bevel(1cm))")[0].to_string();
    assert!(text.contains("bevel: what stands before |> should be a shape"), "{text}");
    let text = faults("show box(1m,1m,1m)\n  |> rotate_y(30cm)")[0].to_string();
    assert!(text.contains("rotate_y: value 1 should be an angle"), "{text}");
}

/// Whatever is printed after `try:` builds.
#[test]
fn a_suggestion_builds() {
    let given = (&[][..], std::path::Path::new("."), (crate::Share::Off, false, false));
    for (s, want) in [
        ("show box(2,1m,1m)", 1),
        ("show box(2,3,4) |> move(1,2,3)", 1),
        ("show box(2,3,4) |> move(1,2,3) |> rotate_y(40)", 3),
        ("show box(2,3,4) |> bevel(5mm,3) |> move(1,0,0)", 2),
        // sides have no unit
        ("show box(2,3,4,5) |> move(1,2,3)", 2),
        // a checker needs its length, which nobody can guess
        ("show box(1m,1m,1m) |> rotate_y(40) |> texture(\"checker\", \"#b3804d\")", 0),
        ("show box(2,1m,1m) |> paint(3)", 0),
        ("show box(1m,1m,1m) |> paint(\"ff0000\") |> move(1, 0m, 0m)", 2),
        ("show box(2,1m,1m)\n  |> move(1,0m,0m)", 2),
    ] {
        let found = faults(s);
        assert_eq!(found.iter().filter(|d| d.fixed.is_some()).count(), want, "{s}\n{found:?}");
        // every line that is offered, put in, leaves a script that builds
        let mut mended: Vec<&str> = s.lines().collect();
        found.iter().filter_map(|d| Some((d.line, d.fixed.as_deref()?))).for_each(|(l, f)| mended[l - 1] = f);
        assert!(want == 0 || check(&mended.join("\n"), given).is_ok(), "{s}\n{found:?}");
    }
}

#[test]
fn a_shape_shown_as_a_name_is_a_part() {
    let found = faults("let slab = box(1m,4cm,60cm)\nshow slab as slab\nshow box(1m,1m,1m) |> move(0m,1m,0m) as lid");
    let lines: Vec<_> = found.iter().map(|d| d.fixed.as_deref().unwrap_or_default()).collect();
    assert_eq!(lines, ["part slab = slab", "part lid = box(1m,1m,1m) |> move(0m,1m,0m)"], "{found:?}");
}

#[test]
fn a_bevel_is_millimeters() {
    let found = faults("show box(1m,4cm,60cm) |> bevel(3, 2)");
    assert_eq!(found[0].fixed.as_deref(), Some("show box(1m,4cm,60cm) |> bevel(3mm, 2)"), "{found:?}");
}

#[test]
fn a_named_material_has_a_usual_size() {
    let made = |s: &str| check(s, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).map(|c| c.commands);
    let same = |a: &str, b: &str| assert_eq!(made(a).unwrap(), made(b).unwrap(), "{a}");
    same("show box(30cm,30cm,10cm) |> texture(\"wood\")", "show box(30cm,30cm,10cm) |> texture(\"wood\", 60cm)");
    same("show box(30cm,30cm,10cm) |> texture(\"wood\", \"#b3804d\", \"#663b1f\")", "show box(30cm,30cm,10cm) |> texture(\"wood\", 60cm, \"#b3804d\", \"#663b1f\")");
    same("show box(30cm,30cm,10cm) |> texture(\"wood\", color1: \"#b3804d\")", "show box(30cm,30cm,10cm) |> texture(\"wood\", 60cm, \"#b3804d\")");
    // a picture and a checker have none, every other kind does
    for kind in TEXTURES.into_iter().chain(crate::looks::NAMED.split(' ')) {
        assert_eq!(crate::looks::usual_repeat(kind).is_some(), kind != "checker", "{kind}");
    }
}

#[test]
fn unbraced_let_in_for_says_use_braces() {
    let s = "let brackets = for i in 0..2:\n  let dy = (if i == 0 then -6cm else 6cm)\n  box(1cm, 1cm, 1cm) |> move(0m, dy, 0m)\nshow brackets\n";
    let e = check(s, (&[], std::path::Path::new("."), (crate::Share::Off, false, false))).err().expect("an error");
    assert_eq!(e[0].line, 2, "{e:?}");
    let text = e[0].to_string();
    assert!(text.contains("needs braces"), "{text}");
    assert!(text.contains("for i in 0..n: { let x = ...  shape }"), "{text}");
    assert!(!text.contains("not 'dy'"), "{text}");
    assert!(!text.contains("form: let name = value"), "{text}");
}

/// A sum after a `|>` step inside ( ) gets the same answer as one on a line of its own.
#[test]
fn a_sum_after_a_piped_step_in_brackets_says_where_brackets_go() {
    let hint = "'|>' binds last, so put ( ) round each piped shape";
    for (wrong, right) in [
        (
            "show (box(1m,1m,1m) |> bevel(2cm, 2) - box(20cm,2m,20cm))",
            "try: show ((box(1m,1m,1m) |> bevel(2cm, 2)) - box(20cm,2m,20cm))",
        ),
        (
            "show (box(1m,1m,1m) |> bevel(2cm, 2) + box(20cm,2m,20cm)) |> move(0m,1m,0m)",
            "try: show ((box(1m,1m,1m) |> bevel(2cm, 2)) + box(20cm,2m,20cm)) |> move(0m,1m,0m)",
        ),
        (
            "show box(1m,1m,1m) |> cut(box(20cm,2m,20cm) |> bevel(1cm) + box(10cm,3m,10cm))",
            "try: show box(1m,1m,1m) |> cut((box(20cm,2m,20cm) |> bevel(1cm)) + box(10cm,3m,10cm))",
        ),
    ] {
        let text = faults(wrong)[0].to_string();
        assert!(text.contains(hint) && text.contains(right), "{text}");
    }
    // a bracket that is only missing is told as before
    let text = faults("show (box(1m,1m,1m) |> bevel(2cm, 2)")[0].to_string();
    assert!(!text.contains(hint), "{text}");
}

#[test]
fn edit_verification_stops_only_after_an_earlier_error() {
    let given: Given = (&[], std::path::Path::new("."), (crate::Share::Off, false, false));
    let bad = "show box(1m, 1m, 1m) |> texture(wood, 20cm)\n";
    let source = bad.repeat(4);
    let shown = inspect(&source, given).unwrap_err();
    assert_eq!(shown.iter().map(|d| d.line).collect::<Vec<_>>(), [1, 2, 3, 4]);
    let later = inspect_edit(&source, given, 3).unwrap_err();
    assert_eq!(later.len(), 1);
    assert_eq!(later[0].line, 1);
    assert_eq!(inspect_edit(&source, given, 1).unwrap_err(), shown);

    // The parser can encounter a later syntax problem before evaluation
    // reaches the bad material. Keep looking until a prior error is known.
    let syntax = format!("{bad}show box(1m, 1m, 1m)\nshow sphere(1m\n");
    let earlier = inspect_edit(&syntax, given, 2).unwrap_err();
    assert_eq!(earlier[0].line, 1, "{earlier:?}");
    assert!(inspect_edit("show box(1m, 1m, 1m)\n", given, 1).is_ok());
}
