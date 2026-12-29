//! A tube that ends with another radius than it starts with.
use reze_geom::{eval_geom_op, modify::is_watertight};
use reze_script::compile;
use serde_json::Value;

fn recipe(expr: &str) -> Value {
    compile(&format!("show {expr}"), &[])
        .unwrap()
        .into_iter()
        .find(|c| c["op"] == "create_mesh")
        .unwrap()["recipe"]
        .clone()
}

fn radii(expr: &str) -> Vec<f64> {
    recipe(expr)["radii"].as_array().unwrap().iter().map(|r| r.as_f64().unwrap()).collect()
}

fn refused(expr: &str) -> String {
    format!("{:?}", compile(&format!("show {expr}"), &[]).unwrap_err())
}

#[test]
fn a_tube_without_an_end_is_as_before() {
    let plain = recipe("tube(2cm, 6cm, 0m,0m,0m, 0m,50cm,0m, 40cm,50cm,0m)");
    assert_eq!(plain["radii"].as_array().unwrap().len(), 1);
    assert_eq!(plain, recipe("tube(2cm, 6cm, 0m,0m,0m, 0m,50cm,0m, 40cm,50cm,0m, end: 2cm)"));
}

#[test]
fn a_straight_tube_that_thins_is_a_cone() {
    let op = recipe("tube(4cm, 6cm, 0m,0m,0m, 0m,30cm,0m, end: 1cm)");
    let (mesh, _) = eval_geom_op(&serde_json::from_value(op).unwrap(), true).unwrap();
    assert!(is_watertight(&mesh));
    for p in &mesh.positions {
        let r = p[0].hypot(p[2]);
        assert!(r < 1e-5 || (r - (0.04 - 0.1 * p[1])).abs() < 1e-5, "{p:?}");
    }
    // the wall leans, so its light does too
    let lean = (0.1f32).atan().sin();
    let walls = mesh.normals.iter().filter(|n| n[1].abs() < 0.9);
    assert!(walls.clone().count() > 0 && walls.clone().all(|n| (n[1] - lean).abs() < 1e-3));
}

#[test]
fn a_bent_tube_thins_evenly_along_its_way() {
    let bent = radii("tube(1cm, 6cm, 0m,0m,0m, 0m,50cm,0m, 40cm,50cm,0m, end: 3cm)");
    assert!(bent.len() > 4 && bent[0] == 0.01 && bent[bent.len() - 1] == 0.03, "{bent:?}");
    assert!(bent.windows(2).all(|w| w[1] > w[0]), "{bent:?}");
}

#[test]
fn what_makes_no_tube_is_refused() {
    let straight = "tube(2cm, 6cm, 0m,0m,0m, 0m,50cm,0m, ";
    assert!(refused(&format!("{straight}end: 0cm)")).contains("end must be more than zero"));
    assert!(refused(&format!("{straight}end: 3)")).contains("a length such as end: 1cm"));
    assert!(refused(&format!("{straight}ends: 1cm)")).contains("it knows r, bend, end"));
    // the thicker end has to fit round the corner
    assert!(refused("tube(2cm, 6cm, 0m,0m,0m, 0m,50cm,0m, 40cm,50cm,0m, end: 7cm)").contains("larger than the radius"));
    let ring = "tube(2cm, 6cm, 0m,0m,0m, 0m,50cm,0m, 50cm,50cm,0m, 50cm,0m,0m, 0m,0m,0m, end: 1cm)";
    assert!(refused(ring).contains("a closed tube has no end"));
}
