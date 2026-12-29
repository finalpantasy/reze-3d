use reze_script::compile;

#[test]
fn duplicate_cli_setting_is_not_evaluated() {
    let script="let width = 1m\nshow box(width, 1m, 1m)";
    let single=compile(script,&[("width".into(),"2m".into())]).unwrap();
    assert_eq!(single.iter().find(|v|v["op"]=="create_mesh").unwrap()["recipe"]["w"],2.);
    let err=compile(script,&[("width".into(),"2m".into()),("width".into(),"unknown_override()".into())]).unwrap_err();
    assert!(err.contains("duplicate") && err.contains("width") && err.contains("2m") && err.contains("unknown_override()"),"{err}");
    assert!(!err.contains("I don't know how to 'unknown_override'"),"{err}");
}
