use reze_svg::{extrude_svg_or_path, ExtrudeOptions, FillRule};
const A:&str="M0 0 H10 V10 H0 Z";
fn opts(rule:FillRule)->ExtrudeOptions{ExtrudeOptions{width_m:None,depth_m:1.,bevel_m:0.,tol_m:Some(1e-5),center_xy:false,center_z:false,fill_rule:Some(rule)}}
fn cap(m:&reze_types::MeshData)->f64{m.indices.iter().map(|t|t.map(|i|m.positions[i as usize])).filter(|tri|tri.iter().all(|p|(p[2]-1.).abs()<1e-5)).map(|[a,b,c]|(((b[0]-a[0]) as f64)*((c[1]-a[1]) as f64)-((b[1]-a[1]) as f64)*((c[0]-a[0]) as f64)).abs()*0.5).sum()}
#[test]fn crossing_distinct_contours_refused(){for rule in [FillRule::NonZero,FillRule::EvenOdd]{for (case,b) in [("proper","M5 5 H15 V15 H5 Z"),("vertex_edge","M10 3 L15 5 L10 7 L5 5 Z"),("vertex_vertex","M0 0 L5 4 L10 10 L-1 11 Z")]{for path in [format!("{A} {b}"),format!("{b} {A}")]{let err=extrude_svg_or_path(&path,&opts(rule)).err().unwrap_or_else(|| panic!("{case}: crossing accepted")).to_string();assert!(err.contains("cross") && err.contains("outlines") && err.contains("separate shapes"),"{case}: {err}");assert!(err.contains(" at ("),"crossing witness coordinate missing: {err}");
let coords=err.split_once(" at (").unwrap().1.split_once(')').unwrap().0;
let (x,y)=coords.split_once(',').unwrap();
let p=[x.trim().parse::<f64>().unwrap(),y.trim().parse::<f64>().unwrap()];
let expected=match case {"proper"=>[[10.,5.],[5.,10.]],"vertex_edge"=>[[10.,3.],[10.,7.]],"vertex_vertex"=>[[0.,0.],[10.,10.]],_=>unreachable!()};
assert!(expected.iter().any(|q| (p[0]-q[0]).abs()<1e-6 && (p[1]-q[1]).abs()<1e-6),"{case}: unexpected crossing {p:?}");
println!("{case}: {err}");}}}}
#[test]fn strict_controls_and_touching_unchanged(){for (case,b,rule,area) in [("disjoint","M15 15 H25 V25 H15 Z",FillRule::NonZero,200.),("nested_hole","M2 2 H8 V8 H2 Z",FillRule::EvenOdd,64.),("nested_solid","M2 2 H8 V8 H2 Z",FillRule::NonZero,100.),("nested_opposite","M2 2 V8 H8 V2 Z",FillRule::NonZero,64.),("point_tangent","M10 5 L12 3 L14 5 L12 7 Z",FillRule::NonZero,108.),("edge_tangent","M10 0 H20 V10 H10 Z",FillRule::NonZero,200.)]{let path=format!("{A} {b}");let m=extrude_svg_or_path(&path,&opts(rule)).expect(case);m.validate().unwrap();assert!((m.signed_volume()-area).abs()<1e-4,"{case}: volume {}",m.signed_volume());assert!((cap(&m)-area).abs()<1e-4,"{case}: cap {}",cap(&m));}}

#[test]
fn large_disjoint_rows_and_columns_stay_usable() {
    // Identical projection on one axis: a fixed-axis sweep would exhaust
    // its comparison budget even though every filled region is disjoint.
    use std::fmt::Write;
    for vertical in [true, false] {
        let mut path = String::new();
        for i in 0..2000 {
            let (x,y) = if vertical {(0,3*i)} else {(3*i,0)};
            write!(&mut path, "M{x} {y} H{} V{} H{x} Z ",x+1,y+1).unwrap();
        }
        let mesh = extrude_svg_or_path(&path, &opts(FillRule::NonZero)).expect("disjoint grid");
        mesh.validate().unwrap();
        assert!((mesh.signed_volume()-2000.).abs()<1e-4);
        assert!((cap(&mesh)-2000.).abs()<1e-4);
    }
}

#[test]
fn separate_elements_keep_legacy_overlap_and_raw_contours_keep_legacy_policy() {
    use reze_svg::{extrude_contours, extrude_relief_plaque, flatten_doc, parse_svg_or_path};
    let b = "M5 5 H15 V15 H5 Z";
    // A fully discarded source shape and a discarded sub-outline must not
    // shift the remaining contour-to-element identity.
    let dead = "M100 100 L101 100 L102 100 Z";
    let doc = format!("<svg><path d='{dead}'/><path d='{A} {dead}'/><path d='{b}'/></svg>");
    // Distinct source elements still make separate solids rather than a
    // polygon union. This compatibility case is intentionally not SVG fill area.
    for rule in [FillRule::NonZero, FillRule::EvenOdd] {
        let mesh = extrude_svg_or_path(&doc, &opts(rule)).expect("separate overlapping paths");
        mesh.validate().unwrap();
        assert!((mesh.signed_volume() - 200.).abs() < 1e-4);
        assert!((cap(&mesh) - 200.).abs() < 1e-4);
        let raw = format!("{A} {b}");
        let flat = flatten_doc(&parse_svg_or_path(&raw).unwrap(), 1e-5).unwrap();
        let mesh = extrude_contours(&flat, &opts(rule)).expect("legacy raw contours");
        mesh.validate().unwrap();
        assert!((mesh.signed_volume() - 200.).abs() < 1e-4);
    }
    let (plaque, emblem) = extrude_relief_plaque(&doc, 1., 1., 0.05)
        .expect("separate overlapping relief paths");
    plaque.validate().unwrap();
    emblem.validate().unwrap();
    let compound = format!("<svg><path d='{dead}'/><path d='{dead} {A} {b}'/></svg>");
    let normal_error = extrude_svg_or_path(&compound, &opts(FillRule::NonZero))
        .err().expect("compound prism refused").to_string();
    let relief_error = extrude_relief_plaque(&compound, 1., 1., 0.05)
        .err().expect("compound relief refused").to_string();
    for error in [normal_error, relief_error] {
        assert!(error.contains("outlines") && error.contains("cross") && error.contains(" at (")
            && error.contains("same path") && error.contains("separate shapes")
            && error.contains("merge in the drawing"), "{error}");
        println!("discarded outlines: {error}");
    }
}
