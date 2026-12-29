# Static GLB to 3MF

From the Reze checkout, export a new file with

```sh
cargo run --offline --locked --manifest-path tools/print-3mf/Cargo.toml -- part.glb part.3mf
```

Use an ordinary unpacked Reze GLB. The default scene (or sole scene) supplies
one 3MF model object per mesh node. Geometry uses millimeters and Z up.
The converter applies parent and local transforms, maps (X, Y, Z) to
(X, -Z, Y), and reverses mirrored triangles. It preserves placement, including
negative coordinates. Position the build on the plate in your slicer.

Each node welds exactly coincident positions across triangle primitives.
Every edge needs two opposite uses and every vertex needs a single fan.
Open edges, flipped faces, collapsed triangles, inward shells and zero volume
fail before output creation. **Nested cavities with inward-facing shells are
unsupported**, even when intentional. This check does not detect intersections,
overlap between objects, thin walls or inadequate support. Inspect the sliced
layers before printing.

Only embedded static triangles are supported. Omit animations, skinning,
morph targets, sparse geometry, GPU instancing and geometry compression.
Materials, textures and normals are discarded. Existing outputs are preserved.

Run the CLI round trip and refusal tests with
`cargo test --offline --locked --manifest-path tools/print-3mf/Cargo.toml --test cli`.
