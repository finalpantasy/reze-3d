# Blender vs Reze: what is covered

Every no and partly was checked on 2026-12-25 against the word list, the operation list and the feature pages; the doubtful ones were run. This page is a snapshot; `reze guide WORD` is the live answer.
Blender side: public manual (docs.blender.org/manual/en/latest) and Python API index (docs.blender.org/api/current). No Blender source was read.

Reading the tables
- Reze: yes / partly / no. A test (`coverage_page_does_not_deny_a_word` in reze-script) fails when a row says no and the script language has a word from its name.
- Proof (under `crates/`): `G:x` = GeomOp `x` in `reze-ops/src/geom_op.rs`; `R:x` = request `x` in `reze-protocol/src/protocol.rs`; `S:x` = script word in `reze-script/src/eval.rs` or `parse.rs`.
- Need (game-model maker working through an AI): must / useful / skip.
- N = how many of 10 subjects need it, then which: K truck, B building, N train, A airliner, E fishing reel, R rod, F fish, D dog, T tree, O boat. These are judgments, not measurements.

## Mesh editing

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Primitives (box, cylinder, cone, sphere, torus) | yes | G:box, cylinder, cone, sphere, torus | must | start of every part | 10 |
| Quad sphere, icosphere, grid | partly | S:remesh gives even triangles, S:divide an even grid on a face; no quad sphere | useful | even topology for organic shapes | 3 FDT |
| Extrude a 2D outline, with holes | yes | G:extrude_profile_pro, outline_solid; S:prism | must | plates, side profiles | 8 KBNAEFO R |
| Extrude selected faces / edges / verts | yes | S:faces, extrude, extrude_each, extrude_to (`docs/edit.md`) | must | add detail to an existing surface without rebuilding it | 8 KBNAEFDO |
| Select by rule (normal, position, tag, loop) | yes | S:faces, edges, points with facing, in_box, sharp, loop, painted, marked (`docs/edit.md`) | must | an AI cannot click; every local edit needs it | 10 |
| Inset faces | yes | S:inset, inset_each | must | windows, hatches, panel frames | 6 KBNAEO |
| Loop cut, knife, bisect | yes | S:loop_cut, knife, slice, divide | useful | control edges, split a part | 6 KNAFDO |
| Bevel | yes | G:bevel; S:bevel (by angle, whole shape) | must | highlights on hard edges | 10 |
| Bevel chosen edges only, varying width | yes | S:edges, bevel_edges (one width a step) | useful | soft cab, sharp chassis | 5 KBNAE |
| Bridge loops / loft | yes | S:bridge, skin, wing; G:loft | must | hulls, fuselages | 6 KNAFDO |
| Merge by distance, fill holes, dissolve, recalc normals | yes | S:weld, close_holes, fill, dissolve, fix_facing, repair | useful | repair imports and cuts | 4 KAFO |
| Booleans (union, difference, intersection) | yes | G:boolean; S:`+`, `-`, common | must | wheel wells, windows, bores | 9 KBNAERDTO |
| Mirror / symmetrize | yes | G:mirror; S:mirror | must | half the work on symmetric things | 9 KBNAEFDTO |
| Poke, triangulate, tris to quads | partly | output is always triangles | skip | games ship triangles | 0 |
| Spin / screw | yes | S:lathe, coil (a wire that rises), threaded_rod, thread_bolt, thread_nut (`crates/reze-thread`, ISO 68-1 Metric, UNC, ACME 29°) | useful | springs, threads, reel line | 3 NEO |
| Convex hull | partly | R:generate_collision_proxy kind convex_hull | useful | collision, rocks | 4 KNAO |
| Custom raw mesh | yes | G:raw_mesh | useful | escape hatch | 2 FD |

## Modifiers (Reze recipes are a non-destructive op tree)

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Array (linear, radial) | yes | G:linear_array, polar_array; R:polar_instanced_array, bolt_circle; S:for | must | wheels, windows, sleepers | 9 KBNAERTOF |
| Track, rails and a train on a line that leans and loops | yes | S:route, rail, sweep, point_on, along(line), bend_along(line), `part .. on body ride`, coast (speed from height, lifts, brakes; g felt) (`docs/motion/track.rz`) | must | coasters, railways, conveyors | 0 |
| Array along a curve | yes | S:along, also on a body | must | rails, rivet lines, railings, rod guides | 5 BNARO |
| Subdivision surface with creases | yes | G:subdiv, subdiv_cage | must | smooth bodies | 7 KNAEFDO |
| Decimate / LOD | yes | R:generate_lod_chain, export_lod_chain (`reze-geom/src/lod.rs`) | must | game performance | 10 |
| Solidify (thickness) | yes | S:shell (outside kept, wall inward) | must | hulls, sheet panels, leaves | 6 KBNAOT |
| Simple deform (twist, bend, taper) | yes | G:twist, bend, taper; S:twist, taper, wrap | useful | shaping | 6 RFDTAO |
| Lattice / free-form | yes | S:lattice, warp | useful | adjust a finished shape | 5 KAFDO |
| Curve deform (bend mesh along a path) | yes | S:bend_along, also on a body | useful | tails, pipes with detail | 4 NFDR |
| Displace / noise | yes | S:displace, lump, warp | useful | rock, bark, cloth folds | 3 BTD |
| Shrinkwrap | yes | S:shrinkwrap, bend_along(body), along(body) | must | decals, trim lying on a curved body | 6 KNAFDO |
| Remesh (voxel / quad) | partly | S:remesh (even triangles, no quads); S:blend joins limbs into one skin | useful | join limbs into one skin | 3 FDT |
| Skin modifier (mesh from a stick figure) | yes | S:blend with limb, ball, fin (`docs/organic.md`) | useful | fast creature and branch bases | 2 DT |
| Weighted normals, smooth by angle | yes | G:weighted_normals, crease_normals | must | clean shading on low poly | 10 |
| Smooth / Laplacian smooth | yes | S:smooth | useful | remove kinks | 3 FDT |
| Build, mask, cast, wave, data transfer | no | - | skip | rarely change a game asset | 0 |

## Curves, surfaces, text

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Profile swept along a path, scale and twist per point | yes | G:sweep_profile (Catmull-Rom, `reze-geom/src/sweep.rs`) | must | frames, rails, trim | 9 KBNAERDTO |
| Tubes, hoses, cables with fittings | yes | G:tube, route_cable; R:route_cable, coiled_hose | must | pipes, rigging, fishing line | 7 KBNAERO |
| Bezier / NURBS curves as editable objects | partly | points kept in a `let` drive along, bend_along, tube and outline; no NURBS | useful | one curve drives several parts | 4 NAOR |
| Surface patches / skinned cross sections | yes | S:skin, wing, cage, panel, opening (`docs/surfaces.md`) | must | wings, hulls, bodywork | 5 KNAFO |
| 3D text | yes | S:text3d (raised or engraved); S:text paints it | useful | signs, registrations, names | 6 KBNAEO |
| Import SVG outline as shape | yes | S:svg_prism, svg_relief (`crates/reze-svg`) | useful | logos, emblems, ornate cutouts | 4 KBAE |

## Sculpting

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Brush strokes (grab, inflate, smooth, crease) | yes | S:press, raise, pinch, crease_line, wrinkle inside blend; S:move_sel with a soft edge on any shape | useful | an AI can place strokes by point and radius | 3 FDT |
| Dynamic topology, multires | no | - | skip | high-poly work a script rarely drives | 0 |
| Blob / smooth-union forms | yes | S:blend, melt, carve | must | creature bodies | 2 FD |
| Cloth brush, masks, face sets | no | not `cloth` (physics), not `faces` (choosing), not `face_shape` (expression morphs) | skip | manual-art tools | 0 |

## Geometry nodes

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Procedural, parametric recipes | yes | GeomOp tree, `$param` R:set_param; S:let, fn, for, if | must | change one number, rebuild | 10 |
| Per-point math on positions | yes | G:formula_warp; S:warp | useful | custom shapes | 5 NAFOT |
| Instancing | yes | R:polar_instanced_array (shared mesh nodes) | must | cheap repeats | 7 KBNAETO |
| Scatter on surface with random transforms | yes | S:scatter | useful | foliage, debris, rivets | 3 BTO |
| Query geometry back into the script (bbox, hit point, normal) | yes | S:width, size, center, spot, on, nearest, distance, touches, place (`docs/scene.md`) | must | attach things without guessing coordinates | 10 |
| Attributes, fields, simulation zones, volumes | no | - | skip | scripts cover the need | 0 |

## UV

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Automatic unwrap and pack | yes | G:unwrap_uv (`reze-uv/src/lib.rs`) | must | every textured part | 10 |
| Box / planar / cylindrical / spherical / radial projection | yes | G:project_uv | must | tiling surfaces | 10 |
| Seams, pin, hand-arranged islands | no | - | useful | hide seams, keep grain direction | 5 KAFDO |
| One atlas across several parts, set texel density | partly | `reze ship` profiles set pixels per meter; no shared atlas over parts | must | texture and draw-call budgets | 10 |
| Overlap / stretch / density check | yes | `reze-qa/src/geom.rs` analyze_uv_overlap_and_density | must | pass gates | 10 |
| UDIM | no | - | skip | games do not use it | 0 |

## Texture painting and baking

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Procedural textures (albedo, normal, ORM) | yes | R:create_texture (`reze-tex/src/recipes.rs`, `surface.rs`) | must | base look | 10 |
| Decals (stripes, plate, rivets, stencil) | yes | composite `decals` (`reze-tex/src/composite.rs`) | useful | markings | 6 KNAEBO |
| Paint at chosen 3D places (stripes, spots, gradients, masks) | yes | S:coat with ramp, near, curved, hollow, noise, stripe, scratch, streaks, letters (`docs/paint.md`); tint_region, tint_height; S:paint_sel, texture_sel, decal | must | fish scales, dog markings, liveries | 7 KNAFDOB |
| Load an image as a texture | yes | S:texture("image", size, "art.png"), decal("logo.png", ..); import keeps a file's maps | must | reference art, photo textures | 8 KBNAFDTO |
| Vertex colors | yes | S:tint_region, tint_height, tint_hollow; `MeshData.colors`, read from files and written as COLOR_0 | useful | cheap tint, foliage variation | 4 FDTB |
| Bake curvature wear, AO, dirt | yes | R:bake_mesh_textures (`reze-tex/src/bake.rs`) | must | depth and age | 8 KBNAERTO |
| Bake high-poly to low-poly normal / AO | yes | S:bake_from(high, cage) | must | detail within triangle budget | 7 KNAEFDT |
| Lightmap bake | no | not `bake_from` | skip | engine does it | 0 |

## Materials and shader nodes

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| PBR metal / rough, emissive | yes | R:create_material (`reze-types/src/material.rs`); S:paint, glow | must | glTF standard | 10 |
| Clear coat | yes | MaterialDef clearcoat, KHR_materials_clearcoat in `reze-export/src/lib.rs`; S:lacquer | useful | car and boat paint | 5 KNAEO |
| Alpha mask / blend, double sided | yes | AlphaMode, `reze-export/src/lib.rs`; S:glass | must | windows, leaves, fins | 8 KBNAFTOD |
| Transmission, IOR, sheen, subsurface | partly | S:texture("water"), texture("clear_glass") transmission and IOR; cloth and knit sheen; no light under the skin | useful | real glass, skin | 4 ABFD |
| Several materials on one part | yes | `mat_slots` (`reze-types/src/mesh.rs`); S: paint parts then `+` | must | one node, many looks | 10 |
| Shader node graph | no | - | skip | not portable to glTF | 0 |
| KTX2 textures | yes | R:export_glb texture_format (`reze-ktx`) | useful | GPU memory | 10 |
| Small files | yes | `reze pack-ktx2 M.glb small.glb --format etc1s`, or `--zstd` with bc7 (`docs/export.md`) | useful | sending, web pages | 10 |

## Rigging

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Node hierarchy with pivots | yes | R:create_node, reparent_node; S:part .. at .. on | must | wheels, doors, rotors | 10 |
| Skeleton and skin binding | yes | S:skeleton, chain, bone, leg (`docs/creatures.md`) | must | bending bodies | 3 FDT (+R) |
| Heat-style automatic weights, weight editing | yes | weights are found through the inside of the body; editable via `S:weight_paint`, `weight_smooth`, `weight_limit`, `weight_mirror` (`R:rig` `weight_edits` -> `reze-creature::weights::apply_edits`) | must | distance weights tear at joints | 3 FDT |
| Two-bone IK solve | yes | R:solve_2bone_ik (`reze-scene/src/ik.rs`) | useful | legs, booms | 4 KNDE |
| Longer IK chains, spline IK | partly | S:pin, ram, track solve linkages and chains; S:swim, sway, look move bone chains; no free IK target | useful | tails, spines, rod bend | 3 FDR |
| Shape keys (morph targets) | yes | S:morph, face_shape, blendshape, key | must | mouth, blink, sails | 3 FDO |
| Lattice / mesh deform rigs | no | not `lattice` (shapes only, no motion) | skip | not exported to games | 0 |
| Sockets for attachments | yes | `socket NAME at .. on PART` (`docs/motion.md`) | useful | game code attaches items | 6 KNAERO |

## Constraints

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Placement helpers (touch, mounts, hinges, linkages) | yes | R:snap_contact, hinge_assembly, trunnion_mount, clevis_linkage, wheel_assembly | must | no floating parts | 8 KBNAERDO |
| Copy / limit / track-to / child-of kept over time | yes | `drive PART = formula`, `pin`, `ram`, joint limits (`docs/motion.md`) | useful | steering, look-at | 4 KNED |
| Gear and crank couplings (drivers) | yes | S:gears, belt, rack, roll, ackermann; `pin`, `ram` | must | reel, side rods, winch | 4 NEKO |
| Follow path | partly | `track` runs links round wheels; a clip formula of `t` moves a part; no follow-this-curve | useful | train on track, swimming loop | 3 NFO |
| Motion-tracking solvers | no | - | skip | film work | 0 |

## Animation and graph tools

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Keyframed node clips | yes | R:create_clip, update_clip (`reze-types/src/scene.rs`) | must | all motion | 9 KBNAERFDO |
| Smooth (cubic/bezier) interpolation, easing | yes | clip keys take smooth, in, out, over, hold or a formula of `t`; baked to keys in the file | must | motion looks mechanical without it | 6 AFDTOR |
| Loop / cycle tools, F-curve modifiers, noise | yes | `clip .. loop`, S:sway, swing, swim with `times:`; formulas of `t` | useful | walk, swim, sway | 4 FDTO |
| Gait generation (no Blender equivalent built in) | yes | S:walk, trot, run, swim, flap, idle | must | walk and swim | 2 FD |
| Actions blending / NLA | no | - | skip | the game engine blends | 0 |
| Clip checks (moves, no clash) | yes | `reze check` proves every clip free of crossings; `reze check-creature` | must | catch broken motion | 9 |
| Motion-capture retarget | no | - | useful | dog only | 1 D |

## Physics

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Rigid body, cloth, rope | yes | S:drop, cloth, drape, flag, rope, cable, chain, swing (`docs/sim.md`) | useful | sags, drapes, settled piles | 4 ERTO |
| Soft body, fluid, smoke, force fields, dynamic paint | no | not `paint`, not `paint_sel`, not `enamel_paint` (looks), not `weight_paint` (bone weights) | skip | does not export to a game mesh | 0 |
| Collision proxy | yes | R:generate_collision_proxy (`reze-geom/src/collision.rs`) | must | games need colliders | 9 KBNAERDTO |

## Hair and particles

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Strand hair / curve sculpting | no | not `strand` (one hanging wire) | skip | games use cards | 0 |
| Hair / fur / leaf cards placed on a surface | yes | G:surface_cards with the `card_atlas` texture, as an `@` line (`docs/surface-cards.md`) | must | dog coat, foliage | 2 DT |
| Particle emitters | no | - | skip | engine effects | 0 |

## Rendering

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Preview picture (PBR, normal, wireframe, depth, clash, 4-view) | yes | `reze shot`, `reze view`; R:render_preview | must | the AI's eyes | 10 |
| Choose view, close-up on a part | yes | `reze shot --views 35:20 --zoom PART --ortho 2` | must | inspect detail | 10 |
| Path tracing, passes, Freestyle, color management | partly | `reze film` follows light, tone film or agx; no passes, no Freestyle | skip | not part of the asset | 0 |

## Lighting and cameras

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Lights in the file | yes | S:bulb, spot_light, sun (KHR_lights_punctual). `reze shot` does not draw them, `reze film --raw-light --sun 180:0.5` does | useful | lamps on trucks, buildings | 4 KBNO |
| Cameras in the file | yes | S:camera | useful | cockpit and showcase views | 4 KNAO |
| World / HDRI environment | partly | `reze film --env FILE.hdr` lights a picture; not stored in the .glb | skip | engine side | 0 |

## Compositing and video

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Still of a clip at a time | yes | `reze shot --clip NAME --at 0.5` | must | check poses | 9 |
| Frame strip / video of a clip | yes | `reze film --clip NAME --frames N` | useful | judge motion at a glance | 9 |
| Overlay or compare with a reference image / blueprint | yes | `reze compare M.glb --ref photo.png` (`docs/eyes.md`), `reze measure-ref` | must | the only way to match a design | 10 |
| Compositor, video editor, grease pencil | no | - | skip | not asset making | 0 |

## Import and export

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| GLB export, deterministic | yes | R:export_glb (`reze-export/src/lib.rs`) | must | the deliverable | 10 |
| GLB import: meshes, UVs, material factors, nodes | yes | S:import; R:import_glb; `reze convert` | must | reuse and edit assets | 10 |
| GLB import: textures, skins, clips | partly | S:import keeps colors, maps, UVs, nodes, skins and clips (default `rig: true`; `rig: false` drops the rig); `reze convert` keeps morph targets too, a script does not | must | otherwise editing loses them | 10 |
| OBJ, STL, PLY, FBX | yes | S:import; `reze convert` (`docs/io.md`) | useful | outside assets (OBJ first) | 10 |
| USD, Alembic, BVH, SVG | partly | usd, usda, usdc, usdz are read (no textures or clips), and usda is written with pictures and one clip (no bones); no Alembic, BVH or SVG | skip | BVH and SVG only for special cases | 1 D |
| Read .blend | partly (meshes, materials, color, normal and glow pictures; no modifiers, bones or clips) | S:import; `reze convert` (`docs/io.md`) | useful | old library | 2 |

## Scene organization

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Named parts, parents, instances | yes | R:create_node, delete_node, reparent_node; S:part | must | game code finds parts by name | 10 |
| Save, load, undo, redo, transactions | yes | R:save_scene, load_scene, undo, redo, batch | useful | safe iteration | 10 |
| Inspect and diff | yes | R:inspect, inspect_part, diff_scene, budget_audit | must | the AI checks its work | 10 |
| Collections / tags / groups | yes | S:name, change, pick, without with patterns such as `wheel_*` | useful | act on "all wheels" | 6 KBNATO |
| Reuse a part from another file or script (asset library) | yes | `use "file.rz" (size: 2m) as big`, `use "parts"` (`reze guide parts`) | must | proven wheels, doors, windows | 7 KBNAEOT |
| Very large scenes | yes | `make --share all --instancing`, `--lods`, a cache (`docs/massive.md`) | useful | street, forest | 3 BNT |

## Scripting and driving

| Feature | Reze | Proof / lane | Need | Why | N |
|---|---|---|---|---|---|
| Full scripting of the tool | yes | .rz (`reze-script`), JSONL (`REZE_SCHEMA.md`), `reze serve` | must | the AI works only through this | 10 |
| Short language with units and line errors | yes | `crates/reze-script/GUIDE.md` | must | fewer tokens, fewer mistakes (stronger than `bpy`) | 10 |
| General language: lists, while, user data, file reads | partly | S:fn with defaults, for, if, points of three values; no longer lists, tables or file reads | useful | station tables for hulls | 5 NAOBT |
| MCP server | yes | `reze mcp` (`docs/mcp.md`) | useful | direct tool calls | 10 |
| Add-ons, custom UI, operators | partly | `reze-kernel-abi` hot-loaded kernels | skip | no UI to extend | 0 |

## Where Reze already leads
Short typed scripts with units, deterministic output, built-in clearance, budget and QA checks, one-call mechanical macros, undo/diff for an agent.

## Gaps left, ranked

1. Shared atlas: `atlas` packs plain and textured parts, not yet clear, coated or brushed ones.
2. Morph targets in `S:import` (nodes, textures, skins and clips are kept by default; `reze-io::load` does not read morph deltas yet). `S:face_shape` and `S:blendshape` are wired end-to-end through `R:rig` into glTF morph targets via `add_morphs`.
3. Real lamps in `reze shot`: a correct lamp cannot be seen there.
4. A free IK target.
5. Seams and hand-arranged UV islands.
