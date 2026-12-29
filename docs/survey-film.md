# Film sampling

Run `reze film scene.glb --out frame.png --samples 256 --noise 0.004`.
Use `--noise 0` for a fixed sample count without a time limit.

- Film gives brighter, nearer point and spot lamps more chances, using luminance divided by squared distance. For more than 16 lamps it picks a group of up to 16 with probability proportional to the number of lamps in it. With 17 identical lamps the last lamp gets one draw in 17 on average, and every draw gives the same estimate. Lamp order can affect variance when brightness or distance differs. A small uniform share keeps every lamp reachable. The estimator compensates the actual probability after applying the previous brightness clamp. Occlusion and spot falloff still apply to the sampled light.
- Before each adaptive batch, Film checks the last completed frame of samples. A pixel can skip this batch only if it and every in-bounds neighbor, including diagonals, meet the minimum count and noise threshold. The decision can change on later batches. Motion sampling still disables early stopping. Sample and time limits still apply.

## Checks

`cargo test --offline -p reze-film --lib --test sampling -- --nocapture` validates WGSL and checks a scalar reference, including a short last group and one lamp at unit distance plus eight at ten times that distance. The 32-draw error is analytical.

On Vulkan, run `cargo test --offline -p reze-film --test sampling shader_samples_and_checks_neighbors -- --ignored --nocapture` to exercise the shader functions directly in 1,024 trials and check the edges and diagonals of a small grid.

For an image comparison, render the same static small-lamp scene on both revisions with `--samples 4096 --seconds 10 --no-clean --exr`. Compare each linear EXR by RGB root mean squared error against a reference rendered with `--samples 4096 --noise 0 --no-clean --exr` and no time limit. Keep camera, GPU and resolution fixed. The compute probe alone does not measure full-frame quality or time.

### Reproduce the small-lamp check

Set `REZE_FILM_BASELINE` to an absolute path to the comparison Reze executable.
Unset `REZE_FILM_SHADER`. Run
`cargo test --offline --locked -p reze-film --test sampling_frame -- --ignored --nocapture`.
The test creates a receiver and blocker, warms each renderer, gives each
a one-second tracing budget, then compares the second linear RGB image
with a fixed 4,096-sample reference. It removes the temporary scene and images.

On one RTX 4090 run at 320 × 192, the installed b63c18b release
(SHA-256 prefix B8CA9ACE95ED) traced for 1,006.8 ms with RMSE 0.000540332.
The development build traced for 1,000.8 ms with RMSE 0.000376282.
This single pair used different build profiles on a busy system. It does
not establish a speedup or predict errors on other scenes.
The separate nine-lamp GPU test measured 0.008347 RMSE at 32 draws
over 1,024 trials, with mean light 1.079993 against expected 1.08.
