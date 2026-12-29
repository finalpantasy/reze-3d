use reze_geom::eval_geom_op;
use reze_geom::modify::is_watertight;
use reze_geom::ops::twist_mesh;
use reze_ops::{Axis, GeomOp};

#[test]
fn twist_auto_splits_plain_box_and_cylinder_so_360_twist_is_not_silent_noop() {
    // Plain 4cm x 20cm x 2cm rectangular bar twisted 360 deg around Y.
    // Without axial splitting, top rotates 360 deg back onto itself and max |z| stays 0.01m!
    let (bar, _) = eval_geom_op(
        &GeomOp::Box {
            w: 0.04.into(),
            h: 0.20.into(),
            d: 0.02.into(),
            segs: [1, 1, 1],
        },
        true,
    )
    .expect("plain bar");

    let twisted = twist_mesh(&bar, Axis::Y, std::f64::consts::TAU, None).expect("twist bar");
    let (lo, hi) = twisted.bounds();
    let z_span = (hi[2] - lo[2]) as f64;
    assert!(
        z_span > 0.035,
        "360 deg twist on plain 4cm x 2cm bar must auto-split axially so Z span reaches ~4cm, got {:.4} cm",
        z_span * 100.0
    );
    assert!(
        is_watertight(&twisted),
        "auto-split twisted bar must remain watertight"
    );

    // Plain cylinder (2 rings only) twisted 180 deg around Y must not collapse its waist to zero.
    let (cyl, _) = eval_geom_op(
        &GeomOp::Cylinder {
            r: 0.04.into(),
            h: 0.20.into(),
            segs: 16,
        },
        true,
    )
    .expect("plain cyl");
    let twisted_cyl = twist_mesh(&cyl, Axis::Y, std::f64::consts::PI, None).expect("twist cyl");
    assert!(
        twisted_cyl.positions.len() > cyl.positions.len(),
        "180 deg twist on plain 2-ring cylinder must auto-split axially"
    );
    assert!(
        twisted_cyl.signed_volume() > cyl.signed_volume() * 0.85,
        "twisted cylinder waist collapsed: vol {} vs base {}",
        twisted_cyl.signed_volume(),
        cyl.signed_volume()
    );
    assert!(
        is_watertight(&twisted_cyl),
        "auto-split twisted cylinder must remain watertight"
    );
}
