# reze-judge: the neutral checker for the race tasks

Reads only the `.glb` and a task file, so both sides are judged the same way.

```
reze-judge truck model.glb                   # task file, or built-in name: task01, truck, ... task12, crane
reze-judge task07 bass.glb --json --pictures out/
reze-judge compare side_a/ side_b/ --blind --out sheets/   # A/B sheets; key in sheets.key.json
```
Exit 0 pass, 1 fail, 2 could not run. Each failure is one line:
`FAIL C5: measured a gap of 10.0 mm, allowed at most 2.0 mm to another part, at part headlight_l near (...)`

Task files: `crates/reze-judge/tasks/*.toml` (`checks`, `parts` with `wheel_{1..6}`, budgets, `[[clip]]`,
`[[pivot]]`, `[[pair]]`, `[[x]]`). An unknown `kind` fails; nothing is skipped silently.

## How it reads things
- A part is the node with that exact name plus its unnamed descendants. Size is the rest-pose box.
- Clips with the same name are merged. `turn`: `net = true` is the whole turn, else the widest swing.
- C8 checks 24 steps plus keyframes and halves each step until parts cannot reach or move under 2 mm.
- Crossing depth of open surfaces is estimated from triangle planes.

## Readings chosen where the task text is silent (change them in the task file)
- Hinges (C9): within 40 mm of a side face. Wheels and fans: within 5 mm of the part's center line.
- C8 pairs are listed per task; contact up to 1 mm is allowed.
- Glass: alpha blend, transmission, or a material named "glass".
- Tasks 5-9 and 12: the image budget cannot hold base + normal + ORM, so `maps_free = true`
  counts color images only (map sizes are still limited).
- C6 applies to surfaces with a base color texture.
- Rod pins: the side rod stays within 5 mm of every driver. Right crank lead: from each rod's circle.
- Rod guides: surface gap to the blank at most 3 mm. Dog: clip extras `{"ground_speed": m/s}`.
- Windows of the airliner: separate glass pieces per side (plain recesses are not counted).

## Speed (Ryzen 9 9950X3D2, Windows, other programs running)
60,588 triangles with 3 clips: 0.6-0.8 s (dev build, opt-level 2). Test models: truck 0.04 s, fish 0.03 s,
reel 1.1 s, building 5 s (a door hinged against its wall is re-checked down to 2 mm steps).

## Not covered
- Only tasks 1, 2, 5 and 7 have passing and broken test models. Rules for 3, 4, 6, 8-12 are untried.
- Reference-drawing overlay is not here (another lane).
- `--pictures` and `compare` need `rtshot` (path override: `REZE_JUDGE_RTSHOT`).
