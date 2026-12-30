use reze_io::{load, texture_id, textured_material, Options, Up};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

// Complete small PNG fixture, so tests exercise actual texture resolution.
const PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 2, 0, 0, 0, 2, 8, 6, 0,
    0, 0, 114, 182, 13, 36, 0, 0, 0, 20, 73, 68, 65, 84, 120, 156, 99, 20, 118, 207, 110, 96, 96,
    96, 96, 96, 98, 128, 2, 0, 19, 46, 1, 73, 32, 110, 66, 93, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66,
    96, 130,
];

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "reze-texture-id-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("color.png"), PNG).unwrap();
        fs::write(
            dir.join("paint.mtl"),
            "newmtl coat\nKd 0.2 0.3 0.4\nmap_Kd color.png\n",
        )
        .unwrap();
        let obj = "mtllib paint.mtl\nv 0 0 0\nv 2 0 0\nv 0 3 1\nvt 0 0\nvt 1 0\nvt 0 1\nusemtl coat\nf 1/1 2/2 3/3\n";
        fs::write(dir.join("model with spaces.obj"), obj).unwrap();
        #[cfg(unix)]
        fs::write(dir.join("model | with spaces.obj"), obj).unwrap();
        Self(dir)
    }
    fn obj(&self) -> PathBuf {
        self.0.join("model with spaces.obj")
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn assert_same_import(id: &str, path: &Path, options: Options) {
    let original = load(path, options).unwrap();
    let (resolved, index) = textured_material(id).unwrap();
    assert_eq!(index, 0);
    let material = &resolved.materials[index];
    assert_eq!(material.name, "coat");
    assert_eq!(material.base_color, original.materials[index].base_color);
    assert_eq!(resolved.images[material.base_texture.unwrap()].data, PNG);
    assert_eq!(resolved.units, original.units);
    assert_eq!(
        resolved.meshes[0].prims[0].positions,
        original.meshes[0].prims[0].positions
    );
}

#[test]
fn canonical_ids_and_valid_legacy_numbers_keep_identical_imports() {
    let f = Fixture::new();
    let obj = f.obj();
    for unit in [None, Some(1.0), Some(0.01), Some(f64::MIN_POSITIVE)] {
        for up in [None, Some(Up::Y), Some(Up::Z)] {
            let options = Options { unit, up };
            assert_same_import(&texture_id(&obj, 0, options), &obj, options);
        }
    }
    assert_eq!(
        texture_id(&obj, 0, Options::default()),
        format!("file:0|||{}", obj.display())
    );
    assert_same_import(
        &format!("file:0|||{}", obj.display()),
        &obj,
        Options::default(),
    );
    let large = Options {
        unit: Some(1e300),
        up: None,
    };
    assert_eq!(
        textured_material(&texture_id(&obj, 0, large)).unwrap_err(),
        load(&obj, large).unwrap_err(),
        "finite f64 scales retain the loader's existing overflow diagnosis"
    );
    let legacy_id = format!("file:0|1e-2|z|{}", obj.display());
    assert_same_import(
        &legacy_id,
        &obj,
        Options {
            unit: Some(0.01),
            up: Some(Up::Z),
        },
    );
    #[cfg(unix)]
    {
        let obj = f.0.join("model | with spaces.obj");
        assert_same_import(
            &texture_id(&obj, 0, Options::default()),
            &obj,
            Options::default(),
        );
    }
}

#[test]
fn invalid_nonempty_unit_is_not_a_default() {
    let f = Fixture::new();
    let obj = f.obj();
    for unit in [
        "centimeters",
        "0.1mm",
        " 1",
        "0",
        "-1",
        "NaN",
        "inf",
        "1e999",
    ] {
        let id = format!("file:0|{unit}|y|{}", obj.display());
        let err = textured_material(&id)
            .expect_err("invalid unit must fail rather than resolving another material");
        assert!(err.contains("unit"), "{unit}: {err}");
    }
}

#[test]
fn unsupported_nonempty_axis_is_not_a_default() {
    let f = Fixture::new();
    let obj = f.obj();
    for axis in ["x", "north", "z_up", " y", "Z"] {
        let id = format!("file:0|1|{axis}|{}", obj.display());
        let err = textured_material(&id)
            .expect_err("invalid axis must fail rather than resolving another material");
        assert!(err.contains("axis"), "{axis}: {err}");
    }
}

#[test]
fn malformed_options_fail_before_trying_to_open_the_model() {
    let f = Fixture::new();
    let missing = f.0.join("missing.obj");
    for (unit, axis, field) in [
        ("bogus", "y", "unit"),
        ("1", "x", "axis"),
        ("0", "", "unit"),
    ] {
        let id = format!("file:0|{unit}|{axis}|{}", missing.display());
        let err = textured_material(&id).unwrap_err();
        assert!(err.contains(field), "{err}");
        assert!(!err.contains("cannot open"), "{err}");
    }
    let err = textured_material(&texture_id(&missing, 0, Options::default())).unwrap_err();
    assert!(err.contains("cannot open"), "{err}");
}

#[test]
fn structural_material_id_errors_keep_the_existing_diagnostic() {
    let f = Fixture::new();
    let obj = f.obj();
    for id in [
        format!("file:99|||{}", obj.display()),
        format!("file:bogus|||{}", obj.display()),
        format!("0|||{}", obj.display()),
        "file:0|1|z".to_owned(),
    ] {
        assert_eq!(
            textured_material(&id).unwrap_err(),
            format!("'{id}' does not name the textures of a model file")
        );
    }
}
