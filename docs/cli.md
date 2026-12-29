# One round of work

```text
reze make truck.rz -o d.glb --sheet d.png
```

builds with 1k textures, checks, draws six views in one picture and answers in a few lines: size,
triangles, what changed on each part since the last round, errors, findings that are new or cleared,
and the picture. What it compares with is kept in `d.glb.round.json`; delete that file to start over.
`--views 35:20,215:20` and `--zoom PART` choose what is drawn, `--textures 2k` a finer draft. Exit 1
means the check found an error; the model and the picture are written all the same.

`reze check FILE.rz` builds the shapes only, without textures, and names the script lines of pieces that
cut into each other. `reze shot` sums up how the model's own pictures were loaded; `--notes` lists each one.
`reze --version`, `reze help` and `reze help COMMAND` do what they say, and a command that does not exist
is answered with the nearest one. Options take either form: `--views -90:5` or `--views=-90:5`.

# Mistakes without a build

```text
reze lsp --check truck.rz wheel.rz --json
```

reads the scripts and lists every mistake with its line and the fix, in a fraction of a second. `reze lsp` alone is a
language server on stdio: point an editor that speaks the Language Server Protocol at it for `.rz` files and mistakes
show as you type, with help on each word.

# Short CLI results

Put `--json` before the job. Read one JSON object from stdout. Progress and the full
build notes may still go to stderr. Leave the leading flag off to get the usual reports,
including the longer, command-specific JSON where available.

```text
reze --json make plate.rz -o plate.glb
reze --json edit plate.rz w 22mm -o wide.rz
reze --json measure wide.rz --part body
reze --json check plate.glb
```

Each reply identifies the job and has an `ok` flag. On success, read `result`.
On failure, read `error.line` (one-based), `error.cause` and `error.fix`. A source error
uses the first diagnostic and its suggested correction or call signature. The line
is null when there is no source location, for example a missing file or a collision
measured on the exported mesh. Check failures can have both an error and a result.
Files can exist even when the check fails.

Use these one-shot jobs with their normal arguments.

- Learn syntax with `guide` and `examples`. The excerpt ends in an ellipsis if shortened.
- Build and revise with `make`, `edit`, `measure`, `vary` and [`fit`](fit.md). An edit takes a named
  statement and a replacement value or whole statement. It builds the new script
  relative to its destination before saving. Choose a separate output file.
  Measure everything or use `--part NAME`, `--gap A B` or `--at X Y Z` in meters.
  `making` (below) prints its own report and does not go behind `--json`.
- Inspect with `shot`, `mask`, `check`, `look-check`, `compare` and `measure-ref`.
  Use the output folder for full comparison reports and close-ups.
- Prepare model files with `info`, `convert`, `pack-ktx2` and `ship`. Omit `--watch`
  for a single shipping result.

Long lists show a sample and a sibling count such as `found_count`. Exit 0 means
success. A failed model check or shipping rule exits 1. An inability to check or
ship exits 2. A serious visual finding exits 3. Treat every nonzero exit as a failure.

## reze making: for whoever makes the part

```text
reze making FILE.rz|FILE.glb [--part NAME] [--density 7850] [--pull y] [--draft 1deg] [--wall 1mm] [--set name=value] [--json]
```

For every named part, as it stands at rest: volume, surface area, center of mass, the
thinnest wall and where it is. `--density` (kg/m3, or `2.7g/cm3`) adds the mass, `--wall`
the area of all thinner walls, `--pull` draft and undercuts. `--json` is in m, m2, m3, kg
and degrees. Exit 1 means some part has no volume, 2 that nothing could be measured.

- Holes that go right through and hollows sealed inside are counted when there are any. Pieces that
  overlap in one part can form a hole none of them has: then nothing is said, and `--json` gives the reason.
- An open part gets its area and the place of an open edge, never a volume or mass. The same
  goes for a sheet drawn on both sides and for faces that point into the solid. Skins that
  bend with a skeleton are named and not measured. In a .glb not made from a script, nodes
  with the same name are one part.
- `a + b` leaves both shapes whole, so shared room is found and counted once. That amount
  comes from columns through the part; `+-` shows how far it may be off when that matters.
  Room under about 1/100 of the part across (1/50 in a model of over 1000 parts) can be missed. The
  area then says "at most": it includes faces that are inside or against another piece.
  The sum of all parts does not look for room that two different parts share.
- A wall is the widest ball that touches a face from inside and is stopped by a face looking
  the other way, up to 30 degrees off. So square edges do not read as thin, and a wedge under
  30 degrees reads near zero at its edge, which it is. Walls that lean more than that against
  each other, and thin spots between the places looked at (every triangle, and about 20,000
  over a part, fewer with many parts), are not seen.
- Draft is the angle between a face and the pull. The mold has two halves that leave along
  `--pull` and against it. Undercut is what the half on its side cannot leave: a ray that way
  hits the part. Upright faces count only if both ways are blocked. Undercut and thin areas
  are added up from the same places, so they are close, not exact. A round shape always has
  some area with too little draft where it turns over.
