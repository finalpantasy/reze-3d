# Measure a checked edit cycle

Build the meter on Windows with a cached Cargo registry.

    cargo build --offline --locked --profile fast -p reze-batch --example speed

Use a release build of Reze. Set REZE_SCANS to the scan library, and set
RAYON_NUM_THREADS to the same value for every comparison. From the workspace
root, give the meter a **new** output folder, a program and four original
scripts. These PowerShell variables point to the program and model paths.

    $target = (cargo metadata --offline --locked --no-deps --format-version 1 | ConvertFrom-Json).target_directory
    $meter = Join-Path $target 'fast\examples\speed.exe'
    & $meter trial $reze $signal docs/parts/pump.rz $airliner $shop

The inputs are the crossing signal, the parts library pump, the first
twin-engine airliner and the three-story corner shop. The trial needs their
original edit points. It copies the scripts and keeps the originals untouched.

Each round starts with an empty Reze cache per model and program. It runs
four separate processes against the same private script and output path.
Each process must write a fresh GLB. The meter retains the first round’s
original and moved files under separate names for inspection.

1. Build the original script with the default checks.
2. Build it unchanged. Require a cache hit and identical GLB bytes.
3. Move the signal lamps, one pump anchor, wingtip lights or a door knob by 2 mm.
4. On top of the move, change the yellow paint, gauge tube, livery or storefront.

Both edits must change the output. Add `--control` to build the final edit in
an empty cache and a new output file. Its bytes must match the incremental build. Use
`--first` to run only first builds. `--case signal` selects a single case.
`--runs 1` is for diagnosis. Use the default three runs for medians.

Add `--atlas-pump PATH` to include a fifth script, the roadside fuel pump
with a 2048-pixel shared sheet and a projected cabinet. The edits move one
bolt by 2 mm and change the named cabinet red. With that option, use
`--case atlas` to isolate this workload.

To compare two programs add `--pair PATH_TO_SECOND_REZE`. The order of both
models and programs reverses each round. Only one process runs at a time.
The OS file cache stays active. Keep background load comparable.

For the checked first build of one arbitrary model, put `--first` before
its path and omit the four standard scripts.

    & $meter trial $reze --first $model --pair $second

This form reads the source in place so relative imports still work. Keep
its dependencies fixed. All outputs and caches stay under the new folder.
The meter records a hash of the top-level script and rejects changes to it.
The only GLB in each first-build folder is `model.glb`.

## Check one new build against a saved reference

Create the reference once. Use a release build you trust, a fixed scan
library with its manifest and an explicit worker count. Keep both input
scripts and any imported resources unchanged. Avoid other jobs while timing.

    $env:RAYON_NUM_THREADS = '8'
    & $meter good $trusted $signal docs/parts/pump.rz $airliner $shop

For each new build, run the following command with a fresh output folder.

    & $meter trial $reze $signal docs/parts/pump.rz $airliner $shop --gate good/results.json

This runs all 16 checked steps three times, one process at a time, reversing
the order of the models for the middle round. It compares medians from
the 48 raw samples on each side. A partial, paired, unstable or mismatched
reference fails before the first build. The program checks all edited script
hashes, the worker count, the scan manifest and the compact and GPU settings.
A manifest hash cannot detect edits to files that leave the manifest intact.
In gate mode the meter stops and reports a build step that runs for 60 seconds.

The command exits unsuccessfully on a broken measurement, an unexpected
cache result, an increase in check errors, check warnings, draws or materials,
or any of these increases in a single step.

- CPU time above both 25% and 125 ms over the median.
- Elapsed time above both 40% and 350 ms over the median. Compare the
  background loads of the runs that produced the two elapsed medians.
  Allow 8 percentage points of difference through 85% load. Above that,
  both runs and one additional run on each side must all fall within a
  3-point band. A busy host can still produce misleading timings.
- Peak working set or sampled local or shared graphics memory above both
  15% and 16 MiB over the median.
- File or estimated RGBA8 or BC7 texture bytes more than 5% above the median.

Read `trial/gate.json` for each failure, skipped comparison and changed
GLB digest. Missing GPU counters and incomparable elapsed times are listed
as skipped. Missing elapsed coverage makes an otherwise clean result
`inconclusive`, with a nonzero exit. A measured `regression` takes priority.
Only a full set of required comparisons can pass. GPU counters are optional.
CPU time and working set remain required. Review any changed
output separately. A clean result covers resource use and finding counts.
It cannot establish visual equivalence or identify every individual finding.
`trial/results.json` keeps all the measurements, including failed comparisons.

## Read the results

`results.json` contains program and script hashes, observations in execution
order and separate medians for each numeric field. Check `same_glb`, exit
codes, findings, cache activity and load before interpreting a difference.
Each step also has the original JSON, standard error and a measurement record.
A completed run may include pre-existing model findings.

Wall time covers process launch through exit, including export and checking.
CPU time sums user and kernel time. RAM is the process peak working set.
On Windows, the separate stage peak_gb tracks peak committed GiB through
that stage. The machine load includes the measured process. On Windows
`background_pct` subtracts its CPU time from busy system ticks. It is
an estimate, especially for short jobs or multiple processor groups.
GPU memory is sampled per process, so very brief peaks can be missed.
A missing counter is unknown. Stage times come from `make --times`. The
`work_ms` entries may overlap and must not be added to elapsed time.

After each command the meter reads the written GLB using reze-qa. Draws
count primitives on mesh nodes in the default scene, once per instanced
primitive. Texture sizes count each embedded image once, including every
mip down to 1×1. RGBA8 and BC7 are alternative residency estimates. BC7
rounds each level up to whole 4×4 blocks. Neither estimate measures the
runtime allocations of a particular game.

## Sharing worn paint

`make --share-paint` copies matching painted regions at their baked density.
The sheet report's `box_mip_alignment` is the last level with a complete
bilinear footprint on the original box-filter grid (level 2 means quarter
resolution). Where all matching regions agree on the next grid, the packer
also copies the surrounding source pixels out to whole blocks. That extra
border may use up to 4% more pixels than the tight layout, provided the
result still halves the source pixel count. It reduces bleed without
guaranteeing the next level. Wider filters and coarser levels can still
mix neighboring regions. Check distant views in the target renderer.

## Experimental export for a renderer with a limited mip range

Set `REZE_COMPACT=box-mip1` for one `reze make ... -o model.glb` process
only when the renderer can enforce all of the following on its shared maps.
Generate aligned 2×2 box mips, use bilinear or trilinear sampling, disable
anisotropy and set maximum LOD to 1. The restriction applies to the normal
and material maps too. glTF cannot encode the maximum LOD. A normal viewer
can bleed neighboring colors at a distance. Leave this variable unset for
general use. Restricted mips may also increase shimmer in distant views.

This experiment translates islands on the original color texel grid and
combines stationary siblings. Some nearly flat paint normals and lettering
material maps can be smaller after per-channel error checks. Flat fills are
quantized to 8 bits. The report's `compact` entry lists actual dimensions
and renderer requirements when any group was accepted. Explicit sharing,
atlas, texture size, budget, optimization, compression and LOD selections
take precedence. Use the normal export to retain every original node.
