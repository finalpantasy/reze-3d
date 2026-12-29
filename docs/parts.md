# Ready parts

`use "parts"` brings them all, `use "machine"` only one group. Every part has its real size as the
default and takes its settings by name: `hex_bolt(16mm, 60mm)`, `louvre_vent(wide: 60cm)`. The same
list with every setting comes from `reze guide parts`.

![All parts with their names](parts/sheet.jpg)

- `detail: 0.5` gives fewer triangles, `detail: 1.5` rounder edges. The outside size stays. Long chains of small links: a line `detail 0.4mm` above them takes away about two thirds.
- A part used many times is stored once in the file when it is made with instancing.
- Parts that lie on something stand on y = 0. Parts for a wall have their back on z = 0.

## Bolts, rivets, hinges, latches, handles: `use "fasteners"`

- `hex_bolt`: hex bolt ISO 4014 with a washer under the head; the shank goes down into the work
- `carriage_bolt`: DIN 603 dome head and square neck, with a simplified round shank and no drive slot. `carriage_bolt(m: 10mm, long: 40mm, detail: "full")` seats at y = 0; `long` includes the neck but excludes the head. All three detail tiers keep the same outside dimensions. Actual geometry for M10 × 40 is 1,100 triangles in `"full"`, 316 in `"game"`, and 132 in `"far"`. Use numeric `0.5` for game (legacy parts calls), `1` or `1.5` for full, and `0` for far. The same head geometry can be instanced across different lengths. Nominal dimensions below are derived from the [Böllhoff DIN 603 stainless A4 product datasheet (page 1)](https://eshop.boellhoff.de/out/media/pdf/DIN_603_Edelstahl_A4___en.pdf); the shank omits helical threads in every tier. These are visual models, not manufacturing specifications.

  | Thread size | Head diameter × height (mm) | Square neck width × depth (mm) |
  |---|---:|---:|
  | M5 | 13 × 3 | 5 × 3.5 |
  | M6 | 16 × 3.5 | 6 × 4 |
  | M8 | 20 × 4.5 | 8 × 5 |
  | M10 | 24 × 5 | 10 × 6 |
  | M12 | 30 × 6.5 | 12 × 8 |
  | M16 | 38 × 8.5 | 16 × 12 |

- `socket_screw`: socket head cap screw ISO 4762
- `hex_nut`: hex nut ISO 4032 with a real hole
- `stud_nut`: washer, nut and stud end, the usual sight on a bolted joint
- `flat_washer`: flat washer ISO 7089; hole: 0 fills the middle, cheaper under a bolt
- `rivet`: round head rivet ISO 1051: head 1.75 d wide, 0.6 d high; sunk a little so it never floats
- `rivet_row`: row of rivets along x from the origin, heads up; usual pitch 3 to 8 d
- `bolt_ring`: ring of n studs with nuts round the y axis; r is the bolt circle radius
- `leaf_hinge`: butt hinge; pin along y through the origin, surface at z = -r (6 mm at 10 cm); moving leaf to +x, opens to +z
- `strap_hinge`: strap hinge for gates and lockers; pin along y through the origin, strap to +x, opens to +z
- `toggle_latch_pin`: where the hook of toggle_latch hangs on its lever
- `toggle_latch`: over-centre toggle latch, back on z = -0.11 long; lever pin along x through the origin, opens round -x; only: "hook" is the wire bail
- `slide_latch`: sliding bolt for a door or hatch; back on z = 0, the rod slides along x by `throw`
- `paddle_handle`: flush paddle handle for a cab or locker door; paddle pin along x through the origin, door skin at z = -4mm
- `grab_rail`: grab rail along x, back on z = 0: 32 mm tube, 70 mm clear, on bolted feet at most 1 m apart
- `angle_bracket`: bent steel angle bracket: shelf face at y = 0 reaching to +z, back on z = 0, two bolts each way

## Pipes, valves, cables: `use "pipes"`

- `pipe_run`: steel pipe through 2 to 5 points with long bends; ends: "flange" "plain"
- `pipe_flange`: weld neck flange EN 1092-1 PN16; joint face at y = 0, pipe goes up, nuts on the back
- `flange_joint`: two flanges bolted face to face with a gasket, pipe along y, joint at the origin
- `pipe_tee`: welded tee: run along x, branch up y, reach is center to end (EN 10253)
- `gate_valve`: flanged gate valve; pipe along x, stem up y; the handwheel turns about y through the origin
- `handwheel`: cast handwheel lying flat, turns about y; round rim, dished spokes, hub at y = 0
- `pipe_saddle`: two-bolt saddle clamp for a pipe or cable of radius r running along x; back on z = 0, r + stand off the wall
- `hose_clamp`: worm drive hose clamp DIN 3017 round a hose of radius r, axis y, centered
- `cable_run`: cable through 2 to 5 points with a gland nut on both ends; r is the cable radius
- `conduit_run`: steel conduit through 2 to 5 points with threaded couplings at the ends and beside each corner; d is its outside size
- `junction_box`: junction box with a gasketed lid, four screws and glands below; back on z = 0

## Machine parts: `use "machine"`

- `ram_shut`: pin to pin length of ram_cylinder when shut
- `ram_cylinder`: hydraulic cylinder up the y axis from its base pin (pins along x); pins is the pin to pin length, stroke more than ram_shut at most
- `damper`: telescopic shock absorber up the y axis from its lower pin (pins along x); pins is the pin to pin length, shut to shut + stroke
- `leaf_spring`: leaf spring along z, seat at the origin on top of the main leaf's middle, ends curl up by `bow`; eyes along x
- `gear_gap`: distance between the axes of two meshing gears
- `spur_gear`: involute spur gear, 20 degrees (ISO 53), axis y, lying on y = 0; mesh: 1 turns a gap to -x for the partner of a gear there
- `gear_rack`: straight rack along x to match spur_gear, teeth up; the pitch line is at y = 0
- `roller_chain`: roller chain ISO 606 along x, pins along z, first pin at the origin; 12.7mm is 08B. links: 2 is one repeat for `track`
- `chain_link_crank`: one cranked link of roller_chain for `track chain on body z round ... links n`: x along, z across
- `sprocket_radius`: pitch circle radius of a sprocket
- `sprocket_track`: radius to give `track` for that sprocket: whole links then fall into the seats
- `sprocket_turn`: turn a sprocket this far about z so its seats meet the links of `track`; keep the axes a whole number of pitches apart
- `chain_sprocket`: chain sprocket to match roller_chain, axis y, middle of the teeth at y = 0, a roller seat at +x
- `belt_pulley`: V-belt pulley, SPA groove at 15 mm pitch, axis y, centered; d is the outside size
- `pillow_block`: pillow block bearing UCP size for a shaft along x; stands on y = 0, shaft centre 1.43 shaft sizes up
- `dial_gauge`: round pressure gauge with a glass, dial and needle; back on z = 0; value 0 to 1 over 270 degrees, needle axis z
- `louvre_vent`: louvred vent in a flanged frame, back on z = 0; blades slope down to the outside, slant 45 is usual
- `fan_guard`: wire fan guard with a hub plate, back on z = 0, slightly domed

## Trucks, cars, trains, boats: `use "vehicle"`

- `truck_tyre`: truck tyre 295/80R22.5 with block tread, 1044 x 298 mm; 385/65R22.5 is (1072mm, 389mm)
- `car_tyre`: car tyre 205/55R16 with road tread, 632 x 205 mm
- `disc_wheel`: steel truck wheel 22.5 x 9.00: 10 studs on 335 mm, 281 mm bore, hand holes; bulge + for a front wheel, - for the outer rear
- `car_wheel`: complete car wheel: 205/55R16 tyre on a spoked alloy rim
- `rail_wheel`: railway wheel: 920 mm tread, 135 mm wide, 28 mm flange on the -x side (UIC 510-2); spokes: 0 is a plain web
- `side_buffer`: railway side buffer: 620 mm long, 450 mm head, 105 mm stroke (UIC 526-1); the plunger slides along z by push
- `screw_coupling`: railway drawhook with screw coupling hanging from it; hook 1 m or so above the rail, beam face at z = 0
- `head_lamp`: round head lamp, 7 inch as standard: bowl, reflector, bulb with shield, ribbed glass and chrome ring; back on z = 0
- `lamp_pod`: head lamp housing let into the front of a curved body: rim, tub, flush clear cover; `reze guide headlamp`
- `front_at`: the point so far behind the front of a body at x, y, for bowls and bulbs that face straight ahead
- `marker_lamp`: small oblong side marker or clearance lamp, 100 x 45 mm; "#ff9a1f" amber, "#d3201c" red, "#f3f3ee" white
- `tail_cluster`: rear lamp cluster with stop, turn and reverse lenses in a black housing, 350 x 130 mm
- `cab_seat`: truck driver's seat on a bellows base; stands on y = 0, faces +z; cushion 50 cm wide, 46 cm up; belt: 1 adds the buckle
- `rung_ladder`: fixed rung ladder for a tank, wagon or hull; back on z = 0, rungs 300 mm apart and 200 mm off the wall (EN ISO 14122-4)
- `wiper_arm`: wiper with arm and rubber blade lying in the x y plane, spindle along z at the origin; turn swings it
- `arm_mirror`: truck door mirror on a tube arm; back on z = 0 at the two feet, glass faces -z, housing out to +x
- `port_light`: round opening port light for a hull or cabin; hinge at the left, line along y through the origin; d is the clear glass
- `mooring_cleat`: horn cleat for a mooring rope, along x, stands on y = 0

## Houses: `use "house"`

- `sash_window`: box sash window; the lower sash slides up y by `lift`, at most half the height less 10 cm; across and up are panes in each sash
- `panel_door_pin`: where the hinge line of panel_door runs: use it as `at` for a part that turns, hinge y 0 to -110
- `panel_door`: panelled door 762 x 1981 x 44 mm in its frame, raised panels rows x 2, three butt hinges on the left, lever; open swings to +z
- `gutter_run`: half round gutter 112 mm along x with fascia brackets at most 1 m apart, stop ends and an outlet; back on z = 0, rim at y = 0
- `downpipe`: round downpipe 68 mm down y from the outlet at y = 0, offset back to the wall, clips each 1.8 m, shoe at the foot; wall at z = 0
- `chimney_pot`: roll top clay chimney pot, 250 mm base, 200 mm opening, 300 to 900 mm high, open inside; stands on y = 0 in a mortar bed
- `tile_rows`: plain clay tiles 265 x 165 mm at 100 mm gauge, lying on a slope: eaves along x at the origin, climbing to -z
- `ridge_row`: half round ridge tiles 450 mm long along x, bedded in mortar, sitting over the ridge line at the origin
- `shingle_rows`: wooden shingle or shake roof, every shingle its own width and tone, straight side edges, grain up the slope; laid like `tile_rows`, turn a second one 180deg for the other side
- `log_wall`: log cabin wall along x, round logs stacked on y = 0; `peak` adds a gable, `past` runs every other log past the corner; cut openings with `- box`

## Stonework: `use "masonry"`

- `stone_wall`: field stone wall or pier along x, irregular stones the full depth that share their corners, so the mortar joint stays even; stands on y = 0, centered; seed gives another wall, detail 2 twice the triangles
- `river_wall`: river stone (cobble, boulder) wall, house base, pier or kerb in mortar; round stones of mixed size with small ones in the gaps; stands on y = 0, centered

## Street and shop parts, with their own materials

These are words of the script itself, no `use` needed. Every value has a default. All stand on y = 0
or hang from it, front to +z, and the same seed gives the same model.

- `arch_building("machiya", 8.4m, 2, 42, 7m)`: a whole Japanese shop-house with a curved tile roof; `storefront`, `warehouse`, `depot`, `office` and `townhouse` take 1 to 24 floors
- `arch_block(10, 2026)`: a row of different buildings
- `kawara_roof(8.6m, 7.4m, 2.35m, 0.34)`: only the tile roof; the last value is how far the eaves curve up
- `noren_curtain(1.55m, 0.68m, 4)`: split shop curtain on a bamboo rod; `chochin_lantern(0.52m)`: glowing paper lantern
- `wooden_bench(1.5m, 0.44m)`, `guard_bollard(0.82m, "#e0b422")`
- `potted_plant(0.85m, 1, "ceramic")` (or `terracotta`, `timber`), `branch_shrub(0.9m)`
- `decal_plate(1.96m, 0.43m, "椿珈琲|TSUBAKI COFFEE", "#171d24", "#f4ead4")`: a sign, `|` starts a new line
- `relief_sticker("serial", 0.24m, 0.1m, "SERIAL 0492|MODEL 20")`: a metal plate with raised letters and screws; `badge` enamel, `stencil` pressed in, `rubber` molded
- `warning_placard(0.22m, 0.13m, "CAUTION", "HIGH VOLTAGE")`, `gauge_dial(0.12m, 0.72, "V", 240, "LINE VOLT")`
- `shape |> powder_coat("#52606d")` and `shape |> enamel_paint("#dfe2dc")`: painted metal with fine texture

Whole example: `crates/reze-arch/examples/machiya_showcase.rz`.

## Parts that move

A moving part is made of two halves that turn or slide about the origin. `only: "fixed"` gives the
half that stays, `only: "moving"` the half that goes; without `only` you get both, and `open`, `turn`
or `lift` poses it.

```
let p = [0m, 1m, 0m]
show leaf_hinge(only: "fixed") |> move(p)
part flap at p on body hinge -y 0deg..150deg within 1cm = leaf_hinge(only: "moving") |> move(p)
```

| Part | Joint | Demo |
|---|---|---|
| `leaf_hinge`, `strap_hinge` | `hinge -y 0deg..150deg` | `parts/moving_fittings.rz` |
| `toggle_latch` | `hinge -x 0deg..120deg`; hook at `+ toggle_latch_pin()` with `drive hook = lever` | same |
| `slide_latch` | `slide -x 0mm..35mm` | same |
| `paddle_handle` | `hinge -x 0deg..35deg` | same |
| `gate_valve` | `spin y` | same |
| `side_buffer` | `slide -z 0mm..105mm` | same |
| `wiper_arm` | `hinge z -60deg..60deg` | same |
| `port_light` | `hinge -y 0deg..120deg` | same |
| `dial_gauge` | `hinge -z 0deg..270deg` | same |
| `sash_window` | `slide y 0m..60cm` | same |
| `panel_door` | `hinge -y 0deg..110deg` at `+ panel_door_pin()` | same |
| `ram_cylinder`, `damper` | two hinges and `ram` | `parts/lifting_ram.rz` |
| `spur_gear` | axles `gear_gap` apart, partner with `mesh: 1`, `drive b = gears(a, 20, 31)` | `parts/gear_pair.rz` |
| `chain_link_crank`, `chain_sprocket` | `track` with radius `sprocket_track`, sprockets turned by `sprocket_turn` | `parts/chain_drive.rz` |

`parts/pump.rz` is a whole machine from these parts in 23 lines.

## Where the sizes come from

| Parts | Source |
|---|---|
| Bolts, nuts, washers | ISO 4014, ISO 4032, ISO 7089; [bolt table](https://www.wermac.org/bolts/metricBDC.html) |
| Flanges | EN 1092-1 PN 16, [table](https://wermac.org/din/dim_wn_flg_pn16.html) |
| Chain | ISO 606 08B, [data sheet](https://www.mcmaster.com/chain-links/roller-chain-trade-size~08b/) |
| Truck tyre 295/80 R22.5 | 1044 x 298 mm, [maker](https://zc-rubber.com/index.php/service/info/ad713/893) |
| Truck wheel 22.5 x 9 | 10 studs on 335 mm, 281 mm hole, [maker](https://www.accuridecorp.com/products/50593) |
| Plain roof tiles | 265 x 165 mm at 100 mm gauge, makers' data |
| Gutter and downpipe | 112 mm and 68 mm, brackets at most 1 m apart, makers' data |
| Chimney pot | 250 mm base, 200 mm opening, [maker](https://www.forterra.co.uk/?p=2608) |
| Buffer | 105 mm stroke, 1750 mm apart, UIC 526-1 |

Not checked against a source, usual sizes only: buffer length and head, bearing block, ram rod size,
rail wheel flange, headlamp, seat, latches and handles, screw coupling, pipe tee, ladder, hose clamp,
door leaf, tread depth. Give your own size where it matters.

## SVG emblems and screw threads

`svg_prism(svg, width, depth, bevel?)` turns an SVG file beside the script, SVG text or path data into a solid.
`svg_relief(svg, width, height, depth)` puts it raised on a plaque. Only filled areas count: strokes and
`fill="none"` shapes are left out, and an outline must not cross itself. Use `fill-rule="evenodd"` on one path for holes.

```
let ring = "<svg viewBox='0 0 100 100'><path fill-rule='evenodd' d='M50 2 A48 48 0 1 1 49.9 2 Z M50 14 L58 39 L84 39 L63 55 L71 80 L50 65 L29 80 L37 55 L16 39 L42 39 Z'/></svg>"
show svg_prism(ring, 60mm, 6mm, 0.6mm) |> paint("#c79a3a", 0.35, 0.9)
```

`threaded_rod(spec, length, left_hand?, starts?, sides?)`, `thread_bolt(spec, length, head?, head_height?, drive?, left_hand?)`
and `thread_nut(spec, height?, left_hand?)` cut real threads. Specs look like `"M12x1.75"`, `"1/4-20 UNC"` or `"ACME-1/2-10"`.
At most 400 turns.

```
let bolt = thread_bolt("M10x1.5", 25mm, "socket")
show bolt + (thread_nut("M10x1.5") |> move(0mm, 18mm, 0mm))
```
