//! The pack file stays within its limits and keeps what the last run used.

use reze_geom::memo::Store;
use reze_scene::disk_cache::{DiskCache, Limits};
use reze_types::MeshData;
use std::time::Duration;

fn mesh(i: usize) -> MeshData {
    MeshData {
        positions: vec![[i as f32, 0.5, -1.0]; 300],
        normals: vec![[0.0, 1.0, 0.0]; 300],
        uvs: vec![[0.25, 0.75]; 300],
        indices: vec![[0, 1, 2]; 100],
        mat_slots: vec![3; 100],
        closed: true,
        ..Default::default()
    }
}

#[test]
fn a_pack_is_bounded_and_keeps_what_was_used() {
    let d = std::env::temp_dir().join(format!("reze-pack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let limits = Limits { entry: 1 << 20, pack: 60_000, folder: 150_000 };
    let open = |s: &str| DiskCache::open(&d, s.as_ref(), limits).unwrap();
    let size = || std::fs::read_dir(&d).unwrap().map(|f| f.unwrap().metadata().unwrap().len()).sum::<u64>();
    let slow = Duration::from_millis(5);
    for run in 0..6u8 {
        let c = open("a.rz");
        assert!(run == 0 || c.get(&[run - 1; 32]).is_some(), "lost before run {run}");
        for i in 0..3 {
            c.put([run + i * 50; 32], &mesh(run as usize), &["note".into()], slow);
        }
        assert!(DiskCache::open(&d, "a.rz".as_ref(), limits).is_none(), "one user at a time");
        c.close();
        assert!(size() <= 60_000 + 200, "{}", size());
    }
    let c = open("a.rz");
    assert_eq!(c.get(&[5; 32]).unwrap(), (mesh(5), vec!["note".to_string()]));
    assert!(c.get(&[0; 32]).is_none());
    drop(c);
    for s in ["b.rz", "c.rz", "d.rz", "e.rz", "f.rz"] {
        let c = open(s);
        for i in 0..4 {
            c.put([i; 32], &mesh(1), &[], slow);
        }
        c.close();
        assert!(size() <= 150_000, "{}", size());
    }
    let _ = std::fs::remove_dir_all(d);
}

fn folder(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("reze-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn a_renamed_or_moved_script_finds_what_was_made_before() {
    let d = folder("copies");
    let limits = Limits::default();
    let open = |s: &str| DiskCache::open(&d, s.as_ref(), limits).unwrap();
    let slow = Duration::from_millis(5);
    let a = open("one/a.rz");
    a.put([1; 32], &mesh(1), &["note".into()], slow);
    a.close();
    drop(a);
    for copy in ["one/other.rz", "two/a.rz"] {
        let c = open(copy);
        assert_eq!(c.get(&[1; 32]), Some((mesh(1), vec!["note".to_string()])), "{copy}");
        assert!(c.get(&[2; 32]).is_none());
        c.close();
    }
    // the copy keeps what it took, so it does not need the other packs again
    let c = open("two/a.rz");
    for f in std::fs::read_dir(&d).unwrap() {
        let _ = std::fs::remove_file(f.unwrap().path()).ok();
    }
    assert!(c.get(&[1; 32]).is_some());
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn another_engine_or_a_damaged_record_gives_nothing() {
    let slow = Duration::from_millis(5);
    // a byte of the engine in the head, then the last byte of the only record
    for (name, at) in [("engine", Some(8)), ("damage", None)] {
        let d = folder(name);
        let a = DiskCache::open(&d, "a.rz".as_ref(), Limits::default()).unwrap();
        a.put([1; 32], &mesh(1), &[], slow);
        drop(a);
        let pack = std::fs::read_dir(&d).unwrap().next().unwrap().unwrap().path();
        let mut bytes = std::fs::read(&pack).unwrap();
        let at = at.unwrap_or(bytes.len() - 1);
        bytes[at] ^= 1;
        std::fs::write(&pack, &bytes).unwrap();
        let b = DiskCache::open(&d, "b.rz".as_ref(), Limits::default()).unwrap();
        assert!(b.get(&[1; 32]).is_none(), "{name}");
        assert_eq!(std::fs::read(&pack).unwrap(), bytes, "{name}: only the owner changes a pack");
        let _ = std::fs::remove_dir_all(d);
    }
}

#[test]
fn a_pack_in_use_is_neither_removed_nor_turned_away() {
    let d = folder("busy");
    let limits = Limits { entry: 1 << 20, pack: 60_000, folder: 1000 };
    let open = |s: &str| DiskCache::open(&d, s.as_ref(), limits);
    let slow = Duration::from_millis(5);
    let a = open("a.rz").unwrap();
    a.put([1; 32], &mesh(1), &[], slow);
    let b = open("b.rz").unwrap();
    // whether a pack in use can be read depends on the system; it must be right if it can
    assert!(b.get(&[1; 32]).is_none_or(|m| m.0 == mesh(1)));
    b.put([2; 32], &mesh(2), &[], slow);
    b.close();
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2, "a build lost the pack it was using");
    assert_eq!(a.get(&[1; 32]).map(|m| m.0), Some(mesh(1)));
    a.close();
    drop((a, b));
    assert!(open("a.rz").is_some());
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_folder_holds_eight_full_packs_of_large_models() {
    // `reze make` gives each script a pack of 1 GiB
    let limits = Limits { pack: 1 << 30, ..Default::default() };
    assert!(limits.folder >= 8 * limits.pack, "{} packs", limits.folder / limits.pack);
}

#[test]
fn the_current_entry_limit_applies_to_local_and_borrowed_meshes() {
    let d = folder("entry-limit");
    let open = |name: &str, entry| {
        DiskCache::open(&d, name.as_ref(), Limits { entry, ..Default::default() }).unwrap()
    };
    let (large, small) = ([1; 32], [2; 32]);
    let original = open("original.rz", 1 << 20);
    original.put(large, &mesh(1), &[], Duration::from_millis(5));
    original.put(small, &MeshData::default(), &[], Duration::from_millis(5));
    original.close();
    drop(original);

    for name in ["original.rz", "copy.rz"] {
        let limited = open(name, 8 << 10);
        assert!(limited.get(&large).is_none(), "{name}");
        assert_eq!(limited.get(&small).unwrap().0, MeshData::default());
        limited.close();
    }
    // A stricter budget must not invalidate the original record.
    for name in ["original.rz", "copy.rz"] {
        let restored = open(name, 1 << 20);
        assert_eq!(restored.get(&large).unwrap().0, mesh(1), "{name}");
    }
    std::fs::remove_dir_all(d).unwrap();
}
