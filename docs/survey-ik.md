# Reach a point and follow a path

Run `cargo run --offline --locked -p reze-sim --example ik` at the workspace root.
The example checks 361 points on a 300 mm radius circle, measuring the tip from
the lower link transform. It fails above 1 mm, places a part 250 mm along the
sampled curve and checks that an unreachable point leaves the arm unchanged.

Use `reze_sim::ik::Arm::new(base, [upper, lower])` with meters and Y up. Call
`arm.reach(target)?` for each world point. It returns the residual in meters.
`arm.pose()` gives two world transforms at the pivots and the tip position.
Each link extends along local +X. Damped least squares starts from the last pose.
If it stalls, the solver intersects the two reach spheres. Reach runs from the
absolute length difference to the sum, allowing floating-point roundoff.

`reze_sim::ik::follow(&points, distance)?` places a part by distance along a
polyline. Local +X follows each segment. Repeat the first point to close a path.
Travel outside the path or a zero-length segment returns an error.

This Rust API supports two unrestricted joints and piecewise linear travel.
It does not constrain roll, joint angles, speed or collisions.
