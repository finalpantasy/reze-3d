// Lossily displayed filenames can coincide without denoting the same model.
#[cfg(unix)]
#[test]
fn filenames_with_different_native_bytes_keep_their_own_geometry_and_stamps() {
    use std::{ffi::OsString, fs, os::unix::ffi::OsStringExt};
    let root = std::env::temp_dir().join(format!("reze-name-bytes-{}", std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let a = root.join(OsString::from_vec(b"part-\xfe.obj".to_vec()));
    let b = root.join(OsString::from_vec(b"part-\xff.obj".to_vec()));
    assert_ne!(a, b);
    assert_eq!(a.to_string_lossy(), b.to_string_lossy());
    for (file, width) in [(&a, 1), (&b, 3)] {
        fs::write(file, format!("v 0 0 0\nv {width} 0 0\nv 0 1 0\nf 1 2 3\n")).unwrap();
    }
    let options = reze_io::Options::default();
    let stamp_a = reze_io::stamp(&a, options).unwrap();
    let stamp_b = reze_io::stamp(&b, options).unwrap();
    for (file, width) in [(&a, 1.), (&b, 3.), (&a, 1.)] {
        let (mesh, read) = reze_files::noting(|| reze_io::load_part(file, None, options).unwrap());
        assert_eq!(mesh.bounds().1, [width, 1., 0.]);
        assert!(read.contains_key(file));
    }
    assert_ne!(stamp_a, stamp_b);
    fs::remove_dir_all(&root).unwrap();
}
