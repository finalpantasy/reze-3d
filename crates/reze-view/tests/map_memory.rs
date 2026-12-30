//! Peak additional heap storage for one uncompressed material map, including all lower levels.
use reze_view::{
    gltf::Doc,
    model::Limits,
    texture::{load_all, Form, Role},
};
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

struct Meter;
#[global_allocator]
static HEAP: Meter = Meter;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: Every allocation and deallocation uses System with the original
// pointer and layout. The counters neither allocate nor change the memory.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            let now = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(now, Relaxed);
        }
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }
}

fn image_document(bytes: Vec<u8>) -> Doc {
    let mut json = serde_json::to_vec(&serde_json::json!({
        "asset":{"version":"2.0"},"buffers":[{"byteLength":bytes.len()}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":bytes.len()}],
        "images":[{"bufferView":0,"mimeType":"image/png"}]
    }))
    .unwrap();
    while json.len() % 4 != 0 {
        json.push(b' ');
    }
    let mut bin = bytes;
    while bin.len() % 4 != 0 {
        bin.push(0);
    }
    let mut file = b"glTF".to_vec();
    file.extend(2u32.to_le_bytes());
    file.extend(((28 + json.len() + bin.len()) as u32).to_le_bytes());
    file.extend((json.len() as u32).to_le_bytes());
    file.extend(0x4e4f534au32.to_le_bytes());
    file.extend(json);
    file.extend((bin.len() as u32).to_le_bytes());
    file.extend(0x004e4942u32.to_le_bytes());
    file.extend(bin);
    Doc::parse(file, Path::new("")).unwrap()
}

#[test]
fn rgb_normal_map_needs_only_the_rgba_chain_and_row_scratch() {
    let edge = 2048;
    let mut data = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut data, edge, edge);
        enc.set_color(png::ColorType::Rgb);
        let mut src = vec![0u8; (edge * edge * 3) as usize];
        for (i, pixel) in src.chunks_exact_mut(3).enumerate() {
            pixel.copy_from_slice(&[i as u8, (i / edge as usize) as u8, 227]);
        }
        enc.write_header().unwrap().write_image_data(&src).unwrap();
    }
    let doc = image_document(data);
    let limits = Limits {
        texture_pixels: edge,
        texture_bytes: 32 << 20,
        model_bytes: u64::MAX,
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap();
    pool.install(|| {
        let before = LIVE.load(Relaxed);
        PEAK.store(before, Relaxed);
        let (textures, _) = load_all(&doc, Path::new(""), &[(0, Role::Normal)], limits).unwrap();
        let extra = PEAK.load(Relaxed).saturating_sub(before);
        let tex = &textures[0];
        assert_eq!(tex.form, Form::Rgba8);
        assert_eq!((tex.width, tex.height, tex.levels.len()), (edge, edge, 12));
        for (i, p) in tex.levels[0].chunks_exact(4).enumerate() {
            assert_eq!(p, [i as u8, (i / edge as usize) as u8, 227, 255]);
        }
        assert_eq!(&tex.levels[1][..4], &[1, 1, 227, 255]);
        let chain = tex.bytes() as usize;
        eprintln!("map peak {extra} bytes, chain {chain}");
        // Allow the decoder and row buffers 3 MiB. A simultaneous full
        // RGB and RGBA pair alone takes 28 MiB, even before mip generation.
        assert!(
            extra <= chain + (3 << 20),
            "map peak {extra}, chain {chain}"
        );
    });
}
