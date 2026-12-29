//! See `reze_scene::bare`; the tests here compare whole checks.

pub use reze_scene::bare::bare;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::{json, Value};

    use super::*;

    fn report(store: &reze_scene::SceneStore, notes: Option<&Value>) -> Value {
        let glb = crate::check::plain(store, notes).unwrap();
        let mut r = reze_check::check(&glb, &reze_check::Options { all: true, ..Default::default() }).unwrap();
        r.ms = 0.0;
        r.json()
    }

    #[test]
    fn a_check_without_textures_finds_the_same() {
        let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../reze-script/examples"));
        let cut = r##"
            show (box(40cm, 4cm, 30cm) |> texture("wood", 50cm, "#7a5230", "#4a2f1a") |> wear(0.4, "#999999")) + (box(5cm, 5cm, 5cm) |> move(0m, 30cm, 0m) |> texture("stone", 30cm, "#888888", "#666666"))
        "##;
        let sign = std::fs::read_to_string(dir.join("shop_sign.rz")).unwrap();
        for source in [cut, &sign] {
            let (full, a) = crate::make::built(source, &[], dir).unwrap();
            let (bare, b) = crate::make::shapes(source, &[], dir).unwrap();
            assert!(b.commands.iter().any(|c| c["recipe"]["kind"] == "brushed_metal" && c["size"] == 64), "a texture was left out");
            assert_eq!(report(&full, a.motion.as_ref()), report(&bare, b.motion.as_ref()));
        }
        let (bare, b) = crate::make::shapes(&sign, &[], dir).unwrap();
        assert!(report(&bare, b.motion.as_ref())["warnings"].as_u64() > Some(0), "the sign has findings to compare");
    }

    #[test]
    fn a_texture_that_cannot_be_made_is_still_told() {
        let mut c = [
            json!({"op": "create_texture", "id": "a", "size": 100, "recipe": {"kind": "brushed_metal"}}),
            json!({"op": "create_texture", "id": "b", "size": 1024, "recipe": {"kind": "no_such_kind"}}),
            json!({"op": "create_texture", "id": "c", "size": 1024, "recipe": {"kind": "brushed_metal"}}),
        ];
        let before = c.clone();
        bare(&mut c);
        assert_eq!(c[..2], before[..2]);
        assert_eq!(c[2]["size"], 64);
    }
}
