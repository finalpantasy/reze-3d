//! Replacing one image between live requests must not recolour its former aliases.
use reze_protocol::Request;
use reze_scene::SceneStore;
use reze_tex::picture::Picture;
use reze_types::TextureRecipe;
use serde_json::json;
use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

const RED: [u8; 3] = [187, 27, 17];
const BLUE: [u8; 3] = [18, 75, 221];

fn put(path: &Path, rgb: [u8; 3]) -> u64 {
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, 64, 64);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_compression(png::Compression::NoCompression);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&rgb.repeat(64 * 64)).unwrap();
    }
    fs::write(path, png).unwrap();
    // Old enough for the file cache. Simulate replacing from an archive.
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(1_500_000_000))
        .unwrap();
    file.metadata().unwrap().len()
}

fn texture(id: &str, path: &Path, size: u32, create: bool) -> Request {
    let recipe: TextureRecipe = serde_json::from_value(json!({
        "kind":"mat", "name":"image", "repeat":0.16, "path":path
    }))
    .unwrap();
    let id = id.into();
    if create {
        Request::CreateTexture { id, size, recipe }
    } else {
        Request::UpdateTexture {
            id,
            size: Some(size),
            recipe,
        }
    }
}

fn apply(store: &mut SceneStore, req: Request) {
    let response = store.apply(req);
    assert!(response.ok, "{:?}", response.message);
}

fn check(store: &SceneStore, id: &str, rgb: [u8; 3]) {
    let maps = &store.state.textures[id].2;
    let image = Picture::decode(&maps.albedo_png, id).unwrap();
    assert_eq!(image.rgba[0][..3], rgb);
}

#[test]
fn create_and_update_refresh_live_picture_before_tracking_and_reuse() {
    // Use relative input paths, as on the wire. The input log uses absolute paths.
    let previous = std::env::current_dir().unwrap();
    let dir =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("pictures-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    std::env::set_current_dir(&dir).unwrap();
    let (left, right) = (Path::new("left.png"), Path::new("right.png"));
    for create in [false, true] {
        let mut store = SceneStore::new();
        let len = put(left, RED);
        put(right, RED);
        let (_, initial) = reze_files::noting(|| {
            apply(
                &mut store,
                Request::Batch {
                    ops: vec![
                        texture("left", left, 64, true),
                        texture("right", right, 64, true),
                    ],
                },
            );
        });
        let full = std::path::absolute(left).unwrap();
        assert_eq!(
            initial[&full],
            Some(reze_files::fresh_digest(left).unwrap())
        );
        let red = store.state.textures["right"].2.clone();
        assert!(Arc::ptr_eq(&red, &store.state.textures["left"].2));
        assert_eq!(put(left, BLUE), len);
        let id = if create { "replacement" } else { "left" };
        let (_, reads) = reze_files::noting(|| apply(&mut store, texture(id, left, 64, create)));
        assert_eq!(reads[&full], Some(reze_files::fresh_digest(left).unwrap()));
        check(&store, id, BLUE);
        check(&store, "right", RED);

        // A miss at a new size must never store blue under the old red digest.
        apply(&mut store, texture(id, left, 128, false));
        apply(&mut store, texture("right", right, 128, false));
        check(&store, id, BLUE);
        check(&store, "right", RED);

        // Expression batches have their own entry point. Restoring the bytes
        // should pick up the original maps, including through a different id.
        apply(&mut store, texture(id, left, 64, false));
        assert_eq!(put(left, RED), len);
        let request = json!({"op":"batch", "ops":[texture(id,left,64,false)]});
        let response = store.apply_raw_expr_json(request, None, None);
        assert!(response.ok, "{:?}", response.message);
        assert!(Arc::ptr_eq(&red, &store.state.textures[id].2));
    }
    prepared(left, right);
    unprepared(left, right);
    rebake(left);
    std::env::set_current_dir(previous).unwrap();
    fs::remove_dir_all(dir).unwrap();
}

// Reusing a store for another script is also a source edit boundary. Jobs must
// not store a newly sampled blue map under the retained red input digest.
fn prepared(left: &Path, right: &Path) {
    let mut old = SceneStore::new();
    old.keep_warm(None);
    let len = put(left, RED);
    put(right, RED);
    apply(&mut old, texture("left", left, 64, true));
    apply(&mut old, texture("right", right, 64, true));
    assert_eq!(put(left, BLUE), len);
    let mut store = SceneStore::new();
    store.keep_warm(Some(&mut old));
    let a = texture("left", left, 128, true);
    let b = texture("right", right, 128, true);
    store.prepare_ahead(&[
        &serde_json::to_string(&a).unwrap(),
        &serde_json::to_string(&b).unwrap(),
    ]);
    apply(&mut store, a);
    apply(&mut store, b);
    check(&store, "left", BLUE);
    check(&store, "right", RED);
}

// Callers can run a script without first scheduling any texture work.
fn unprepared(left: &Path, right: &Path) {
    let mut store = SceneStore::new();
    let len = put(left, RED);
    put(right, RED);
    apply(&mut store, texture("right", right, 64, true));
    apply(&mut store, texture("left", left, 64, true));
    assert_eq!(put(left, BLUE), len);
    let commands = [
        json!(texture("left", left, 128, false)),
        json!(texture("right", right, 128, false)),
        json!({"op":"create_mesh","id":"board","recipe":{"op":"box","w":1.0,"h":1.0,"d":0.1,"segs":[1,1,1]}}),
    ];
    let lines = commands.iter().map(ToString::to_string).collect::<Vec<_>>();
    reze_scene::nothing::run(&mut store, &commands, &lines, |s, line| {
        s.apply_raw_expr_json(serde_json::from_str(line).unwrap(), None, None)
    })
    .unwrap();
    check(&store, "left", BLUE);
    check(&store, "right", RED);
}

fn rebake(path: &Path) {
    use reze_ops::GeomOp;
    use reze_types::ScalarInput::Number;
    let mut store = SceneStore::new();
    let cube = GeomOp::Box {
        w: Number(1.),
        h: Number(1.),
        d: Number(1.),
        segs: [1, 1, 1],
    };
    let recipe = GeomOp::UnwrapUv {
        inner: Box::new(cube),
        angle_threshold_deg: 45.,
        tex_size: 128,
        padding_px: 8,
        hidden: false,
        marked: false,
    };
    apply(
        &mut store,
        Request::CreateMesh {
            id: "box".into(),
            closed: true,
            recipe,
            material_id: None,
        },
    );
    let len = put(path, RED);
    apply(&mut store, texture("base", path, 64, true));
    let bake = |id: &str| Request::BakeMeshTextures {
        mesh_id: "box".into(),
        out_texture_id: id.into(),
        out_material_id: None,
        base_texture_id: Some("base".into()),
        size: Some(128),
        edge_wear: 0.,
        cavity_ao: 0.,
        height_weathering: 0.,
        ground_y: None,
        decals: vec![],
        seed: 1,
    };
    let (_, red) = reze_files::noting(|| apply(&mut store, bake("red")));
    assert_eq!(put(path, BLUE), len);
    let (_, reads) = reze_files::noting(|| apply(&mut store, bake("blue")));
    assert_eq!(
        reads[&std::path::absolute(path).unwrap()],
        Some(reze_files::fresh_digest(path).unwrap())
    );
    assert_ne!(reads, red);
    let maps = |id: &str| &store.state.textures[id].2;
    assert_ne!(maps("blue").content_hash, maps("red").content_hash);
    assert_ne!(maps("blue").albedo_png, maps("red").albedo_png);
    assert_eq!(maps("blue").normal_png, maps("red").normal_png);
    assert_eq!(maps("blue").orm_png, maps("red").orm_png);
}
