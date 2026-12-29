# Variant review

Open [index.html](index.html) from a checkout in a modern browser. No server, install or network is required. Drop **variants.json** and **contact_sheet.png** from a single Reze variation run together. Or choose the manifest alone for a table and checks.

If your phone picks one file at a time, choose **variants.json** first. When it includes the PNG checksum, use **Open files** again to add **contact_sheet.png**. Your selection and pin stay in place. Older manifests require both files together for images.

Generate the pair with the MCP `vary` tool or run a parameter sweep on your own script.

```sh
reze vary toolbox.rz --set high=14cm,18cm,24cm --out sizes
```

Select a card, pin it and choose a second one. Drag the divider to compare the two images at their original common scale. The table shows the second model minus the pinned one. Left and right arrows change selection. Switch units or sort without changing which image goes with each model.

Use Tab to reach the selected card, then the inspector. The arrow keys adjust the divider when it has focus. If clipboard access is blocked, the viewer selects the JSON so you can copy it with Ctrl+C or Cmd+C.

**Copy MCP settings** copies JSON arguments for `make` on the same source. It preserves expressions, units and quoted strings. A set-only call leaves other active overrides in place. Check **Replace active overrides** to include `"replace_set":true` if your MCP server lists this argument for `make`. Omitted parameters then use the current script's values. Earlier edits to the script remain in effect. The page never calls Reze or writes files. Check the selected revision before saving it.

## Reading the checks

- Geometry only means the manifest has no measured brief. Older manifests also lack skipped-check details.
- Checks passed requires a measured brief with matching totals, no skips, no errors and no warnings. Incomplete check records stay under Review. Failed builds have no measurements to compare.
- The viewer reads recorded checks. It does not rerun them or verify that exported GLBs still match.
- Use the original PNG. When `variants.json` includes `contact_sheet_sha256`, the browser checks the exact PNG bytes locally with Web Crypto. A mismatch, invalid checksum or unavailable verification leaves the measurements visible and hides the images.
- Older manifests without a checksum show **Grid checked only**. The layout check cannot distinguish two runs with the same grid. Keep the original pair together.

## Tests

Run `node tools/variant-review/test.js` with Node 18 or newer. Tests use Node's Web Crypto and a small DOM substitute. To check browser rendering, try a two-axis run with a failed cell, pin the first model, sort by file size and compare the last successful cell to the original PNG. Repeat with a JSON-only load. At phone width, check that sorting keeps the selection visible and that portrait tiles fit on screen.
