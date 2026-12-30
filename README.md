<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/brand/logo-dark.png">
    <img src="docs/brand/logo-light.png" alt="Reze" height="120">
  </picture>
</p>

<h1 align="center">AI 3D modeling: text script in, game-ready GLB out</h1>

<p align="center">An open source 3D modeling tool and MCP server for AI agents, written in Rust. It also opens Blender files.</p>

<p align="center">
  <a href="#license"><img alt="license: MIT or Apache 2.0" src="https://img.shields.io/badge/license-MIT%20or%20Apache%202.0-8b5cf6?style=flat-square&labelColor=1b1626"></a>
  <a href="Cargo.toml"><img alt="built with: Rust" src="https://img.shields.io/badge/built%20with-Rust-8b5cf6?style=flat-square&labelColor=1b1626"></a>
  <a href="docs/mcp.md"><img alt="MCP: server built in" src="https://img.shields.io/badge/MCP-server%20built%20in-8b5cf6?style=flat-square&labelColor=1b1626"></a>
  <a href="#where-reze-still-has-issues"><img alt="tested on: Windows" src="https://img.shields.io/badge/tested%20on-Windows-22a06b?style=flat-square&labelColor=1b1626"></a>
  <a href="https://ko-fi.com/finalpantasy"><img alt="sponsor: Ko-fi" src="https://img.shields.io/badge/sponsor-Ko--fi-22a06b?style=flat-square&labelColor=1b1626"></a>
</p>

<p align="center">
  <a href="#quick-start">Quick start</a> &nbsp;·&nbsp;
  <a href="#made-with-reze">Gallery</a> &nbsp;·&nbsp;
  <a href="#use-it-with-an-ai">AI setup</a> &nbsp;·&nbsp;
  <a href="#the-tests">Tests</a> &nbsp;·&nbsp;
  <a href="#where-reze-still-has-issues">Issues</a> &nbsp;·&nbsp;
  <a href="#roadmap">Roadmap</a> &nbsp;·&nbsp;
  <a href="#where-we-need-help">Help</a> &nbsp;·&nbsp;
  <a href="#sponsors">Sponsor</a>
</p>

<p align="center">
  <img src="docs/brand/street.jpg" alt="A quiet Japanese back street at dusk, modeled and rendered in Reze: a lit coffee house, a drink vending machine, a post box, a stone lantern and a railway crossing, reflected in puddles" width="100%">
</p>
<p align="center"><sub>Modeled and rendered in Reze, from text scripts that AI agents wrote. The sky is a photo from <a href="https://polyhaven.com/a/qwantani_dusk_2_puresky">Poly Haven</a> (CC0).</sub></p>

You describe an object in a short text file with real sizes, or your AI does. Reze builds it, paints it, checks it for mistakes, and writes a `.glb` file that game engines and web viewers open. It also renders pictures, so the AI can see what it made.

**Good at:** props, machines and buildings that an AI builds, checks and changes many times.<br>
**Bad at:** natural-looking wear, sculpting, characters and film work. In our [photo test of seven tools](#send-a-photo-to-an-ai-and-say-build-this), Blender came first and Reze fourth. In six earlier blind tests, Blender won the look on [the first five objects](#five-earlier-blind-tests-blender-won-the-look). On [the sixth](#fire-hydrant-two-ai-reviewers-picked-reze-with-low-confidence), two AI reviewers narrowly picked Reze, with low confidence.<br>
**State:** young, tested on Windows only, and you build it from source.

## Made with Reze

<table>
<tr>
<td width="50%"><img src="docs/brand/show-lantern.jpg" alt="Granite garden lantern glowing at dusk, modeled in Reze"></td>
<td width="50%"><img src="docs/brand/show-vending.jpg" alt="Drink vending machine and round post box, modeled in Reze"></td>
</tr>
<tr>
<td width="50%"><img src="docs/brand/show-phone.jpg" alt="Green public phone in a steel booth, modeled in Reze"></td>
<td width="50%"><img src="docs/brand/show-door.jpg" alt="Coffee house entrance with a paper lamp and an indigo curtain, modeled in Reze"></td>
</tr>
<tr>
<td width="50%"><img src="docs/brand/transformer.jpg" alt="Weathered electrical transformer modeled in Reze"></td>
<td width="50%"><img src="docs/brand/show-signal.jpg" alt="Railway crossing signal with a lit red lamp beside a coffee house, modeled in Reze"></td>
</tr>
</table>

**Build these yourself.** The scripts for the vending machine, post box, phone, lantern and coffee house come with Reze, and none of them needs a photo scan:

<img src="docs/brand/showcase-four.jpg" alt="Red round post box, granite garden lantern, green public phone and red drink vending machine, all modeled in Reze" width="100%">

```sh
reze make showcase/vending-machine/vending-machine.rz -o vending.glb --textures 2k
```

That one took under 2 seconds on our PC, textures included: 62,072 triangles, with every can, price tag and button. All of them are in [`showcase`](showcase/README.md), and there are [35 smaller examples](crates/reze-script/examples) to learn from.

<sub>For the street pictures we turned up how strongly the lamps and windows glow, gave the houses a different wood and concrete, and used photo scans for the ground. The scripts for the street itself, the railway signal and the transformer are not published yet.</sub>

## What a script looks like

This is the whole script for the watering can. It uses no library.

<img src="docs/brand/watering-can.jpg" alt="Galvanized watering can with a brass rose, rendered by Reze from the script below it" width="100%">

```python
# the can: an outline spun round, hollow inside
let can = lathe(96, 0m,0mm, 10.6cm,0mm,
  11cm,4mm, 11cm,21cm, 11.4cm,21.4cm,
  11.4cm,22cm, 10.7cm,22cm, 10.7cm,1cm, 0m,1cm)
# a half cover: a disc with a box cut from it
let cut   = box(30cm, 5cm, 30cm) |> move(z: -15cm)
let cover = cylinder(11cm, 3mm, 96) - cut
# spout and handle: tubes through points
let spout = tube(2cm, 7cm, 0m,5cm,9cm,
  0m,8cm,20cm, 0m,27cm,33cm)
let handle = tube(9mm, 4cm, 0m,6cm,-10.8cm,
  0m,8cm,-20cm, 0m,31cm,-14cm, 0m,31cm,1cm,
  0m,21.6cm,5cm)
# the rose: a cone with two rings of holes
let pin   = cylinder(1.6mm, 2cm, 12) |> move(y: 5cm)
let holes = (pin |> ring(6, 1.4cm)) + (pin |> ring(14, 3cm))
let head  = cone(2.1cm, 4.2cm, 6cm, 64) - holes

part can = (can + (cover |> move(y: 21.5cm)) + spout + handle)
  |> texture("galvanized", 45cm) |> wear(0.15)
part rose = head |> paint("#c08a3e", 0.3, 1.0)
  |> rotate_x(34deg) |> move(0m, 26cm, 32.3cm)
touch can rose
```

## Quick start

You need [Rust](https://rustup.rs) and a C++ compiler. On Windows, the Rust installer offers to set up Microsoft's.

```sh
git clone https://github.com/finalpantasy/reze-3d
cd reze-3d
cargo build --release -p reze-daemon --bin reze
```

The first build takes a while. Then add `target/release` to your PATH and make [your first model](#your-first-model).

Building and checking models needs only a processor. Pictures use the graphics card.

## What if there is no part for it?

You do not need one. Nothing has to exist beforehand, and the watering can above uses no library. Any object is described from basic steps: tubes along points, flat outlines pushed out or spun round, cuts, smooth blends, bends and rounded edges.

## Open your Blender files and GLBs

```sh
reze convert chair.blend -o chair.glb
```

Blender does not have to be installed. You can also start a script from a file and change it:

```python
show import("chair.blend") - (cylinder(30cm, 3m, 48) |> move(0m, -1.5m, 0m))
```

- **What comes over from `.blend`:** meshes and main materials, with their color, normal and glow pictures.
- **What does not:** modifiers, bones, shape keys, animation, lights, cameras and curves. Reze names what it found and left out.
- **Reze cannot write `.blend`.** Blender opens the GLB files Reze writes.
- **Cutting needs a closed mesh.** A single solid with several materials cannot be cut.
- **Compressed GLB files** using meshopt open in `reze info` and `reze convert`. Draco is still unsupported.

<details>
<summary><b>All file formats</b></summary>
<br>

| | Opens | Writes |
|---|---|---|
| GLB / glTF | Yes | GLB |
| FBX | Yes, without morph targets | Yes, with bones and clips, without metal and roughness pictures |
| USD | Yes, without textures or bones | USDA, without bones |
| STL | Yes | Yes |
| 3MF for 3D printing | No | Yes, with part names and colors |
| OBJ, PLY | Yes | No |
| Blender `.blend` | Meshes and main materials | No |

The exact limits are in the [format guide](docs/io.md).

</details>

## Your first model

A steel toolbox with a lid that opens. Save this as `toolbox.rz`:

```python
# expect all: bottom 0
# expect lid: gap tray 0 +-2mm

let wide = 46cm
let deep = 22cm
let high = 18cm

fn steel(s) = s |> paint("#b3261e", 0.38) |> weathered(0.12)

# a folded steel box with the inside cut out
let shell = box(wide, high, deep) |> bevel(6mm, 3) |> move(y: high/2)
let space = box(wide - 6mm, high, deep - 6mm) |> move(y: high/2 + 3mm)
part tray = (shell - space) |> steel

# the lid turns about its back edge
let top = box(wide + 4mm, 3cm, deep + 4mm) |> bevel(8mm, 3) |> move(y: high + 1.5cm)
let grip = tube(7mm, 2cm, -10cm,0m,0m, -10cm,5cm,0m, 10cm,5cm,0m, 10cm,0m,0m) |> move(y: high + 2.5cm)
part lid at (0m, high, -deep/2) on tray hinge x -105deg..0deg =
  (top |> steel) + (grip |> paint("#2b2e31", 0.5))

clip open(2s) { lid 0s: 0deg, 2s: -100deg smooth }
```

Build it, look at it in a window, and take the open picture below:

```sh
reze make toolbox.rz -o toolbox.glb
reze view toolbox.glb --play
reze film toolbox.glb --out open.png --env studio --draft --clip open --at 2
```

It worked if you see a line that starts with `check: clean`. The long line of JSON after it is for the AI. For close-ups, use `|> res(8192)` on a selected texture or [choose a master size](docs/materials.md#texture-detail-for-close-ups) for the whole build.

<img src="docs/brand/toolbox.jpg" alt="Red steel toolbox made by the script above, closed and open" width="100%">

**How to read it.** `|>` passes a shape to the next step. `-` cuts one shape out of another and `+` puts them together. `part` gives a piece a name and a turning point, `hinge` says how it may move, and `clip` animates it.

**Basic shapes.** Lengths need a unit (`m`, `cm`, `mm`). Counts, gloss and metal are plain numbers. `y` is up and `z` is front.

| Word | What you give it | Where it sits |
|---|---|---|
| `box` | width, height, depth | **Centered** on 0, so half is below the floor |
| `cylinder` | radius, height, sides | **Stands** on 0 and goes up |
| `tube` | radius, bend radius, then x, y, z of each point | Its middle runs through your points |
| `lathe` | sides, then radius, height of each point | Spun round the upright axis, at your heights |
| `paint` | "#color", roughness 0 to 1, metal 0 to 1 | After a shape: `box(...) \|> paint(...)` |
| `bevel` | size, steps | After a shape. Rounds its sharp edges |
| `touch` | two part names | On its own line. Says these two may meet |

`reze guide` prints the whole language on one page, `reze guide hinge` explains one word, and `reze examples` lists finished scripts to start from.

**It catches mistakes.** The lid already rests about 1.5 mm above the tray. Raise it by 2.5 mm more (`high + 1.75cm`) and Reze says:

```text
ERROR floating: lid touches nothing, the nearest surface is 4.0 mm away, in the rest pose [...]
Fix: move lid to within 2 mm of what holds it, or add the pin or bracket that does.
```

The two `# expect` lines are promises about the model. They are measured again at every build.

<details>
<summary><b>Change it, measure it, take a picture, put it in a game</b></summary>
<br>

```sh
reze edit toolbox.rz wide 60cm -o wider.rz                   # tray and lid both grow
reze vary toolbox.rz --set high=14cm,18cm,24cm --out sizes   # three heights in one picture
reze measure toolbox.rz --gap lid tray                       # the exact distance
reze shot toolbox.glb -o toolbox.png --views 35:20,215:20 --sheet   # quick picture, two sides
reze film toolbox.glb --out photo.png --env studio --draft   # follows light, like a photo
reze ship toolbox.rz --for engine-a -o game                  # detail levels and collision shapes
```

`ship` wrote three detail levels (1,008, 484 and 240 triangles), collision shapes and a report of which limits passed.

</details>

**Is the language proprietary?** No. It is our own small language. It is open source under the same license as the rest of Reze, and your scripts are plain text files that belong to you.

## How a painted surface is made

<p align="center">
  <img src="docs/brand/hero.webp" alt="A railway crossing signal is built in stages beside its Reze script, then its lights flash and its gate comes down" width="100%">
</p>

A surface is built up in layers. The signal above goes through them, and here is one box with one layer added each time:

<img src="docs/brand/surface-steps.jpg" alt="The same metal box six times: plain shape, rounded edges, color, surface grain, rust, then worn edges and dirt" width="100%">

1. **Plain shape.** Every edge is perfectly sharp, which looks fake.
2. **Rounded edges.** A small bevel gives each edge a thin line of light.
3. **Color.** One paint color and how shiny it is.
4. **Grain.** Fine bumps make the paint slightly uneven. This step can be a pattern that Reze makes, as here, or a photo scan of a real surface.
5. **Rust.** It grows in patches and along edges, and runs down.
6. **Worn edges and dirt.** Reze reads the shape: paint chips on sharp edges, and dirt gathers in corners.

The result is saved as ordinary color, bump and shine pictures inside the GLB.

**Photo scans are not included.** `scan(...)` needs a folder of scanned surfaces that you supply. You can also make one from your own photo with `reze photo-scan`. See [materials](docs/materials.md).

<details>
<summary><b>The script for this box</b></summary>
<br>

```python
let step = 6     # 1 to 6: how many layers are on

let bolt  = cylinder(9mm, 7mm, 6) |> rotate_x(90deg)
let bolts = (bolt |> grid(2, 2, 1, 25cm, 37cm, 0m)) |> move(0m, -18.5cm, 9.6cm)
let latch = (cylinder(2.4cm, 1.4cm, 48) |> rotate_x(90deg)) + (box(1.6cm, 8cm, 1.4cm) |> move(z: 1.8cm))
let plate = box(16cm, 8cm, 4mm) |> move(0m, 9cm, 9.9cm)
let raw   = box(35cm, 48cm, 16cm) + (box(30cm, 42cm, 2cm) |> move(z: 8.8cm)) + bolts + plate + (latch |> move(8cm, -6cm, 9.8cm))

let shape   = if step >= 2 then raw |> bevel(3mm, 3) else raw             # 2 rounded edges
let color   = if step >= 3 then shape |> paint("#2f6f73", 0.42) else shape |> paint("#b9bcbc", 0.6)   # 3 color
let grained = if step >= 4 then color |> grain("cast_aluminum", 40cm) else color   # 4 fine bumps
let spots   = noise(10cm, 0.25) + near("edges", 1.5cm)                    # where rust may grow
let rusty   = if step >= 5 then grained |> coat(spots, rust(0.45)) else grained   # 5 rust
show          if step >= 6 then rusty |> wear(0.3) |> dirt(0.4) else rusty   # 6 chipped edges, dirt in corners
```

Save it as `worn-box.rz`. Change `step` to see each stage:

```sh
reze make worn-box.rz -o worn-box.glb --set step=6 --textures 2k
```

</details>

## Use it with an AI

Reze has a [Model Context Protocol](https://modelcontextprotocol.io) (MCP) server built in. It works with Claude, Codex and other MCP clients. Add this to your client's settings:

```json
{
  "mcpServers": {
    "reze": { "command": "reze", "args": ["mcp"] }
  }
}
```

Then ask for what you want:

> *Make a rusty fire hydrant, 75 cm tall. Check it, then show me the front and back.*

The AI can learn the language, build, change one named piece, look from any side, measure, check, compare with a photo and write game files. Without MCP, any agent that can run commands can use `reze --json make toolbox.rz -o toolbox.glb` and read one short answer. [MCP guide](docs/mcp.md) · [Command guide](docs/cli.md) · [Agent guide](AGENTS.md)

<details>
<summary><b>How it works inside</b></summary>
<br>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/flow-dark.svg">
  <img src="docs/brand/flow-light.svg" alt="Six steps: script, build, texture, check, look, ship" width="100%">
</picture>

<br>

- **Only what changed is built again.** Every finished shape is saved under its recipe.
- **Heavy joins work along the seam.** Reze cuts a thin band where two shapes meet and keeps the rest as it was. If the shapes overlap almost everywhere, it falls back to a slower method.
- **Parts have names, so they can be tested.** Reze looks for parts that float, cut into each other or clash while they move.
- **Same script, same file.** On one PC with one version of Reze, the result is identical every time, so models work well in Git.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/seam-dark.svg">
  <img src="docs/brand/seam-light.svg" alt="Drawing of a join: two heavy shapes meet, only the band along the seam is cut, and the rest is kept as it was" width="100%">
</picture>

Reze stands on good open source work: [Manifold](https://github.com/elalish/manifold) for solid cuts, [meshoptimizer](https://github.com/zeux/meshoptimizer) for reducing triangles, Intel Open Image Denoise for clean pictures, and pieces of Rust3D ([credits](THIRD-PARTY.md)).

</details>

**Documentation:** [all guides on one page](docs/README.md) · [every word](docs/words.md) · [commands](docs/cli.md) · [MCP](docs/mcp.md) · [materials](docs/materials.md) · [motion](docs/motion.md) · [file formats](docs/io.md) · [what is covered from Blender](docs/coverage.md)

## The tests

### Fire hydrant: two AI reviewers picked Reze, with low confidence

An AI built this hydrant once in Reze and once in Blender, from the same photos and the same brief. Each tool got two rounds of fixes, with notes from a reviewer.

<img src="docs/brand/hydrant-test.jpg" alt="A real red fire hydrant with green caps, beside the Reze model and the Blender model of it" width="100%">

<p align="center"><sub><a href="https://commons.wikimedia.org/wiki/File:CovingtonMuellerHydrant.JPG">Photo</a> by Infrogmation of New Orleans, <a href="https://creativecommons.org/licenses/by-sa/3.0">CC BY-SA 3.0</a>. Cropped and resized, labels added, two renders placed beside it. This combined picture is under CC BY-SA 3.0, not MIT or Apache 2.0.</sub></p>

Two AI reviewers, not told which tool made which, both picked Reze, **both with low confidence**. We call neither model good enough up close.

- **Better in Reze:** cap shape, bolts and outline.
- **Better in Blender:** the back, the chain and the cracked paint.
- **Reze / Blender:** 31 / 9 tries, 714 / 736 s of processor time for the builds, 22.6 / 16.3 MiB files.

The same separate renderer drew both models. This is one object, and its setup differs from the five tests below: another AI model, photos to work from, and fix rounds.

<details>
<summary><b>Close up</b></summary>
<br>

<img src="docs/brand/hydrant-close.jpg" alt="Close view of both hydrants: the Reze one has rounder caps, the Blender one has more believable cracked paint" width="100%">

Reze's cracks look like rust, and one chain ring passes through solid iron. Blender's front cap looks wavy, and its chains are crowded.

</details>

### Send a photo to an AI and say "Build this"

Which tool gets the AI a model that is better, faster, more accurate and easier on your PC? We tested **Reze, Blender, Sculta, Rust3D, Xen3D, Bob and GeoMeshy** on the same three photos.

<!--RACE-->
**Reze did not win. It came 4th of 7. Blender came first.** Two AI reviewers scored every model from 1 to 10 without knowing which tool made it. The number in each picture is that tool's score for that photo.

<p align="center">
<img src="docs/brand/race-handtruck.jpg" alt="A photo of a yellow hand truck beside the seven models made from it. Rust3D 8.6, Xen3D 8.3, Blender 7.8, Reze 7.5, Sculta 6.8, Bob 6.6, GeoMeshy 6.5" width="100%"><br>
<sub><a href="https://commons.wikimedia.org/wiki/File:Hand_truck.jpg">Photo</a>: public domain</sub>
</p>

| Tool | Average score | Reviewer 1 | Reviewer 2 | Minutes | Processor time | Peak memory |
|---|--:|--:|--:|--:|--:|--:|
| Blender | **8.21** | 8.25 | 8.17 | 29.2 | over 192 s | 938 MB |
| Rust3D | 8.13 | 8.00 | 8.25 | 35.1 | over 64 s | 340 MB |
| Xen3D | 7.71 | 7.67 | 7.75 | 34.7 | 175 s | 792 MB |
| **Reze** | 7.21 | 7.08 | 7.33 | 24.8 | over 192 s | 1,471 MB |
| Bob | 7.17 | 7.33 | 7.00 | 31.9 | 259 s | 259 MB |
| GeoMeshy | 6.42 | 6.33 | 6.50 | 24.1 | over 286 s | 2,178 MB |
| Sculta | 6.38 | 6.17 | 6.58 | **20.6** | **1.2 s** | **42 MB** |

Minutes and processor time are added up over all three photos. "Over" means the log missed some builds, so the real number is higher.

**What this tells us**
- Reze lost most on the surface (6.17, Blender 7.50) and on parts (7.00, Blender 8.33). It was closer on shape (7.17, Blender 8.00).
- One loss was a fault in Reze: on the mailbox it cut a groove where two flush solids met under a rounded edge.
- Reze did not use less of the PC than Blender overall, and its files were the largest, 8 to 24 MB.
- Blender and Rust3D are close to a tie, and so are Reze and Bob. With one run per photo, small gaps mean little.

<details>
<summary><b>The other two photos: a mailbox and a fire cart</b></summary>
<br>

<p align="center">
<img src="docs/brand/race-mailbox.jpg" alt="A photo of a black mailbox beside the seven models made from it. Blender 8.3, Bob 7.5, Rust3D 7.5, Reze 6.8, Xen3D 6.6, GeoMeshy 6.4, Sculta 5.8" width="100%"><br>
<sub><a href="https://commons.wikimedia.org/wiki/File:Black_Mailbox.jpg">Photo</a>: CC0</sub>
</p>
<p align="center">
<img src="docs/brand/race-firecart.jpg" alt="A photo of an old wheeled fire extinguisher beside the seven models made from it. Blender 8.6, Xen3D 8.3, Rust3D 8.3, Reze 7.4, Bob 7.4, Sculta 6.6, GeoMeshy 6.4" width="100%"><br>
<sub><a href="https://commons.wikimedia.org/wiki/File:Fire_extinguisher_-_Faraday_Museum_of_Technology_-_Napier,_NZ_-_DSC05490.jpg">Photo</a>: CC0</sub>
</p>

</details>

<details>
<summary><b>What could make these numbers unfair</b></summary>
<br>

- The PC was busy, and the AI answered more slowly during the hand truck than during the other two. Compare minutes loosely.
- Rust3D and Bob ran past the time limit on the hand truck. Only what existed at minute 25 was judged. Both had overwritten that file, so it was rebuilt from their recorded scripts.
- Some tools' processor time includes their own preview pictures. Most of Reze's previews were not counted.
- All 21 runs finished with a working model, and none was repeated.

</details>
<!--/RACE-->

<details>
<summary><b>The rules, fixed before the first run</b></summary>
<br>

- Three photos and seven tools, with one fresh AI session for each pair: the same AI model, the same photo and the same words.
- No ready-made parts in any tool. Each session gets 25 minutes or 40 tool calls.
- Every run counts, also failed ones. A run is repeated only if the PC itself failed, and those are listed.
- Time, processor time and memory come from logs, not from what the AI says.
- Two reviewers who are not told which tool made what score shape, parts, colors and wear, and one requested change. Both reviewers' scores are published.
- Three photos are a small sample. The test says nothing about large scenes, characters or sculpting.

</details>

### Five earlier blind tests: Blender won the look

An AI built five objects, once in Reze and once in Blender, from the same brief. For each object, two judges, both AI reviewers, compared the pictures without knowing which tool made them. The same separate renderer drew both models.

**Blender won the look on all of these five, with both judges each time.** Reze was quicker to change on all five. Build time was mixed.

<img src="docs/brand/blind-generator.jpg" alt="Portable generator built twice by an AI: the Reze version on the left looks nearly new, the Blender version on the right has more believable wear and won" width="100%">

<p align="center"><sub>The last of the five. Left: Reze. Right: Blender, the winner. Both judges said the Reze one looks nearly new, although worn was asked for.</sub></p>

| Object | Blind look | Build, minutes<br>Reze / Blender | One change, minutes<br>Reze / Blender |
|---|---|--:|--:|
| Crane | **Blender**, 2 of 2 | 24.4 / **20.6** | **0.5** / 2.3 |
| Gumball machine | **Blender**, 2 of 2 | **34.7** / 38.3 (1) | **4.8** / 12.8 |
| Concrete mixer | **Blender**, 2 of 2 | 42.9 / **37.1** | **6.5** / 9.4 |
| Bench drill press | **Blender**, 2 of 2 | **21.0** / 47.5 (2) | **2.0** / 5.4 |
| Portable generator | **Blender**, 2 of 2 | 43.1 / 42.4 (3) | **1.2** / 5.1 |

This is a small sample: one build per tool and object, on a busy PC. Waiting for the PC was taken off the minutes.

<details>
<summary><b>Scores, notes and a second picture</b></summary>
<br>

Scores out of 10 for shape / detail / materials / believable:

| Object | Reze, judge 1 | Reze, judge 2 | Blender, judge 1 | Blender, judge 2 |
|---|---|---|---|---|
| Crane | 7/5/5/6 | 7/6/5/6 | 8/9/8/8 | 8/9/8/8 |
| Gumball machine | 6/6/6/4 | 6/7/5/6 | 8/8/7/7 | 7/7/7/7 |
| Concrete mixer | 6/7/5/5 | 6/7/5/5 | 7/8/7/7 | 7/7/7/7 |
| Bench drill press | 6/7/6/6 | 6/6/6/6 | 8/7/7/7 | 7/8/7/7 |
| Portable generator | 7/7/5/6 | 6/7/5/5 | 7/8/8/8 | 7/7/7/7 |

1. The clock read 44.5 minutes for Reze. A run that was stopped while still waiting to start was taken off, as the rules say. Without that correction, Blender wins this build.
2. Blender's build went 2.5 minutes over the limit. Reze's builder stopped with 24 minutes unused.
3. Both had to use 42 to 45 minutes, so this is not a race.

- **What the judges disliked in Reze's models:** wear sprinkled evenly, concrete like noise, flat gray steel, fewer small parts.
- **What they liked better in Reze's:** readable labels and panels, and the drill bit.
- **Failed tool runs while building:** mixer 6 of 10 in Reze and 0 of 4 in Blender. Drill press 0 of 5 and 0 of 7, though one Blender run was reported as a crash. Generator 7 of 22 and 0 of 11.
- **AI text used for the first two builds:** Reze 236,000 and 217,000 tokens, Blender 180,000 and 155,000.
- Reze was fixed and changed between the tests. Blender was version 5.3.1. Tests ran on December 27 and 28, 2026.
- An earlier round of three objects was not blind, so it is not counted here. Blender's pictures were preferred in all three.

<img src="docs/brand/blind-drill-press.jpg" alt="Bench drill press built twice by an AI: Reze on the left, Blender on the right, which won on looks" width="100%">

</details>

### Speed

<!--SPEED-->
Reze is quick because it starts fast and handles big meshes well. All times are for the whole command, from starting the program to the finished file.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/brand/speed-dark.svg">
  <img src="docs/brand/speed-light.svg" alt="Bar chart of the same jobs timed in Reze and Blender. The numbers are in the tables below." width="100%">
</picture>

About 2 seconds of every Blender time is Blender starting. In a Blender window that is already open, you would not wait for that.

Reze / Blender:

| Job | Time | Processor time | Memory |
|---|--:|--:|--:|
| Drill 11 holes in a plate | **0.05** / 2.4 s | **0.05** / 2.7 s | **48** / 220 MB |
| Smooth a mesh | **0.21** / 2.6 s | **1.7** / 3.1 s | 385 / **317 MB** |
| Open a 1.7M-triangle model | **0.24** / 9.6 s | **0.27** / 28 s | **187** / 682 MB |
| Reduce 1M triangles to 100k | **1.4** / 19.5 s | **2.2** / 22.8 s | **400** / 1,827 MB |
| Join two 1M-triangle spheres (1) | **0.95** / 58 s | **1.8** / 39 s | **467** / 2,913 MB |
| Render one whole picture (2) | **2.5** / 9.5 s | 35 / **8.7 s** | **530** / 1,212 MB |

1. Blender's 58 s is not all joining. It includes 21 s of reading the two files, and the time to close their open seams, which Blender needs for a solid result.
2. Gas pump, 1920×1080, 256 samples. Reze had drawn a picture before, so the graphics driver was prepared.

<details>
<summary><b>More jobs, converting files, and the middle times</b></summary>
<br>

**Two more jobs**, Reze / Blender:

| Job | Time | Processor time | Memory |
|---|--:|--:|--:|
| Start and quit | **0.03** / 2.1 s | **0.03** / 2.1 s | **46** / 200 MB |
| Save 1M triangles as GLB | **0.54** / 12.7 s | **0.94** / 12.6 s | **376** / 1,477 MB |

**Converting a 1M-triangle file to GLB**

| From | Reze time | Blender time | Reze processor | Blender processor | Reze memory | Blender memory |
|---|--:|--:|--:|--:|--:|--:|
| FBX | **0.73 s** | 8.9 s | 0.63 s | 10.2 s | 419 MB | 1,805 MB |
| OBJ | **0.40 s** | 8.8 s | 1.4 s | 10.3 s | 452 MB | 1,313 MB |
| STL | **0.12 s** | 7.3 s | 0.30 s | 5.5 s | 174 MB | 679 MB |
| PLY | **0.15 s** | 5.0 s | 0.66 s | 5.1 s | 366 MB | 894 MB |

**Each further picture**, once the renderer is running:

| Model | Reze | Blender | Reze graphics memory | Blender graphics memory |
|---|--:|--:|--:|--:|
| Gas pump | **0.19 s** | 2.6 s | 0.6 GB | 2.8 GB |
| Crossing signal | **0.21 s** | 2.2 s | 1.5 GB | 3.1 GB |
| Transformer | **0.27 s** | 2.4 s | 0.9 GB | 3.0 GB |

**The middle time of the five runs.** The tables above show each program's fastest run, because other work on the PC slowed some runs several times over. The middle runs show how much:

| Job | Reze | Blender |
|---|--:|--:|
| Start and quit | 0.07 s | 2.9 s |
| Drill 11 holes | 0.06 s | 3.7 s |
| Smooth a mesh | 0.33 s | 3.5 s |
| Open 1.7M triangles | 0.33 s | 10 s |
| Save 1M triangles | 1.4 s | 13.7 s |
| Reduce 1M to 100k | 1.5 s | 23.6 s |
| Join two spheres | 3.3 s | 107 s |
| FBX, OBJ, STL, PLY to GLB | 0.79, 0.83, 0.13, 0.18 s | 46, 18, 26, 12 s |
| One whole picture | 3.0 s | 24 s |

</details>

**All seven tools on a second, quiet PC.** Ryzen 7 9800X3D, 62 GB of memory. This is one run of each job so far, so treat small gaps as a tie. Blender's start took 0.4 s here, not 2 s.

| Job, in seconds | Reze | Blender 5.3.1 | Sculta | Rust3D | Xen3D | Bob | GeoMeshy |
|---|--:|--:|--:|--:|--:|--:|--:|
| Start and quit | 0.014 | 0.42 | 0.009 | 0.088 | 0.070 | **0.008** | 0.010 |
| Drill holes in a plate | 0.023 | 0.47 | 0.013 | 0.11 | 0.12 | **0.011** | 1.9 |
| Open a large model | **0.13** | 4.1 | 0.83 | 0.40 | 0.32 | 0.78 | not run |
| Save 1M triangles as GLB | **0.11** | 1.7 | 0.76 | 0.60 | 0.32 | 0.47 | not run |
| Reduce 1M triangles to 100k | **0.40** | 5.4 | 5.8 | 0.48 | 0.67 | 3.2 | not run |
| Smooth a mesh | **0.13** | 1.6 | 1.5 | 0.49 | 0.67 | 0.78 | not run |
| Join two 1M-triangle spheres | **0.31** | 4.3 | 2.0 | 2.4 | 5.3 | 3.2 | not run |

Reze used 276 MB for that join and Blender 2,676 MB. Bob and Sculta are faster at the smallest jobs.

<details>
<summary><b>An older table against three script tools</b></summary>
<br>

These ran on the busy PC, apart from the Blender table. Sculta was faster than Reze at both small jobs we gave it.

| Job | Reze | Sculta 0.5.0 | Rust3D 0.1.0 | Xen3D 0.6.6 |
|---|--:|--:|--:|--:|
| Start and quit | 0.03 s | **0.01 s** | 0.12 s | 0.37 s |
| Drill 11 holes in a plate | 0.04 s | **0.02 s** | 0.18 s | 0.55 s |
| Smooth a mesh | **0.26 s** | not run | 0.32 s | 1.3 s |
| Open a 1.7M-triangle model | **0.28 s** | not run | 0.79 s | 0.95 s |
| Save 1M triangles as GLB | **0.57 s** | not run | 2.0 s | 3.6 s |
| Reduce 1M triangles to 100k | **1.6 s** | not run | 2.0 s | 1.9 s |
| Join two 1M-triangle spheres (2) | 21 s | not run | 12 s | **3.0 s** |

2. Reze lost this join. Its join has since been rewritten and took 0.95 to 4.3 s in a later test against Blender only. In the newer table above it was the fastest.

These are middle times of five runs. Sculta and Rust3D have newer versions now.

</details>

<details>
<summary><b>How this was measured</b></summary>
<br>

- Ryzen 9 9950X3D2, 254 GB of memory, RTX 4090, Windows 11. Reze builds and Blender 5.3.1 of December 27, 2026.
- Every job ran five times. The programs took turns and used the same input files.
- The PC was doing other work, so clock times are higher than on an idle PC. Processor time and memory are steadier, and those columns show the middle run.
- "Processor" adds up the work of all cores.
- Both renderers used the graphics card. Blender used Cycles with OptiX.
- The joins used Blender's fast Manifold method.
- We chose these jobs, on one PC. A script that lets anyone rerun them is [still missing](#where-we-need-help).

</details>
<!--/SPEED-->

## What the other tools publish

These are their numbers, from their own pages, on their own machines. We did not check them, and you cannot compare one row with another. Read on December 28, 2026.

| Tool | What it claims |
|---|---|
| [**Sculta**](https://github.com/wrong-nebula/sculta#benchmarks) | 15.3 ms for its set of 8 models, against 1,306.8 ms in Blender 5.3. With 12 AI models, 95.5% of tasks passed within three tries, against 79.1% with Blender's Python, using 3.49 times fewer tokens. |
| [**Bob**](https://github.com/bndrwe/bob#benchmarks) | 2.46 ms on average from start to saved GLB, against 4.73 ms for Sculta 0.5.1 and 613 ms for Blender 4.0.2. 31 small parts on a shared 4-core machine. It says itself that Blender's startup dominates. |
| [**Rust3D**](https://github.com/eedali/Rust3D/blob/master/docs/BENCH.md) | Path tracing at 1920×1080 with 256 samples in 557 ms, and cutting one 328k-triangle ball from another in 110 ms. RTX 4070 Ti and Ryzen 5 5600. No comparison with Blender on that page. |
| [**Xen3D**](https://github.com/UmidSamedzade/Xen3D/blob/main/docs/BENCHMARKS.md) | Against Blender 5.2.1: starts 7.6 times faster, joins two 65k-triangle spheres 10.1 times faster, reduces a mesh 5.2 times faster. It also lists where Blender is faster, such as unwrapping. RTX 5070 laptop. |
| [**GeoMeshy**](https://github.com/LucasLuchetta/GeoMeshy#compared-with-blender) | One airship from script to GLB in 1.1 s, against 6.8 s in Blender 5.2. A picture on the processor in 17.4 s against 51.8 s, though it notes that Blender follows more light bounces. Ryzen 5 5500U laptop. |

We have not run any of these exact jobs in Reze, so there is no Reze number beside them. The jobs we ran ourselves are in [Speed](#speed).

## Where Reze still has issues

**Looks**
- **Wear looks artificial.** Chips and rust spread too evenly, or barely show. AI reviewers named this in several of the blind tests. Rust runs can also repeat as a row of even dashes.
- **Cracked paint repeats.** [`cracked_paint`](docs/materials.md#named-materials) uses a tile. Its cracks do not follow the stresses in the shape.
- **A clean check does not mean it looks right.** It means no faults were found. Always look at the pictures.

**Speed and hardware**
- **Processor use while rendering.** One whole picture took 35 s of processor time in Reze and 8.7 s in Blender. The usual sky now comes with Reze. On another model that cut the first picture from 45 s of processor time to 2.5 s, in one run each. We have not timed the gas pump again yet.
- **The very first picture is slow.** The graphics driver has to prepare once. That took 12 s in one run here and 22 s in another.
- **Memory when smoothing.** 385 MB against 317 MB in Blender.
- **Small jobs.** Sculta is faster at starting and at simple cuts.
- **Joins that overlap almost everywhere** fall back to a slower method.

**For the AI**
- **More text.** In the two builds we counted, the AI used 31% and 40% more tokens with Reze than with Blender. AIs already know Blender and have to learn Reze first.
- **More failed runs.** See the notes under the [blind tests](#five-earlier-blind-tests-blender-won-the-look).

**Shapes**
- **Rounded edges on a plate with holes can be almost sharp in places.** Here we asked for 1.5 mm on a plate with eight holes and got 0.010 mm at the tightest spot. Reze warns about it but does not fix it:

  ```text
  requested bevel 1.500 mm clamped to 0.010 mm near (...), where an edge is too short; it widens to the full width away from there
  ```

  Rounding the plate first and cutting the holes after worked on the same plate, but the hole rims stay sharp. A fix is being worked on.

- **`+` does not fuse solids.** It puts them side by side, so space they share is counted twice, and rounding edges across a flush seam can cut a groove. Use `fuse(a, b)` to get one closed solid first.
- **Reducing loses a little more shape than other tools.** A ball cut from 1M to 100k triangles lost 0.05% of its volume, against 0.004 to 0.02% in the others we tried.

**Missing**
- Only Windows is tested regularly, and there is no ready-made download.
- There is a window to look at a model, but no finished editor yet.
- Photo scans do not come with it.
- Clean, grain-free pictures need Intel Open Image Denoise. Reze finds it in its own folder or in an installed Blender. Without it, pictures keep their grain.
- No `.blend`, OBJ or PLY output.
- `reze ship` writes one file per detail level, not one file with all of them.
- The language can still change before version 1.0.

**Use Blender instead** for sculpting by hand, character animation, films, smoke and fluids, placing texture seams yourself, or when you want a mature program with a large community. The [coverage list](docs/coverage.md) goes feature by feature.

## Roadmap

No promised dates. The order can change.

**Being built now**
- [ ] A full editor window, with an easy mode and an advanced mode
- [ ] A second photo test, with three new photos
- [ ] Wear that looks natural

**Next**
- [ ] Ready-made downloads for Windows
- [ ] Regular tests on Linux and macOS
- [ ] Benchmark scripts anyone can rerun
- [ ] Less processor time while rendering
- [ ] Lower memory use when smoothing large meshes

**Later:** texture seams you can place, arms and legs that reach for a target, dimensioned drawings, a stable language and version 1.0.

### What's new

December 2026. The full list is in the [changelog](CHANGELOG.md).

- **Used paint in one word.** `worn(0.5)` adds rust from the edges, chips, leaks and scratches. It is newer than the blind tests on this page, so they do not show it.
- **Recorded motion.** `mocap("walk.bvh")` puts a recorded walk on your own skeleton. [How it works](docs/creatures.md).
- **One set of pictures.** `reze one-sheet` packs a model with many materials onto one sheet.
- **Files are safer.** New files are finished and checked before they replace old ones.
- **Whole scenes from one script.** `model("lamp.glb")` places a finished model, `scatter` spreads copies, and `film` lines set the camera and light. [How it works](docs/scenefile.md).
- **`fuse`** turns pieces that meet into one closed solid.
- **`reze fit`** tries values for the sizes you name and keeps the ones that fit best. [How it works](docs/fit.md).
- **Reports for physical parts.** `reze making` gives weight, wall thickness and draft.
- **FBX files open in Blender.** Blender refused the old ones. We opened a door and a walking table with bones in Blender 5.3.1, and faces, bones and clips came through.
- **Smaller game files.** A part that repeats is stored once per detail level.
- **Safer for an AI.** One model can no longer overwrite another, and a failed promise about size or fit is reported at every step.
- **Edits keep more.** Small changes keep textures lined up, and animation is no longer dropped without a word.
- **3D printing.** STL and 3MF files, with repeated parts at their real size.
- **Heavy joins** work only along the seam.

Need something else? [Open an issue](https://github.com/finalpantasy/reze-3d/issues) and say what you are trying to make.

## Where we need help

You do not need to know the whole project. Pick one job, say so in an [issue](https://github.com/finalpantasy/reze-3d/issues), and start.

| Job | Start here | Done when |
|---|---|---|
| **Try it on Linux** | [Quick start](#quick-start), then `cargo test` | The toolbox builds and renders, and every failing test has an issue |
| **Try it on macOS** | The same. The renderer uses Vulkan, so expect trouble there | The toolbox builds, and we know what the renderer needs |
| **Wear that looks natural** | [`effects.rs`](crates/reze-tex/src/finish/effects.rs), [`mask.rs`](crates/reze-tex/src/mask.rs), [paint guide](docs/paint.md) | Chips gather where hands and tools hit, and a blind reviewer prefers the new picture |
| **Benchmarks anyone can rerun** | [`bench.rs`](crates/reze-daemon/src/bench.rs), [`prop_race.rs`](crates/reze-daemon/examples/prop_race.rs) | One command runs the speed table in Reze and Blender and prints it |
| **Less processor time while rendering** | [`reze-film`](crates/reze-film/src), `reze film --times` | The same picture takes clearly less than 35 s of processor time and looks the same |

The most useful bug report is the smallest `.rz` script that shows the problem. [CONTRIBUTING.md](CONTRIBUTING.md) explains the rest.

<details>
<summary><b>More jobs, and where the code is</b></summary>
<br>

| Job | Start here | Done when |
|---|---|---|
| **Blender modifiers** | [`reze-io/src/blend`](crates/reze-io/src/blend) | A file with a mirror and an array opens with the triangle count Blender shows |
| **OBJ output** | [`print_out.rs`](crates/reze-io/src/print_out.rs), [`obj.rs`](crates/reze-io/src/obj.rs) | `reze convert a.glb -o a.obj` opens in Blender with its colors |
| **Compressed GLB files** | [`gltf.rs`](crates/reze-io/src/gltf.rs) | A GLB with meshopt compression opens instead of being refused |
| **Less memory when smoothing** | [`subdiv.rs`](crates/reze-geom/src/subdiv.rs) | The smoothing job above stays under 317 MB with the same result |

Read [CONTRIBUTING.md](CONTRIBUTING.md) first. Then see the [crate map](docs/crates.md) and [AGENTS.md](AGENTS.md). The project has more than 2,000 automatic tests.

| Folder | What is inside |
|---|---|
| `crates/reze-script` | The language and examples |
| `crates/reze-geom` | Shapes, cuts, bevels and smoothing |
| `crates/reze-tex` | Materials, wear and baking |
| `crates/reze-io` | Opening and writing other formats |
| `crates/reze-check`, `reze-eyes` | Checks and photo matching |
| `crates/reze-view`, `reze-film` | Previews and the path tracer |
| `crates/reze-mcp`, `reze-daemon` | The AI server and the `reze` command |

</details>

## Sponsors

Reze is an independent project. Sponsorship pays for test machines and the time spent making it better.

<p align="center">
  <a href="https://github.com/sponsors/finalpantasy"><img alt="Become a sponsor on GitHub" src="docs/brand/button-sponsor.svg"></a>
  &nbsp;
  <a href="https://ko-fi.com/finalpantasy"><img alt="Support Reze on Ko-fi" src="docs/brand/button-kofi.svg"></a>
</p>

## Questions

<details><summary><b>Does it replace Blender?</b></summary><br>

No. It does one part of the work: props, machines and buildings that an AI describes in text. The two work together, because Reze opens `.blend` files and Blender opens GLB files.

</details>
<details><summary><b>Does Reze include an AI?</b></summary><br>

No. Bring your own agent, or write the scripts yourself. Reze runs on your computer and does not need an account.

</details>
<details><summary><b>Do I need a big graphics card?</b></summary><br>

Not to build or check models. The path tracer is fastest on a card with ray tracing, and it can also run on older cards without it. In our tests it used 0.6 to 1.5 GB of graphics memory.

</details>
<details><summary><b>Can I use the models commercially?</b></summary><br>

Yes. Models you make are yours. Check the license of any picture, scan or file you add.

</details>

## License

[MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), your choice. Work by others is credited in [THIRD-PARTY.md](THIRD-PARTY.md).

One exception: the hydrant picture with the real photo, `docs/brand/hydrant-test.jpg`, is under [CC BY-SA 3.0](https://creativecommons.org/licenses/by-sa/3.0).

<sub>Blender is a trademark of the Blender Foundation. Reze is not affiliated with or endorsed by it. It is also not connected to other projects named Reze, such as reze-engine and reze-studio.</sub>
