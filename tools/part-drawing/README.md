# Part drawing

From the Reze checkout, use a static, unpacked GLB from `reze make`.

```sh
cargo run --offline --locked --manifest-path tools/part-drawing/Cargo.toml -- part.glb -o part.svg
```

Choose a new output name. The A4 landscape SVG shows top, front (+Z)
and right (+X) views at a common scale. Overall X, Y and Z dimensions
come from the transformed mesh bounds in millimeters (GLB units are meters).
Dashed strokes mark hidden portions. Visible strokes take priority where
edges coincide. This is a mesh reference, without bore callouts, tolerances
or a guaranteed print scale.

The default scene (or sole scene) must contain static triangles with
embedded buffers. Use consistent winding. All surfaces act as opaque.
Boundaries, silhouettes and creases of at least 25 degrees are shown.
Fine bevels may be omitted, coarse curved surfaces may show facets, and
intersecting meshes do not generate new intersection curves. Export a
single finished solid for best results. Packed geometry, GPU instancing,
animation, skinning, morphs and LOD are unsupported.

Run `cargo test --offline --locked --manifest-path tools/part-drawing/Cargo.toml`
to check a through-hole in all three views and a partially hidden edge.
