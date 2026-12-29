use reze_creature::glb::{add_morphs, add_morphs_into, add_morphs_stream, Morph, MorphClip};
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct TrackingAlloc;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

#[global_allocator]
static ALLOC: TrackingAlloc = TrackingAlloc;

unsafe impl GlobalAlloc for TrackingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(now, Ordering::Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            if new_size >= layout.size() {
                let delta = new_size - layout.size();
                let now = LIVE.fetch_add(delta, Ordering::Relaxed) + delta;
                PEAK.fetch_max(now, Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        p
    }
}

fn reset_peak() -> usize {
    let cur = LIVE.load(Ordering::SeqCst);
    PEAK.store(cur, Ordering::SeqCst);
    cur
}

fn synthetic_glb(extra_bin_bytes: usize, with_unknown_chunk: bool) -> Vec<u8> {
    let positions: [f32; 9] = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    let mut bin = Vec::with_capacity(36 + extra_bin_bytes);
    for x in positions {
        bin.extend_from_slice(&x.to_le_bytes());
    }
    for i in 0..extra_bin_bytes {
        bin.push(((i * 31 + 7) & 0xff) as u8);
    }
    let mut root = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
        "accessors": [{
            "bufferView": 0,
            "componentType": 5126,
            "count": 3,
            "type": "VEC3"
        }],
        "meshes": [{
            "name": "body",
            "primitives": [{ "attributes": { "POSITION": 0 } }]
        }],
        "nodes": [{ "mesh": 0, "name": "body_node" }]
    });
    if extra_bin_bytes == 0 {
        root = json!({
            "asset": { "version": "2.0" },
            "buffers": [{ "byteLength": 36 }],
            "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": 36 }],
            "accessors": [{
                "bufferView": 0,
                "componentType": 5126,
                "count": 3,
                "type": "VEC3"
            }],
            "meshes": [{
                "name": "body",
                "primitives": [{ "attributes": { "POSITION": 0 } }]
            }],
            "nodes": [{ "mesh": 0, "name": "body_node" }]
        });
    }
    let mut text = serde_json::to_vec(&root).unwrap();
    while text.len() % 4 != 0 {
        text.push(b' ');
    }
    let unknown_len = if with_unknown_chunk { 12 } else { 0 };
    let total = 20 + text.len() + unknown_len + 8 + bin.len();
    let mut out = Vec::with_capacity(total);
    out.extend_from_slice(b"glTF");
    for n in [2u32, total as u32, text.len() as u32] {
        out.extend_from_slice(&n.to_le_bytes());
    }
    out.extend_from_slice(b"JSON");
    out.extend_from_slice(&text);
    if with_unknown_chunk {
        out.extend_from_slice(&4u32.to_le_bytes());
        out.extend_from_slice(b"TEST");
        out.extend_from_slice(b"abcd");
    }
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(b"BIN\0");
    out.extend_from_slice(&bin);
    out
}

fn sample_morphs() -> (Vec<Morph>, Vec<MorphClip>) {
    let morphs = vec![Morph {
        name: "breath".into(),
        positions: vec![[0.01, 0.0, 0.0], [0.02, 0.0, 0.0], [0.0, 0.03, 0.0]],
        normals: vec![[0.0, 0.0, 0.0]; 3],
    }];
    let clips = vec![MorphClip {
        clip: "stand".into(),
        times: vec![0.0, 0.5, 1.0],
        values: vec![("breath".into(), vec![0.0, 1.0, 0.0])],
        speed: Some(0.0),
        end: Some([0.0, 0.0, 0.0, 0.0]),
        contacts: vec![json!({"joint": "foot", "grip": [0.0, 0.0, 0.0]})],
    }];
    (morphs, clips)
}

#[test]
fn streaming_and_inplace_morph_export_avoid_full_body_copies() {
    let (morphs, clips) = sample_morphs();
    let dir = std::env::temp_dir().join(format!("reze-glb-mem-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();

    // Byte-for-byte parity across aligned, unaligned, and unknown-chunk layouts.
    for (extra, unknown) in [(0, false), (1, false), (2, false), (3, false), (17, true)] {
        let base = synthetic_glb(extra, unknown);
        let expected = add_morphs(&base, std::iter::once(("body", morphs.as_slice())), &clips).unwrap();

        let into_out =
            add_morphs_into(base.clone(), std::iter::once(("body", morphs.as_slice())), &clips).unwrap();
        assert_eq!(into_out, expected, "into mismatch extra={extra} unknown={unknown}");

        let src = dir.join("base.glb");
        std::fs::write(&src, &base).unwrap();
        let mut streamed = Vec::new();
        let mut seen = Vec::new();
        let size = add_morphs_stream(
            &src,
            &mut streamed,
            std::iter::once(("body", morphs.as_slice())),
            &clips,
            |b| seen.extend_from_slice(b),
        )
        .unwrap();
        assert_eq!(size, expected.len());
        assert_eq!(streamed, expected, "stream mismatch extra={extra} unknown={unknown}");
        assert_eq!(seen, expected, "also callback mismatch extra={extra} unknown={unknown}");
    }

    // Empty BIN edge case.
    let empty_json = b"{\"asset\":{\"version\":\"2.0\"},\"meshes\":[],\"nodes\":[]}".to_vec();
    let mut empty_glb = Vec::new();
    let mut padded = empty_json;
    while padded.len() % 4 != 0 {
        padded.push(b' ');
    }
    empty_glb.extend_from_slice(b"glTF");
    for n in [2u32, (20 + padded.len()) as u32, padded.len() as u32] {
        empty_glb.extend_from_slice(&n.to_le_bytes());
    }
    empty_glb.extend_from_slice(b"JSON");
    empty_glb.extend_from_slice(&padded);
    let expected_empty = add_morphs(&empty_glb, std::iter::empty(), &[]).unwrap();
    let into_empty = add_morphs_into(empty_glb.clone(), std::iter::empty(), &[]).unwrap();
    let empty_src = dir.join("empty.glb");
    std::fs::write(&empty_src, &empty_glb).unwrap();
    let mut stream_empty = Vec::new();
    let size = add_morphs_stream(&empty_src, &mut stream_empty, std::iter::empty(), &[], |_| {}).unwrap();
    assert_eq!(into_empty, expected_empty);
    assert_eq!(stream_empty, expected_empty);
    assert_eq!(size, expected_empty.len());

    // Error parity on malformed inputs.
    for bad in [b"NOPE".as_slice(), b"glTF\x02\0\0\0\x20\0\0\0", b"glTF\x02\0\0\0\x0c\0\0\0"] {
        let e1 = add_morphs(bad, std::iter::empty(), &[]).unwrap_err();
        let e2 = add_morphs_into(bad.to_vec(), std::iter::empty(), &[]).unwrap_err();
        let bad_src = dir.join("bad.glb");
        std::fs::write(&bad_src, bad).unwrap();
        let mut sink = Vec::new();
        let e3 = add_morphs_stream(&bad_src, &mut sink, std::iter::empty(), &[], |_| {}).unwrap_err();
        assert_eq!(e1, e2);
        assert_eq!(e1, e3);
    }

    // Memory ceiling check on a 32 MB GLB: neither streaming nor in-place may copy the BIN.
    const BIG: usize = 32 * 1024 * 1024;
    let big = synthetic_glb(BIG, false);
    let big_src = dir.join("big.glb");
    std::fs::write(&big_src, &big).unwrap();
    let mut big_sink = std::fs::File::create(dir.join("big_out.glb")).unwrap();

    let before_stream = reset_peak();
    let streamed_len = add_morphs_stream(
        &big_src,
        &mut big_sink,
        std::iter::once(("body", morphs.as_slice())),
        &clips,
        |_| {},
    )
    .unwrap();
    let stream_extra = PEAK.load(Ordering::SeqCst).saturating_sub(before_stream);
    drop(big_sink);
    assert!(streamed_len > BIG);
    assert!(
        stream_extra < 4 * 1024 * 1024,
        "add_morphs_stream allocated {stream_extra} extra bytes for a {BIG}-byte GLB"
    );

    let before_into = reset_peak();
    let into_big = add_morphs_into(big, std::iter::once(("body", morphs.as_slice())), &clips).unwrap();
    let into_extra = PEAK.load(Ordering::SeqCst).saturating_sub(before_into);
    assert_eq!(into_big.len(), streamed_len);
    assert!(
        into_extra < 4 * 1024 * 1024,
        "add_morphs_into allocated {into_extra} extra bytes for a {BIG}-byte GLB"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
