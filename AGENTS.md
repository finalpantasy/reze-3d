# Reze

Reze turns a plain-text `.rz` model into a glTF binary (`.glb`). Edit the script.
Keep the script, exported model and evidence of the checks together.

## Start here

Use the existing `reze` executable if it matches this checkout. To build one from
the workspace root with cached dependencies, run

    cargo build --offline --locked --profile fast -p reze-daemon --bin reze

Below, replace `reze` with `target/fast/reze` (`reze.exe` on Windows) or the
binary under `CARGO_TARGET_DIR/fast` if that directory is configured.
Work in a separate output folder. Never edit a bundled example in place.

Write down the overall size, ground contact, distinctive outline and movable
parts before adding detail. Here is a complete `prop.rz` for a 60 mm slotted cap.

```text
let r = 30mm
let base = cylinder(r, 8mm, 48) |> bevel(1mm, 2)
let blank = cylinder(19mm, 12mm, 6) |> bevel(1mm, 2)
let slot = box(25mm, 5mm, 4mm) |> move(0mm, 12mm, 0mm)
let grip = (blank - slot) |> move(0mm, 8mm, 0mm)
show (base |> paint("#415662", 0.4, 0.8)) + (grip |> paint("#ce7129", 0.5))
```

Y is up and +Z is front. Boxes are centered. Cylinders take a radius and
stand on y=0. Give lengths and angles units, including zeros. Steps after
`|>` apply to the whole expression on their left. Group each painted piece.

## Ten commands

1. `reze guide placing` explains how to measure and seat parts. Substitute a word to look it up.
2. `reze examples pipe_elbow` shows working flange, hole and fastener geometry.
3. `reze make prop.rz -o prop.glb` builds, checks and reports dimensions and cost.
4. `reze check prop.glb --json` tests the actual export. Use the script as input to check before export.
5. `reze info prop.glb` reads the saved file and reports its contents and bytes.
6. `reze shot prop.rz -o views.png --views 35:20,215:20 --sheet` previews opposite sides.
7. `reze mask prop.rz 'stripe(3mm,"up",4mm)' --json` measures a paint band before baking it.
8. `reze vary prop.rz --set r=28mm,32mm --out variants` tries two radii without editing the source.
9. `reze look-check prop.glb -o faults --json` locates possible visual faults. Inspect its close-ups.
10. `reze compare prop.glb --ref reference.png -o match --json` compares against a supplied picture.

## Fix and verify

- Read the exit code and the first diagnostic. A GLB can exist even if checks failed.
  For a script error, fix the named line first. Check units, argument order and parentheses.
- For a gap or overlap, measure both faces with `min_y` and `max_y`, then change
  the placement or cut the pocket. Check a moving part throughout its clip.
- `check` exits 0 for no errors, 1 for findings and 2 when it could not run.
  Review warnings and inspect both sides. A pass alone cannot prove the intended shape.
  `look-check` exits 3 for serious findings. A plain tool face may be intentionally blank.
- Compare the span and scale with the brief. Review contact seams and lettering up close.
  Rebuild after the last edit and repeat the checks on the file you will deliver.
- For a heavy model, inspect `heaviest`, try `--share-plan` before sharing geometry,
  and review [texture budgets](docs/export.md) before reducing detail.

## Code changes

Paths below are relative to `crates/`. Start with the failed stage.

- `reze-daemon/src/main.rs` dispatches the CLI. `make.rs` builds and exports.
- `reze-script/src/` parses and evaluates scripts. Its `lib/` and `examples/` hold model sources.
- `reze-geom` builds meshes. `reze-scene` applies operations. `reze-check` tests assemblies.
- `reze-tex`, `reze-uv` and `reze-atlas` generate, map and pack materials.
- `reze-export` writes GLB. `reze-io` reads models. `reze-view` draws previews.
- `reze-eyes` compares pictures. `reze-mcp` serves tools over stdio.

Reproduce the failure, add a focused test and run it in the affected crate.
For example, `cargo test --offline --locked --profile fast -p reze-script --test paint`.
See [build profiles](docs/buildspeed.md) and the [generated dependencies](docs/crates.md).
After changing workspace dependencies, regenerate the map from the root with

    cargo run --offline --locked --profile fast -p reze-daemon --example crate_map -- --write

Omit `-- --write` to verify it without changing files.
