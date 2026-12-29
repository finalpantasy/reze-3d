use reze_sim::{
    ik::{follow, Arm},
    Vector,
};

fn main() -> Result<(), &'static str> {
    let mut arm = Arm::new(Vector::ZERO, [0.4, 0.3])?;
    let mut worst_mm = 0.0_f32;
    let mut circle = Vec::new();
    for degree in 0..=360 {
        let (s, c) = (degree as f32).to_radians().sin_cos();
        let target = Vector::new(0.3 * c, 0.3 * s, 0.2);
        circle.push(target);
        arm.reach(target)?;
        let ([_, lower], _) = arm.pose();
        let tip = lower.at + lower.turn * Vector::new(0.3, 0.0, 0.0);
        let error_mm = tip.distance(target) * 1000.0;
        assert!(error_mm <= 1.0, "at {degree} degrees: {error_mm} mm");
        worst_mm = worst_mm.max(error_mm);
    }
    println!("361 circle samples, maximum tip error {worst_mm:.4} mm");
    let part = follow(&circle, 0.25)?;
    println!(
        "After 250 mm: {:?} m facing {:?}",
        part.at,
        part.turn * Vector::X
    );
    let previous = arm.pose();
    let reason = arm
        .reach(Vector::X)
        .expect_err("1 m exceeds the 700 mm reach");
    assert_eq!(previous, arm.pose());
    println!("1 m target rejected: {reason}. Last pose preserved.");
    Ok(())
}
