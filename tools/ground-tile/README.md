# Ground tile

Turn a tileable 1 m gravel scan into a 4 m Reze scan at the same texel density. From the repository root, provide your own 1024 px square maps and a new output folder.

```powershell
cargo run --offline --locked --manifest-path tools/ground-tile/Cargo.toml -- slab-scans 1 4 42 gravel.png --normal normal.png --arm arm.png
$env:REZE_SCANS = (Resolve-Path slab-scans).Path
reze scans ground
```

Use this line in a fresh .rz script in that shell.

```text
show box(4m, 10cm, 4m) |> scan("ground")
```

The arguments are output directory, source side in meters, copies per axis (2–32), unsigned integer seed and color file. Both map flags are optional. Supply matching, opaque square RGB PNG or JPEG files, at least 8 px per side. PNG channels are converted to 8 bits. Use sRGB color, tangent-space +Y normals and linear occlusion, roughness, metallic packed in RGB order. Output spans 0.005–50 m and up to 4096 px per side. The folder contains a separate one-material library. Point REZE_SCANS back to your usual library when finished.

Each patch translates all maps together. Smooth weights around jittered centers blend color in linear light, blend packed channels separately and renormalize signed normal vectors. The field wraps after the larger tile. Use this on irregular granular surfaces. It can blur details in transition regions and will break structured patterns such as paving courses.

Run `cargo test --offline --locked --manifest-path tools/ground-tile/Cargo.toml -- --nocapture` for measured cyclic red-channel correlations on a synthetic 4 m slab. The test also checks contrast so a flat output cannot pass.

Measured with seed 42 and a 128 px source on the 512 px slab, one-meter correlations dropped from 1.0000 to -0.0019 horizontally and -0.0038 vertically. Red-channel standard deviation fell from 52.57 to 43.46. These values describe the generated test texture only.
