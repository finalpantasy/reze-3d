# REZE JSONL Schema v3 (`reze-jsonl/v5`)
Coords: RH, Y-up, +Z fwd, m. Scalars: `0.25`, `"250 mm"`, `"45 deg"`, `"0.5 rad"`. Rot: quat `[x,y,z,w]`|Euler|`{"axis":[x,y,z],"angle":"30 deg"}`.
Scripts: `reze make F.rz -o M.glb` (`reze guide`).
CLI: `reze validate-script F.jsonl [--strict-refs] [--json]` | `reze serve [--listen 127.0.0.1:0] [--wal W]` | `reze run-script F.jsonl [--quiet]`
A log (`--wal W`) whose last change was unfinished or damaged opens without it: the first answer's `warnings` gives its size, and the bytes stay in `W.dropped-*`. While that file exists, imported models in `W.blobs` are not cleaned up. Damage before the last change refuses to open.

## 1. Control & `$param`
Guards: `expected_rev`|`base_rev`. Ops: `ping|stats|begin_batch|commit|rollback|batch{ops,validate_only?}|undo|redo|set_config|save_scene|load_scene|replay_log|inspect|inspect_part|diff_scene|set_param|set_params|shutdown`. `$name` in scalars/arrays/recipes (`+-*/() min max sin cos sqrt abs pi`).

## 2. Textures, Materials, `composite` & `bake_mesh_textures`
**WARN:** `pbr_preset` makes flat mats that **FAIL** strict `pbrcheck` (no `--flat-ok`); use `create_texture`+`create_material{...,texture_id}`!
Strict `pbrcheck`: albedo+normal+orm(`const_rough==0,ao_missing==0`), `roughness_std>=0.05`, binary metal(`orm.B` 0/255), metallic `Y>=0.18`, AO `mean<=0.985,std>=0.025`, POT `64..=2048`, `unwrap_uv`(`overlap<=0.02,padding_bad==0`), `prop` `1024 px/m` (`vehicle` `~300`).
12 `create_texture` (`size?:256,base_color?,seed?`): `brushed_metal{roughness_base?,streak_strength?,radial?,normal_strength?}`, `weathered_paint{panel_grid?,rivet_spacing?,edge_wear?}`, `molded_rubber{tread_ribs?,tread_depth?,sidewall_rings?}`, `anodized_titanium{metallic?,roughness_base?,radial?,normal_strength?}`, `cast_bronze_patina{patina_color?,patina_amount?}`, `diamond_plate{tile_grid?}`, `woven_fabric{threads_per_tile?}`, `tinted_glass{roughness_base?}`, `emissive_lens{rib_freq?}`, `perforated_heat_shield{hole_grid?}`, `interior_upholstery{stitch_grid?}`, `machined_rim{spoke_count?,radial_brush?}`, `surface{pattern:brick|planks|wood|stone|concrete|checker|plaster|roof_tile,color_a?,color_b?,scale?:1,normal_strength?:1,seed?}` (`scale` = metres per repeat; `project_uv{mode:"box",scale:1/scale}`; use `size` 512+).
`composite`: `{kind:"composite",base,decals?,weathering?}` (kept when `update_texture` edits `base_color`). `decals`: `warning_stripes{angle_deg?,stripe_width?,color_a?,color_b?,region?}`, `serial_plate{code,plate_color?,text_color?,region?}`, `rivet_row{count?,radius_px?,margin?}`, `stencil_label{text,color?,region?}`. `weathering`: `{edge_wear?,cavity_ao?,height_dust?,mud_color?,ground_y?,seed?}`.
`bake_mesh_textures{mesh_id,out_texture_id,out_material_id?,base_texture_id?,size?,edge_wear?,cavity_ao?,height_weathering?,ground_y?,decals?,seed?}` bakes wear, AO, mud, decals.
```jsonl
{"op":"create_texture","id":"tx","size":512,"recipe":{"kind":"composite","base":{"kind":"weathered_paint","base_color":[0.85,0.6,0.1]},"decals":[{"kind":"warning_stripes","region":[0,0,1,0.2]},{"kind":"serial_plate","code":"WL5"},{"kind":"stencil_label","text":"WARN"}],"weathering":{"edge_wear":0.45,"cavity_ao":0.5,"height_dust":0.35,"ground_y":0}}}
{"op":"bake_mesh_textures","mesh_id":"b1","out_texture_id":"txb","out_material_id":"mp","base_texture_id":"tx","size":1024}
```

## 3. GeomOp (`create_mesh{id,closed?,recipe,material_id?,validate_only?,upsert?}`, `edit_mesh`)
Core: `box_pro,cylinder_pro,cone_pro,sphere,torus,text,extrude_profile_pro,lathe,loft,tube,subdiv_cage,subdiv,boolean{kind,lhs,rhs},bevel,twist|taper|bend|warp,merge,transform,mirror,linear_array,polar_array,crease_normals,project_uv,unwrap_uv,raw_mesh`.
Native text: docs/native-text.md (cap height, depth, spacing, align).
`{"op":"outline_solid","corners":[[x,y,radius],..],"depth":0.1,"edge":"8 mm"?,"max_slice":0.06?}`: rounded x/y outline centered on z=0; `edge` rounds rims, `max_slice` slices along z so warps can bend it.
`{"op":"formula_warp","inner":{..},"x":"x*(1-y*0.2)","y":"y","z":"z+0.1*sin(x*3)","max_edge":"60 mm"?,"crease_deg":38?}` moves each point (x,y,z in m; an omitted axis stays): `+ - * /`, `()`, unary minus, numbers, `pi sin cos sqrt abs min max pow(a,b)`, `$param` (re-runs when it changes); `max_edge` first splits longer edges, no cracks.
`sweep_profile{profile,path,scales?,twists_deg?,curve_samples?:32,cap_ends?:true,corner_fillet?,fillet_segs?:4,closed_curve?:false}` | `profile_fillet{outer,holes?,radius,fillet_segs?:4,depth,rim_bevel?,bevel_segs?:1,origin?}` | `route_cable{path,radius,min_bend_radius?,radial_segs?:12,curve_samples?:32,clip_positions_t?,add_fittings?:true,add_clips?:true}` | `weighted_normals{inner,angle_deg?:45,area_weighted?:true}`.
```jsonl
{"op":"create_mesh","id":"arm","material_id":"mp","upsert":true,"recipe":{"op":"unwrap_uv","tex_size":1024,"padding_px":8,"inner":{"op":"weighted_normals","inner":{"op":"sweep_profile","profile":[[-0.08,-0.1],[0.08,-0.1],[0.08,0.1],[-0.08,0.1]],"path":[[0,0.4,0],[0,1.1,1.3]],"scales":[[1,1],[0.8,0.8]],"corner_fillet":"10 mm"}}}}
{"op":"create_mesh","id":"lug","recipe":{"op":"profile_fillet","outer":[[0,0],[0.2,0],[0.2,0.12],[0,0.12]],"radius":"12 mm","depth":"30 mm"}}
```

`project_uv{mode,scale}` modes: `box|planar|cylindrical|spherical|radial_x|radial_y|radial_z`. Round parts with a radial recipe (`machined_rim`, `brushed_metal{radial:true}`) need `{"op":"project_uv","mode":"radial_x","inner":...}`, not `unwrap_uv`; pick the axis the part is round about after its transforms: UV 0.5,0.5 is on it (middle of the part bounds), widest radius is the sheet edge at scale 1. Front and back share the sheet (QA lists UV_OVERLAP). `unwrap_uv` lays charts over 2:1 with the long side along u, the linear brush grain direction. `molded_rubber{tread_depth:0}` is plain sidewall rubber.

## 4. Nodes, Clips, IK & Joinery Macros (`>=0.5mm` gap, `0` clash)
Anchors: `center|min_x|max_x|min_y|max_y|min_z|max_z`. Ops: `create_node|create_node_ex,transform_node,delete_node,reparent_node,polar_instanced_array,bolt_circle,create_skeleton,bind_skin,create_clip,update_clip,delete_clip,solve_2bone_ik`.
Macros: `hinge_assembly,trunnion_mount,recessed_bezel,bolted_flange,coiled_hose,wheel_assembly,clevis_linkage,route_cable{id_prefix,parent?,path,radius,min_bend_radius?,radial_segs?,curve_samples?,clip_positions_t?,add_fittings?,add_clips?,material_hose?,material_fitting?,material_clip?}`.
```jsonl
{"op":"route_cable","id_prefix":"h1","parent":"arm","path":[[0.1,0.4,0.1],[0.12,1.1,1.1]],"radius":"9 mm","clip_positions_t":[0.35,0.75],"material_hose":"mr","material_fitting":"mb","material_clip":"ms"}
{"op":"clevis_linkage","id_prefix":"cl","anchor_a":[0,0.2,0],"anchor_b":[0.2,0.2,0],"node_a":"arm","axis":"x","rod_radius":0.01,"clevis_width":0.04,"ear_radius":0.022,"pin_radius":0.009,"clip_id":"c","samples":61}
```

## 5. Export, Checklist & Oracles
Ops: `query_bbox,query_clearance,query_raycast,snap_contact,render_preview,generate_collision_proxy,budget_audit,generate_lod_chain,export_lod_chain,export_glb{path,deterministic?:true,texture_format?}` (`png|ktx2_uastc|ktx2_etc1s|ktx2_bc7|ktx2_rgba8`).
Craft checklist:
1. Primary: Tapered `sweep_profile`/`loft`, `profile_fillet` arcs, `weighted_normals` chamfers, `0.0°` C1 loops (`solve_2bone_ik`+`clevis_linkage`).
2. Secondary: `>=0.5 mm` gaps, `0` floating parts (`fit-check`), bored lugs+pins, `route_cable` hoses+fittings+clips, instanced bolts/teeth.
3. Tertiary: `composite` (`warning_stripes`,`serial_plate`,`rivet_row`,`stencil_label`) + `bake_mesh_textures` wear/AO/mud (`roughness_std>=0.05`).
Oracles: `reze check M.glb` | `reze look-check M.glb` | `reze-qa --glb M.glb --intent I.json` | `reze shot M.glb -o P.png --views 35:25`

QA: docs/qa-motion.md
