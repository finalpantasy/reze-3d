# Creatures: skeleton, skin, motion and shape keys in a .rz script
Draw the body as usual, standing on y = 0 (or swimming), nose toward +z. Then add a `skeleton`, any `morph`s, and `clip`s. The .glb comes out skinned and animated. Demos: `crates/reze-creature/demos/trout.rz` and `hound.rz`.

## Skeleton
```
skeleton hound on body {
  chain spine 4 = [0cm, 57cm, -30cm] [0cm, 57cm, 21cm]      # 4 equal bones along these points: spine_1 .. spine_4
  bone head on spine = [0cm, 57cm, 21cm] [0cm, 60cm, 40cm]  # one bone from start to end
  chain tail 5 on spine = [0cm, 58cm, -31cm] [0cm, 30cm, -60cm]
  both leg hind on spine = [8cm,50cm,-26cm] [8cm,34cm,-17cm] [8cm,17cm,-32cm] [8cm,3cm,-28cm] [8cm,2cm,-20cm]
  detail 160                                                # optional: skin cubes along the body, 16 to 1024
}
```
- `on body` names the parts to bind; left out it is everything from `show`. Skinned parts may not have an `at`.
- `chain NAME [count] [on PARENT] = points`; without a count there is one bone between each two points.
- `both` adds the mirrored bones across x: `NAME_l` on +x and `NAME_r`. `on spine` picks the nearest bone of that line; `on spine_2` picks that bone.
- `leg` has 3 to 5 points: hip, knee, ankle (hock, wrist), ball of the foot, toe tip. Bones: `hind_upper_l`, `_lower_`, `_foot_`, `_toes_`. Draw the knee a little bent, the way it should bend. Use 5 points for a foot that rolls; keep the ball and the toe tip low inside the paw. Legs get helper joints (`.._bend`) that keep the knee thick.
- Bones have to run inside the shape. A bone `root` is made for you.
- Skin: 4 bones per point at most, sum 1, found through the inside of the body, so legs or fingers side by side don't pull on each other. A gap between them has to be wider than two cubes (longest side / `detail`). Triangles are split where the skin bends. Overlapping solids are fine.

## Clips
`clip NAME [on SKELETON] SECONDS [once] = motion + motion + ...`, for example `clip walk 1s = walk(stride: 45cm) + sway(ear, up: 6deg, times: 2)`.
Clips loop exactly, unless `once` stands after the length. The first value of a motion is what to move, all others are named. Every motion takes `times:` (whole number, cycles in the clip).

| Motion | Values (all optional) |
|---|---|
| `walk()` `trot()` `run()` for 2, 4 or more legs | `stride` length of a full cycle, `lift` of the foot, `bounce` length, `duty` share of time a foot is down, `roll` angle of the foot, `sway` of the body, `arms: NAME` chain that swings, `swing` its angle |
| `idle()` breathing, feet planted | `bob` length, `sway` angle |
| `swim(spine)` wave from nose to tail; the chain runs nose first | `swing` length the tail moves to each side, `waves` along the body (1; eel 1.6), `follow` angle fins trail by, `up: 1` for dolphins |
| `flap(wing)` | `swing` `rest` `twist` angles, `lag` between bones (0.1), `bob` of the body |
| `sway(tail)` | `side` `up` angles, `lag` (0.08), `shift` (0 to 1) |
| `look(neck)` turns there and back | `left` `up` `roll` angles, `hold: 1` to stay turned |
| `bend(spine)` a bend that runs down the chain | `left` `up` angles, `lag` share of the time it takes to reach the end (0.5) |
| `turn(spine, left: 90deg)` ends on a new heading, only with `once` | `left` (minus is right), `lag` of the tail (0.3), `steps` of standing legs |
| `start(spine, left: 80deg)` fast start of a fish: curls, then kicks from nose to tail; only with `once` | `left`, `bend` angle of the curl (110deg), `coil` share of time curling (0.35), `lag` (0.3), `dash` length it shoots forward |
| `reach(arm_l)` the end of a chain or leg goes to a point | `to: [x,y,z]` a place, or `by: [x,y,z]` from its place at rest, or neither: it holds where it is at rest; `pole: [x,y,z]` the side the elbow points to; `soft` 0 to 1 |
| `hold(arm_l, to: [x,y,z])` a hand or foot grips a place and stays on it, also when the place moves; the body comes along just as far as it must | `to` or `by` as in reach, with formulas of `t` allowed; `grip: [x,y,z]` the point of the drawn palm that touches (middle of the hand; sole of a foot); `along: [x,y,z]` where the hand points; `left` `up` `roll` turn it, formulas too; `pole` elbow side; `arc: [x,y,z]` swing on the way there; `body: 0` leaves the body alone |
| `aim(neck, at: [x,y,z])` the last bone points at a place, all bones share the turn | `limit` angle |
| `drive(tail)` formulas of the time `t` in seconds | `left` `up` `roll`, for `root` also `x` `y` `z`, for a morph `amount` |
| `pose(neck, at: 0.8s, up: -30deg)` one key of a bone or chain | `at` seconds, `left` `up` `roll` angles from rest (a chain shares them), for `root` also `x` `y` `z`, `ease` on the way in |
| `plant()` all feet stay where they stand on the floor while the body moves | |
| `play(CLIP)` a clip from above as a layer | `only: neck` just those bones |
| `key(NAME)` plays a morph | `from` (0), `to` (1) |

- Mix walks by share and the feet still don't slide: `clip amble 0.8s = 0.5*walk() + 0.5*trot()`. A number in front of any other motion makes it weaker: `0.3*swim(spine)`.
- Layers in time: every motion but walks and `idle` takes `start:` `stop:` `fade:` in seconds (fade 0.15s), `ease:` and `over: 1`, which covers what came before on those bones. Eases: smooth, linear, sine, quad, cubic, quart, quint, expo, circ, back, bounce, elastic, each also with `_in` or `_out`.
- One after the other: `clip dart 1.4s once = start(spine, left: 80deg, dash: 30cm, stop: 0.5s) + swim(spine, times: 3, start: 0.4s)`.
- Wave while walking: `clip wave 2s = play(walk, times: 2) + look(neck, left: 30deg, start: 0.4s, stop: 1.6s)`. Feet of a played walk stay where they were, whatever the body does. Crossfade: `play(a, stop: 1.1s) + play(b, start: 0.95s)` in a `once` clip.
- Key poses: name a bone as often as it has keys. It starts at rest unless it has a key at 0s, holds its last key in a `once` clip and goes back to its first in a loop. With `plant()` the legs follow the body; `pose(hind_foot, up: 70deg)` lays the heel down about the ball, which stays put. A dog that sits: `clip sit 1.5s once = plant() + pose(root, at: 1.2s, up: 38deg, y: -28cm, z: 8cm) + pose(hind_foot, at: 1.2s, up: 70deg) + pose(neck, at: 1.2s, up: -30deg)`. An error says which leg can't reach and when.
- Climb, grip, ride: `clip climb 7s once = plant() + hold(arm_l, to: [20cm, 195cm + 6cm*t, 36cm], start: 0.3s, fade: 0.8s)`. Start a second `hold` on the same arm to re-grip. The arm needs a `bone hand on arm`. A place out of reach is an error that says how far off and when; bring the body nearer with `pose(root, ..)`. Demo: `demos/ledge.rz`.
- `@` lines below a skeleton run after its bones and clips are made.
- A `once` clip says where it ends: `extras.loop` false, `end_move_m`, `end_turn_deg`. When it is over, turn the creature by that about its own origin (+y, left), move it by that in its old frame, and start the next clip.
- `drive(jaw, up: -8deg*sin(t*360deg))` in a loop has to end at the value it starts with.
- Walks stay in place. Move the creature forward at `stride / seconds`; the clip says so in glTF: `animations[i].extras.ground_speed_mps`.
- All clips of a skeleton key the same bones, so an engine can fade from one to another.

## Shape keys
```
warp chest(a) = [x*(1 + a), y, z]
morph breath on body = chest(0.05)       # any warp becomes a shape key called breath
clip rest 4s = idle() + key(breath, times: 2)
```
Written as glTF morph targets (points and normals) with `targetNames`. Every mesh of the part gets the key.

## Check
`reze check-creature FILE.glb` plays every clip of any skinned .glb and prints JSON; the exit code is 1 when a limit is broken: `foot_slide_mm` (5), `loop_seam_mm` (0.001, not for `once`), `weight_sum_error` (0.0001), `volume_loss_percent` of the worst solid (12), `tear_mm` (0.05), and for every `hold` how far the skin at the grip slides on its support, `drift_mm` (2), and how far it sits from where it should, `off_mm` (5). `thinnest_joint_percent` (60) is how much of its girth an elbow or knee keeps at its worst bend. Also `below_ground_mm`, `longest_stretch` and `crossing_triangles`, skin that cuts through skin that was not near it at rest (solids that overlap at rest are left out); these are for you to judge.

## Plain commands
`{"op":"rig","cmd":{"skin":{"skeleton_id":"s","nodes":["body"]}}}` binds with bones from joint to joint. Also `{"morph":{"name","nodes","x","y","z"}}` with formulas, and `{"clip":{"clip_id","times","keys":[{"name","values"}],"ground_speed","end":[x,y,z,degrees]}}`.

`save_scene` and `load_scene` preserve valid shape keys and their animation tracks. If an edit changes the vertex count or
triangle indices, Reze drops that mesh's keys and warns you. Recreate the keys after the edit, then use `export_glb`.

## Recorded motion (`mocap`)
`clip walk on rig = mocap("walk.bvh", loop: true, feet: true, floor: 0m)` loads a `.bvh`, `.glb` or `.gltf` file relative to the script, retargets it onto `rig` (biped or quadruped), locks planted feet with 2-bone IK, and optionally closes the loop. Optional: `clip: "name"` (for multi-clip glTF), `unit: 1cm`, `up: "z"`.

`swim` needs a chain along z.
