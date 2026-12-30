use reze_glyph::{native_text_geometry, text_geometry, validate_native_inputs, Align, TextGeometry};

const PAIRS: &[(&str, &str)] = &[
    ("CAFÉ", "CAFE\u{301}"), ("München", "Mu\u{308}nchen"),
    ("rené", "rene\u{301}"), ("Ǻ", "A\u{30a}\u{301}"),
    ("CAFÉ AOR", "CAFE\u{301} AOR"), ("SÃO", "SA\u{303}O"),
    ("ÖL", "O\u{308}L"), ("Ç", "C\u{327}"), ("Č", "C\u{30c}"),
    ("Ő", "O\u{30b}"),
];

fn same_geometry(a: TextGeometry, b: TextGeometry) {
    assert_eq!(a.recipe, b.recipe, "extruded contours, holes and bounds must match exactly");
    assert_eq!(a.advance_m, b.advance_m);
    assert_eq!((a.regions, a.holes), (b.regions, b.holes));
}

#[test]
fn canonical_accents_match_real_native_engraving_geometry() {
    for &(composed, decomposed) in PAIRS {
        for align in [Align::Left, Align::Center, Align::Right] {
            for tracking in [0.0, 0.002] {
                let original = native_text_geometry(composed, 0.04, 0.003, tracking, align)
                    .unwrap_or_else(|err| panic!("stock precomposed {composed}: {err}"));
                validate_native_inputs(decomposed, 0.04, 0.003, tracking).unwrap();
                same_geometry(original, native_text_geometry(decomposed, 0.04, 0.003, tracking, align).unwrap());
            }
        }
    }
}

#[test]
fn canonical_accents_match_real_lab_geometry() {
    for &(composed, decomposed) in PAIRS {
        let original = text_geometry(composed, 0.04, 0.003, 0.00003)
            .unwrap_or_else(|err| panic!("stock precomposed {composed}: {err}"));
        same_geometry(original, text_geometry(decomposed, 0.04, 0.003, 0.00003).unwrap());
    }
}

#[test]
fn unsupported_marks_still_fail_before_geometry() {
    for text in ["\u{301}", "\u{301}Cafe", " \u{301}", "1\u{301}", ".\u{301}", "x\u{301}",
        "e\u{301}\u{301}", "e\u{34f}", "A\u{1ab0}", "Ω\u{301}", "A\nB", "A\u{10000}", "A\u{0180}"] {
        assert!(validate_native_inputs(text, 0.04, 0.003, 0.).is_err(), "accepted {text:?}");
        assert!(text_geometry(text, 0.04, 0.003, 0.00003).is_err(), "accepted {text:?}");
    }
    assert!(text_geometry("A\u{10000}", 0.04, 0.003, 0.00003).unwrap_err().contains("missing glyph"));
}

#[test]
fn independent_lowercase_contour_limit_stays_explicit() {
    let expected = "intersecting/touching outline contours; union preprocessing required";
    let decomposed = "Cafe\u{301}";
    assert_eq!(native_text_geometry("Café", 0.04, 0.003, 0., Align::Left).unwrap_err(), expected);
    validate_native_inputs(decomposed, 0.04, 0.003, 0.).unwrap();
    assert_eq!(native_text_geometry(decomposed, 0.04, 0.003, 0., Align::Left).unwrap_err(), expected);
    assert_eq!(text_geometry("Café", 0.04, 0.003, 0.00003).unwrap_err(), expected);
    assert_eq!(text_geometry(decomposed, 0.04, 0.003, 0.00003).unwrap_err(), expected);
}

#[test]
fn ordinary_ascii_recipe_is_unchanged() {
    let a = native_text_geometry("AOR", 0.04, 0.003, 0., Align::Left).unwrap();
    assert_eq!((a.regions, a.holes), (3, 3));
}

#[test]
fn precomposed_controls_produce_geometry() {
    for &(composed, _) in PAIRS {
        assert!(native_text_geometry(composed, 0.04, 0.003, 0., Align::Left).is_ok(), "native {composed}");
        assert!(text_geometry(composed, 0.04, 0.003, 0.00003).is_ok(), "lab {composed}");
    }
}

#[test]
fn raw_character_limit_still_applies_to_decomposed_input() {
    let within = "A\u{301}".repeat(128);
    let beyond = "A\u{301}".repeat(129);
    assert!(validate_native_inputs(&within, 0.04, 0.003, 0.).is_ok());
    assert!(validate_native_inputs(&beyond, 0.04, 0.003, 0.).unwrap_err().contains("1..256 chars"));
}
