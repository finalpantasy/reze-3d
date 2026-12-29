# Exact eyes: compare, measure-ref, look-check

Three commands that say in words and numbers what is off, for any kind of object. All sizes are in the units of the .glb (meters).
"Left" is +x, front is +z, up is +y. Exit code: 0 done, 1 bad input or no camera, 3 `look-check` found something serious.

## Compare a model with a picture

    reze compare M.glb --ref photo.png -o OUT
    reze compare M.glb --ref side.png --view side --size "length 7m" -o OUT --json

It finds the camera (drawing or photo), then lists the largest differences first, with part names:

    1. wheel_rl is 11 cm too far back (-z); at x 0.77..1.18, y 0.00..1.24, z -2.18..-0.94 [good]
    2. see-through opening in cab (left top) is 18% too narrow (72 cm, should be 87 cm: 15 cm off); near ... [good]

"Too far back" is about the model: move the part the other way. `report.json` has a `fix` for most lines (what to move or resize, by how much).
`[good] [fair] [low]` is how sure the line is. `[direction unclear]` also prints the other move that would look the same from there, or the one that another camera which fits as well would give.

- `--view auto|side|front|top|AZ:EL`, `--lens auto|drawing|photo`: say it when you know it. Auto takes a picture with a busy background for a photo, unless the object is painted in perfectly even colors, and keeps the lens in the range of ordinary cameras (24 to 115 mm).
- `--size "length 7m"` (or width, height): the real size. Then the whole-model scale is checked and numbers are real ones.
- `--pairs "PX,PY=X,Y,Z; ..."`: picture pixel = model point. Use 4 or more when no camera is found.
- `--mask mask.png`: white = object, same size as the picture. Plain backgrounds, transparent pictures and line drawings need none.
- Files in OUT: `report.txt`, `report.json`, `side.png` (the reference, the model through the same camera, and the overlay), `overlay.png` (green = edge fits, red = does not, blue = where it should be), `difference.png`, `object.png` (what was taken for the object; look at it first when numbers seem odd).

Did my last change help? Give the model or the report from before:

    reze compare new.glb --ref photo.png --before old.glb -o OUT
    reze compare new.glb --ref photo.png --before OLD_OUT/report.json -o OUT

    The change helped: all differences together 45 cm -> 0.0 mm ...
      fixed: 13 cm -> gone: window is 15% too short ...

For a smaller reply during edits, ask for the same comparison in compact JSON.

    reze compare new.glb --ref photo.png --before old.glb --compact

Read `trend` alongside `camera_sure`, `smallest_seen_m`, and up to three of the largest findings.
`unchecked.part_fit` flags parts with too few visible edges to test placement.
Omit `-o` to skip drawing the diagnostics. With `-o OUT`, the full reports and pictures
still go to OUT. Use the full `report.json` when passing a report to `--before` or `--camera`.

## Fit named dimensions to pictures

    reze fit case.rz --spec fit.json --budget 32 -o trial --json

[Fit](fit.md) uses one or more fixed cameras from full `compare` or placed `measure-ref` reports.
Choose the parameters, units and bounds in the spec. Inspect `trial/summary.json` and the before
and after overlays, then edit `trial/best.rz`. Use another view to check dimensions that the first
picture cannot show.

## Real sizes from a picture

    reze measure-ref side.png --known "75,300 925,300 = 5m" --points "wheel: 200,400 300,400"

Points are pixels from the top left. For a photo at an angle add `--plane "x,y x,y x,y x,y"`: the corners, in order, of any real
rectangle on the surface you measure on. `"height post: x,y x,y"` (foot, top) then measures straight up from it.

### An angled drawing, before there is a model

For drawings without perspective (isometric, dimetric, trimetric). Mark one edge along each axis, the positive end second, and give one known length along an axis:

    reze measure-ref bracket.png --axes "x: 457,763 902,637; y: 457,763 457,379; z: 298,648 457,763" --known "457,763 902,637 = 14cm" --points "step: 775,589 775,489" --origin "457,763 = -0.07,0,0.04" -o CAM
    reze compare M.glb --ref bracket.png --camera CAM/report.json
    reze shot M.rz --camera CAM/report.json -o same.png

It gives azimuth and elevation, the scale, each `--points` edge in meters with its error, and `CAM/overlay.png`: x red, y green, z blue on the drawing. Look at that first.

- +y is up, and x, y, z are right-handed: seen from above, turning from +z to +x goes counterclockwise.
- The same lines fit a view from above and one from below; only the positive ends decide. The answer names the sides that face the viewer, and the other reading. `--seen above|below` refuses the wrong one.
- `--known` takes several lengths, split by `;`. Two along different axes show a stretched drawing. A second edge on one axis in `--axes`, far from the first, shows perspective. What was not checked is listed as `NOT checked`.
- `--origin "x,y"` is where the model's 0,0,0 is, or `"x,y = X,Y,Z"` for another point. Without it `compare` needs one `--pairs`.
- Front, side and top drawings: `--view front|back|right|left|top|bottom` in place of `--axes`. `--view AZ:EL` when the angles are known.
- Refused, with the reason: oblique drawings (a flat front with slanted depth), perspective, nearly parallel marks, marks too short to tell, lengths that contradict each other. True views within 3 degrees of a flat face are refused as oblique too: name the view instead.

## Look for faults without a reference

    reze look-check M.glb -o OUT [--only flicker,floating] [--json]

Finds: ripple, shading, flicker, floating, hidden, repeat (texture), stretch (texture), blank, symmetry. Each line names the part and has a close-up in OUT.

Symmetry pairs a piece with the one that stands where its mirror image would, on the other side, and looks much like it. What has no such partner is told as "only on one side".

## Limits

- One picture shows one side. Hidden parts are not checked, and moves along the line of sight cannot be seen. Use two views.
- Nothing below 0.4% of the object size (drawing) or 0.65% (photo), plus one pixel, is reported. The report prints the limit.
- Tested on drawings, rendered pictures and one real photo. Lens distortion is not modeled. When few edges line up, the lens of a photo is an ordinary one taken as given, not measured: pass `--pairs` for a firm camera.
- A part with the color of the background (gray on gray) is lost from the outline. The camera is then "weak" and lines can be wrong: give `--mask`.
- The camera is found from the model. While the model itself is clearly off, a wrong height or width can hide in the camera, so a photo's
  camera is "weak" until the largest differences are fixed. Fix those first, then compare again.
- "Direction within" is the largest of four answers: how firm the edges hold the camera, how far it turns when one part is left out, where it
  ends when started 6 and 12 degrees to the side, and how far it turns when the proportions may give. `camera_error` in `report.json` lists them.
  A camera open by more than 3 degrees is "weak". None of the four sees a size that is wrong in every part alike (a whole model 10% too deep):
  in a drawing that looks just like another direction, several degrees off. Check one length per axis when you know it.
- `cargo run -p reze-eyes --example truth -- REZE.EXE crates/reze-script/examples OUT` measures how often the camera and the lines are right.
- Busy backgrounds are refused without a mask, unless 6 or more `--pairs` give the camera. Then only the 5 largest lines are printed, as guesses: judge `side.png` by eye. A camera that is not solved gives no numbers.
- On soft shapes a moved part (a head) can be under-reported by a third, small wrong lines about its neighbors can appear, and a bulge against a dark shadow can be missed.
- A front view that looks the same from behind is marked weak: say `--view front`. A part moved by about its own thickness may be listed as "the reference has something ... next to" it.
- Line drawings: see-through openings are read as solid paper. Dimension lines that touch the object can count as edges.
- `look-check` lists what a careful eye would stop at; wanted asymmetry and calm areas are listed too, as minor or visible.
