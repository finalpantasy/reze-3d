# reze mcp: drive Reze from an AI

`reze mcp` is a Model Context Protocol server on stdio (one JSON-RPC message per line). It speaks
the 2026-07-28 revision (`server/discover`, version in `_meta`) and the older `initialize`
handshake. It keeps the last script and scene in memory. Start it from the client that uses it,
with command `reze` and argument `mcp`. Meters, y up, +z forward.

## Short replies for repeated work

A client can send `"reze.dev/compact":true` in `params._meta` on any one request.
For example, a client that already knows these tools can ask for just their
schemas, build a panel and read its dimensions.

```jsonl
{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"reze.dev/tools":["make","measure","edit","check"],"reze.dev/compact":true}}}
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"_meta":{"reze.dev/compact":true},"name":"make","arguments":{"script":"part panel = box(30cm,20cm,24mm)","out":"panel.glb"}}}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"_meta":{"reze.dev/compact":true},"name":"measure","arguments":{"part":"panel"}}}
```

- `initialize` and `server/discover` give shorter instructions. `tools/list` omits descriptions and keeps the input types and constraints.
- `make` and `edit` return the export path, whether it changed, counts of findings and any checks skipped. They run the same validation. Request `picture:true` or a `preview` to include an image. Failures keep their explanations.
- `measure` gives the X, Y and Z sizes in meters for a named part or the whole model. A gap, point, photograph or batch keeps its usual answer.
- Call `check` for the findings, or send an ordinary `make` with `picture:false` for the full build report. The setting does not carry over to the next request.

## One tool for scripted authoring

Use `reze mcp --author` for a client that already writes .rz and only needs text replies. The same profile can be selected on one request to the ordinary server with `"reze.dev/author":true` in `params._meta`. Use this option on its own.

The one tool is `model`. These example arguments use the same operations as `make`, `measure` and `check` on the current model.

| Task | Arguments |
|---|---|
| Build | `{"script":"let depth=24mm\npart panel=box(30cm,20cm,depth)","out":"panel.glb"}` |
| Read X, Y and Z dimensions in meters | `{"size":"panel"}` |
| Read whole-model dimensions | `{"size":""}` |
| Set parameters using .rz expressions | `{"set":{"depth":"30mm"}}` |
| Write to a new destination | `{"out":"final.glb"}` |
| Inspect findings | `{"check":true}` |

Hex colors such as `{"set":{"paint":"#ff8800"}}` can be sent as JSON strings. Other string values still need .rz quotes inside the JSON string. Numbers and unit expressions work as in `make`.

Send `size` or `check:true` alone. Build replies confirm a successful write with `ok` or verified reuse with `unchanged`. Automatically named outputs include their paths. The reply also reports validation findings, failed expectations and skipped checks. A rejected call keeps its detailed message. For the full catalog, including named model selection, paged checks, previews and undo, start the ordinary `reze mcp` server.

## Tools

| tool | arguments | example |
|---|---|---|
| `make` | `script` or `file`, `set`, `replace_set`, `out`, `textures`, `small`, `save`, `picture`, `preview` | `{"script":"show box(1m,1m,1m)","out":"a.glb"}` |
| `edit` | `name`, `code`, `picture`, `preview` | `{"name":"height","code":"1.2m"}` |
| `look` | `views`, `part`, `clip`, `time`, `size`, `out` | `{"views":"front,top","part":"lid"}` |
| `measure` | `part`, `gap`, `at` (none: everything) | `{"gap":["body","lid"]}` |
| `measure` in a picture | `picture`, `known`, `points`, `plane` | `{"picture":"side.png","known":"40,300 620,300 = 7m","points":"door: 200,90 200,280"}` |
| `check` | `closer` | `{"closer":true}` |
| `vary` | `set`, `view`, `out` | `{"set":{"height":["1m","1.2m"]}}` |
| `compare` | `picture`, `view`, `size`, `lens`, `outline`, `mask`, `pairs`, `camera`, `compact`, `out` | `{"picture":"side.png","view":"side","size":"length 7m"}` |
| `ship` | `for`, `kind`, `name`, `out` | `{"for":"engine-a","kind":"prop"}` |
| `guide` | `topic` | `{"topic":"lathe"}` |
| `examples` | `find` | `{"find":"wheel"}` |

Every tool that works on a model also takes `model`, a name of your own choosing. One server answers all
helpers of a chat, so whoever works beside others gives a name in every call: each name has its own script,
file, scene and undo, and two names cannot write one file. Without `model` there is one current model, the last
one made; the one it replaced stays reachable under its file's name. The last few scenes stay in memory, older
ones are built again when asked for.

An argument a tool does not know is refused, with the nearest one it does. `"640"` for a number, a list for
"front,top" and an object written as text are taken.

- `make` answers with the .glb path, size, triangles, parts, clips, warnings, problems and a
  picture (front-right and back-left). With no `script` or `file` it rebuilds the current script;
  `set` then changes parameters (`{"set":{"height":"1.2m"}}`). Default `out`: beside `file`, else a
  temporary folder. A folder that is not there is made. For this build, `textures` can cap generated
  maps at `512`, `1k` or `2k`, or make `4k` or `8k` masters. A complete 8K set costs about 1 GiB with
  mip levels. The next edit uses the script's sizes again. Use `|> res(8192)` on one surface to keep
  its detail through edits without enlarging other materials.
  With `save`, Reze writes the selected values into the first matching file-level `let` bindings.
  The saved script, `excerpt`, edits and undo all use that version. To keep a template, choose
  a different filename in its folder. Relative `use` files must remain beside the saved script.
  If an override changes meaning there, edit the original binding directly.
  `small` also writes a copy with packed textures (`reze pack-ktx2 --format etc1s`), about five times
  smaller: a file to hand over, not to work on, since `look` and `reze shot` do not read it.
  The checks never include the slow UV-overlap pass, since scripts tile textures.
  `make` shares repeated solids and uses the disk cache as `reze make` does.
  `make` also runs `reze check` and lists what crosses or touches nothing.
- On the current model, `make` merges `set` into existing overrides. To replay a complete
  variation, use `{"replace_set":true,"set":{"width":"25cm + 25cm","tone":"\"navy\""}}`.
  Values are Reze expressions, including the quotes around a text literal. `{"replace_set":true}`
  clears all overrides. Neither option reverses edits already written into the script.
- `edit` names a `let`, `fn`, `warp` or `part`, or a line without a name by its first word: `show`, `show:2`, `touch`. `code` is a whole statement
  or only what follows `=`; empty removes it; a whole statement with a new name is added. Meshes
  that did not change are not rebuilt. An edit that breaks a working script is not kept.
- For a close-up with the build report, give `make` or `edit` a `preview` object.
  This draws a quick view in place of the usual overview. For example, on
  `car_wheel.rz`, change the radius and inspect the wheel a quarter second into its roll
  with one `edit` call.

  ```json
  {"name":"r","code":"35cm","preview":{"part":"wheel","views":"right","clip":"roll","time":0.25}}
  ```

  `preview` takes the same `views`, `part`, `clip` and `time` as `look`, plus `size`
  (128–1280 pixels per view, default 256). Omit `views` for `iso`. Use `picture:false`
  alone to skip all images. Invalid camera arguments stop the operation before it edits
  anything. If the new model lacks the requested part or clip, the build still succeeds
  and the reply explains why the image is missing. Call `look` with a corrected name.
- `look`, `measure`: `part` is a part, or any mesh, node or material name an answer used (`body_glass`).
- If the GLB goes missing, `quick` can still preview a scene held in memory and says when it does.
  Call `make` to restore the export before rendering with `real` or `evening`, checking or shipping.
  If another file replaces the GLB, `look` reports the change.
- Alternate `quick` views or close-ups without redrawing every time. Each warm model
  keeps up to six recent sheets within 2 MiB total. Reuse requires the same build,
  views, part, clip, time and size. Reze verifies the GLB even on a cache hit.
  Quick previews try the graphics driver once per request and fall back immediately
  if no card is available. A software image can be reused only while that same
  driver error persists. Missing-file previews are never cached.
- `look` views: iso, iso_back, front, back, right (from +x), left, top, bottom, or `yaw:pitch` degrees.
  `out` also saves the picture. `light`: `quick` (default), `real` (light followed as `reze film` does, about a second for the first view on a card
  with ray tracing cores, longer without them) or `evening` (a dim room, lit by the model's own lamps).
- `measure` gap: nearest surface distance, its two points, and space or overlap on x, y, z.
  `at`: for each part, inside or outside and the distance to its surface.
  Use `queries` to measure up to 16 things on the same model in one call, for example
  `{"model":"cabinet","queries":[{"part":"door"},{"gap":["body","door"]},{"at":[0,0.2,0]}]}`.
  Use the exact part names from `make`. Only `model` can accompany `queries`.
  Results appear in request order in `structuredContent.results` and as JSON text, in meters.
  Part rows give size, min, max, pivot and triangle count. Gap rows give distance, endpoints and
  a relation of `apart`, `touch_or_cross`, `first_inside_second` or `second_inside_first`.
  Point rows list up to five hits, with containing parts first, then the closest outside surfaces.
  An invalid query fails the batch and identifies its one-based position.
  With `picture` it is `reze measure-ref`: real sizes from one known length, no model needed. The answer
  shows the picture with the lines on it, so a point in the wrong place is seen.
  With `axes` too it finds the camera of an angled drawing (`docs/eyes.md`) and writes `report.json` to `out`;
  give that file to `compare` as `camera`.
- `check` names errors, warnings, crossing or loose parts and surfaces in the same place that flicker, with the script names and lines that made them: `boss (line 41) and grille (front.rz line 31)`.
  With `closer` it also runs `reze look-check` (ripples, seams, hidden pieces, stretched or repeated
  textures, floating pieces) and shows the worst one.
- `vary`, `compare` and `ship` are `reze vary`, `reze compare` and `reze ship` on the current script
  or model. Their files go to a folder beside the model: `NAME-variants`, `NAME-compare`, `NAME-game`.
  `vary` draws every variant at one scale, checks and measures as `make` does, names what it finds, and
  changes nothing in the session. One that does not build leaves its place empty and says why. Keep a variant with `make` and its `set`.
  A photo with a busy background needs `outline`, points around the object (`"120,40; 310,38; .."`,
  picture pixels), or a `mask` picture. Each model remembers up to eight recent comparison requests in this session.
  Switch from front to side and back to front to compare against the earlier front model through the same camera.
  Keep the same options and output folder. Changing reference, mask or camera file contents starts a separate comparison.
  An unsolved first attempt can serve as a starting point. A later failed solve keeps the existing baseline.
  `compared.glb` holds the latest published model. Editing it leaves the session's private copies alone.
  The answer shows the picture, the model through
  the same camera and the overlay: judge the look there, the sizes in the list. When no camera fits it gives no numbers
  and shows what it took for the object.

  For repeated edits, try `{"picture":"front.png","view":"front","compact":true}`.
  This returns JSON as `structuredContent` and text, without an image. It shares the same
  history as a full call. Without an explicit `out`, it skips diagnostic renders and leaves
  previous reports and `compared.glb` untouched. An `outline` still writes its input mask.
  Give `out` to write all files while keeping the reply small.

  `trend` is `baseline`, `improved`, `regressed`, `mixed`, `unchanged` or `unsolved`.
  Read `camera_sure` alongside the three largest findings and their confidence. On repeat
  comparisons, `total_m` and available outline errors run from previous to current.
  `unchecked.part_fit` names up to six parts with too few visible edge samples to fit,
  with the remaining count in `more`. `unchecked.outline` means no mask was available.
  If the camera fails, `unchecked` is `"all"`. Use `measure` for exact dimensions, especially
  below the global reporting threshold `smallest_seen_m`.
  `ship` says which model it took and lists the files; it starts with NOT READY when a rule fails
  (the files are written all the same) and names older files left in the folder.

## Measured checks and changes

Comments such as `# expect leg*: bottom 0` in the script are measured by `make`, `edit` and `check`
([expect.md](expect.md)). After a rebuild `changed` lists the parts whose geometry differs.

## Errors (also from `reze make`)

Every fault in the script comes at once:

```
line 3: I don't know the name 'widht'; did you mean 'width'?
  is:  let top = box(widht, 4cm, 40cm)
  try: let top = box(width, 4cm, 40cm)
```

`try:` was compiled and gets past that error; read it before using it. Where no fix can be proven,
`form:` gives the shape of the call. Errors the engine raises while building name the part's line.

`|>` binds last, so bracket each painted shape before joining:
`show (a |> paint("#aa0000")) + (b |> paint("#00aa00"))`, and `a - (b |> move(..))` to move only the cutter.

## Examples

35 scripts in `crates/reze-script/examples/*.rz`, the first line of each saying what it is.
The server has them built in; `examples` finds them by words.
