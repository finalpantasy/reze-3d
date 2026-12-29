# Fit an editable model to reference pictures

`reze fit` tries new values for named dimensions in a `.rz` script. It builds geometry and scores
all the fitting views on the CPU. It runs locally, without a GPU, Blender or a model service.
Keep the original script and put each result in a new directory.

```sh
reze fit case.rz --spec fit.json -o trial --budget 32
reze check trial/best.rz
reze make trial/best.rz -o trial/case.glb
```

## Prepare the model

For example, a case rests on the ground with +Y up and its front facing +Z. Its height is known.
The width and depth are rough guesses.

```text
let width = 120cm
let depth = 1.5m
let height = 1m
let lift = height / 2
show box(width, height, depth) |> move(0m, lift, 0m)
```

Use unique, file-level numeric `let` literals. Keep relationships like `lift` in the model.
Expressions, shadowed names, loop variables and raw `@` commands are refused as fit inputs.
The fitted variant uses the same checked rewrite as [vary](cli.md). It keeps comments and verifies
that recompiling at the destination reproduces the live commands. If `use` loads a relative file,
pass `--save-as case-fitted.rz` beside the original. Use the same option for relative image or
decal files and keep the same working directory when building. The output folder still holds the
reports. Keep the inputs and the contents of import directories stable while fitting. Use separate
destinations for concurrent runs. The command rechecks the files it read before publishing.

## Register the pictures once

Every image needs a **fixed** camera. A fitted camera can absorb a size error, particularly
in a single photo. Calibrate from independent measurements where possible.

- For a drawing, use [measure-ref](eyes.md) with a known length and the location of the model
  origin. For example, a 160 × 120 front image has its ground center at (80, 85) and a 1 m
  vertical runs from (35, 85) to (35, 35).

  ```sh
  reze measure-ref front.png --view front --known "35,85 35,35 = 1m" --origin "80,85" -o front
  ```

- For a photo, use a full [compare](eyes.md) report from that picture. Provide `--pairs` or
  `--mask` there when needed. An unplaced drawing, unsolved camera or compact report cannot
  register the model. A report in which `compare` stretched the geometry is also refused. Its
  scale depends on that stretch. Check calibration independently when the starting shape was wrong.
- If you already know the pose, supply it inline as in the second view below. Angles are in
  degrees. Azimuth 0 looks from +Z, 90 from +X. Elevation is positive above the model.
  `center_m` is the world point projected at `center_px` (default image center).
  `px_per_m` is scale there. Omit `distance_m` for orthographic projection. A positive distance
  gives perspective. Keep the same crop, size and world coordinates used for calibration.

## Specify what may change

Save this as `fit.json`. Relative paths to images, masks and reports start beside this file.
Only the named parameters move. This example uses a second 160 × 120 image taken from the side.

```json
{
  "parameters": [
    {"name": "width", "unit": "cm", "min": 80, "max": 240},
    {"name": "depth", "unit": "m", "min": 0.8, "max": 2.6}
  ],
  "fixed": [{"name": "height", "unit": "cm", "value": 100}],
  "budget": 32,
  "views": [
    {"image": "front.png", "camera": "front/report.json"},
    {"image": "side.png", "camera": {
      "azimuth_deg": 90, "elevation_deg": 0,
      "center_m": [0, 0.5, 0], "px_per_m": 50
    }}
  ]
}
```

- Bounds are inclusive. The starting value is converted to the chosen unit and clamped to the
  bounds. Use the script's units, such as `mm`, `cm`, `m`, `in`, `ft`, `deg`, `rad` or `""` for
  a unitless number. A length cannot become an angle.
- `fixed` is optional. These values apply to **every** candidate, including the starting one,
  and are saved in the variant. Omit all other names to keep their definitions. Existing
  `# expect` comments also constrain which candidates can win.
- Use one or more `views`. A positive `weight` per image defaults to 1. Add a separate
  `holdout` array with the same fields to test another angle. Its files are opened only
  after the winning parameters and uncertainty labels have been chosen.
- `--budget N` overrides `budget` (default 64). Each distinct attempted setting counts once,
  including the starting point, derivative probes and failed builds. More views add work to
  a setting. They do not consume more evaluations. One evaluation checks just the starting
  point. Allow at least the number of parameters plus two for one independent probe per
  dimension and a joint step. With fewer evaluations, some values may move together along a
  line through the middle of their bounds. They remain `untested` individually, even when
  the fit improves. Fix the dimensions you cannot afford to probe if their current values matter.

### Backgrounds, missing regions and landmarks

Use PNG or JPEG. A transparent background or a single plain color usually works directly.
Supply a foreground mask for busy backgrounds or objects cropped by the picture edges.
A separate ignore mask removes a region from **both**
silhouettes, for example a fence in front of a vehicle. Use white for the object in `mask` and
white for excluded pixels in `ignore`. Both masks must match the original picture size.

If a drawing shows the center of a named `part hub` inside the silhouette, add its measured
pixel position to that view. This example uses a different model and a perspective view.

```json
{
  "image": "truck.png", "mask": "object.png", "ignore": "post.png",
  "camera": {
    "azimuth_deg": 38, "elevation_deg": 17, "center_m": [0, 1.2, 0],
    "px_per_m": 84.2, "distance_m": 9.4
  },
  "landmarks": [{"part": "hub", "at": [0.5, 0.5, 0.5], "pixel": [140, 279.5]}]
}
```

Pixel coordinates start at the top left of the **original** picture. `at` gives fractions along
the X, Y and Z axes of the part's world-space bounding box. Omit it for the center. For example,
`[0.5, 0.5, 1]` means the center of the +Z face. Use a separate `part` declaration for the feature.
Only mark points you can identify. Visibility of the 3D point itself is not inferred.

## Inspect the result

- `best.rz` is editable. `overrides.json` maps each fitted or fixed name to its value with units.
  The same values work with `reze make --set name=value`.
- `summary.json` includes the values, before and after measurements, evaluation and invalid counts,
  shape reuse, check count, elapsed milliseconds, peak bytes when available and warnings.
  The invalid count covers failed attempts. Candidates that cannot beat the best score
  skip the more expensive assembly checks.
  `reze fit ... --json` prints it as one line. `reze --json fit ...` gives the shorter job envelope.
- `before-1.png` and `overlay-1.png` show the starting and selected model on the first reference.
  Green edges match, red edges belong to the model, blue edges to the reference. Gray hatching
  marks ignored pixels. The same names prefixed by `holdout-` show excluded views. If the
  starting model is invalid the before measurements are null and no before image is written.
- `iou` is visible silhouette intersection divided by union, with 1 a perfect match.
  `landmark_px` is RMS displacement in source pixels or null without marks. `proportion_error`
  is the absolute difference of visible width-to-height ratios divided by the larger ratio.
  Compare `initial_loss` with `loss` to see the change in the combined objective. Smaller is better.
  Inspect each view when references disagree. The command also warns about large landmark
  residuals even when the silhouettes match. Two contradictory views cannot tell you which
  is right. With more views, a consistent but incorrect majority can win. Give unreliable
  pictures less weight or move them to `holdout`.

### What a picture can establish

`uncertainty` describes how changing one dimension affected the fitted images during the search.
These are local sensitivity checks. They assume correct masks, landmarks and calibration.

| Label | Interpretation |
| --- | --- |
| `observed` | The sampled change produced a distinct visual response. This alone cannot establish accuracy. |
| `weak` | Changing the dimension had little effect over its allowed range. Check scale and resolution. |
| `unobserved` | No resolvable response. A front drawing often leaves depth unknown. Try a side view or a landmark. |
| `ambiguous` | Other dimensions can reproduce almost the same change. Fix one measurement or add another view. |
| `untested` | The budget or invalid candidates prevented an independent probe. |

A small error can coexist with a wrong interior dimension. An unknown camera scale also leaves
absolute size unresolved. Check against a withheld angle or known dimension before using the result.

## How the search works

The fitter caches camera projections of the reference masks as horizontal and vertical intervals.
It builds bare model geometry in memory and reuses unchanged shapes. Each view scores the union
of projected triangles, signed differences in local area, visible extents, aspect and any landmarks.
Intervals preserve subpixel motion of straight edges. The long image side is capped at 1000 pixels.

With enough evaluations, a coarse 4 × 4 grid and the farthest visible points along diagonals
steer the first joint move. This can distinguish roof eaves from a ridge when overall height
barely changes. The coarse grid comes from the same 16 × 16 measurements used to rank candidates,
without a second projection. Subsequent steps use the fine grid and decreasing perturbations.
If a dimension has no effect near its starting value, the search can test a bound for a feature
that comes into view farther away. Bounded, damped least squares uses measured responses
to move several dimensions together. Every potential winner is ranked at the same fine
resolution. With at least three views a Cauchy loss reduces the influence of a conflicting view.
If disagreement persists, the solver can also propose moves leaving out one view at a time.
All fitting views still determine which candidate wins. These extra candidates use the same budget.
The ordinary geometry and motion checks run before accepting an improvement. A failed build,
failed expectation, geometry error or incomplete check cannot win. With no valid candidate the
command exits 1. The search can stop short of its budget and gives no global optimality guarantee.
