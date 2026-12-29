# Enclosure kit

Generate an editable static Reze assembly from millimeters. Use an installed Reze
with the fasteners library and a local bold font supported by text3d. Set REZE
to the full executable path if reze is outside PATH. Run from this directory.

```sh
cargo test --offline --locked
cargo run --offline --locked -- specs/field.toml field-v1
cargo run --offline --locked -- audit field-v1/spec.toml field-v1/model.glb
cargo run --offline --locked -- specs/revision.toml field-v2
```

Choose a **new** directory for each export. Reze runs on generated model.rz.
The tool reopens model.glb using gltf before publishing the directory. On
rejection, change the input dimensions. A corrected design needs a new run.
Author in spec.toml to update the panel drawing, BOM and constraints together.
Direct .rz edits are useful for finish studies. They do not update the spec.
An interrupted run can leave a hidden staging directory beside the destination.

## Dimensions

All coordinates reference panel center. +X points right and +Z down on
panel.svg. Y rises from the exterior floor at zero. All sizes in mm.

- body gives X width, Z depth and shell height. wall also controls floor
  thickness. radius sets the outside plan corners. lid is cover stock.
- seal is the visible joint height. lip extends down from the lid underside.
  gap is nominal radial play. A continuous 1.5 mm tongue seats inside the wall.
  The edge reservation includes the wall, play, tongue and web.
- bolt is nominal screw diameter. inset locates each corner axis from both
  outside edges. side = "corners" uses four screws. "x" adds a pair at the
  left and right centers, "z" at the rear and front. Each socket head uses
  Reze's fasteners library with 8 mm insertion and a blind clearance pocket.
- devices carry a stable id, x, z, bore diameter, depth **below** the lid,
  uppercase label (empty omits it), RRGGBB color and optional dial=true.
  The control body is 0.5 mm smaller in diameter than the opening.
- vents carry id, x, z at array center, count, length along X, width along Z
  and center pitch along Z. Each slot has a 0.48 × width corner radius.
- mounts are floor through holes [x,z,diameter]. Their service column is
  reserved through the enclosure. keep entries are rectangular internal spaces
  [x,z,width,depth,height] rising from the inside floor.
- colors are shell, lid, joint/index and lettering, as six hex digits.
  web is the minimum separation of the reserved footprints. The solver uses
  conservative rectangular footprints and rejects conflicts at fixed anchors.
  Move an anchor, widen the case or adjust the pattern explicitly. No automatic
  resizing. A negative clearance measures overlap of the reserved rectangles.

## Inspect

The nine views read across each row of views.png.

1. Oblique, lid plan, open shell with seal and bosses.
2. Front, rear, bottom.
3. Left, right, section at the first device Z (first fastener if empty).
   Orange in the section marks exposed back faces. This is a depth clip.

inspection.txt records sampled dimensions. The independent reader expects
indexed static Reze GLBs with named root nodes and static transforms.
It probes both axes of each cut at three depths and tests axial passages
in the stock without installed hardware. The section and probes complement
each other. They do not prove every point or all assembly tolerances.
Run the exported revision matrix with REZE set and KIT_PROOF pointing at
a new directory whose parent exists.

```sh
cargo test --offline --locked -- --ignored --nocapture
```

This is visualization geometry. The joint is a nominal seat, including on
vented versions. There is no leak, strength, thermal, electrical or tooling
analysis. Hardware omits thread engagement, wiring, switches' internal
mechanisms, mounting screws for the host wall and mold draft. Bosses,
tongue, and lettering are separate seated parts. No manufacturing or safety
certification.

## Resolving an anchor conflict

See specs/search.toml. The STOP control starts 12 mm from RUN. Only STOP is
free to move. `search = {id="stop", step=1, steps=[24,0]}` permits up to 24
one-millimeter steps in either X direction. The nearest legal location wins
(ties use increasing Z then X). The maximum is 40 steps each way per axis.
All dimensions, other controls, bosses, mounts, vents and keep-outs stay
fixed. The saved input preserves the search request. The source, panel and
inspection report show the resolved coordinates.

The generated JOINTS.txt lists pairs for an optional joints checker.
Run `joints model.glb JOINTS.txt --out checks` in the export folder. Checks
use 0.05 mm contact tolerance. The parts are static, with no motion clips.
To inspect the script before export, run `cargo run --offline --locked -- source specs/field.toml new.rz`. The destination must be a new file.
