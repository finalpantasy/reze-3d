# Every word, by what you want to do

If a word from another tool fails, look here before you call something missing. This page belongs to the program you run: a word not on it is not in your version. `reze guide WORD` shows how each is used.

**Start a shape:** box cylinder cone sphere torus | outline with depth: prism, hull | SVG emblem: svg_prism, svg_relief | spun profile: lathe | bar, pipe, handle: tube | spring, helix: coil | cut screw threads: threaded_rod, thread_bolt, thread_nut | rope wound round a post: rope_round (`use "parts"`) | hanging wire: strand | raised letters: text3d | terrain (hills and level sites) | heights from a file: height_grid | nothing
**Put together, cut:** `a + b` joins (side by side) | fuse makes pieces one closed solid | `a - b` or cut removes b (`a - (b |> move(..))`: without the brackets the whole result moves) | common keeps only the overlap (intersection) | slice cuts at a plane
**Soften, hollow:** bevel | shell (hollow, thickness) | smooth | crease (outlines only)
**Move, copy:** move rotate_x rotate_y rotate_z scale mirror | in a circle: ring | in rows: grid | along a curve: along | on a surface: scatter | on a leaning line: along(1m, line) ride | `for i in 0..4: shape`
**Bend, roughen:** twist taper wrap bend_along lattice shrinkwrap | flat detail onto a curved body: wrap_on | lump displace (adds many triangles) | your own: warp
**Triangles:** decimate (fewer) remesh (even) wireframe | repeat existing UV0 tiles: tile_uv | how fine the whole script is: detail max_edge max_triangles | show a value in the build: print | turn down sizes that cannot work: refuse
**Edit part of a shape:** choose with faces edges points and a rule: facing in_box in_ball within sharp ridge groove open all picked made longer shorter bigger marked painted most highest lowest largest flat connected border between loop grow shrink every some_of sided edge_ring edge_path. Then: push inset inset_each extrude extrude_each extrude_to bevel_edges bridge knife loop_cut divide dissolve delete fill only stamp stamp_rect stamp_circle stamp_grid move_sel scale_sel turn_sel flatten paint_sel lacquer_sel glow_sel glass_sel texture_sel mark unseen knife_path crease_edges subdivide symmetrize spin_sel extrude_along round_sel poke collapse smooth_sel
**Track, rails, roads:** route (a line that climbs, leans and loops) with rail sweep point_on along bend_along length; a train on it: `part .. ride`, and its speed from height, lifts and brakes: coast coast_at coast_speed coast_time
**Repair:** repair weld close_holes remove_inner fix_facing drop_slivers
**Look:** finish (a real surface with its relief, by name) paint (matte 0.7, satin 0.4) lacquer (clear coat) powder_coat enamel_paint glass clear_glass dark_glass texture texture_uv (use existing UVs) scan grain res seamless tint | colors that fade over a shape: tint_region tint_height tint_hollow | detail of a fine model on a light one: bake_from | one picture for many parts: atlas | water: lake river puddle | age: worn (knocks and rubbed paint) weathered (all in one) grime wear dirt rust wet dust shade (darker corners, no color) | words and pictures on it: text decal
**Paint by place:** Start with a painted shape. Pass the mask first and the look second, as in `coat(facing("up", 50deg), paint("#f2c243"))`. Other masks include ramp, near, curved, hollow, noise, stripe, scratch, streaks, chips, letters and stencil. See `reze guide paint`.
**Light and view:** real lamps: bulb spot_light sun | shine without lighting anything: neon glow | camera
**Measure:** width height depth size center min_x min_y min_z max_x max_y max_z spot on nearest distance touches x y z length mid
**Place by contact:** place mount rest_on slide align stack aim
**Names, files:** name change pick without use import (keeps nodes, textures, skins, shape keys and clips for animated or skinned `.glb`/`.gltf` files. Use `rig: false` or `still()` for a static copy) model (a finished `.glb` or `.rz` placed whole, see `reze guide scenefile`) film (a line of options for `reze film`) | `use "parts"` brings bolts, welds, hoses, hinges, wheels, windows, doors, lamps, stone walls, log walls, shingle and tile roofs: `reze guide parts`
**Ready-made for streets and shops:** arch_building (machiya, storefront, warehouse, depot, office, townhouse) arch_block (a row) kawara_roof (tiles) | noren_curtain chochin_lantern wooden_bench guard_bollard | potted_plant branch_shrub | decal_plate (sign) warning_placard gauge_dial relief_sticker (raised or pressed-in letters: serial, badge, stencil, rubber)

**Gears** (`use "gears"`): helical_gear ring_gear bevel_gear worm (body: worm_thread); spur_gear gear_rack in `"machine"`.
**Smooth bodies (cars, boats, wings):** oval outline half airfoil, joined by skin wing cage | on them: panel opening
**Grown shapes:** blend with ball limb fin block, then press raise pinch crease_line wrinkle melt carve, colored by tint and dye (stripes, spots, a pale belly) | rock tree grass fern
**Moving parts:** `part .. hinge / slide / spin`, clip | driven: gears belt rack roll ackermann remap | pin, ram, track, socket | flex: a cable, hose or spring held by two moving parts
**Creatures:** skeleton chain bone leg both detail | weight_paint weight_smooth weight_limit weight_mirror | face_shape blendshape | mocap | walk trot run idle swim flap sway look key morph bend turn start reach hold drive pose plant play
**Cloth, ropes, falling:** cloth drape flag rope cable chain swing drop still
**Numbers:** sin cos (take an angle: `sin(90deg)`, radians times 57.3deg) asin acos atan atan2 sqrt hypot pow len abs min max floor round clamp rand

Commands: make, vary (one script, many settings, one contact sheet to pick from), check, shot (picture), film (photo, real lamps), compare (with a reference picture), convert and info (other files), pack-ktx2 (small file), one-sheet (pack onto one sheet), ship (game files with collision and detail levels).
Not there: gradients painted by place, one picture sheet shared by several parts.
