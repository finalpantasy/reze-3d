use arris::{
    check::{Level, check},
    geom::Curve,
    io::step,
    math::{Axis, Control, Point3},
    ops,
    topo::{Body, Model},
};
use std::f64::consts::PI;

const R: f64 = 3.;
const F: f64 = 0.5;
const H: f64 = 10.;
const CUT: f64 = 1000. - PI * R * R * H;
// Revolve the square minus a quarter disk around the bore axis.
const ROUND: f64 =
    CUT - PI * ((2. * R * F + F * F) * F - (R + F) * PI * F * F / 2. + 2. * F * F * F / 3.);
type Trial = Result<(), String>;
fn err(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}

fn verify(m: &Model, b: Body, expected: f64) -> Trial {
    let report = check(m, b, Level::Full);
    if !report.is_ok() || !report.unchecked().is_empty() {
        return Err(err(report));
    }
    let v = ops::measure::mass_properties(m, b, &Control::NONE)
        .map_err(err)?
        .volume;
    if (v - expected).abs() <= 1e-5 {
        println!("closed, volume {v:.8} mm^3");
        Ok(())
    } else {
        Err(format!("volume {v} expected {expected}"))
    }
}

fn read_back(text: &str, expected: f64) -> Trial {
    let mut m = Model::default();
    let result = step::read(&mut m, text, &Default::default(), &Control::NONE).map_err(err)?;
    let [solid] = result.solids.as_slice() else {
        return Err(format!("STEP solids {}", result.solids.len()));
    };
    verify(&m, solid.result.as_ref().map_err(err)?.body, expected)
}

fn arris_trial() -> Trial {
    let m = &mut Model::default();
    let c = &Control::NONE;
    let (block, _) =
        ops::primitive_box(m, Point3::new(-5., -5., 0.), Point3::new(5., 5., H), c).map_err(err)?;
    verify(m, block, 1000.)?;
    let (tool, _) = ops::primitive_cylinder(m, Axis::z_at(Point3::new(0., 0., -1.)), R, H + 2., c)
        .map_err(err)?;
    let (cut, _) = ops::cut(m, block, tool, c).map_err(err)?;
    verify(m, cut, CUT)?;
    let mut rim = Vec::new();
    for edge in m.edges(cut).map_err(err)? {
        if let Some((id, _)) = m.edge(edge.id).map_err(err)?.curve()
            && let Curve::Circle { frame, .. } = m.curve(id).map_err(err)?
            && (frame.origin().z - H).abs() < 1e-8
        {
            rim.push(edge);
        }
    }
    if rim.is_empty() {
        return Err("no top rim".into());
    }
    println!("fillet {} rim edges", rim.len());
    let (round, _) = ops::fillet(m, cut, &rim, F, c).map_err(err)?;
    verify(m, round, ROUND)?;
    let out = step::write(m, &[round]).map_err(err)?;
    println!("STEP {} bytes", out.len());
    read_back(&out, ROUND)
}

fn monster_trial() -> Trial {
    use monstertruck::{
        modeling::*,
        solid,
        step::save::{CompleteStepDisplay, StepModel},
    };
    fn export(body: &Solid) -> String {
        let compressed = body.compress();
        CompleteStepDisplay::new(StepModel::from(&compressed), Default::default()).to_string()
    }
    let block: Solid = primitive::cuboid(BoundingBox::from_iter([
        Point3::new(-5., -5., 0.),
        Point3::new(5., 5., H),
    ]));
    let block = Solid::try_new(block.into_boundaries()).map_err(err)?;
    println!("box closed");
    let start = builder::vertex(Point3::new(R, 0., -1.));
    let circle: Wire = builder::revolve(
        &start,
        Point3::new(0., 0., -1.),
        Vector3::unit_z(),
        builder::SweepAngle::Closed,
        4,
    );
    let base: Face = builder::try_attach_plane(vec![circle]).map_err(err)?;
    let tool: Solid = builder::extrude(&base, Vector3::unit_z() * (H + 2.));
    let cut = solid::difference(&block, &tool, 0.01).map_err(err)?;
    let cut = Solid::try_new(cut.into_boundaries()).map_err(err)?;
    println!("cut closed");
    // Report the STEP writer separately even when the subsequent fillet fails.
    let probe = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| export(&cut)));
    match probe {
        Ok(text) => println!(
            "unrounded STEP {} bytes, manifold marker {}",
            text.len(),
            text.contains("MANIFOLD_SOLID_BREP")
        ),
        Err(_) => eprintln!("unrounded STEP writer panicked"),
    }
    let mut shells = cut.into_boundaries();
    let [shell] = shells.as_mut_slice() else {
        return Err("expected one shell".into());
    };
    let on_rim = |p: Point3| (p.z - H).abs() < 1e-5 && (p.x.hypot(p.y) - R).abs() < 1e-5;
    let mut seen = std::collections::HashSet::new();
    let rim: Vec<_> = shell
        .edge_iter()
        .filter(|e| on_rim(e.front().point()) && on_rim(e.back().point()) && seen.insert(e.id()))
        .collect();
    if rim.is_empty() {
        return Err("no top rim".into());
    }
    println!("fillet {} rim edges", rim.len());
    fillet_edges(shell, &rim, Some(&FilletOptions::constant(F))).map_err(err)?;
    let round = Solid::try_new(shells).map_err(err)?;
    let out = export(&round);
    println!("fillet closed, STEP {} bytes", out.len());
    read_back(&out, ROUND)
}

fn main() -> std::process::ExitCode {
    let mut passed = true;
    for (name, run) in [
        ("arris", arris_trial as fn() -> Trial),
        ("monstertruck", monster_trial),
    ] {
        println!("{name}");
        match std::panic::catch_unwind(run) {
            Ok(Ok(())) => println!("PASS"),
            Ok(Err(e)) => {
                passed = false;
                eprintln!("FAIL {name}: {e}");
            }
            Err(_) => {
                passed = false;
                eprintln!("FAIL {name}: panic");
            }
        }
    }
    if passed {
        std::process::ExitCode::SUCCESS
    } else {
        std::process::ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arris_round_trip() -> Trial {
        arris_trial()
    }

    #[test]
    fn monstertruck_round_trip() -> Trial {
        monster_trial()
    }
}
