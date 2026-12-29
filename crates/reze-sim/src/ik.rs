//! World-space mechanical arms and sampled paths. Distances are in meters.

use crate::{Matrix, Pose, Rotation, Vector};

// A frame also keeps +X aligned when the desired direction is nearly -X.
fn facing(x: Vector) -> Rotation {
    let z = x.cross(Vector::Y).try_normalize().unwrap_or(Vector::Z);
    Rotation::from_mat3(&Matrix::from_cols(x, z.cross(x), z)).normalize()
}

/// Two rigid links with unrestricted ball joints. Local +X points along each link.
#[derive(Clone, Debug)]
pub struct Arm {
    base: Vector,
    lengths: [f32; 2],
    turns: [Rotation; 2],
}

impl Arm {
    /// Start on +X with a slight bend towards +Y.
    pub fn new(base: Vector, lengths: [f32; 2]) -> Result<Self, &'static str> {
        if !base.is_finite()
            || lengths.iter().any(|l| !l.is_finite() || *l <= 0.0)
            || !lengths.iter().sum::<f32>().is_finite()
        {
            return Err("expected a finite base and two finite positive link lengths");
        }
        Ok(Self {
            base,
            lengths,
            turns: [0.2, -0.2].map(|a| Rotation::from_axis_angle(Vector::Z, a)),
        })
    }

    /// World poses at the base and elbow, followed by the measured tip.
    pub fn pose(&self) -> ([Pose; 2], Vector) {
        let mut at = self.base;
        let links = std::array::from_fn(|i| {
            let turn = self.turns[i];
            let pose = Pose { at, turn };
            at += turn * Vector::X * self.lengths[i];
            pose
        });
        (links, at)
    }

    /// Warm-start from the previous pose. Failure leaves the arm unchanged.
    /// Returns the measured tip error in meters.
    pub fn reach(&mut self, target: Vector) -> Result<f32, &'static str> {
        let [a, b] = self.lengths;
        let delta = target - self.base;
        let d = delta.length();
        if !d.is_finite() {
            return Err("expected a finite target within numeric range");
        }
        let span = a + b;
        let roundoff = (span * 4.0 * f32::EPSILON).min(0.00001);
        if d > span + roundoff || d + roundoff < (a - b).abs() {
            return Err("unreachable target outside the arm's radial range");
        }
        let mut next = self.clone();
        // Damped least squares with independent world rotations. For a link r,
        // J w = w cross r, so J J^T = |r|^2 I - r r^T. Scale by span.
        for _ in 0..32 {
            let residual = target - next.pose().1;
            if residual.length() <= 0.00005 {
                *self = next;
                return Ok(residual.length());
            }
            let r: [Vector; 2] =
                std::array::from_fn(|i| next.turns[i] * Vector::X * (self.lengths[i] / span));
            let mut system = Matrix::IDENTITY * 0.0001;
            for v in r {
                system += Matrix::IDENTITY * v.length_squared()
                    - Matrix::from_cols(v * v.x, v * v.y, v * v.z);
            }
            let step = system.inverse() * (residual / span);
            for (turn, link) in next.turns.iter_mut().zip(r) {
                let w = link.cross(step);
                if let Some(axis) = w.try_normalize() {
                    *turn =
                        (Rotation::from_axis_angle(axis, w.length().min(0.45)) * *turn).normalize();
                }
            }
        }
        // A straight arm has no first-order motion along its axis. Intersect
        // the two reach spheres, keeping the previous elbow side when possible.
        let axis = delta.try_normalize().unwrap_or(Vector::X);
        let old = self.turns[0] * Vector::X;
        let side = axis
            .cross(old)
            .cross(axis)
            .try_normalize()
            .unwrap_or_else(|| axis.any_orthonormal_vector());
        let x = if d == 0.0 {
            0.0
        } else {
            (0.5 * (d + (a - b) * (a + b) / d)).clamp(-a, a)
        };
        let elbow = axis * x + side * ((a - x) * (a + x)).sqrt();
        for (turn, v) in next.turns.iter_mut().zip([elbow, delta - elbow]) {
            let dir = v
                .try_normalize()
                .ok_or("cannot resolve arm at this scale")?;
            *turn = facing(dir);
        }
        let error = target.distance(next.pose().1);
        if !error.is_finite() || error > 0.001 {
            return Err("cannot place tip within 1 mm at this scale");
        }
        *self = next;
        Ok(error)
    }
}

/// Sample a polyline by traveled distance. The part's +X follows the outgoing
/// tangent at corners and the incoming tangent at the last point.
pub fn follow(points: &[Vector], distance: f32) -> Result<Pose, &'static str> {
    if points.len() < 2 || !distance.is_finite() || distance < 0.0 {
        return Err("expected two or more points and finite nonnegative travel");
    }
    let mut start = 0.0;
    let mut pose = None;
    for pair in points.windows(2) {
        let delta = pair[1] - pair[0];
        let end = start + delta.length();
        if !end.is_finite() || end <= start {
            return Err("expected distinct consecutive points and finite segment lengths");
        }
        if distance >= start && distance <= end {
            pose = Some(Pose {
                at: pair[0].lerp(pair[1], (distance - start) / (end - start)),
                turn: facing(delta.normalize()),
            });
        }
        start = end;
    }
    pose.ok_or("travel exceeds path length")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn straight_arm_can_fold_along_its_own_axis() {
        let mut arm = Arm::new(Vector::ZERO, [0.5, 0.5]).unwrap();
        arm.turns = [Rotation::IDENTITY; 2];
        arm.reach(Vector::X * 0.4).unwrap();
        assert!(arm.pose().1.distance(Vector::X * 0.4) <= 0.001);
    }

    #[test]
    fn circle_from_link_transforms() {
        let base = Vector::new(1.0, 2.0, 3.0);
        let mut arm = Arm::new(base, [0.4, 0.3]).unwrap();
        for i in 0..=360 {
            let (s, c) = (i as f32).to_radians().sin_cos();
            let target = base + Vector::new(0.3 * c, 0.3 * s, 0.2);
            arm.reach(target).unwrap();
            let ([upper, lower], _) = arm.pose();
            assert_eq!(upper.at, base);
            assert!((upper.at + upper.turn * (Vector::X * 0.4)).distance(lower.at) < 1e-6);
            assert!((lower.at + lower.turn * (Vector::X * 0.3)).distance(target) <= 0.001);
        }
    }

    #[test]
    fn limits_and_bad_inputs_preserve_pose() {
        assert!(Arm::new(Vector::ZERO, [0.0, 1.0]).is_err());
        let mut arm = Arm::new(Vector::ZERO, [0.5, 0.25]).unwrap();
        for x in [0.75, 0.25, -0.75] {
            assert!(arm.reach(Vector::X * x).unwrap() <= 0.001);
        }
        let before = arm.pose();
        for x in [0.24, 0.76, f32::NAN] {
            assert!(arm.reach(Vector::X * x).is_err());
            assert_eq!(before, arm.pose());
        }
        let mut equal = Arm::new(Vector::ZERO, [0.5; 2]).unwrap();
        equal.reach(Vector::ZERO).unwrap();
        assert!(equal.pose().1.length() <= 0.001);
    }

    #[test]
    fn travel_uses_arc_length_and_validates_the_whole_path() {
        let path = [Vector::ZERO, Vector::X, Vector::X + Vector::Y * 2.0];
        assert!((follow(&path, 1.0).unwrap().turn * Vector::X).distance(Vector::Y) < 1e-6);
        assert_eq!(follow(&path, 2.0).unwrap().at, Vector::X + Vector::Y);
        assert_eq!(follow(&path, 3.0).unwrap().at, path[2]);
        assert!(follow(&path, 3.1).is_err());
        assert!(follow(&[Vector::ZERO, Vector::X, Vector::X], 0.0).is_err());
    }
}
