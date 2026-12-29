# Moving parts in a .rz script, and `reze check`
Draw everything in its rest pose. Every moving part has one number, 0 = as drawn. A clip sets a few of them, the rest is solved exactly.

## Joints: after `on PARENT` on a part line
`part leg at (0m, 25cm, 0m) on body hinge x 0deg..92deg = shape`   (`at` is the hinge point)
- `hinge AXIS [low..high]` turns, `slide AXIS [low..high]` moves, `spin AXIS` turns without limits, `ball [max angle]`, `fixed`. AXIS: x y z -x -y -z, [x, y, z], or `from (x,y,z) to (x,y,z)`, which runs through both points and needs no `at`: `part flap on wing hinge from (2m,0m,0m) to (6m,0m,-1m) 0deg..35deg = shape`. Right-hand rule: `hinge x` with + turns +y toward +z.
- Leave `within` out at first: a gap of 1 to 2 mm between the part and what holds it is right. Over 2 mm the check says it is floating, under 1 mm it may scrape. A square door edge swings into its frame: hinge it at the front face, or round that edge. Only when a solid pin of this part sits inside its parent, add `within 6mm` after the range, just over the pin radius. It stops the overlap check that close to the axis, along the whole length of the axis, so a large value hides real mistakes.
- `part car on body ride LINE from 12m [base 1.4m] = shape` runs along a `route` (modifiers.md) and leans with it. Draw the shape at the origin, +z forward, y = 0 on the line; no `at`. Its number is the distance moved: `clip lap(24s) loop { car 0s: 0m, 24s: length(line) smooth }`. `base` = distance between two axles, so a long car cuts the corner as it should. On track that twists, four stiff wheels cut into the rails: give each axle its own ride and `drive axle_1 = car`. docs/motion/track.rz
- A train that rolls by itself: `let trip = coast(line, 5m, lift: [6m, 40m, 2.2m], brake: [[112m, 121m, 2.5m]], start: 2m, train: 4m)` starts at 5 m with 2 m a second. A lift, launch or brake is [from, to, speed each second]; `train` is its length. `roll` 0.012 and `air` 0.0004 are guesses for steel wheels on steel: tune them until the published top speed comes out. Then `clip lap(coast_time(trip)) loop { car = coast_at(trip, t) }`. It prints the time, top speed and the g the riders feel, and says where a train would stop. End brakes at the start speed, or the loop jumps.
- Parts may sit on parts, to any depth. A part without a joint is welded to its parent.

## One part drives another: `drive PART = formula`
Part names stand for their number. `drive door_r = 0deg - door_l`
`gears(a, 20, 60)` meshing gears by teeth | `belt(a, 10cm, 5cm)` by radius | `rack(pinion, 4cm)` angle to distance | `roll(car, 35cm)` wheel turn from distance travelled | `ackermann(steer, wheelbase, side)` front wheel angle, `side` = its x | `remap(v, from, to, new from, new to)` with stops at both ends, for example a door that follows a leg | also abs min max clamp sin cos asin acos atan2 sqrt, `if .. then .. else ..`.
`drive wheel = roll(car, 35cm)`     `drive knuckle_l = ackermann(wheel_angle / 15, 2.6m, 70cm)`

## Linkages, solved exactly
- `pin A B at (x, y, z) [within r]`: the two parts share this pin. Two hinges (4-bar, folding brace, bucket link) or a hinge and a slide (piston on a connecting rod). Both are solved from what carries them. They keep the side they are drawn bent to, so do not draw them dead straight.
- `ram TUBE ROD [shortest..longest] [within r]`: hydraulic cylinder. `at` of each part is its own pin; each end has a hinge, spin or ball. They always point at each other. Lengths are pin to pin. `within` is for the overlap of each end with its parent; tube and rod may touch.
- Scissor lift: `part cross at MIDDLE on arm hinge z`, `part foot .. on body slide x`, `pin cross foot at FOOT`; next stage `drive next = -2*arm`.
- `x |> aim([x1,y1,z1], [x2,y2,z2])` stands a shape drawn up the y axis on point 1, aimed at point 2. Good for tubes and rods. (`along` with just six lengths does the same.)
Piston: crank `spin`, rod `hinge` on the crank, piston `slide` on the body, then `pin rod piston at ..`.

## Chains, crawler tracks, conveyors
`track belt on body z round (-50cm,0m,0m) 20cm, (50cm,0m,0m) 20cm links 50 [within 3cm] = link_shape`: links on a closed path, a belt pulled tight round the wheels. Give each wheel's center and radius in the order the belt meets them; a negative radius presses on the belt from outside. Draw one link at the origin: x along the path, y outward, z across. `within`: how far a link may overlap the next round their shared pin (default half a link). Draw the wheels a little smaller than the path, a link is straight.
`belt` stands for the distance travelled (+ turns the wheels right-handed about the axis): `drive belt = rack(drum, 20cm)`. The script then knows `belt_pitch` and `belt_lap`; a loop only needs whole links: `belt spin 4*belt_pitch`. The links are parts `belt_1`, `belt_2` ..

## Parts from other files
`use "cab.rz" as cab` then `show cab |> move(..)`: its joints, drives, pins, rams, contacts, sockets and clips come along, also moved, turned, mirrored, evenly scaled, shown twice, or put on a part (`part cabin at .. on body spin y = cab`). With `as cab` the names are `cab_door` and clip `cab_open`, without it `door` and `open`; a second copy gets `door_2` and plays in the same clip. The script can drive or key them (`drive cab_door = ..`), and a clip of its own with the same name wins. Bends and uneven scale can't carry joints: bend inside the file, or drop them with `cab |> still()`.

## Clips
```
clip retract(6s) {
  leg     0s: 0deg, 3.6s: 90deg smooth
  door_l  0s: 0deg, 3.8s: 0deg, 5.6s: -90deg smooth
  fan     = t * 720deg
}
```
`time: value easing`, separated by commas. Values and times can use the script's `let`s. Short forms over the whole clip: `flap 0deg -> open + 5deg ease`, `wheel spin 3turn`, `fan spin 1turn in 2s` (steady).
Skeleton clips (docs/creatures.md) use the same word: `clip walk 1s = walk()`. Give both the same name and length and they play as one clip.
`turn` is a unit (360deg). The easing says how that key is reached: linear (default), smooth (same as ease), in, out, over (past it and back), hold (jump). Or a formula of `t` (seconds). Ball: `1s: (10deg, 0deg, 5deg)`. `loop` promises that end and start match. Driven, pinned and ram parts cannot be keyed. Keyframes are added until every point is within about 0.1 mm of the exact pose.

### On and off
`lamp 0s: on, 0.5s: off` in a clip shows and hides a part, with or without a joint, and everything on it: blinking lamps, muzzle flash, a shell that is gone after firing, whole and broken versions. It is a jump, there is no fade. Before its first key the part shows. A part that also moves gets a second line for that: `shell 0s: 0m, 1s: 2m`. A belt cannot be switched.
Written as size 1 or 0 without steps between, which glTF names as the way to hide a node, so games need no extension. An engine leaves a part as the last clip left it: where another clip may follow, start that one with `lamp 0s: on`.
A jointed part that is off crosses nothing in `reze check`. A part without a joint counts as there all the time, and in the rest pose everything shows: `touch whole broken` for two versions in one place.

## Cables, hoses and springs between two parts: `flex`
```
part hose on body = tube(1cm, 6cm, -20cm,4cm,0m, -10cm,60cm,0m, 20cm,44cm,0m)
flex hose from body at (-20cm, 4cm, 0m) to arm at (20cm, 44cm, 0m)
flex spring_1 from body at (0m, 4cm, 0m) to arm at (0m, 40cm, 0m) evenly
```
Draw the part in its rest pose, with no joint of its own. Each end then stays on its part, turns with it, and the rest bends between them, in every clip and also when a game moves the parts itself. `evenly` spreads the change along the straight line from end to end: springs, bellows, rubber boots. Without it the bend follows the shape and the ends stay stiff: cables, hoses, straps. Contact near both ends is allowed (`within 3cm` unless you say so).
It bends the drawn shape, it does not hang or swing. A cable keeps its length only roughly, so draw some slack. When one end turns more than about 60 degrees against the other the middle gets thin: use a longer cable, or a chain of parts.

## Sockets and contacts
`socket tow at (0m, 40cm, -2m) on body facing -z` is an empty node; its +z points where it faces. `reze ship` lists the ones whose name starts with `SOCKET_`.
`touch A B` allows contact anywhere; `touch A B within 5cm` near the joint they share; `touch A B near (x,y,z) within 5cm` near a point (it travels with A). Prefer the ones with `within`: `touch A B` alone switches the check off for that pair.

## reze check FILE.rz|FILE.glb [--json] [--tol 0.5mm] [--gap 2mm] [--set name=value]
Runs by itself after `reze make` (`--no-check` skips it; the .glb is written either way, exit code 1 on errors). For the rest pose and every clip:
- crossing: two parts pass through each other. Tested over whole stretches of time, so a fast part cannot jump past. Names, start time, worst time, depth ("at least"), place, joint values and a fix. Overlap under `--tol` is ignored.
- joint, limit, loop: a joint or pin pulled apart, a limit or ram length passed, a loop that jumps.
- floating: a jointed part more than `--gap` from everything, or a slide or rod that comes off. A warning for a fixed `part X on Y` that comes within 0.5 mm (`--gap`, when you give it) of no part that is itself held, with the gap and the nearest such part; held are the body, jointed parts, skins and whatever touches or sits inside them. A sheet (cloth, card) may lie `--gap` off. A part meant to stand off says so: `touch X Y within 3mm`. A .glb shows this only if it was made from a script. loose (warning): a piece inside a part that touches nothing.
- gap (warning): a piece that hangs 0.5 mm to `--gap` off the rest of its part, or off the fixed parts that stand or move with it, with the move that closes it. One `--gap` you give sets both limits, so it turns this off. A piece in a hole or slot of one other piece with up to 2 mm of room on the far side (a bolt in its guide) is a fit and stays silent, and so is a piece with that room on both sides along two axes (a sash in its frame); between two walls only it is told. A sheet (decal, card) may lie `--gap` off; `touch X Y` allows it between those two parts (`within 1mm`: only that far; with `near`: only at that place).
- overlap (warning): two named parts that never move against each other cut more than `--tol` into each other, deepest first; the depth is "at least". Welded, bolted and sunk-in parts do that on purpose: `touch A B` says so (with `near .. within`, only there or that deep). Parts lying face to face are not overlaps, and shapes inside one part are not compared.
- shading (warning): corner normals that point against their own face, normals that are zero or not a number, and triangles without area in the texture where the material uses one. Names the count, the worst parts and one place. Smooth shading that leans, slivers and the direction on two-sided surfaces are left out; so is a face whose three corners sit on one texture place, unless it has a normal map, and so are texture places stored as rounded whole numbers. Only meshes that the shown scene uses are judged.
- unproven: surfaces slide so close that a crossing could not be ruled out. Leave 1 mm or more. The line names the seconds that were then only looked at in single poses, 16 to a stretch (every 0.016 s in most clips): a crossing shorter than the time between two poses there can be missed. A warning for a part whose size changes in a clip: it was only tried at its rest size, with a shorter proof. The last line and JSON `not_proven` count all of these: such a model is not clean, even with exit code 0.
`ERROR crossing: leg and door_l pass through each other, at least 14.2 mm deep, in clip retract from 1.10 s, worst at 1.62 s, near (0.361, -0.120, -0.300) m. Fix: ...`
JSON: `{ok, errors, warnings, findings: [{kind, severity, a, b, clip, time_s, worst_time_s, depth_mm, over_deg, at, message, fix}], allowed, not_checked, ms}`
A loop may end with links one place on, or a round part turned onto itself.
Exit codes: 0 clean, 1 errors, 2 could not check. Any .glb works, but limits, pins and `touch` need one made from a script.
Skin that bends with a skeleton is looked at 30 times a second: through a stiff part is an error, through another limb of the same body a warning. Limbs that touch as drawn are left out.
Not checked: the real size of a part with animated scale other than on and off (see unproven), parts welded together (no joint, never moved).
`allowed overlap:` lines (--json `allowed_overlaps`, `allowed_depths`) give, for every two parts `within` lets into each other, how deep they are. Information, not a finding: read them, a deep one that is no pin in its hole is a fault.

Full examples in docs/motion: work_lamp.rz (three hinges, the shortest), landing_gear.rz, digger_arm.rz, gear_bay.rz (airliner gear, doors in sequence), steam_rods.rz (locomotive; takes rod_side.rz in twice).
