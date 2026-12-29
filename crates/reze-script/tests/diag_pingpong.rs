#[test]
fn unknown_word_does_not_pingpong_between_two_wrong_guesses() {
    // Exact reproduction of models/shop/FINDINGS-2.md Fault #1 (1-pingpong.rz):
    // `cap` and `cop` are shape variables, not functions; calling unknown `capsule(...)`
    // must report ONE error on line 3 naming 'capsule' rather than flipping cap <-> cop 20 times.
    let src = "\
let cap = box(1m, 1m, 1m)
let cop = box(1m, 1m, 1m)
show capsule(2cm, 10cm)
";
    let err = reze_script::compile(src, &[]).expect_err("capsule is unknown");
    assert!(
        err.contains("capsule"),
        "error must name 'capsule', got:\n{err}"
    );
    let line3_count = err
        .lines()
        .filter(|l| l.starts_with("line 3:"))
        .count();
    assert_eq!(
        line3_count, 1,
        "unknown word on line 3 must be reported ONCE, not ping-ponged ({line3_count} times):\n{err}"
    );
    assert!(
        !err.contains("I don't know how to 'cap'") && !err.contains("I don't know how to 'cop'"),
        "must not emit bogus follow-on errors for wrong guesses 'cap'/'cop':\n{err}"
    );
}

#[test]
fn genuine_typo_still_gets_single_helpful_suggestion() {
    let src = "show bxo(1m, 1m, 1m)\n";
    let err = reze_script::compile(src, &[]).expect_err("bxo is unknown");
    assert!(err.contains("bxo"), "must name 'bxo':\n{err}");
    assert!(
        err.contains("box"),
        "genuine typo 'bxo' should still suggest 'box':\n{err}"
    );
}
