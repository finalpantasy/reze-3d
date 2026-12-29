# Assembly sheets

From the repository root, generate an A3 landscape sheet and its source files with one command. Supply an existing GLB and a fresh output directory.

```sh
cargo run --offline --locked --manifest-path tools/assembly-sheets/Cargo.toml -- input.glb new-sheet
```

The package is a separate workspace. It uses cached crates, no viewer or GPU. Directory creation is exclusive so rerunning a command cannot silently replace an edited plan. Use another output name to compare revisions.

* **sheet.svg** embeds shaded orthographic images. Text, balloons, dashed motion lines and leaders remain SVG elements. Print at actual size on A3. One balloon identifies one visible example per listed design.
* **assembled.glb** is a byte-for-byte reference. **exploded.glb** keeps the mesh buffers and finishes, with a translation child per active mesh node. The sheet approximates material colors and samples embedded PNG base colors and uses a neutral fallback for other textures.
* **parts.json** lists every occurrence by zero-based source node, source material indices, handedness, parent, stage, projected visibility, pointer and quantity. Part numbers use the first physical placement slot plus one in source-node order, so gaps are intentional. Stable node ordering matters across edits.
* **plan.json** stores the contact tree, pull vectors, distances in metres, offsets and camera. Stage zero is the anchor. Children inherit the parent displacement before adding their own move. To recover the original pose, subtract the recorded world offsets independently, or zero every added translation. The reported reversal residual uses vertices reread from the written GLB bytes.

## Author edits

Keep the automatic result. Save a small sidecar such as the following, substituting active node indices from parts.json.

```json
{"groups":{"9":7},"directions":{"7":[0,1,0]},"spacing":0.025,"camera":[0.3,0.45,1]}
```

Pass its filename after the new output folder. Grouping attaches node 9 rigidly to node 7. Direction vectors are world space. Spacing changes the default gap. Camera points from the assembly toward the viewer. For precise control use a copy of the complete plan instead. Edit parent, direction or distance in steps, retaining node order. Offset and stage are recomputed. Use the original assembled input for every regeneration.

```sh
cargo run --offline --locked --manifest-path tools/assembly-sheets/Cargo.toml -- input.glb revision sidecar.json
```

## Scope

The default scene (or first scene) supplies rigid triangle mesh occurrences. Very thin contrasting layers registered against one sibling face follow that part. Inspect surface_nodes and layers for the source identities and finishes. A mesh containing several disconnected objects remains one part. Use individual nodes for independent pieces. The tool expects 2–256 mesh nodes with embedded buffers and images. Expand GPU instances, decode compressed or quantized geometry, resolve LODs, and bake skins or morphs before use.

Animated rigid inputs use authored rest transforms. Only the exploded copy drops playback. Check rest_pose_only in parts.json.

The contact tree favors nearby aligned faces, common ancestors and symmetric sections. World-axis bounding boxes approximate contact. Oblique joints and interlocking parts can need author directions. The renderer searches orthographic views, estimates occlusion, and uses a depth buffer to place targets. Coverage is the fraction of each projected silhouette visible after depth testing. Treat the diagram as illustrative only. No path has been tested for physical removal or clearance. If designs exceed sheet capacity, consult the complete JSON index and prepare a second inset. Single sheets have room for 16 design rows. The inset flag also covers obstructed or very small parts, missing targets and leader conflicts. Review remaining clearance, printed text and contact choices by eye.

## Check a result

Run these commands inside this package. The proof reader writes proof.png at 96 dpi. The audit intersects independent rays with the exploded GLB and checks numbered targets against the parts index.

```sh
cargo test --offline --locked
cargo run --offline --locked --example proof -- new-sheet
cargo run --offline --locked --example audit -- new-sheet
```

Set ASSEMBLY_CORPUS to the parent of the generated comb, tally-box, bearing, flange, sideways, repaint, replacement, duotone, guide, unique and strip folders to run the additional real-file checks with `cargo test --offline --locked --test corpus -- --ignored`.

The variants example accepts the nine-mesh shared comb and a new directory. It creates a changed rail, nested mirrored station and two-finish set for regression checks.
