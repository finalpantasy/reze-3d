# Inspect a model offline

Use one check to get a small JSON response and a full browser report.

```sh
reze check cabinet.rz --compact --limit 3 --html cabinet.html
reze check cabinet.glb --compact --offset 3 --limit 3
```

Open the HTML file locally. It embeds the findings and needs JavaScript, with
no server or network access. Review skipped checks and allowed contacts even
when the error count is zero. Filter by kind or severity, press / to search,
and use J and K to move between findings. Copy takes the selected finding
and its evidence. The report contains model details, including part names.

The compact format pages **findings**. The default offset is zero and the
default limit is 10 (1 through 100). Use the returned `next` as the next
offset on the **same input and settings**, stopping at null. Each invocation
checks the model again. Error, warning, skip and allowance counts cover the
whole report. The Rust API is `Report::compact(offset, limit)`. The CLI adds
`brief`. Use `--json` on its own for the full JSON fields.

`--html` works with text, full JSON or compact output. It requests all
findings even for text output, so totals can differ from grouped text.
Use a separate .html destination. Exit 0 means no errors, 1 means model
errors and 2 means the command could not complete, including a write failure.

For a first pass over many models, ask only for counts.

```sh
reze check cabinet.rz --totals-only --html cabinet.html
```

This keeps the full report in the optional HTML file. Standard output is one
JSON object with no findings array. Read `geometry_status` first. Errors take
priority over skipped checks, then warnings. Always inspect `skipped_count`,
`allowed_count`, `allowed_overlap_count` and the independent `brief` for
script expectations. A zero exit code alone does not establish that those
expectations passed. Use `--compact` separately for the affected parts.
