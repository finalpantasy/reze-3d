# Shorter named inventories for Reze

Use this optional filter when an AI needs the names or hierarchy in a full
`reze info` report. It writes the four field names once, then one row per
node in the original order. For counts alone, use `reze --json info model.glb`.
That command has already discarded the names.

Build and test from the repository root. The package has a separate lockfile
and does not change Reze's own commands.

```text
cargo test --offline --locked --manifest-path tools/info-rows/Cargo.toml
cargo build --offline --locked --manifest-path tools/info-rows/Cargo.toml
```

With both executables on the command path, use a UTF-8 pipe.

```text
reze info model.glb | reze-info-rows
reze info model.glb | reze-info-rows | reze-info-rows --expand
```

Without a target directory override, the filter is under
`tools/info-rows/target/debug/`. With `CARGO_TARGET_DIR`, look under
`debug/` there. No installation is required.

## Reading a table

Only the value of `parts` changes. A two-node example follows.

```json
{
  "parts": {
    "version": 1,
    "count": 2,
    "columns": ["name", "parent", "triangles", "skinned"],
    "rows": [["lid", null, 0, false], ["cap", "lid", 24, false]]
  }
}
```

Here `lid` groups a mesh called `cap`. Keep both records. A parent can come
after its children and names can repeat. The filter makes no attempt to
resolve ambiguity, check seating or infer material assignments. Use
`reze check model.glb --json` and inspect the actual export separately.

Pass a full UTF-8 inventory directly from Reze. JSON object keys must be unique.
Repeated node names are valid. Duplicate object keys are outside this format.
The reverse mode restores the original JSON values, including warnings,
materials, clip data and other top-level fields. Formatting may change.
The filter rejects missing or unknown part fields, invalid types, malformed
rows and mismatched counts with a nonzero exit. Check both programs' exits.

For current minified Reze reports the table saves text from three nodes
upwards. For one or two nodes, keep the ordinary report. Each node drops
38 characters of repeated keys. The header adds 80 characters plus the
digits in the node count. A two-node inventory grows by 5 characters,
while a 36-node inventory saves 1,286. The percentage depends on the rest
of the report. Token counts can differ.
