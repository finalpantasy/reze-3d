#[test]
fn part_on_body_without_show_mentions_show_line() {
    let err = reze_script::compile("part lid on body = box(10cm, 10cm, 10cm)\n", &[])
        .expect_err("part on missing body must fail");
    assert!(err.contains("'body'"), "error should name 'body': {err}");
    assert!(
        err.contains("show"),
        "error when 'body' is missing should tell user to add a 'show' line: {err}"
    );
}
