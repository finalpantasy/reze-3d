# bughunt: random-script fault finder
Run (dev build): `cargo run -p reze-bughunt -- run FROM COUNT OUTDIR` (shrinks each fault to OUTDIR/NN.rz),
`-- check FILE.rz`, `-- show SEED`. Regression scripts: crates/reze-bughunt/tests/cases.
No script syntax changed. Two behaviors changed: a cut result with small holes is now filled,
and a boolean refuses an input with a triangle wound the wrong way.

Same 1,000 seeds: 40 faulty scripts before, 28 after. No panic or hang. 5,000 fresh scripts NOT run.
"Refused" empty results (common of shapes that do not meet) are not counted: they make up most errors.

| fault (per 1,000) | before | after | status |
|---|---|---|---|
| warp + cut: triangles cross | 8 | 8 | open |
| open surface after cut / common | 6 | 0 | fixed |
| boolean refuses an earlier result: not closed / bad edge | 9 | 2 | mostly fixed |
| cut: triangles cross | 4 | 4 | open |
| warp makes a solid with volume <= 0 (twisted thin box) | 4 | 4 | open |
| bevel refuses a non-manifold input | 2 | 2 | open |
| bevel after cut / of lathe: triangles cross | 3 | 3 | open |
| flipped normals (5-sided cylinder stretched; mirrored cut) | 2 | 2 | open |
| warp of box / outline: triangles cross | 2 | 2 | open |
| volume rule union = a + b - common | 1 | 0 | fixed |
| boolean operand empty | 1 | 1 | open |
(Groups are summed from the tool's finer names, so rows do not add to the script totals.)

Open, also: one shrunk script (a chain of cuts that used to fail fast) now runs past the time limit:
lanes-out/bughunt/before/03.rz. Smallest open scripts: lanes-out/bughunt/before/NN.rz
(00 warp cross, 02 cut cross, 05 twist volume, 07 bevel cross, 15 bevel refuses, 16 flipped normal).

## Code review items
1. Hair-gap union drops faces: not reproduced (welding joins the boxes; test stays). `a + b` in scripts is a merge anyway.
2. Reversed triangle passes the closed check: real, fixed (every edge must run both ways equally often).
3. Baked maps lost on save/load: not checked.
4. Brushed-metal cache key: fixed (missing values now marked; also anodized titanium).
5. Empty commit moves the revision: fixed. (4 and 5 confirmed by reading; tests not seen failing first.)
6. Undo/redo restores old revision numbers: not checked.
7. One client can commit another's batch: not checked (daemon).
8. Bake guard misses the mesh's material: not checked.
