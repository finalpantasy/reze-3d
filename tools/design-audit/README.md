# Design audit

From this directory run the example with Reze on PATH, or append
`--reze PATH_TO_REZE` after the script name.

```
cargo run --locked --offline -- seat.rz
```

The cap sits at a fixed 55 mm. Raising that coordinate to 60.5 mm
leaves a gap. Lowering the base height to 90 mm also exposes the
problem. Derive the offset from half the base and cap heights.

The tool requires a clean `reze check --json` baseline. It rebuilds twice
per nonzero numeric literal in the given file, changing one magnitude
at a time by −10% and +10%. It writes temporary sibling scripts to
preserve relative imports and removes them after checking. Use trusted
scripts in a writable folder. Imported files, strings, comments and
identifier digits stay fixed. Raw @ commands and interpolated strings
are unsupported. Counts and indices can trigger integer errors.

Exit 0 means no new findings, 1 means flagged trials (including warnings,
skipped checks or failed rebuilds), 2 means the audit could not run or
finish. A clean result covers only what Reze checks at these values.
For the installed CLI regression set REZE to its executable path and run
`cargo test --locked --offline --test installed -- --ignored`.
