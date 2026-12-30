//! The cache and file counters are process-wide. Exercise successive real
//! requests together, including reusing a pack from a different script.
use reze_protocol::parse_wire_request;
use reze_scene::{disk_cache, SceneStore};
use serde_json::json;
use std::path::Path;

#[test]
fn shared_grain_keeps_independent_records_and_rebuilds_only_changed_stains() {
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("pigments-{}", std::process::id()));
    let build = |script: &str, green: f32| {
        let cache =
            disk_cache::DiskCache::open(&dir, Path::new(script), Default::default()).unwrap();
        disk_cache::set(Some(cache));
        let commands = [("a", 0.2), ("b", green), ("c", 0.8)].map(|(id, g)| {
            json!({
                "op":"create_texture","id":id,"size":1024,"recipe":{
                   "kind":"mat","name":"wood","repeat":0.46,"colors":[[0.6,g,0.1]],"seed":7
                }
            })
            .to_string()
        });
        let mut scene = SceneStore::new();
        scene.prepare_ahead(&commands.each_ref().map(String::as_str));
        for command in &commands {
            let reply = scene.apply_wire(parse_wire_request(command).unwrap());
            assert!(reply.ok, "{:?}", reply.message);
        }
        let jobs = disk_cache::looks().unwrap();
        disk_cache::set(None);
        assert_eq!(jobs.len(), 3);
        let made = jobs
            .into_iter()
            .filter_map(|j| Some((j.name, j.why?)))
            .collect::<Vec<_>>();
        (scene.state.textures, made)
    };
    let (first, made) = build("cabinet.rz", 0.36);
    assert_eq!(made.len(), 3);
    assert_ne!(first["a"].2.albedo_png, first["c"].2.albedo_png);
    assert_eq!(first["a"].2.normal_png, first["c"].2.normal_png);
    let (warm, made) = build("cabinet.rz", 0.36);
    assert!(made.is_empty() && warm == first);
    let (edited, made) = build("cabinet.rz", 0.54);
    assert_eq!(made, vec![("b".to_owned(), "changed")]);
    assert_eq!(edited["a"], first["a"]);
    assert_eq!(edited["c"], first["c"]);
    assert_ne!(edited["b"].2.albedo_png, first["b"].2.albedo_png);
    assert_eq!(
        *edited["b"].2,
        reze_tex::generate_textures(&edited["b"].1).unwrap()
    );
    let (copy, made) = build("other.rz", 0.54);
    assert!(made.is_empty() && copy == edited);
    std::fs::remove_dir_all(dir).unwrap();
}
