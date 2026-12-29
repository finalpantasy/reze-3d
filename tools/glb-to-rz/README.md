# glb-to-rz

Recover stock dimensions, finishes and repeat spacing from static mechanical triangles. Run from the checkout root with the local Reze CLI on PATH. This package has a separate workspace and lock.

```text
cargo build --manifest-path tools/glb-to-rz/Cargo.toml --offline --locked --bins --examples
glb-to-rz assembly.glb recovered
reze make recovered/model.rz -o recovered/rebuilt.glb --no-cache
reze check recovered/rebuilt.glb
```

The executables are in the Cargo target directory under `debug/` and `debug/examples/`. The converter takes a self-contained GLB and a **new** directory. It never updates an existing recovery. Keep all `residual*.glb` files beside `model.rz`. Each remainder has a separate file and named part, including touching shells with the same finish. The report lists these filenames.

## Editing

Read `fit.json` first. Counts include each placement of a mesh. `solids` counts accepted closed shells only. Each region refers to a zero-based node, primitive and connected shell. The reported residual distance is the maximum local distance sampled at vertices, edge midpoints and face centroids against the inferred surface. It measures recognition accuracy. Measure the exported file separately. A residual region is a mesh with no inferred dimensions.

Edit one `let` in `model.rz` and build a new GLB. Use `_diameter` for outside diameter, `_bore_radius` or `_hole1_radius` for a hole, `_thickness` for the axial length, `_color` for a hex sRGB finish or `_pitch` for spacing measured from the first member of a row. Dimensions start in local millimetres. Positive Y is up in world space. Each recovered shell becomes a named static part. Horizontal end faces with one measured bearing surface use its top elevation. A coaxial shank overlapping a seated member in the same node follows the same vertical displacement, including compact residuals with an unambiguous bearing reference. Otherwise horizontal stock retains its measured bottom elevation. Other stock grows about its center. Imported node scaling follows local sizing. Spacing and final locations use world millimetres. Check mating faces after a dimension edit. A shared pitch connects matching rows whose stations have coaxial, touching stacks. The first pitch is the master. Replace any dependent pitch expression to override a single row. These relationships describe the measured rest pose. Review multiple supports, side attachments, tilted stacks and fixed remainders manually. Changing a row does not move independent bores cut in a different plate. Inspect new clearances after editing, including contacts with fixed neighbors. No thread standard is inferred.

## Reproducing the checks

```text
cargo test --offline --locked --manifest-path tools/glb-to-rz/Cargo.toml
fixtures samples
glb-to-rz samples/rail.glb rail
reze make rail/model.rz -o rail/base.glb --no-cache
audit samples/rail.glb rail/base.glb
normals rail/base.glb
```

The fixture producer builds triangles without consulting the fitter. The audit example reads both files with the separate gltf crate, applies scene hierarchy, splits components at disconnected edges and pairs them by location and dimensions with a finish tie break. It uses the judge's triangle tree to measure both directions, reports bounds, linear PBR factors, map presence and contacts within 0.005 mm. Optional trailing X, Z, start-Y coordinates in mm compare first hits down the Y axis. A changed component count is a failure. Inspect ambiguous pairings for coincident parts. Distance checks are sampled and do not certify topology, shading or pixel identity.

## Scope

Use static, uncompressed, indexed or unindexed triangle primitives with ordinary node instances. Export GPU instances to nodes first. The active scene is selected. Keep external images embedded. Skinning, animation, morphs, required extensions and direct shear matrices are outside the format subset. Use ordinary metallic-roughness materials. Paint quantizes RGB to eight-bit sRGB. Closed stock uses outward-facing faces. Face culling, custom shader extensions and normal interpolation may differ on export.

Position seams are welded within a 0.0001 mm grid per primitive. Open surfaces, complex finishes and shapes outside tolerance stay in the residual. Intersecting parts, nonmanifold joins, mixed-material shells split across primitives and noisy scans can limit recovery. A uniform row needs at least three equal pieces. With just two stations, edit the two cutter offsets and each corresponding fastener placement together. A single interval provides no evidence of uniform spacing. Equal stock with one material shares dimensions. Review this assumption when edit intent differs.

## Verification notes

Set REZE_BIN to the local executable for the integration regression. It exports the rail at 9 and 11 mm and reads world-space bounds independently for the ground, three hexes and hub. Rounded stock uses measured setbacks. Corner triangulation differs across exporters, so inspect the paired surface audit even when the bounding boxes agree. The maximum local fit sample measures distance to the idealized surface before Reze tessellation. Use the independent bidirectional audit to judge the rebuilt GLB. Faceted hex stock with confirmed planar normals gets a local identity warp to rebuild sharp normals.
