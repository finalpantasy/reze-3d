use reze_scene::wal::{has_dropped_tail, read_wal_frames, WalWriter};
use std::fs;

fn three(name: &str) -> (std::path::PathBuf, Vec<u8>) {
    let path = std::env::temp_dir().join(format!("reze-{name}-{}.wal", std::process::id()));
    let _ = fs::remove_file(&path);
    let mut w = WalWriter::open(&path).unwrap();
    for id in ["a", "b", "c"] {
        w.append_frame(&format!(r#"{{"op":"create_node","id":"{id}"}}"#)).unwrap();
    }
    drop(w);
    let bytes = fs::read(&path).unwrap();
    (path, bytes)
}

#[test]
fn damage_in_the_middle_never_costs_the_records_after_it() {
    let (path, good) = three("middle");
    let second = good.len() / 3;
    // the mark, the length, the checksum and the text of the second record
    for at in [0, 4, 6, 8, 14] {
        let mut bytes = good.clone();
        bytes[second + at] ^= 1;
        fs::write(&path, &bytes).unwrap();
        assert!(read_wal_frames(&path).is_err(), "byte {at}");
        assert!(WalWriter::open_and_recover(&path).is_err(), "byte {at}");
        assert_eq!(fs::read(&path).unwrap(), bytes, "the file was changed");
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn a_damaged_end_is_still_cut_off_so_the_program_starts() {
    let (path, good) = three("end");
    let last = good.len() / 3 * 2;
    let mut flipped = good.clone();
    flipped[last + 14] ^= 1;
    let mut zeros = good[..last].to_vec();
    zeros.resize(good.len(), 0);
    for bytes in [flipped, zeros, good[..last + 5].to_vec(), good[..good.len() - 1].to_vec()] {
        fs::write(&path, &bytes).unwrap();
        let (w, frames) = WalWriter::open_and_recover(&path).unwrap();
        fs::remove_file(w.dropped_tail.clone().unwrap()).unwrap();
        drop(w);
        assert_eq!(frames.len(), 2);
        assert_eq!(fs::read(&path).unwrap(), good[..last]);
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn a_dropped_end_is_kept_beside_the_log_and_reported_once() {
    let (path, good) = three("kept");
    let last = good.len() / 3 * 2;
    let mut bytes = good.clone();
    bytes[last + 14] ^= 1;
    for _ in 0..2 {
        // the second round is a start after a crash between keeping and cutting
        fs::write(&path, &bytes).unwrap();
        let (w, frames) = WalWriter::open_and_recover(&path).unwrap();
        assert_eq!(frames.len(), 2);
        let kept = w.dropped_tail.clone().unwrap();
        assert_eq!(kept.parent(), path.parent());
        assert_eq!(fs::read(&kept).unwrap(), &bytes[last..]);
        let note = w.dropped_tail_note().unwrap();
        assert!(note.contains(&format!("{} bytes", bytes.len() - last)), "{note}");
        assert!(note.contains(&kept.display().to_string()), "{note}");
        drop(w);
        assert_eq!(fs::read(&path).unwrap(), &good[..last]);
        assert!(has_dropped_tail(&path).unwrap());
    }
    let (w, _) = WalWriter::open_and_recover(&path).unwrap();
    assert!(w.dropped_tail_note().is_none(), "nothing was dropped this time");
    drop(w);
    let prefix = format!("{}.dropped-", path.file_name().unwrap().to_str().unwrap());
    let kept: Vec<_> = fs::read_dir(path.parent().unwrap()).unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&prefix)).collect();
    assert_eq!(kept.len(), 1, "one copy, no temporary file: {kept:?}");
    fs::remove_file(&kept[0]).unwrap();
    assert!(!has_dropped_tail(&path).unwrap());
    fs::remove_file(path).unwrap();
}

#[test]
fn the_log_is_not_cut_when_its_end_cannot_be_kept() {
    let (path, good) = three("unkept");
    let bytes = &good[..good.len() - 1];
    fs::write(&path, bytes).unwrap();
    let kept = WalWriter::open(&path).unwrap().dropped_tail.unwrap();
    fs::remove_file(&kept).unwrap();
    // a folder in the way of the side file
    fs::create_dir(&kept).unwrap();
    fs::write(kept.join("x"), b"x").unwrap();
    fs::write(&path, bytes).unwrap();
    let e = WalWriter::open(&path).unwrap_err().message;
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_eq!(fs::read(&path).unwrap(), bytes);
    fs::remove_dir_all(kept).unwrap();
    fs::remove_file(path).unwrap();
}
