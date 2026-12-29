# Reze bore inspector

Inspect the actual triangles in a static GLB. The standalone Rust package has its own lockfile and workspace. Run from `tools/bore-inspector`. No Reze installation, script, node names or prescribed axes are needed for inspection.

```sh
cargo build --release --locked
target/release/bore-inspector sleeve.glb
target/release/bore-inspector sleeve.glb --require-through 18 --length 42 --count 1 --json
target/release/bore-inspector bracket.glb --require-through 8 --at 0,35,0 --tolerance 0.05
cargo test --locked
```

Without a requirement the command inventories all detected bores, including blind and occupied ones. With `--require-through D`, at least one nominal diameter must match and **every matching bore must be through**. A clear neighbor cannot cancel a blocked match. Narrow the selection with `--at X,Y,Z`, a world point on the axis segment. Use `--count N` to catch missing holes and `--length L` to catch unexpected depth. `--tolerance` controls these selection and length comparisons (default 0.05 mm). Exit 0 means the inventory ran or the requirement passed, 1 means the requirement failed, and 2 means a usage or input error.

## Read a finding

- Coordinates, lengths, diameters and offsets are in millimeters. The axis is a world-space unit vector. A blind hole runs from mouth to floor. Other axes use the positive dominant coordinate.
- `diameter_mm` is the narrowest nominal diameter, including tapered throats. A sloped drill bottom contributes to depth and is excluded from the diameter measurement. `inscribed_diameter_mm` measures the polygon across flats before obstructions. An 18 mm 48-sided cut is only about 17.9615 mm across flats. A nominal match alone does not establish pin clearance.
- `sections` list offsets from the start, part names and both diameters. Changes mark steps, bevels and adjoining parts. Disjoint coaxial sleeves stay separate. Depth is measured between fitted rim planes on the axis. For curved rims this is an estimate. `rim_fit_error_mm` gives the largest axial deviation of a sampled wall endpoint from its fitted plane.
- `obstructions` give axial projections in world coordinates and as offsets, with thickness, part, and minimum distance to the axis. A machined floor includes the material behind the hole along its centerline. Other intervals are clipped to the passage. A seated plug touching just the mouth can have zero overlap. Intended hardware also counts as an obstruction.
- `--json` writes one object with `ok`, `bores`, `requirement`, `pose`, `units` and `triangles`. Invalid input returns `ok: false` and `error`.

## Reproduce the hidden cap

With a local Reze executable, export the same two parts twice. Keep the outputs in a new scratch directory.

```sh
reze make tests/reze/capped_touching_sleeve.rz -o capped.glb --no-cache
reze make tests/reze/capped_touching_sleeve.rz -o open.glb --set cap=0mm --no-cache
target/release/bore-inspector capped.glb --require-through 18
target/release/bore-inspector open.glb --require-through 18
```

The first file has a blind 39 mm passage and a 3 mm floor from Y = 39 to 42. The second has a 42 mm through passage. Both have the same outer dimensions.

For the optional export tests, set `REZE_EXE` to the full path of an existing Reze executable. Run `cargo test --locked --test reze -- --ignored`. This also checks a tilted plate with through, counterbored and blind holes, a flanged bushing with a radial stop, and two countersinks. In the pointed blind hole, the straight wall ends at 14 mm and the tip is 16 mm deep. The remaining floor is 4 mm. The reducer fixtures narrow from 18 mm to 12 mm at either end or in the middle. Detached test pieces can trigger Reze warnings about loose parts.

## Scope

Discovery fits connected inward-facing cylindrical facets with at least eight creases and near-complete angular coverage. It follows annular transitions and joins aligned walls at seated interfaces. Where two facing bevels overlap, the smaller opening at each station defines the passage.

A triangle sweep checks the inscribed circular passage, including its flares, with a numerical inset of up to 0.001 mm. A pin to one side can obstruct the passage even when the center is clear. Material entirely in the polygon corners beyond the inscribed circle can escape this check. Centerline crossings distinguish material, floors and internal webs. A pair of opposed blind cavities separated by a web in the same solid is treated as one obstructed passage.

Use solid, consistently wound meshes. Open surfaces, missing or noisy wall facets, cross-drilling, noncircular holes, cones without a straight land and overlapping shells can give ambiguous or missing results. A clean inventory cannot prove an intended hole exists. Inspect the intended diameter, location and count explicitly.

The loader evaluates the default scene at rest, including nested transforms, mirrors, repeated nodes referencing a mesh, triangle lists, strips, fans, strided and quantized positions. It skips lines and points. Export self-contained GLB 2.0 without compression, sparse geometry, skins, morph targets or GPU instancing. The limits include 512 MiB per file and one million expanded triangles.
