//! 256 placements of one panel. Measure live allocations in this test binary
//! so the check does not depend on allocator caching or platform RSS units.
use reze_io::{convert, write_glb, Mesh, Model, Node, Prim};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    fs,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
};

struct Meter;
#[global_allocator]
static HEAP: Meter = Meter;
static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: System receives each unmodified pointer and layout. Counting bytes
// with atomics does not allocate or change the memory being measured.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let now = LIVE.fetch_add(layout.size(), Relaxed) + layout.size();
            PEAK.fetch_max(now, Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }
}

fn panels() -> Model {
    let mut panel = Prim::default();
    for y in 0..=16 {
        for x in 0..=16 {
            panel.positions.push([x as f32, y as f32, 0.]);
            if x < 16 && y < 16 {
                let i = y * 17 + x;
                panel
                    .indices
                    .extend([i, i + 1, i + 17, i + 1, i + 18, i + 17]);
            }
        }
    }
    let mut scene = Model::default();
    scene.meshes.push(Mesh {
        prims: vec![panel],
        ..Default::default()
    });
    scene.nodes = (0..256)
        .map(|x| Node {
            mesh: Some(0),
            translation: [x as f64 * 20., 0., 0.],
            ..Default::default()
        })
        .collect();
    scene
}

#[test]
fn print_does_not_hold_every_placed_triangle_in_memory() {
    let dir = std::env::temp_dir().join(format!("reze-print-heap-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("panels.glb");
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let peaks = pool.install(|| {
        write_glb(&panels(), &source).unwrap();
        ["stl", "3mf"].map(|ext| {
            let output = source.with_extension(ext);
            let live = LIVE.load(Relaxed);
            PEAK.store(live, Relaxed);
            let model = convert(&source, &output, Default::default()).unwrap();
            let extra = PEAK.load(Relaxed).saturating_sub(live);
            assert_eq!(model.triangles(), 131_072);
            assert!(fs::metadata(&output).unwrap().len() > 84);
            eprintln!("{ext} peak {extra} bytes for 131072 triangles");
            extra
        })
    });
    fs::remove_dir_all(dir).unwrap();
    // Both printers should need less space than one expanded binary STL.
    assert!(peaks.iter().all(|&bytes| bytes < 131_072 * 50), "{peaks:?}");
}
