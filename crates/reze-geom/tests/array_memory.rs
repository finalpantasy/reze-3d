//! A linear or polar array should allocate the final mesh once.
use reze_geom::{
    ops::{make_linear_array, make_polar_array},
    primitives::make_box,
};
use reze_ops::Axis;
use std::{
    alloc::{GlobalAlloc, Layout, System},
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

#[test]
fn arrays_write_the_final_mesh_without_an_intermediate_mesh_per_copy() {
    let source = make_box(1., 1., 1., [1; 3]).unwrap();
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap();
    let n = 8192;
    let vertices = source.positions.len() * n as usize;
    let triangles = source.indices.len() * n as usize;
    // position + normal + UV per vertex, indices + material slot per triangle
    let payload = 32 * vertices + 14 * triangles;
    pool.install(|| {
        for polar in [false, true] {
            let before = LIVE.load(Relaxed);
            PEAK.store(before, Relaxed);
            let out = if polar {
                make_polar_array(&source, n, Axis::Y, 2., std::f64::consts::TAU, true).unwrap()
            } else {
                make_linear_array(&source, n, &[2., 0., 0.].map(Into::into)).unwrap()
            };
            let peak = PEAK.load(Relaxed).saturating_sub(before);
            assert_eq!(out.positions.len(), vertices);
            assert_eq!(out.indices.len(), triangles);
            eprintln!("polar={polar} peak={peak}, payload={payload}");
            assert!(
                peak <= payload + payload / 4,
                "polar={polar}, peak bytes {peak} for a {payload} byte array"
            );
        }
    });
}
