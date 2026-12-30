//! All the errors of a script at once, each with its line, its text and a corrected line.

use std::collections::{HashMap, HashSet};
use std::fmt;

use crate::split::{statements, Statement};

/// The `--set` values, the folder where `use` looks for files, and how equal solids are shared.
pub type Given<'a> = (&'a [(String, String)], &'a std::path::Path, (crate::Share, bool, bool));

/// One thing wrong with a script.
#[derive(Debug, Clone, PartialEq)]
pub struct Diagnostic {
    pub line: usize,
    /// What is wrong and what was expected.
    pub problem: String,
    /// The line as written.
    pub text: String,
    /// A corrected line that was tried and gets past this error.
    pub fixed: Option<String>,
    /// The general form, when no fix could be proven.
    pub form: Option<String>,
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line == 0 {
            return write!(f, "{}", self.problem);
        }
        write!(f, "line {}: {}\n  is:  {}", self.line, self.problem, self.text.trim())?;
        if let Some(x) = &self.fixed {
            write!(f, "\n  try: {}", x.trim())?;
        } else if let Some(x) = &self.form {
            write!(f, "\n  form: {x}")?;
        }
        Ok(())
    }
}

/// Every built-in name with its values. A `?` marks one that may be left out.
pub const SIGNATURES: &[(&str, &str)] = &[
    ("box", "box(width, height, depth, segments?)"),
    ("cylinder", "cylinder(radius, height, sides?)"),
    ("cone", "cone(bottom_radius, top_radius, height, sides?)"),
    ("sphere", "sphere(radius, sides?)"),
    ("torus", "torus(radius, tube_radius, sides?, tube_sides?)"),
    ("tint_region", "shape |> tint_region(\"#color\", x0,y0,z0, x1,y1,z1, soft?)"),
    ("tint_height", "shape |> tint_height(\"#bottom\", \"#top\", y0, y1)"),
    ("tint_hollow", "shape |> tint_hollow(\"#color\", strength?, reach?)"),
    ("bake_from", "light |> bake_from(high, cage?)"),
    ("nothing", "nothing()"),
    ("grain", "shape |> grain(\"leather\", 20cm); kinds as in texture: fur cork scales knit skin bark cast_iron brushed_steel .."),
    ("finish", "shape |> finish(\"car_paint\", \"#color\"?, roughness?, metal?); also molded_plastic soft_plastic tire_rubber chassis_paint chrome polished_aluminum satin_aluminum cast_aluminum machined_steel seat_cloth velour headliner carpet"),
    ("weathered", "shape |> weathered(amount?)"),
    ("res", "shape |> res(texture_pixels)"),
    ("seamless", "shape |> seamless()"),
    ("wear", "shape |> wear(amount?, \"#color\"?)"),
    ("worn", "shape |> worn(amount?, \"#under\"?, touch: mask?, seed: n?)"),
    ("dirt", "shape |> dirt(amount?, \"#color\"?)"),
    ("grime", "shape |> grime(amount?, \"#color\"?)"),
    ("rust", "shape |> rust(amount?, \"#color\"?)"),
    ("wet", "shape |> wet(amount?)"),
    ("shade", "shape |> shade(amount?)"),
    ("lake", "shape |> lake(depth?, \"#color\"?)"),
    ("river", "shape |> river(depth?, \"#color\"?)"),
    ("puddle", "shape |> puddle(depth?, \"#color\"?)"),
    ("dust", "shape |> dust(amount?, \"#color\"?)"),
    ("text", "shape |> text(\"WORDS\", height, \"#color\"?, side?, right?, up?)"),
    ("decal", "shape |> decal(\"file.png\", width, side?, right?, up?)"),
    ("powder_coat", "shape |> powder_coat(\"#rrggbb\", roughness?)"),
    ("enamel_paint", "shape |> enamel_paint(\"#rrggbb\", roughness?)"),
    ("gauge_dial", "gauge_dial(diameter, value 0..1?, \"kPa\"?, full_scale?, \"LABEL\"?)"),
    ("warning_placard", "warning_placard(width, height, \"TITLE\"?, \"SUBTITLE\"?, \"#back\"?, \"#text\"?)"),
    ("decal_plate", "decal_plate(width, height, \"LINE|LINE\"?, \"#back\"?, \"#text\"?)"),
    ("relief_sticker", "relief_sticker(\"serial\" or \"badge\" or \"stencil\" or \"rubber\", width, height, \"LINE|LINE\"?, depth_mm: 2.2?, color: \"#rrggbb\"?)"),
    ("arch_building", "arch_building(\"machiya\" or \"storefront\" or \"warehouse\" or \"depot\" or \"office\" or \"townhouse\", width?, floors?, seed?, depth?)"),
    ("arch_block", "arch_block(buildings?, seed?)"),
    ("kawara_roof", "kawara_roof(width?, depth?, ridge_height?, eave_curve?)"),
    ("svg_prism", "svg_prism(\"svg or d or file.svg\", width, depth, bevel?)"),
    ("svg_relief", "svg_relief(\"svg or d or file.svg\", width, height, depth)"),
    ("threaded_rod", "threaded_rod(\"M12x1.75\", length, left_hand?, starts?, sides?)"),
    ("thread_bolt", "thread_bolt(\"M12x1.75\", length, \"hex\" or \"socket\" or \"flange\"?, head_height?, \"none\" or \"hex\" or \"torx\"?, left_hand?)"),
    ("thread_nut", "thread_nut(\"M12x1.75\", height?, left_hand?)"),
    ("noren_curtain", "noren_curtain(width?, drop?, panels?, seed?)"),
    ("chochin_lantern", "chochin_lantern(height?, radius?, ribbed 0 or 1?)"),
    ("wooden_bench", "wooden_bench(length?, seat_height?)"),
    ("guard_bollard", "guard_bollard(height?, \"#color\"?)"),
    ("potted_plant", "potted_plant(height?, seed?, \"terracotta\" or \"ceramic\" or \"timber\"?)"),
    ("branch_shrub", "branch_shrub(height?, spread?, seed?)"),
    ("text3d", "text3d(\"WORDS\", height, depth)"),
    ("dark_glass", "shape |> dark_glass(\"#color\"?)"),
    ("clear_glass", "shape |> clear_glass(\"#color\"?)"),
    ("neon", "shape |> neon(\"#color\", strength?)"),
    ("import", "import(\"file\", unit?, up?, rig?)"),
    ("terrain", "terrain(wide, high, deep, seed?, cells?, pad: [width, elevation, depth]?, x?, z?, falloff?, grass?, soil?)"),
    ("model", "model(\"file\"), a finished .glb or .rz placed whole"),
    ("height_grid", "height_grid(\"file.asc\", wide, high?, base?)"),
    ("worm_thread", "worm_thread(module, d, long, starts)"),
    ("prism", "prism(depth, edge, x,y,corner_radius, x,y,corner_radius, x,y,corner_radius, ...)"),
    ("hull", "hull(depth, edge, x,y,corner_radius, x,y,corner_radius, x,y,corner_radius, ...)"),
    ("lathe", "lathe(sides, r,y, r,y, ..., angle: 360deg)"),
    ("tube", "tube(radius, bend, x,y,z, x,y,z, ..., end: radius?)"),
    ("move", "shape |> move(x, y, z)"),
    ("rotate_x", "shape |> rotate_x(angle)"),
    ("rotate_y", "shape |> rotate_y(angle)"),
    ("rotate_z", "shape |> rotate_z(angle)"),
    ("scale", "shape |> scale(x, y?, z?)"),
    ("mirror", "shape |> mirror(\"x\")"),
    ("still", "shape |> still()"),
    ("bevel", "shape |> bevel(size, steps?)"),
    ("common", "shape |> common(other_shape)"),
    ("fuse", "shape |> fuse() or fuse(a, b, ...)"),
    ("cut", "shape |> cut(other_shape)"),
    ("paint", "shape |> paint(\"#rrggbb\", roughness?, metal?)"),
    ("lacquer", "shape |> lacquer(\"#rrggbb\", roughness?)"),
    ("glow", "shape |> glow(\"#rrggbb\", strength?)"),
    ("glass", "shape |> glass(\"#rrggbb\", see_through?, roughness?)"),
    ("texture_uv", "shape |> texture_uv(\"wood\", tile_length, \"#rrggbb\"?, \"#rrggbb\"?)"),
    ("texture", "shape |> texture(\"wood\", repeat_length?, \"#rrggbb\"?, \"#rrggbb\"?)"),
    ("scan", "shape |> scan(\"red_brick_04\", \"#rrggbb\"?, relief?)"),
    ("sin", "sin(angle)"),
    ("cos", "cos(angle)"),
    ("sqrt", "sqrt(number) or sqrt(area)"),
    ("hypot", "hypot(side, side, ...)"),
    ("rand", "rand(number)"),
    ("twist", "shape |> twist(angle / length)"),
    ("taper", "shape |> taper(per_length)"),
    ("wrap", "shape |> wrap(radius)"),
    ("lump", "shape |> lump(amount, size)"),
    ("max_edge", "max_edge 5cm on a line before the shapes, or shape |> wrap(1m) |> max_edge(5cm)"),
    ("max_triangles", "max_triangles 40000"),
    ("print", "print name = value  on its own line: shows it in the output of reze make"),
    ("refuse", "if bad then refuse(\"why, the limit is\", value?) else shape"),
    ("pow", "pow(number, power)"),
    ("len", "len(list)"),
    ("oval", "oval(width, height, squareness?)"),
    ("outline", "outline(bow, x,y,corner_radius, x,y,corner_radius, x,y,corner_radius, ...) or outline(bow, for i in 0..12: [x, y])"),
    ("half", "half(bow, x,y,corner_radius, x,y,corner_radius, ...)"),
    ("airfoil", "airfoil(\"2412\", chord)"),
    ("crease", "outline |> crease()"),
    ("skin", "skin(start_bulge or \"open\", end_bulge or \"open\", outline, outline, ...)"),
    ("wing", "wing(\"2412\", span, root_chord, tip_chord, sweep?, dihedral?, twist?, \"tip code\"?)"),
    ("cage", "cage(steps, \"0 1 2 3, ...\", \"sharp edges\", x,y,z, x,y,z, ...)"),
    ("panel", "panel(body, outline, gap, depth)"),
    ("opening", "opening(body, outline, gap, depth)"),
    ("shell", "shape |> shell(thickness)"),
    // modifiers and edit tools (docs/modifiers.md)
    ("ring", "shape |> ring(count, radius)"),
    ("grid", "shape |> grid(nx, ny, nz, spacing) or grid(nx, ny, nz, sx, sy, sz)"),
    ("scatter", "shape |> scatter(surface, count, seed?, smallest?, largest?, tilt?)"),
    ("bend_along", "shape |> bend_along(x,y,z, x,y,z, ...)"),
    ("smooth", "shape |> smooth(strength, times?)"),
    ("displace", "shape |> displace(amount, noise_size, seed?)"),
    ("lattice", "shape |> lattice(nx,ny,nz, i,j,k, dx,dy,dz, ...)"),
    ("shrinkwrap", "shape |> shrinkwrap(target, offset?)"),
    ("wrap_on", "detail |> wrap_on(body, side)"),
    ("decimate", "shape |> decimate(share_to_keep_or_triangle_count)"),
    ("remesh", "shape |> remesh(triangle_size)"),
    ("slice", "shape |> slice(\"+y\", at?) or slice(px,py,pz, nx,ny,nz)"),
    ("wireframe", "shape |> wireframe(thickness)"),
    ("tile_uv", "shape |> tile_uv(u, v, offset_u?, offset_v?)"),
    // creatures (docs/creatures.md)
    ("skeleton", "skeleton name on part { chain spine 4 = [x,y,z] [x,y,z] }"),
    ("chain", "chain(wire_diameter, length, over, x,y,z, ...)  or in a skeleton: chain name count? on parent? = points"),
    ("bone", "bone name on parent? = [x,y,z] [x,y,z]"),
    ("leg", "leg name on parent? = [hip] [knee] [ankle] [ball]? [toe]?"),
    ("both", "both leg name on parent = points (makes name_l and name_r)"),
    ("detail", "detail 1mm on a line before the shapes, or shape |> detail(1mm), or in a skeleton: detail 160"),
    ("morph", "morph name on part = warp_name(values)"),
    ("clip", "clip name(2s) { part 0s: 0deg, 2s: 90deg }  or  clip name on skeleton? 1s = walk() + .."),
    ("mocap", "clip name on skeleton? = mocap(\"walk.bvh\", clip: \"walk\"?, loop: true?, feet: true?, floor: 0m?, unit: 1?, up: \"y\"?)"),
    ("walk", "walk(stride: 45cm, lift:, bounce:, duty:, roll:, sway:, arms:, swing:, times:)"),
    ("trot", "trot(stride: 60cm, lift:, bounce:, duty:, times:)"),
    ("run", "run(stride: 1m, lift:, bounce:, duty:, times:)"),
    ("idle", "idle(bob: 1cm, sway: 2deg, times:)"),
    ("swim", "swim(spine_chain, swing:, waves:, follow:, up:, times:)"),
    ("flap", "flap(wing_chain, swing:, rest:, twist:, lag:, bob:, times:)"),
    ("sway", "sway(chain, side:, up:, lag:, shift:, times:)"),
    ("look", "look(chain, left:, up:, roll:, hold:, times:, start:, stop:, fade:, ease:, over:)"),
    ("bend", "bend(chain, left: 60deg, up:, lag:, times:, start:, stop:)"),
    ("turn", "turn(spine_chain, left: 90deg, lag:, steps:, start:, stop:, ease:)  in clip name 1s once = .."),
    ("start", "start(spine_chain, left: 80deg, bend:, coil:, lag:, dash: 30cm, stop:)  in clip name 1s once = .."),
    ("reach", "reach(chain, to: [x,y,z], by: [x,y,z], pole: [x,y,z], soft:, start:, stop:, fade:)"),
    ("hold", "hold(leg_or_arm, to: [x,y,z], along: [x,y,z], left:, up:, roll:, pole: [x,y,z], arc: [x,y,z], grip: [x,y,z], start:, stop:, fade:, body: 1)  to, pole, left, up, roll may use the time t"),
    ("drive", "drive(chain, left: 20deg*sin(t*360deg), up:, roll:)"),
    ("pose", "pose(bone, at: 0.8s, left:, up:, roll:, ease:)  or  pose(root, at: 0.8s, y: -20cm, up: 40deg)"),
    ("plant", "plant()  keeps all feet where they stand while pose(..) moves the body"),
    ("play", "play(clip_name, only: chain, times:, start:, stop:, fade:)"),
    ("key", "key(morph_name, from:, to:, times:)  or in an @ line: key(seconds, [x, y, z]) or key(seconds, [axis x, y, z], angle)"),
    ("warp", "warp name(k) = [x, y + k*z, z]"),
    ("weight_paint", "shape |> weight_paint(\"bone\", weight, where?, mode: \"set\"?, falloff?)"),
    ("weight_smooth", "shape |> weight_smooth(iters?, strength?, bone: \"name\"?, kernel: \"cotangent\"?)"),
    ("weight_limit", "shape |> weight_limit(max_influences?, min_weight?)"),
    ("weight_mirror", "shape |> weight_mirror(side_pairs?, from: \"left\"?)"),
    ("face_shape", "shape |> face_shape(\"smile\" | \"frown\" | \"blink\" | \"jaw_open\" | \"puff\", strength?, name?)"),
    ("blendshape", "shape |> blendshape(\"name\", deformed_shape)"),
    // paint in words (docs/paint.md)
    ("coat", "shape |> coat(mask, paint(\"#rrggbb\", roughness?), depth: 0mm?)"),
    ("ramp", "ramp(\"up\", from, to)"),
    ("near", "near(shape, reach), near(point, point, ..., reach)  or  near(\"edges\", reach)"),
    ("curved", "curved(radius)"),
    ("noise", "noise(size, share?, soft: 0.3?, seed: 1?)"),
    ("stripe", "stripe(width, \"up\", height, soft: 0mm?)  or  stripe(width, point, point, ...)"),
    ("scratch", "scratch(width, point, point, ...)"),
    ("streaks", "streaks(bolts, length, width?)  or  streaks(point, point, ..., length, width?)"),
    ("spots", "spots(size, gap, where_mask?, least: size?)"),
    ("chips", "chips(size, where_mask?, seed: 1?)"),
    ("letters", "letters(\"WORDS\", height, point, \"facing\"?)"),
    ("stencil", "stencil(\"WORDS\", height, point, \"facing\"?)"),
    // measuring, placing, names, lights (docs/scene.md)
    ("width", "width(shape)"),
    ("height", "height(shape)"),
    ("depth", "depth(shape)"),
    ("size", "size(shape)"),
    ("center", "center(shape)"),
    ("min_x", "min_x(shape)"),
    ("min_y", "min_y(shape)"),
    ("min_z", "min_z(shape)"),
    ("max_x", "max_x(shape)"),
    ("max_y", "max_y(shape)"),
    ("max_z", "max_z(shape)"),
    ("spot", "spot(shape, share_x, share_y, share_z)"),
    ("on", "on(shape, \"down\", from: point?)"),
    ("nearest", "nearest(shape, point_or_shape)"),
    ("distance", "distance(a, b)"),
    ("touches", "touches(a, b)"),
    ("x", "x(point)"),
    ("y", "y(point)"),
    ("z", "z(point)"),
    ("length", "length(point)  or  length(line)"),
    ("route", "route([0m,4m,0m], [0m,4m,10m], [8m,6m,30m, 45deg], ...)  a smooth line that can lean"),
    ("rail", "rail(line, radius, x: 0m?, y: 0m?, from: 0m?, to: 9m?)"),
    ("sweep", "sweep(line, [[-5cm,0cm], [5cm,0cm], [0cm,8cm]], from: 0m?, to: 9m?)"),
    ("ride", "shape |> ride(line, distance, base: 2m?)"),
    ("point_on", "point_on(line, distance, x: 0m?, y: 0m?)"),
    ("coast", "coast(line, from, lift: [from, to, speed]?, brake: [from, to, speed]?, start: 0m?, train: 0m?)  how a train rolls"),
    ("coast_at", "coast_at(trip, t)  how far the train is after t seconds"),
    ("coast_speed", "coast_speed(trip, t)"),
    ("coast_time", "coast_time(trip)  seconds"),
    ("mid", "mid(point, point)  or  mid(outline, outline, share)"),
    ("min", "min(a, b, ...)"),
    ("max", "max(a, b, ...)"),
    ("abs", "abs(number)"),
    ("floor", "floor(number)"),
    ("round", "round(number)"),
    ("atan", "atan(number)"),
    ("place", "place(part, on: shape, at: point?, facing: \"front\"?, gap: 0mm?, turn: 0deg?, by: \"bottom\"?)"),
    ("mount", "mount(part, \"back\")"),
    ("rest_on", "part |> rest_on(ground, gap: 0m?)"),
    ("slide", "part |> slide(\"back\", to: shape, gap: 0m?)"),
    ("align", "align(part, other, \"left top\", inset: 0m?)"),
    ("stack", "stack(a, b, c, toward: \"up\"?, gap: 0m?)"),
    ("aim", "aim(part, from_point, to_point)  or in a clip: aim(chain, at: [x,y,z], limit: 60deg)"),
    ("name", "name(shape, \"wheel\", number?)"),
    ("change", "shape |> change(\"wheel_*\", step, step)  or a line: change \"wheel_*\" |> step"),
    ("pick", "pick(shape, \"wheel_*\")"),
    ("without", "without(shape, \"wheel_*\")"),
    ("use", "use \"table.rz\" (size: 2m) as big  or  use \"parts\""),
    ("coil", "coil(radius, wire_radius, height, turns, sides?, strands?)"),
    ("strand", "strand(radius, from_point, to_point, sag: 10cm?)"),
    ("bulb", "bulb(\"#ffd9a0\", lumens, range: 6m?)"),
    ("spot_light", "spot_light(\"#ffffff\", lumens, angle?, from: point, to: point)"),
    ("sun", "sun(\"#fff4e0\", lux, from: point, to: point)"),
    ("camera", "camera(from: point, to: point, angle: 40deg?, name: \"front\"?)"),
    ("cloth", "cloth(width, depth, spacing?)"),
    ("drape", "cloth |> drape(over, seconds, \"canvas\"?, thickness?, x,y,z, ...)"),
    ("flag", "flag(width, height, seconds, wind?, \"silk\"?, \"clip\"?)"),
    ("rope", "rope(radius, length, over, x,y,z, x,y,z, ...)"),
    ("cable", "cable(radius, length, over, x,y,z, x,y,z, ...)"),
    ("swing", "swing(radius, length, seconds, wind, \"clip\", x,y,z, x,y,z)"),
    ("drop", "parts |> drop(onto, seconds?, \"clip\"?)"),
    ("along", "shape |> along(count_or_spacing, body?, x,y,z, x,y,z, ...)"),
    ("gears", "drive b = gears(a, teeth_of_a, teeth_of_b)"),
    ("belt", "drive b = belt(a, radius_of_a, radius_of_b)"),
    ("rack", "drive bar = rack(pinion, pinion_radius)"),
    ("roll", "drive wheel = roll(car, wheel_radius)"),
    ("ackermann", "drive knuckle = ackermann(steer, wheelbase, side)"),
    ("remap", "remap(value, from, to, new_from, new_to)"),
    ("clamp", "clamp(value, low, high)"),
    ("asin", "asin(number)"),
    ("acos", "acos(number)"),
    ("atan2", "atan2(up, across)"),
    ("blend", "blend(radius, triangle?, flat_triangle?) { ball(..) limb(..) ... }"),
    ("ball", "ball(radius) or ball(rx, ry, rz)"),
    ("limb", "limb(x,y,z,radius, x,y,z,radius, ...)"),
    ("fin", "fin(thickness, corner_radius, x,y,z, x,y,z, x,y,z, ...)"),
    ("block", "block(width, height, depth, corner_radius)"),
    ("melt", "shape |> melt(radius)"),
    ("carve", "shape |> carve(rim_radius?)"),
    ("dye", "in a blend: shape |> dye(\"#rrggbb\", fade_width?)"),
    ("tint", "shape |> tint(\"#rrggbb\")"),
    ("press", "press(depth, width, x,y,z, ...)"),
    ("raise", "raise(height, width, x,y,z, ...)"),
    ("pinch", "pinch(height, width, x,y,z, ...)"),
    ("crease_line", "crease_line(depth, width, x,y,z, ...)"),
    ("wrinkle", "wrinkle(depth, width, folds, x,y,z, ...)"),
    ("rock", "rock(size, seed?, roughness?, triangle?)"),
    ("tree", "tree(\"broadleaf\", height, seed?, triangles?, \"#bark\"?, \"#leaf\"?)"),
    ("grass", "grass(width, depth, blade_height, seed?, blades?, \"#color\"?)"),
    ("fern", "fern(size, seed?, fronds?, \"#color\"?)"),
    ("facing", "facing(\"+y\", 30deg), facing(x,y,z, 30deg)  or  facing(point_from_on)"),
    ("in_box", "in_box(x0,y0,z0, x1,y1,z1)"),
    ("in_ball", "in_ball(x,y,z, radius)"),
    ("within", "within(shape)"),
    ("sharp", "sharp(smallest angle, largest angle), or on a part of a blend: |> sharp()"),
    ("ridge", "ridge()"),
    ("groove", "groove()"),
    ("open", "open()"),
    ("all", "all()"),
    ("picked", "picked()"),
    ("made", "made()"),
    ("longer", "longer(length)"),
    ("shorter", "shorter(length)"),
    ("bigger", "bigger(area), as in bigger(20cm*20cm)"),
    ("marked", "marked(\"name\")"),
    ("painted", "painted(\"#rrggbb\") or painted(\"brick\")"),
    ("most", "most(\"+x\", rule)"),
    ("highest", "highest(rule)"),
    ("lowest", "lowest(rule)"),
    ("largest", "largest(rule, how many)"),
    ("flat", "flat(rule, angle)"),
    ("connected", "connected(rule)"),
    ("border", "border(rule)"),
    ("between", "between(rule, rule)"),
    ("loop", "loop(rule)"),
    ("grow", "grow(rule, times)"),
    ("shrink", "shrink(rule, times)"),
    ("faces", "shape |> faces(rule), faces(\"+y\", angle) or faces(x0,y0,z0, x1,y1,z1)"),
    ("edges", "shape |> edges(rule)"),
    ("points", "shape |> points(rule)"),
    ("mark", "shape |> mark(\"name\")"),
    ("unseen", "shape |> faces(\"-z\") |> unseen()"),
    ("push", "shape |> push(distance)"),
    ("inset", "shape |> inset(width)"),
    ("inset_each", "shape |> inset_each(width)"),
    ("extrude", "shape |> extrude(distance), extrude(distance, end size) or extrude(distance, taper angle)"),
    ("extrude_each", "shape |> extrude_each(distance, end size or taper angle)"),
    ("extrude_to", "shape |> extrude_to(x,y,z, end size or taper angle)"),
    ("bevel_edges", "shape |> bevel_edges(width, steps)"),
    ("bridge", "shape |> bridge()"),
    ("knife", "shape |> knife(\"+y\", height) or knife(px,py,pz, nx,ny,nz)"),
    ("stamp", "shape |> stamp(x,y,z, x,y,z, x,y,z, ...)"),
    ("stamp_rect", "shape |> stamp_rect(x,y,z, width, height, corner radius)"),
    ("stamp_grid", "shape |> stamp_grid(columns, rows, x,y,z, width, height, step across, step up, corner radius)"),
    ("stamp_circle", "shape |> stamp_circle(x,y,z, radius, sides)"),
    ("loop_cut", "shape |> loop_cut(how many), loop_cut(share 0..1) or loop_cut(distance)"),
    ("divide", "shape |> divide(size)"),
    ("dissolve", "shape |> dissolve()"),
    ("delete", "shape |> delete()"),
    ("only", "shape |> only() or only(thickness)"),
    ("fill", "shape |> fill()"),
    ("move_sel", "shape |> move_sel(x,y,z, soft reach)"),
    ("scale_sel", "shape |> scale_sel(s, soft reach) or scale_sel(x,y,z, soft reach)"),
    ("turn_sel", "shape |> turn_sel(\"y\", angle, soft reach)"),
    ("flatten", "shape |> flatten(), flatten(\"+y\") or flatten(\"+y\", height); on a part of a blend: flatten(\"x\", factor)"),
    ("paint_sel", "shape |> paint_sel(\"#rrggbb\", rough, metal)"),
    ("lacquer_sel", "shape |> lacquer_sel(\"#rrggbb\", rough)"),
    ("glow_sel", "shape |> glow_sel(\"#rrggbb\", strength)"),
    ("glass_sel", "shape |> glass_sel(\"#rrggbb\", see-through, rough)"),
    ("texture_sel", "shape |> texture_sel(kind, repeat length, \"#color1\", \"#color2\")"),
    ("weld", "shape |> weld(distance)"),
    ("close_holes", "shape |> close_holes() or close_holes(longest way around)"),
    ("remove_inner", "shape |> remove_inner()"),
    ("fix_facing", "shape |> fix_facing()"),
    ("drop_slivers", "shape |> drop_slivers()"),
    ("repair", "shape |> repair(weld distance)"),
    ("every", "every(rule, n)"),
    ("some_of", "some_of(rule, share 0..1, seed)"),
    ("sided", "sided(number of sides)"),
    ("edge_ring", "edge_ring(rule)"),
    ("edge_path", "edge_path(rule, rule)"),
    ("knife_path", "shape |> knife_path(x,y,z, x,y,z, ...)"),
    ("crease_edges", "shape |> crease_edges(sharpness 0..1)"),
    ("subdivide", "shape |> subdivide(times)"),
    ("symmetrize", "shape |> symmetrize(\"+x\", where the middle is)"),
    ("spin_sel", "shape |> spin_sel(x,y,z, \"y\", angle, steps, rise)"),
    ("extrude_along", "shape |> extrude_along(x,y,z, x,y,z, ..., end size)"),
    ("round_sel", "shape |> round_sel() or round_sel(radius)"),
    ("poke", "shape |> poke(height)"),
    ("collapse", "shape |> collapse()"),
    ("smooth_sel", "shape |> smooth_sel(strength 0..1, times)"),
];

/// The head of the built-in part called `name`, when `use "parts"` would bring it.
fn part_named(name: &str) -> Option<String> {
    crate::library().lines().find_map(|l| {
        let l = l.trim_start();
        l.strip_prefix(name)?.starts_with('(').then(|| l.to_string())
    })
}

const TEXTURES: [&str; 18] = [
    "wood", "planks", "brick", "stone", "concrete", "checker", "plaster", "roof_tile", "metal",
    "tread", "weathered_paint", "diamond_plate", "woven_fabric", "anodized_titanium",
    "perforated_heat_shield", "interior_upholstery", "cast_bronze_patina", "machined_rim",
];

/// Edits needed to turn `a` into `b`; two swapped letters count once.
fn distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for i in 0..=a.len() {
        for j in 0..=b.len() {
            d[i][j] = if i == 0 || j == 0 {
                i + j
            } else {
                let differ = (a[i - 1] != b[j - 1]) as usize;
                let mut best =
                    (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + differ);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    best = best.min(d[i - 2][j - 2] + 1);
                }
                best
            };
        }
    }
    d[a.len()][b.len()]
}

/// The candidate most like `name`, if any is close enough to be a likely slip.
pub fn closest<'a>(name: &str, candidates: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let limit = 1 + name.len() / 4;
    let low = name.to_lowercase();
    candidates
        .filter(|c| !c.is_empty() && *c != name)
        .map(|c| {
            let longer = c.starts_with(&low) || low.starts_with(c);
            let d = distance(&low, &c.to_lowercase());
            let d = if longer && c.len() > 2 && low.len() > 2 { d.min(limit) } else { d };
            // between equally near names, the one of the same length is likelier
            (d, c.len().abs_diff(name.len()), c)
        })
        .filter(|(d, _, _)| *d <= limit)
        .min()
        .map(|(_, _, c)| c)
}

/// (start, end) of each word, number, text or symbol of one line, comments left out.
fn pieces(line: &str) -> Vec<(usize, usize)> {
    let b = line.as_bytes();
    let (mut i, mut out) = (0, Vec::new());
    while i < b.len() {
        let start = i;
        if b[i] == b'#' {
            break;
        } else if b[i] == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                i += 1;
            }
            i = (i + 1).min(b.len());
        } else if b[i].is_ascii_alphanumeric() || b[i] == b'_' {
            while i < b.len()
                && (b[i].is_ascii_alphanumeric()
                    || b[i] == b'_'
                    || (b[i] == b'.'
                        && b[start].is_ascii_digit()
                        && b.get(i + 1).is_some_and(u8::is_ascii_digit)))
            {
                i += 1;
            }
        } else if b[i].is_ascii_whitespace() {
            i += 1;
            continue;
        } else {
            i += 1;
            while i < b.len() && !line.is_char_boundary(i) {
                i += 1;
            }
            if i < b.len()
                && line.is_char_boundary(i + 1)
                && matches!(&b[start..=i], b"|>" | b".." | b"==" | b"<=" | b">=")
            {
                i += 1;
            }
        }
        out.push((start, i));
    }
    out
}

fn with(line: &str, from: usize, to: usize, new: &str) -> String {
    format!("{}{new}{}", &line[..from], &line[to..])
}

/// Where the first two values of each `call(` on the line stand.
fn two_values(line: &str, toks: &[(usize, usize)], call: &str) -> Vec<((usize, usize), (usize, usize))> {
    let text = |t: &(usize, usize)| &line[t.0..t.1];
    let mut out = Vec::new();
    for n in 0..toks.len().saturating_sub(1) {
        if text(&toks[n]) != call || text(&toks[n + 1]) != "(" {
            continue;
        }
        let (mut deep, mut from, mut values) = (0, toks[n + 1].1, Vec::new());
        for t in &toks[n + 2..] {
            match text(t) {
                "," | ")" if deep == 0 => {
                    let lead = line[from..t.0].len() - line[from..t.0].trim_start().len();
                    values.push((from + lead, t.0));
                    from = t.1;
                    if values.len() == 2 || text(t) == ")" {
                        break;
                    }
                }
                "(" | "[" => deep += 1,
                ")" | "]" => deep -= 1,
                _ => {}
            }
        }
        if let [a, b] = values[..] {
            out.push((a, b));
        }
    }
    out
}

fn quoted(problem: &str) -> Option<&str> {
    // "don't" has an apostrophe of its own, so names are read from the end there
    if problem.starts_with("I don't") {
        problem.rsplit('\'').nth(1)
    } else {
        problem.split('\'').nth(1)
    }
}

fn is_number(w: &str) -> bool {
    w.starts_with(|c: char| c.is_ascii_digit())
}

/// True when a sum goes on after a `|>` step: `a |> f() - b`, on a line of its own or inside ( ).
fn sum_after_pipe(problem: &str, line: &str) -> bool {
    let inside = ["expected ')' but found ", "missing ',' or ')' before "];
    line.contains("|>")
        && (problem.starts_with("a line starts with")
            || inside.iter().any(|w| {
                problem.split_once(w).is_some_and(|(_, found)| ["'+'", "'-'"].iter().any(|s| found.starts_with(s)))
            }))
}

/// Puts ( ) round each piped term of a sum: `a |> f() + b` becomes `(a |> f()) + b`. One answer
/// for the line itself, then one for what stands inside each of its own brackets.
fn parenthesized(line: &str) -> Vec<String> {
    let toks = pieces(line);
    let text = |i: usize| &line[toks[i].0..toks[i].1];
    let first = (0..toks.len()).find(|&i| text(i) == "=").map_or_else(
        || (!toks.is_empty() && text(0) == "show") as usize,
        |i| i + 1,
    );
    let inside = (0..toks.len()).filter(|&i| text(i) == "(").map(|i| i + 1);
    let from = std::iter::once(first).chain(inside);
    from.filter_map(|first| {
        let (mut depth, mut from, mut terms) = (0i32, first, Vec::new());
        let mut end = toks.len();
        for i in first..toks.len() {
            match text(i) {
                "(" | "{" | "[" => depth += 1,
                ")" | "}" | "]" if depth == 0 => {
                    end = i;
                    break;
                }
                ")" | "}" | "]" => depth -= 1,
                "+" | "-" | "," if depth == 0 => {
                    terms.push((from, i));
                    from = i + 1;
                }
                _ => {}
            }
        }
        terms.push((from, end));
        // one term alone is no sum
        if terms.len() < 2 {
            return None;
        }
        let mut out = line.to_string();
        for &(a, b) in terms.iter().rev().filter(|&&(a, b)| (a..b).any(|i| text(i) == "|>")) {
            out.insert(toks[b - 1].1, ')');
            out.insert(toks[a].0, '(');
        }
        (out != line).then_some(out)
    })
    .collect()
}

/// `scale` takes factors. Given lengths, the sizes were meant, so each becomes that length over the
/// shape's own width, height or depth; one length alone goes by the width and scales the whole shape.
fn scale_to_size(line: &str, toks: &[(usize, usize)]) -> Option<String> {
    let text = |i: usize| &line[toks[i].0..toks[i].1];
    let n = (0..toks.len().saturating_sub(1)).find(|&i| text(i) == "scale" && text(i + 1) == "(")?;
    let (mut deep, mut from, mut values) = (0, toks[n + 1].1, Vec::new());
    for i in n + 2..toks.len() {
        match text(i) {
            "," | ")" if deep == 0 => {
                let lead = line[from..toks[i].0].len() - line[from..toks[i].0].trim_start().len();
                values.push((from + lead, toks[i].0));
                from = toks[i].1;
                if text(i) == ")" {
                    break;
                }
            }
            "(" | "[" => deep += 1,
            ")" | "]" => deep -= 1,
            _ => {}
        }
    }
    // the shape is either the first value or what is piped in
    let shape = if n > 0 && text(n - 1) == "|>" {
        let first = (0..n - 1).find(|&i| text(i) == "=").map_or((text(0) == "show") as usize, |i| i + 1);
        &line[toks[first].0..toks[n - 2].1]
    } else if values.is_empty() {
        return None;
    } else {
        let (a, b) = values.remove(0);
        line[a..b].trim_end()
    };
    let mut out = line.to_string();
    for (&(a, b), side) in values.iter().zip(["width", "height", "depth"]).rev() {
        let value = line[a..b].trim_end();
        let lengths = pieces(value).iter().any(|t| is_length(&value[t.0..t.1]));
        if lengths {
            let plain = pieces(value).iter().all(|t| !["+", "-"].contains(&&value[t.0..t.1]));
            let value = if plain { value.to_string() } else { format!("({value})") };
            out.replace_range(a..a + line[a..b].trim_end().len(), &format!("{value}/{side}({shape})"));
        }
    }
    (out != line).then_some(out)
}

fn is_length(w: &str) -> bool {
    is_number(w) && ["mm", "cm", "m", "in"].contains(&w.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.'))
}

/// The call a message is about, when it stands on the line: `box: value 2 ..`, `texture takes ..`.
fn blamed<'a>(problem: &'a str, line: &str) -> Option<&'a str> {
    let end = problem.find(|c: char| !c.is_ascii_alphanumeric() && c != '_')?;
    let (name, rest) = problem.split_at(end);
    let about = [": ", " takes ", " needs ", " has no ", " bends "].iter().any(|w| rest.starts_with(w));
    (about && !calls(line, &pieces(line), name).is_empty()).then_some(name)
}

/// Where the calls of `name` stand on the line: the name's piece, and where its brackets begin and end.
fn calls(line: &str, toks: &[(usize, usize)], name: &str) -> Vec<(usize, usize, usize)> {
    let word = |i: usize| toks.get(i).map_or("", |t| &line[t.0..t.1]);
    let mut out = Vec::new();
    for i in (0..toks.len()).filter(|&i| word(i) == name) {
        if word(i + 1) != "(" {
            if i > 0 && word(i - 1) == "|>" {
                out.push((i, toks[i].1, toks[i].1));
            }
            continue;
        }
        let mut deep = 0;
        let end = (i + 1..toks.len()).find(|&k| {
            deep += match word(k) {
                "(" => 1,
                ")" => -1,
                _ => 0,
            };
            deep == 0
        });
        out.push((i, toks[i + 1].1, end.map_or(line.len(), |k| toks[k].0)));
    }
    out
}

/// The message with values counted as they were written: what is piped in with `|>` is a call's
/// first value, but the writer put it before the call.
fn as_written(problem: &str, line: &str) -> String {
    let toks = pieces(line);
    let Some(name) = blamed(problem, line) else { return problem.into() };
    let piped = calls(line, &toks, name).iter().all(|c| c.0 > 0 && line[..toks[c.0].0].trim_end().ends_with("|>"));
    if !piped {
        return problem.into();
    }
    let rest = &problem[name.len()..];
    if let Some((n, what)) = rest.strip_prefix(": value ").and_then(|r| r.split_once(' ')) {
        return match n.parse::<usize>() {
            Ok(1) => format!("{name}: what stands before |> {what}"),
            Ok(n) if n > 1 => format!("{name}: value {} {what}", n - 1),
            _ => problem.into(),
        };
    }
    let counts = || {
        let (want, got) = rest.strip_prefix(" takes ")?.split_once(" values, got ")?;
        let digits = got.find(|c: char| !c.is_ascii_digit()).unwrap_or(got.len());
        let less = |n: &str| n.parse::<usize>().ok()?.checked_sub(1);
        let want: Vec<String> = want.split(" to ").map(|n| less(n).map(|n| n.to_string())).collect::<Option<_>>()?;
        let s = if want == ["1"] { "" } else { "s" };
        Some(format!("{name} takes {} value{s} after the shape, got {}{}", want.join(" to "), less(&got[..digits])?, &got[digits..]))
    };
    counts().unwrap_or_else(|| problem.into())
}

/// Lines worth trying instead of `line`, likeliest first.
fn candidates(line: &str, problem: &str, names: &[String]) -> (Vec<String>, Vec<String>) {
    let toks = pieces(line);
    let text = |t: &(usize, usize)| &line[t.0..t.1];
    let code_end = toks.last().map_or(0, |t| t.1);
    let mut out = Vec::new();
    let mut whole = None;
    let rename = |out: &mut Vec<String>, bad: &str, good: &str| {
        if let Some(t) = toks.iter().find(|t| text(t) == bad) {
            out.push(with(line, t.0, t.1, good));
        }
    };
    if problem.starts_with("I don't know the name") || problem.starts_with("I don't know how to") {
        if let Some(bad) = quoted(problem) {
            if let Some((good, _)) = crate::foreign::here(bad) {
                if SIGNATURES.iter().any(|s| s.0 == good) {
                    rename(&mut out, bad, good);
                }
                // the other tool's values rarely fit ours, so it has to build to be offered
                return (Vec::new(), out);
            }
            let builtin = SIGNATURES.iter().map(|s| s.0);
            let mine = names.iter().map(String::as_str);
            let call = problem.contains("how to");
            let known: Vec<&str> =
                if call { builtin.chain(mine).collect() } else { mine.collect() };
            if let Some(good) = closest(bad, known.into_iter()) {
                rename(&mut out, bad, good);
            }
        }
    }
    if problem.starts_with("unknown unit") {
        if let Some(bad) = quoted(problem) {
            let good = match bad.to_lowercase().as_str() {
                u if u.starts_with("mil") => "mm",
                u if u.starts_with("cen") => "cm",
                u if u.starts_with('d') => "deg",
                u if u.starts_with('r') => "rad",
                u if u.starts_with('i') => "in",
                _ => "m",
            };
            if let Some(t) = toks.iter().find(|t| is_number(text(t)) && text(t).ends_with(bad)) {
                out.push(with(line, t.1 - bad.len(), t.1, good));
            }
        }
    }
    if problem.contains("a color should look like") {
        for t in toks.iter().filter(|t| text(t).starts_with('"')) {
            let hex: String = text(t).chars().filter(char::is_ascii_hexdigit).collect();
            let hex = match hex.len() {
                3 => hex.chars().flat_map(|c| [c, c]).collect(),
                6 => hex,
                8 => hex[..6].to_string(),
                _ => continue,
            };
            out.push(with(line, t.0, t.1, &format!("\"#{hex}\"")));
        }
    }
    if problem.contains("texture: I don't have") {
        if let Some(bad) = problem.split('"').nth(1) {
            if let Some(good) = closest(bad, TEXTURES.into_iter()) {
                rename(&mut out, &format!("\"{bad}\""), &format!("\"{good}\""));
            }
        }
    }
    if problem.starts_with("scale:") && problem.contains("a plain number, not a length") {
        out.extend(scale_to_size(line, &toks));
    }
    // units: add the one that is asked for to bare numbers
    // what is asked for stands before ", not": a unit that is one too many is not answered by adding more
    let asked = problem.split(", not ").next().unwrap_or(problem);
    // nobody means a bevel of 3 m
    let small = matches!(blamed(problem, line), Some("bevel" | "shell"));
    let unit = if asked.contains("an angle") { "deg" } else if small { "mm" } else { "m" };
    if asked.contains("a length") || asked.contains("an angle") || problem.contains("need three")
    {
        // how often a loop runs (`0..4`, up to its colon) never has a unit
        let counts = |t: &(usize, usize)| {
            let (before, after) = (&line[..t.0], line[t.1..].trim_start());
            after.starts_with("..") || before.rfind("..").is_some_and(|at| !before[at..].contains(':'))
        };
        // nor does one a loop counter is added to or taken from: `161 - i`
        let word = |i: usize| toks.get(i).map_or("", text);
        let counter = |i: usize| (1..toks.len()).any(|k| word(k - 1) == "for" && word(k) == word(i));
        let (sum, times) = (["+", "-"], ["*", "/"]);
        let steps = |i: usize| {
            sum.contains(&word(i + 1)) && counter(i + 2) && !times.contains(&word(i + 3))
                || i > 1 && sum.contains(&word(i - 1)) && counter(i - 2) && (i < 3 || !times.contains(&word(i - 3)))
        };
        // only the call the message is about: a unit in another one just moves the fault
        let within = blamed(problem, line).map(|name| calls(line, &toks, name));
        let inside = |t: &(usize, usize)| within.as_ref().is_none_or(|all| all.iter().any(|c| c.1 <= t.0 && t.1 <= c.2));
        let bare: Vec<&(usize, usize)> = toks
            .iter()
            .enumerate()
            .filter(|(i, _)| !steps(*i))
            .map(|(_, t)| t)
            .filter(|t| {
                let w = text(t);
                !counts(t) && is_number(w) && !w.ends_with(|c: char| c.is_ascii_alphabetic()) && w != "0"
            })
            .collect();
        let mine: Vec<_> = bare.iter().filter(|t| inside(t)).collect();
        for t in &mine {
            out.push(with(line, t.1, t.1, unit));
        }
        let every = |of: &[&&(usize, usize)]| {
            of.iter().rev().fold(line.to_string(), |mut l, t| {
                l.insert_str(t.1, unit);
                l
            })
        };
        out.extend((2..=mine.len()).map(|n| every(&mine[..n])));
        // every call of the line lacks its units: an answer only when that mends it all
        whole = (mine.len() < bare.len()).then(|| every(&bare.iter().collect::<Vec<_>>()));
    }
    let mut sound = std::mem::take(&mut out);
    out.extend(whole);
    sound.splice(0..0, as_function(line, problem));
    if problem.starts_with("a line starts with") {
        // `show SHAPE as NAME` is how others name a part
        let named = line.trim().strip_prefix("show ").and_then(|r| r.rsplit_once(" as "));
        if let Some((shape, name)) = named.filter(|n| pieces(n.1).len() == 1) {
            out.push(format!("part {} = {}", name.trim(), shape.trim()));
        }
    }
    if sum_after_pipe(problem, line) {
        out.extend(parenthesized(line));
    }
    // punctuation: one missing mark between any two pieces, or some at the end
    if problem.contains("expect") || problem.contains("missing") {
        const MARKS: [&str; 10] = ["(", ")", "=", ",", ":", "}", "]", "..", "{", "["];
        let asked = quoted(problem).filter(|w| MARKS.contains(w));
        let marks: Vec<&str> =
            asked.into_iter().chain([",", ")", "=", "(", "}", "]", ":"]).collect();
        if problem.contains("')'") {
            for t in toks.iter().filter(|t| text(t) == "|>") {
                out.push(with(line, t.0, t.0, ") "));
            }
        }
        for m in marks {
            out.push(with(line, code_end, code_end, m));
            for t in toks.iter().skip(1) {
                out.push(with(line, t.0, t.0, &format!("{m} ")));
            }
        }
        for n in [2, 3] {
            out.push(with(line, code_end, code_end, &")".repeat(n)));
        }
        // or one mark too many
        for t in toks
            .iter()
            .filter(|t| [",", ")", "(", "=", "}", "+", "-", "*", "|>"].contains(&text(t)))
        {
            out.push(with(line, t.0, t.1, ""));
        }
    }
    if problem.contains("never closes") {
        let at = line.rfind([')', ',']).unwrap_or(line.len());
        out.push(with(line, at, at, "\""));
        out.push(format!("{line}\""));
    }
    let too_tight = problem.contains("bend must be larger");
    if too_tight || problem.contains("under half the depth") {
        let call = problem.split(':').next().unwrap_or_default();
        for (first, second) in two_values(line, &toks, call) {
            let one = line[first.0..first.1].trim();
            let plain = pieces(one).iter().all(|t| !["+", "-"].contains(&&one[t.0..t.1]));
            let new = match (too_tight, plain) {
                (false, _) => "0m".to_string(),
                (true, true) => format!("{one}*1.5"),
                (true, false) => format!("({one})*1.5"),
            };
            sound.push(with(line, second.0, second.1, &new));
        }
    }
    // the line as it stands is no suggestion
    sound.retain(|c| c.trim() != line.trim());
    out.retain(|c| c.trim() != line.trim());
    (sound, out)
}

/// The line number an error starts with, and the message after it.
fn located(error: &str) -> Option<(usize, &str)> {
    let rest = error.strip_prefix("line ")?;
    let (n, msg) = rest.split_once(": ")?;
    Some((n.parse().ok()?, msg))
}

/// The byte where line `line` (from 1) starts.
fn line_start(source: &str, line: usize) -> usize {
    source.split_inclusive('\n').take(line.saturating_sub(1)).map(str::len).sum()
}

fn blank(source: &str, from: usize, to: usize) -> String {
    let gap: String =
        source[from..to].chars().map(|c| if c == '\n' { '\n' } else { ' ' }).collect();
    with(source, from, to, &gap)
}

/// `let brass = paint(..)` and `let arm(x) = ..` are functions written with `let`.
fn as_function(line: &str, problem: &str) -> Option<String> {
    let (left, right) = line.split_once('=')?;
    let name = left.trim().strip_prefix("let ")?.trim();
    if name.ends_with(')') && name.contains('(') {
        return Some(line.replacen("let ", "fn ", 1));
    }
    let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_');
    (plain && problem.contains("value 1 should be a shape"))
        .then(|| format!("fn {name}(s) = s |> {}", right.trim()))
}

/// Names a fix may use: everything defined anywhere in the script.
fn defined(source: &str) -> Vec<String> {
    let mut names: Vec<String> =
        statements(source).into_iter().map(|s| s.name).filter(|n| !n.is_empty()).collect();
    for line in source.lines() {
        let toks = pieces(line);
        let word = |i: usize| toks.get(i).map_or("", |t| &line[t.0..t.1]);
        for i in 0..toks.len() {
            if word(i) == "let" || word(i) == "for" {
                names.push(word(i + 1).into());
            }
            if i == 0 && (word(0) == "fn" || word(0) == "warp") {
                let params = (3..toks.len()).map(word).take_while(|w| *w != ")");
                names.extend(params.filter(|w| *w != ",").map(String::from));
            }
        }
    }
    names
}

fn form_for(problem: &str, text: &str) -> String {
    let toks = pieces(text);
    let find = |w: &str| SIGNATURES.iter().find(|s| s.0 == w).map(|s| s.1.to_string());
    if let Some(name) = blamed(problem, text) {
        // a function of the script has no form here, and that of another call would mislead
        return find(name).unwrap_or_default();
    }
    let word = |i: usize| toks.get(i).map_or("", |t| &text[t.0..t.1]);
    // a call the message names, else a line that is its own statement, else the first call
    problem
        .split_once(':')
        .and_then(|(name, _)| find(name))
        .or_else(|| ["skeleton", "morph", "clip", "change", "use"].contains(&word(0)).then(|| find(word(0))).flatten())
        .or_else(|| (0..toks.len()).filter(|&i| word(i + 1) == "(").find_map(|i| find(word(i))))
        .unwrap_or_else(|| {
            match toks.first().map(|t| &text[t.0..t.1]) {
                Some("part") => "part name at (x, y, z) on body = shape",
                Some("fn") => "fn name(a, b) = shape",
                Some("let") => "let name = value",
                Some("drive") => "drive PART = formula",
                Some("pin") => "pin A B at (x, y, z)",
                Some("ram") => "ram TUBE ROD shortest..longest",
                Some("touch") => "touch A B within 5cm",
                Some("flex") => "flex NAME from PART at (x, y, z) to PART at (x, y, z) evenly",
                Some("socket") => "socket name at (x, y, z) on PART",
                Some("track") => "track NAME on PART z round (x, y, z) 20cm, (x, y, z) 20cm links 40 = shape",
                _ => "show shape",
            }
            .into()
        })
}

/// The box a stray word is applied to says nothing about the word, nor does the line that calls a warp or fn
/// when the fault is inside it.
fn shown_form(problem: &str, text: &str) -> Option<String> {
    let silent = problem.starts_with("I don't know") || problem.starts_with("line ");
    Some(form_for(problem, text)).filter(|f| !silent && !f.is_empty())
}

/// The line number and message of the first error of `source` alone.
fn first_error(source: &str, settings: Given, compile: Compiler) -> Option<(usize, String)> {
    let error = compile(source, settings).err()?;
    // "--set x: no 'let x'" only means the let is further down
    located(&error).map(|(l, m)| (l, m.to_string()))
}

/// Errors about how the text is written rather than what it means.
fn is_syntax(problem: &str) -> bool {
    ["expected", "missing", "didn't expect", "a line starts with", "never closes"]
        .iter()
        .any(|w| problem.starts_with(w) || problem.contains(w))
}

fn build(
    source: &str,
    stmt: Option<&Statement>,
    line: usize,
    problem: &str,
    settings: Given,
    compile: Compiler,
) -> (Diagnostic, bool) {
    let text = source.lines().nth(line.saturating_sub(1)).unwrap_or("").to_string();
    let start = line_start(source, line);
    let (first, last) = stmt.map_or((line, line), |s| (s.line, s.last_line));
    let names = defined(source);
    // a fix is proven when the script, cut off after this statement, has no error from it on.
    // Failing that, a swapped name, unit or color counts when it moves on to another complaint,
    // and new punctuation counts when the text now reads as a script.
    let cut = |new: &str| {
        let changed = with(source, start, start + text.len(), new);
        changed[..line_start(&changed, last + 1)].to_string()
    };
    let clean = |new: &String| {
        first_error(&cut(new), settings, compile).is_none_or(|(l, _)| l < first && !is_syntax(problem))
    };
    let (sound, other) = candidates(&text, problem, &names);
    // a change that makes a length times a length has only moved the fault, and so has a unit where none belongs.
    // The further along the next complaint, the better
    let onward = |new: &String| {
        let (l, m) = first_error(&cut(new), settings, compile)?;
        let moved = m == problem
            || l == line && problem.starts_with("I don't know") && m.starts_with("I don't know")
            || !problem.contains('^') && m.contains('^');
        let value = |p: &str| p.split_once(": value ")?.1.split(' ').next()?.parse::<usize>().ok();
        let same = blamed(problem, &text).is_some_and(|name| m.strip_prefix(name).is_some_and(|r| r.starts_with(": ")));
        let spoiled = same && [", not a length", ", not an angle"].iter().any(|w| m.contains(w));
        (!moved && !spoiled).then(|| if same { value(&m).unwrap_or(0) } else { usize::MAX })
    };
    let furthest = || {
        let steps = sound.iter().filter_map(|c| Some((onward(c)?, c)));
        steps.min_by_key(|s| std::cmp::Reverse(s.0)).map(|s| s.1)
    };
    let reads = |new: &String| crate::parse::program(&cut(new)).is_ok();
    let all: Vec<&String> = sound.iter().chain(&other).take(300).collect();
    let passes = all.iter().find(|c| clean(c)).copied();
    let proven = passes.is_some();
    let fixed = passes
        .or_else(furthest)
        .or_else(|| other.iter().take(300).find(|c| is_syntax(problem) && reads(c)))
        .cloned();
    let ends = source[..start].trim_end().ends_with("|>");
    let mut message = if ends { as_written(problem, &format!("|> {text}")) } else { as_written(problem, &text) };
    let for_let = problem.starts_with("a line starts with") && unbraced_for_let(source, line, &text);
    if problem.contains("n't") && problem.contains("a plain number") && (problem.contains("an angle") || problem.contains("cos doesn") || problem.contains("sin doesn")) {
        message += "; angles carry a unit: 90deg, and a plain number of radians times 57.3deg";
    }
    let part = problem.starts_with("I don't know how to").then(|| quoted(problem)).flatten().and_then(part_named);
    let fixed = if part.is_some() { None } else { fixed };
    let form = if fixed.is_none() { shown_form(problem, &text) } else { None };
    let form = part.as_ref().map(|p| format!("use \"parts\"  then  {p}")).or(form);
    let form = if for_let { Some("for i in 0..n: { let x = ...  shape }".into()) } else { form };
    if part.is_some() {
        message += "; it is a built-in part, add the line: use \"parts\"";
    } else if problem.starts_with("I don't know") {
        if let Some(bad) = quoted(problem) {
            let known = names.iter().map(String::as_str).chain(SIGNATURES.iter().map(|s| s.0));
            if let Some(hint) = crate::foreign::hint(bad) {
                message += &format!("; {hint}");
            } else if let Some(good) = closest(bad, known) {
                message += &format!("; did you mean '{good}'?");
            } else if problem.contains("how to") {
                message += "; `reze guide words` lists every word by what you want to do";
            }
        }
    }
    if problem.contains("value 1 should be a shape") && as_function(&text, problem).is_some() {
        message += "; a look or step works on a shape. To reuse it, make it a function and write name(shape)";
    } else if as_function(&text, problem).is_some() {
        message += "; a name with values in ( ) is a function: use fn, not let";
    }
    if for_let {
        message = "a 'for' body that uses 'let' needs braces { ... } around it: for i in 0..n: { let x = ...  shape }".into();
    } else if sum_after_pipe(problem, &text) {
        message += "; '|>' binds last, so put ( ) round each piped shape before adding or cutting";
    }
    // a unit left off a `let` shows up where it is used
    if problem.contains("a length") || problem.contains("an angle") {
        for s in statements(source).iter().filter(|s| s.kind == "let") {
            let value = source[s.start..s.end].split_once('=').map_or("", |v| v.1.trim());
            let used = pieces(&text).iter().any(|t| text[t.0..t.1] == s.name);
            if used && value.parse::<f64>().is_ok_and(|v| v != 0.0) {
                message += &format!(
                    "; '{}' is a plain number, give it a unit on line {} (m, cm, mm or deg)",
                    s.name, s.line
                );
            }
        }
    }
    (Diagnostic { line, problem: message, text, fixed, form }, proven)
}

/// True when a `let` line follows a `for ...:` header without `{ ... }`.
fn unbraced_for_let(source: &str, line: usize, text: &str) -> bool {
    if !text.trim_start().starts_with("let ") {
        return false;
    }
    let Some(prev) = source[..line_start(source, line)]
        .lines()
        .rev()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .find(|l| !l.is_empty())
    else {
        return false;
    };
    prev.ends_with(':')
        && prev.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == "for")
}

/// A fault in a used file gets that file's own report, with its suggestion.
/// Only for files that use nothing themselves, so files using each other can't loop.
fn inside_file(d: &mut Diagnostic, dir: &std::path::Path, compile: Compiler) {
    let Some(name) = d.problem.strip_prefix("in \"").and_then(|r| r.split('"').next()) else { return };
    let path = dir.join(name);
    let Ok(source) = std::fs::read_to_string(&path).or_else(|_| std::fs::read_to_string(dir.join(format!("{name}.rz")))) else {
        return;
    };
    if statements(&source).iter().any(|s| s.kind == "use") {
        return;
    }
    let home = path.parent().unwrap_or(dir);
    if let Err(found) = check_with(&source, (&[], home, (crate::Share::Off, false, false)), compile, 0) {
        let first = found[0].to_string().replace('\n', "\n  ");
        d.problem = format!("{}\n  in {name}, {first}", d.problem);
    }
}

/// Compiles, and on failure carries on past each broken statement to find the rest.
pub fn check(source: &str, settings: Given) -> Result<crate::Compiled, Vec<Diagnostic>> {
    check_with(source, settings, crate::compile_first, 0)
}

/// Editor diagnostics without building or caching placed files. Never expose
/// this pass as an exportable scene. It only holds the sources in memory.
pub fn inspect(source: &str, settings: Given) -> Result<Vec<String>, Vec<Diagnostic>> {
    inspect_until(source, settings, 0)
}

/// Check one proposed edit. An error above the edit already rules it out,
/// so the remaining diagnostics may be omitted. Use [`inspect`] for display.
pub fn inspect_edit(source: &str, settings: Given, line: usize) -> Result<(), Vec<Diagnostic>> {
    inspect_until(source, settings, line).map(|_| ())
}

fn inspect_until(source: &str, settings: Given, stop_before: usize) -> Result<Vec<String>, Vec<Diagnostic>> {
    // Recovery and each of its candidate edits run sequentially on the same
    // script stack. Only notes or diagnostics cross the thread boundary.
    crate::on_script_stack(|| {
        let result = check_with(source, settings, |source, given| {
            let program = crate::parse::program(source)?;
            let scene = crate::eval::inspect(&program, given.0, given.1)?;
            crate::finish_scene(scene, given.2, None)
        }, stop_before);
        Ok(result.map(|scene| scene.notes))
    }).unwrap_or_else(|problem| Err(vec![Diagnostic {
        line: 0, problem, text: String::new(), fixed: None, form: None,
    }]))
}

type Compiler = fn(&str, Given) -> Result<crate::Compiled, String>;

fn check_with(source: &str, settings: Given, compile: Compiler, stop_before: usize) -> Result<crate::Compiled, Vec<Diagnostic>> {
    let mut left = source.to_string();
    let mut found: Vec<Diagnostic> = Vec::new();
    let mut dropped: HashSet<String> = HashSet::new();
    let mut mended_lines: HashMap<usize, usize> = HashMap::new();
    // whether the last suggestion for a statement builds; of each fault its statement, whether it is about
    // punctuation, and the form to show if not
    let mut builds: HashMap<usize, bool> = HashMap::new();
    let mut forms: Vec<(usize, bool, Option<String>)> = Vec::new();
    // the line of a `use` that had to be left out, and how many errors after it were held back
    let (mut lost_use, mut held) = (None, 0);
    for _ in 0..80 {
        let error = match compile(&left, settings) {
            Ok(made) if found.is_empty() => return Ok(made),
            Ok(_) => break,
            Err(e) => e,
        };
        let Some((mut line, problem)) = located(&error) else {
            if found.is_empty() {
                found.push(Diagnostic {
                    line: 0,
                    problem: error,
                    text: String::new(),
                    fixed: None,
                    form: None,
                });
            }
            break;
        };
        let all = statements(&left);
        let mut at = all.iter().rposition(|s| s.line <= line);
        // "missing ')' before 'show'" is the fault of the statement above
        if let Some(n) = at {
            let next = [
                "'show'", "'let'", "'part'", "'fn'", "'warp'", "'use'", "'change'", "'skeleton'",
                "'morph'", "'clip'", "end of the script",
            ];
            if n > 0 && all[n].line == line && next.iter().any(|w| problem.ends_with(w)) {
                at = Some(n - 1);
                line = all[n - 1].last_line;
            }
        }
        let stmt = at.map(|n| all[n].clone());
        // trouble that only follows from a statement already reported is not reported again
        let waits = (problem.contains("which has to come first") || problem.starts_with("there is no part "))
            && dropped.iter().any(|n| problem.contains(&format!("'{n}'")));
        let lost_body = problem.contains("sits on 'body'") && dropped.contains("show");
        if lost_body {
            // keep the part, so its own faults are still found
            if let Some(s) = &stmt {
                if let Some(i) = left[s.start..s.end].find("on body") {
                    left = blank(&left, s.start + i, s.start + i + "on body".len());
                    continue;
                }
            }
        }
        // what a failed `use` would have brought is unknown, so a name or part that is missing
        // after it says nothing until the `use` works
        let lost = lost_use.is_some() && (problem.starts_with("I don't know the name") || problem.starts_with("I don't know how to") || problem.starts_with("there is no part "));
        held += lost as usize;
        let follows = waits
            || lost
            || lost_body
            || (problem.starts_with("I don't know")
                && quoted(problem).is_some_and(|n| dropped.contains(n)));
        let mut mended = None;
        if !follows {
            let (mut d, proven) = build(&left, stmt.as_ref(), line, problem, settings, compile);
            let of = stmt.as_ref().map_or(line, |s| s.line);
            // when what is left is the fault of another line, this one is right as suggested
            builds.insert(of, proven || d.problem.contains("give it a unit on line"));
            forms.push((of, is_syntax(problem), shown_form(problem, &d.text)));
            mended = d.fixed.clone();
            let written = line.checked_sub(1).and_then(|i| source.lines().nth(i)).unwrap_or_default();
            if d.text.contains("        =") && written.contains("on body") {
                d.fixed = d.fixed.map(|f| f.replacen("        =", "on body =", 1));
                d.text = d.text.replacen("        =", "on body =", 1);
            }
            found.push(d);
            // a line that still fails after three mends was read wrongly: leave it, go on below
            if found.iter().filter(|d| d.line == line).count() >= 3 {
                mended = None;
            }
        }
        if found.len() >= 20 || found.last().is_some_and(|d| d.line < stop_before) {
            break;
        }
        // with a fix, apply it, twice a line at most, and look for more; else drop the statement
        if let Some(new) = mended {
            let times = mended_lines.entry(line).or_default();
            *times += 1;
            if *times <= 2 {
                let from = line_start(&left, line);
                let old = left.lines().nth(line - 1).map_or(0, str::len);
                left = with(&left, from, from + old, &new);
                continue;
            }
        }
        match stmt {
            Some(s) => {
                if s.kind == "use" {
                    lost_use.get_or_insert(line);
                }
                if s.kind == "show" {
                    dropped.insert("show".into());
                } else if !s.name.is_empty() {
                    dropped.insert(s.name);
                }
                left = blank(&left, s.start, s.end);
            }
            None => {
                // text before the first statement
                let from = line_start(&left, line);
                let to = from + left[from..].find('\n').unwrap_or(left.len() - from);
                if left[from..to].trim().is_empty() {
                    break;
                }
                left = blank(&left, from, to);
            }
        }
    }
    // several faults on one line are one entry each, with the latest proven line
    // Only a line that builds is a suggestion: the last one of the line mends the faults before it too.
    // One that merely trades this fault for the next is left out when nothing led to a line that builds.
    for i in 0..found.len().min(forms.len()) {
        if found[i].fixed.is_none() {
            continue;
        }
        let (of, syntax, form) = &forms[i];
        if builds.get(of) == Some(&true) {
            let end = found.iter().rfind(|d| d.line == found[i].line).and_then(|d| d.fixed.clone());
            found[i].fixed = end.or(found[i].fixed.take());
        } else if !syntax {
            // (a missing bracket is shown even so: what is wrong after it is told next)
            (found[i].fixed, found[i].form) = (None, form.clone());
        }
    }
    found.sort_by_key(|d| d.line);
    for d in &mut found {
        inside_file(d, settings.1, compile);
    }
    if let Some(d) = found.iter_mut().find(|d| Some(d.line) == lost_use).filter(|_| held > 0) {
        let s = if held == 1 { "" } else { "s" };
        d.problem += &format!("\n  held back: {held} later error{s} that may only follow from this one");
    }
    Err(found)
}

#[cfg(test)]
#[path = "diag_tests.rs"]
mod tests;
