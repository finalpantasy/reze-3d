# Model redline

Compare two exported static GLBs without a server or GPU. Run from this directory with cached dependencies and a dedicated Cargo target.

The GLBs are external inputs. They are not tracked in the source package. From this package directory in PowerShell, set MODEL_REDLINE_INPUTS to the folder containing cold.glb and color.glb. The handoff folder includes this pair beside replay.ps1.

```powershell
$inputs = Resolve-Path $env:MODEL_REDLINE_INPUTS
$old = Join-Path $inputs cold.glb
$new = Join-Path $inputs color.glb
$out = Join-Path $inputs ("review-" + [guid]::NewGuid().ToString('N'))
cargo run --locked --offline -- $old $new $out
if ($LASTEXITCODE) { throw "Comparison failed" }
Join-Path $out index.html
```

The handoff also includes a built executable. From the handoff folder run `./replay.ps1` for the three examples and five public checks using the adjacent local corpora. For just the included pair, use `./bin/model-redline.exe $old $new $out` with the same variables.

Use a dedicated output directory. Repeating the command replaces index.html, sheet.svg and report.json. The HTML is self-contained. Open it from disk, click a visible face or numbered leader, or filter by part name or change. Split compares both versions at identical scale. Isolate fades surrounding surfaces. The two detail pictures show only the selected primitive at a common **detail** scale. Use the JSON disclosure to see exact values, world matrices and primitive bindings. Print the HTML landscape or open the SVG directly.

## Reading the measurements

- All distances use millimeters in the original glTF world frame. No registration, camera fitting between models or automatic origin shift. The report camera is a fixed orthographic view of their union.
- One row means one primitive placement in the default scene (first scene if omitted). Mesh, zero-based node path, instance, primitive and material identify where it came from. A multipart mesh can span several rows. ID 01 is occurrences[0]. The old and new indices are local to each export.
- Center means world axis-aligned bounding box midpoint. A center delta on a reshape or rotation is not evidence of translation. Only a rigid translation gets a distance. Matrices are column-major with translations in mm. Display rounds measurements. JSON preserves computed precision.
- Matching minimizes total assignment cost with separate slots for additions and removals. It uses triangle correspondence independent of triangle order, relative spacing and names. A shared name helps but is not required. Close alternative assignments within 0.01 cost units are ambiguous. Inspect these candidates before relying on the proposed pairing.
- Orange dashes trace prior visible edges of changed occurrences. The shaded preview uses base color and simple directional illumination. Material records compare embedded image bytes and parameters. Swatches show the base factor only. Texture maps, transparency, vertex colors and shader appearance are not rendered. Re-encoding a texture or spelling out material defaults may produce a finish flag.
- The print summary is intended for a short change list. The first ten flagged rows get leaders where visible. A reference row shows the highest unchanged part with positive X breaking ties. Filter by hex color or name to check retained finishes. The interactive list and JSON include all rows. Very long names or many changes may need the interactive view.

## Scope and interpretation

Use trusted, static triangle GLBs with embedded buffers and images, float positions and at most 600 primitive placements across both scenes. Float TRS attributes in EXT_mesh_gpu_instancing are supported. Required extensions outside instancing and unlit, skins, morph targets, external buffers and non-triangle modes are rejected. Only rest poses are compared. Optional extension semantics, animation, lights, cameras, material names, parent-only renames and metadata are outside the comparison. The standalone tool uses no renderer process.

- Oriented triangle multisets compare within 0.0001 mm per axis. Baked translations and equivalent node translations both count. For a changed proper rigid node frame on an identical local mesh the tool reports rotation only if the centered surface changes. It cancels internal planar diagonals for this symmetry check. A baked rotation with no retained frame, a reflection or retessellation can read as a reshape. A translation concurrent with reshaping cannot be separated reliably. Check the center deltas.
- Assignments are hypotheses. A replacement near the same center can look like a reshape. A very different, distant unnamed part may be removed and added. A movement that swaps indistinguishable pieces may be unobservable. Geometry changes inside separate disconnected islands of a single primitive are reported at primitive level. Complexity is cubic in occurrence count. The tool stores expanded triangles per placement.
- The shading tag compares stored normals and active tangents. Vertex colors and texture coordinates on textured primitives contribute to finish. Channel comparisons quantize components at 0.00001 and group positions to 0.001 mm. Coincident corners with permuted attributes may be indistinguishable. For directly corresponding oriented triangle corners the detail gives maximum mesh-space normal angle and the count exceeding 0.001 degrees. Unmatched topology or missing normals can leave the angle unavailable.
- The SVG contains an embedded CPU raster and vector annotations. It uses the same 1440 × 800 visibility test as the HTML. Leader positions are in that pixel frame. Fewer than 16 exposed pixels on either present side triggers a detail note. The dimension schematic emphasizes small travel. Trust signed numeric XYZ values for dimensions.

## Validation

```sh
cargo test --offline --locked
```

The controls build real binary GLBs in memory. Use a fresh output root for corpus evidence. Run the race example against a directory containing one timed/cold.glb and timed/color.glb per pair.

```powershell
cargo build --offline --locked
$race = Resolve-Path $env:MODEL_REDLINE_RACE
$results = Join-Path $inputs ("corpus-" + [guid]::NewGuid().ToString("N"))
$exe = Join-Path $env:CARGO_TARGET_DIR debug/model-redline.exe
cargo run --offline --locked --example race -- $exe $race $results
```

The independent race reader requires stable node paths, translation-only transforms and float position arrays in corresponding order. It checks every stored position displacement, final bounds and material definitions. It deliberately has narrower input requirements than the CLI. It does not independently validate shader output or image bytes.
