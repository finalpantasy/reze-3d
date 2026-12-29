# Modeling and inspection workflows

Use a Reze build containing these changes. The five tools below are separate Cargo packages. Their dependencies stay outside the main workspace.

## Design a part

- [Sketch relations, belt tangents and repeated bays in .rz](survey-layout.md). A named contradiction stops the build. Relations currently cover fixed points and axis offsets.
- [Use the same math in parameter expressions](survey-formulas.md). These return scalar coordinates. The script functions can also return points and lists.
- [Reach a target or follow a path](survey-ik.md) with the two-link Rust example. An unreachable target leaves the last pose intact.

## Inspect and export

- [Find folded surfaces](tube-fold.md) with the regular checker.
- [Inspect triangle reductions](survey-lod.md) with the stage trace. Use the shipping report to see the final count after restoration.
- [Unwrap a bent rail](survey-strips.md) into straight strips. This changes UV coordinates. Procedural wood still samples world space.
- [Pack atlas charts by outline](../crates/reze-uv/src/shape_pack/atlas.rs) with `reze_uv::pack_shapes`. Give it the existing pixel densities and one fewer sheet than the box layout. Keep the box layout if it returns `None`. Paint only the occupied pixels at each position because rectangular bounds may overlap. The atlas caller is a separate change.
- [Light previews with an HDR sky or identify parts by pixel](survey-shot.md). Request the ID pass separately from a lit view.
- [Check film sampling](survey-film.md) for direct lighting and adaptive stopping.

## Standalone tools

Run from the repository root. Use new output paths. The examples assume a Reze executable on the search path, a static part exported to GLB and a square, seamless one-meter gravel tile.

```sh
cargo run --locked --manifest-path tools/design-audit/Cargo.toml -- tools/design-audit/seat.rz
cargo run --locked --manifest-path tools/part-drawing/Cargo.toml -- part.glb -o part.svg
cargo run --locked --manifest-path tools/print-3mf/Cargo.toml -- part.glb part.3mf
cargo run --locked --manifest-path tools/ground-tile/Cargo.toml -- yard 1 4 42 gravel.png
```

The [audit](../tools/design-audit/README.md) checks individual numeric edits in both directions. The seat example intentionally exits with code 1. Raising the fixed cap coordinate by 10% leaves a 5.5 mm gap. Review findings against the intended design. The [drawing](../tools/part-drawing/README.md) shows overall dimensions in millimeters. The [print exporter](../tools/print-3mf/README.md) checks shell closure and winding. Neither tool certifies that the part can be manufactured.

The [ground tool](../tools/ground-tile/README.md) writes a separate scan library. Use the same offsets for color, packed channels and normals to keep them aligned.

The [solid modeling trial](../tools/solid-trial/README.md) compares two candidate libraries on the same drilled and rounded block. Run it separately with `cargo run --locked --manifest-path tools/solid-trial/Cargo.toml`. Arris passed. Monstertruck returned an open shell after the fillet, so the comparison exits with a failure. Neither library is linked into Reze.

## Check the combined changes

From the repository root, run the focused library and integration tests together.

```sh
cargo test --locked -p reze-check -p reze-expr -p reze-film -p reze-script -p reze-ship -p reze-sim -p reze-uv -p reze-view --lib --test sampling --test survey_layout --no-fail-fast
```

When this page was written, 144 tests passed, 15 were ignored and none failed. The [two Vulkan checks](survey-film.md) ran separately. The combined command excludes standalone packages. For each one, use `cargo test --locked --manifest-path tools/NAME/Cargo.toml` with the directory name in place of `NAME`. See each README for input requirements and extra checks.
