# Keep the brief measured: `# expect`

Write what the model has to be as comments in the script, before the detail. Every build measures them
again, so a later edit cannot quietly lose a size, a floor contact or a wheel.

```text
# expect all: size x 40cm
# expect all: bottom 0
# expect leg*: count 2
# expect leg*: bottom 0
# expect leg*: spread x 30cm +-2mm
# expect seat: top 45cm
# expect seat: gap leg* 0
part seat = box(40cm, 4cm, 30cm) |> move(0, 43cm, 0)
part leg_left = box(4cm, 41cm, 4cm) |> move(-15cm, 20.5cm, 0)
part leg_right = box(4cm, 41cm, 4cm) |> move(15cm, 20.5cm, 0)
```

`# expect PART: CHECK`. PART is a part's name, a pattern such as `leg*` or `*_left`, or `all`.

| check | what is measured (meters, y up) |
|---|---|
| `count 4` | how many parts have such a name; copies of one part count as one |
| `pieces 1` | loose pieces of each selected part (of `all`, the whole model): what shares corners, comes within 0.5 mm or lies inside another is one |
| `size x 40cm` | from end to end of everything selected |
| `top 45cm`, `bottom 0` | highest and lowest point of each selected part; of `all`, the whole model |
| `min z -1m`, `max x 20cm` | the same along any axis, of each selected part |
| `mid x 0` | the middle of everything selected |
| `spread z 1.44m` | between the middles of the outermost parts: a wheelbase |
| `gap lid 0` | nearest surface distance to the second selection |
| `holes 4` | holes that go right through each selected part; a blind one does not count, two crossing bores count three |
| `sealed 0` | hollows inside each selected part that no opening reaches |
| `wall >= 2mm` | the thinnest wall of each selected part; a sharp edge is thin too |
| `volume 12cm3 +-1cm3` | everything selected together; without `+-` one percent |

Add `+-2mm` (or `±2mm`) for the allowed error; without it 1 mm. Lengths need mm, cm or m, but 0.

- `reze expect model.rz` measures without writing a .glb: exit 0 all hold, 1 one does not, 2 could not run.
- `reze make` prints the failures and exits 1; its JSON has `"expect":{"of":7,"failed":0}`.
- `reze make` and `reze check` also say whether the brief was checked at all: `brief: 6/6 expect pass`,
  `brief: 5/6 expect pass` or `brief: NOT CHECKED (no "# expect" lines)`; in JSON, `"brief":"6/6 expect pass"`.
  NOT CHECKED is not a pass. A .glb holds no comments: check the .rz. The line changes no exit code.
- `check` and `ship` retain their exit codes and `ok` values for geometry and profile rules,
  respectively. Check the script separately. If measured, JSON includes `expect.of` and
  `expect.failed`. Full `check --json` and HTML include `expect.text`. The compact and
  `reze --json` replies include `expect.first` on failure. Totals show counts only.
- `reze --json ship` reports `profile_pass` separately. CLI and MCP `ship` still write
  drafts on a missed expectation and flag them `NOT READY`. The script is measured
  before game conversion. The shipping manifest's `pass` covers profile rules only.
- MCP `make`, `edit` and `check` answer with them. MCP `vary` shows each verdict with the
  first failed expectation and the first skipped geometry check, when present.
- `reze vary` measures each built model with its own settings. Exit 0 means the sheet was made.
  Read `checks.A1`, `checks.A2` and so on in the reply, or `result.checks` with `--json`.
  Each row in `variants.json` carries the same fields. `check_errors` and `check_warnings`
  count geometry findings. `not_checked` lists skipped geometry checks. A skipped check,
  a geometry error or a failed expectation clears `check_clean`. Read `brief` even when
  `check_clean` is true. With no brief, `expect` is null. Otherwise `expect.failed` counts
  failures and `expect.text` explains them. Missing models are listed under `not_built`.
  The top-level `contact_sheet_sha256` in `variants.json` is the lowercase SHA-256
  digest of the exact `contact_sheet.png` bytes. Older manifests omit this field.

Only the comments of the script being built are read. Give each file of a model built with `use` its own
and run `reze expect` on that file; the main file checks the whole.

After an MCP `edit` or `make`, and in the reply of `reze edit`, `changed` lists each part whose geometry
differs from the build before: size and place in mm, new and gone parts.
