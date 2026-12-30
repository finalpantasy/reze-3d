//! Words people bring from other modeling tools, and what they are called here.
//! Used by the error messages and by `reze guide WORD`. A test builds every example.

/// (their words, our word, a shape that uses it)
pub const WORDS: &[(&[&str], &str, &str)] = &[
    (&["&", "intersect", "intersection", "overlap_of", "keep_overlap"], "common", "box(1m,1m,1m) |> common(sphere(60cm, 32))"),
    (&["union", "add", "join", "merge", "combine"], "+", "box(1m,1m,1m) + (sphere(30cm, 32) |> move(0m,60cm,0m))"),
    (&["subtract", "difference", "minus", "boolean", "bool", "hole"], "-", "box(1m,1m,1m) - (cylinder(20cm, 2m, 32) |> move(0m,-1m,0m))"),
    (&["cube", "cuboid", "brick_shape"], "box", "box(1m, 50cm, 20cm)"),
    (&["donut", "doughnut", "toroid", "ring_shape", "lifebuoy", "lifering", "o_ring"], "torus", "torus(30cm, 6cm, 48, 16)"),
    (&["disc", "disk", "circle"], "cylinder", "cylinder(30cm, 1cm, 48)"),
    (&["icosphere", "uv_sphere", "ellipsoid"], "sphere", "sphere(50cm, 32) |> scale(1, 0.6, 1)"),
    (&["capsule", "pill"], "lathe", "lathe(32, 0m,0m, 7cm,3cm, 10cm,10cm, 10cm,40cm, 7cm,47cm, 0m,50cm)"),
    (&["dome", "hemisphere", "half_sphere"], "slice", "sphere(50cm, 32) |> slice(\"+y\", 0m)"),
    (&["hex", "hexagon", "hexagonal", "octagon"], "cylinder", "cylinder(8mm, 6mm, 6)"),
    (&["pyramid", "frustum", "tetrahedron"], "cone", "cone(50cm, 0m, 80cm, 4)"),
    (&["polygon", "polyline", "wedge", "linear_extrude", "extrude_profile", "extrude_outline"], "prism", "prism(10cm, 5mm, 0m,0m,1cm, 60cm,0m,1cm, 0m,40cm,1cm)"),
    (&["revolve", "rotate_extrude", "revolution"], "lathe", "lathe(48, 0m,0m, 20cm,0m, 12cm,40cm, 0m,40cm)"),
    (&["pipe", "path", "curve", "bezier", "spline", "arc"], "tube", "tube(2cm, 6cm, 0m,0m,0m, 0m,50cm,0m, 40cm,50cm,0m)"),
    (&["track", "follow_path", "follow", "spline_track", "banked"], "route", "rail(route([0m,1m,0m], [0m,1m,5m], [4m,1m,9m, 20deg], [9m,1m,10m]), 5cm)"),
    (&["helix", "spiral"], "coil", "coil(10cm, 1cm, 40cm, 6)"),
    (&["loft"], "skin", "skin(\"open\", \"open\", oval(20cm,20cm) |> move(0m,0m,0m), oval(40cm,20cm) |> move(0m,0m,60cm))"),
    (&["fillet", "chamfer", "round_edges", "rounded", "round_corners", "smooth_edges"], "bevel", "box(40cm,20cm,30cm) |> bevel(1cm, 3)"),
    (&["hollow", "solidify", "thicken", "thickness", "offset"], "shell", "box(1m,1m,1m) |> shell(3cm)"),
    (&["translate", "position", "offset_by", "shift"], "move", "box(1m,1m,1m) |> move(0m, 50cm, 0m)"),
    (&["rotate", "rot", "turn_by"], "rotate_y", "box(1m,1m,20cm) |> rotate_y(30deg)"),
    (&["resize", "stretch"], "scale", "box(1m,1m,1m) |> scale(1, 0.5, 2)"),
    (&["flip", "symmetry", "symmetric", "mirror_x"], "mirror", "box(20cm,1m,20cm) |> move(1m,0m,0m) |> mirror(\"x\")"),
    (&["array", "repeat", "duplicate", "copy", "copies", "instance", "linear_array", "while", "foreach"], "for", "for i in 0..4: box(10cm,1m,10cm) |> move(40cm*i, 0m, 0m)"),
    (&["radial", "radial_array", "polar", "polar_array", "circular_array", "circular", "bolt_circle"], "ring", "box(5cm,5cm,5cm) |> ring(8, 30cm)"),
    (&["curve_deform"], "bend_along", "box(5cm,5cm,1m) |> move(0m,0m,50cm) |> remesh(3cm) |> bend_along(0m,0m,0m, 0m,0m,60cm, 40cm,0m,90cm)"),
    (&["bump", "roughen"], "displace", "sphere(50cm, 48) |> displace(3cm, 15cm)"),
    (&["simplify", "reduce", "lod"], "decimate", "sphere(50cm, 48) |> decimate(0.4)"),
    (&["subdivision", "tessellate"], "remesh", "box(1m,1m,1m) |> remesh(20cm)"),
    (&["clip_plane", "cut_plane", "section", "bisect", "split_plane"], "slice", "sphere(50cm, 32) |> slice(\"+y\", 0m)"),
    (&["color", "colour", "material", "mat", "pbr", "matte", "satin", "gloss"], "paint", "box(1m,1m,1m) |> paint(\"#8a2f2f\", 0.7)"),
    (&["clearcoat", "clear_coat", "varnish", "car_paint"], "lacquer", "box(1m,1m,1m) |> lacquer(\"#8a2f2f\", 0.4)"),
    (&["emissive", "emission", "emit"], "neon", "sphere(5cm, 24) |> neon(\"#ffca7a\", 5)"),
    (&["light", "lights", "lamp", "point_light", "pointlight", "area_light"], "bulb", "sphere(4cm, 16) + (bulb(\"#ffd9a0\", 800, range: 6m) |> move(0m,-6cm,0m))"),
    (&["spotlight"], "spot_light", "spot_light(\"#ffd9a0\", 900, 50deg, from: [0m,3m,1m], to: [0m,0m,0m]) + box(1m,1m,1m)"),
    (&["transparent", "window_glass"], "glass", "box(1m,1m,1cm) |> glass(\"#cfe4ea\", 0.2, 0.05)"),
    (&["engrave", "emboss", "text_3d", "lettering"], "text3d", "box(50cm,20cm,2cm) + (text3d(\"ABC\", 8cm, 1cm) |> move(0m,0m,1.2cm))"),
    (&["label", "write"], "text", "box(1m,40cm,2cm) |> paint(\"#2b4a3a\", 0.5) |> text(\"ABC\", 10cm, \"#f2ead8\", \"front\")"),
    (&["plane", "ground", "floor_plane", "rect", "rectangle", "quad"], "box", "box(4m, 2cm, 4m)"),
    (&["occlusion", "ao", "ambient_occlusion", "darken", "cavity"], "shade", "box(1m,1m,1m) |> paint(\"#8a2f2f\", 0.6) |> coat(ramp(\"up\", 10cm, 0cm), shade(0.6))"),
    (&["weathering", "age", "scratches", "aged"], "weathered", "box(1m,1m,1m) |> paint(\"#8a2f2f\", 0.6) |> weathered(0.4)"),
    (&["used", "used_paint", "worn_paint", "paint_wear", "edge_wear"], "worn", "box(1m,1m,1m) |> paint(\"#8a2f2f\", 0.5) |> worn(0.5, touch: near([50cm,50cm,50cm], 20cm))"),
];

/// What a word from another tool is called here: (our word, an example).
pub fn here(word: &str) -> Option<(&'static str, &'static str)> {
    let low = word.to_lowercase();
    WORDS.iter().find(|w| w.0.contains(&low.as_str())).map(|w| (w.1, w.2))
}

/// `'intersect' is `common` here, as in: box(..) |> common(..)`
pub fn hint(word: &str) -> Option<String> {
    let fused = matches!(word.to_lowercase().as_str(), "union" | "merge" | "combine");
    let fused = if fused { "\nfor one closed solid with nothing inside use `fuse`: fuse(box(1m,1m,1m), sphere(60cm, 32))" } else { "" };
    here(word).map(|(ours, example)| format!("'{word}' is `{ours}` here, as in: {example}{fused}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_example_compiles_and_uses_the_word() {
        for (theirs, ours, example) in WORDS {
            assert!(example.contains(ours), "{theirs:?}: {example} has no {ours}");
            if let Err(e) = crate::compile(&format!("show {example}"), &[]) {
                panic!("{theirs:?}: {e}");
            }
            for t in *theirs {
                assert!(!crate::diag::SIGNATURES.iter().any(|s| s.0 == *t), "{t} is a word of ours");
            }
        }
        let mut all: Vec<&str> = WORDS.iter().flat_map(|w| w.0.iter().copied()).collect();
        let n = all.len();
        all.sort_unstable();
        all.dedup();
        assert_eq!(all.len(), n, "a word stands in two rows");
    }

    #[test]
    fn a_foreign_word_is_answered_with_ours() {
        let say = |line: &str| crate::compile(line, &[]).expect_err(line);
        for (line, want) in [
            ("show box(1m,1m,1m) & sphere(60cm, 32)", "`common`"),
            ("show box(1m,1m,1m) |> union(sphere(60cm, 32))", "`+`"),
            ("show donut(30cm, 6cm)", "try: show torus(30cm, 6cm)"),
            ("show box(1m,1m,1m) |> intersection(sphere(60cm, 32))", "try: show box(1m,1m,1m) |> common(sphere(60cm, 32))"),
            ("show intersect(box(1m,1m,1m), sphere(60cm, 32))", "try: show common(box(1m,1m,1m), sphere(60cm, 32))"),
            ("show box(1m,1m,1m) |> color(\"#ff0000\")", "try: show box(1m,1m,1m) |> paint(\"#ff0000\")"),
            ("show light(\"#ffffff\", 800)", "`bulb`"),
        ] {
            let e = say(line);
            assert!(e.contains(want) && !e.contains("did you mean"), "{line}: {e}");
        }
        // a slip of the finger still gets the near word
        assert!(say("show bxo(1m,1m,1m)").contains("did you mean 'box'"));
    }
}
