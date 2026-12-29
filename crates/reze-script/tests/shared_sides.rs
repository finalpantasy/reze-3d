//! Roundings share a side by need: a radius that fits next to its neighbor gets no warning.
use std::path::Path;

fn notes(src: &str) -> Vec<String> {
    reze_script::compile_in(src, &[], Path::new(".")).unwrap_or_else(|e| panic!("{e}\n{src}")).notes
}

#[test]
fn a_radius_that_fits_next_to_a_sharp_corner_is_silent() {
    for src in [
        // 60 cm between two sharp corners, on sides of 60 cm and more
        "show prism(5cm, 0cm, 0m,0m,0m, 60cm,0m,0m, 60cm,60cm,59cm, 0m,60cm,0m)",
        // a leg at the end of a tube is all for its one bend
        "show tube(2cm, 9cm, 0m,0m,0m, 10cm,0m,0m, 10cm,10cm,0m)",
        "show tube(1cm, 6cm, 0m,0m,0m, 7cm,0m,0m, 7cm,14cm,0m, 14cm,14cm,0m)",
    ] {
        assert_eq!(notes(src), Vec::<String>::new(), "{src}");
    }
}

#[test]
fn two_radii_too_large_for_their_side_still_say_so() {
    let n = notes("show prism(5cm, 0cm, 0m,0m,0m, 60cm,0m,0m, 60cm,60cm,40cm, 0m,60cm,40cm)");
    assert!(n.len() == 1 && n[0].contains("corner 3 asks for 400 mm and gets 300 mm"), "{n:?}");
    // the small one keeps its 10 cm, the large one gets the other 50
    let n = notes("show prism(5cm, 0cm, 0m,0m,0m, 60cm,0m,0m, 60cm,60cm,55cm, 0m,60cm,10cm)");
    assert!(n.len() == 1 && n[0].contains("corner 3 asks for 550 mm and gets 500 mm") && !n[0].contains("corner 4"), "{n:?}");
    let n = notes("show tube(1cm, 6cm, 0m,0m,0m, 7cm,0m,0m, 7cm,8cm,0m, 14cm,8cm,0m)");
    assert!(n.len() == 1 && n[0].contains("point 2 gets 40 mm"), "{n:?}");
}

#[test]
fn a_closed_tube_shares_the_side_where_it_closes() {
    let ring = |bend: &str| notes(&format!("show tube(1cm, {bend}, 0m,0m,0m, 20cm,0m,0m, 20cm,20cm,0m, 0m,20cm,0m, 0m,0m,0m)"));
    assert_eq!(ring("9.9cm"), Vec::<String>::new());
    assert_eq!(ring("12cm").len(), 1);
}
