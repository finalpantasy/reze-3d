# A matched mechanical prop

Build the Rust example and run it with the paths to two executables and a **new**
output directory. Use BlenderCLI 5.4 Alpha (v0.4.0, headless command chains).
The stock Blender executable has a different command line.

```text
cargo build --profile fast -p reze-daemon --bin reze --example prop_race
prop_race /absolute/path/to/reze /absolute/path/to/blender-cli/blender results
```

Both CLIs build a 300 × 77 × 180 mm machine foot. Each makes the beveled steel base,
painted pedestal, four washers and hex heads from primitives, and imports the same
rubber pad. Three 512 × 512 PNGs are baked once on the pad outside the clocks.
Setup time is reported separately. The benchmark measures assembly and export,
including CLI startup, native validation and writing a GLB. It excludes authoring,
rendering and any advantage from keeping an editor or daemon open.

Three paired runs alternate which tool starts first. Each stage launches one fresh
process at a time. Reze uses an empty model cache at the start of each run.
BlenderCLI uses a fresh factory scene. Operating system file caches stay warm.
Repeat without edits, move the front right fastener 2 mm in +X, then change orange
paint to blue while retaining the move.

Each output is reopened outside the timer. The runner checks the bounds of the three
slabs, every washer and hex head, linear colors, roughness, metalness, and the actual
image bytes and map assignments. Different bevel meshes and export batching are
allowed. Draws count placed primitives before any renderer batching.

Keep `results.json` for every time and the medians. Each row also has a GLB,
argument log, standard output and standard error with a matching stem.
