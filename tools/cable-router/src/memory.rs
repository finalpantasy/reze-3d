//! Peak resident memory of the router process, excluding the external exporter.
#[cfg(windows)]
pub fn peak_kib()->Option<usize> {
    use std::ffi::c_void;
    #[repr(C)]
    struct Counters {
        size:u32,
        page_faults:u32,
        peak_working_set:usize,
        rest:[usize;7],
    }
    #[link(name="kernel32")]
    extern "system" {
        fn GetCurrentProcess()->*mut c_void;
        fn K32GetProcessMemoryInfo(handle:*mut c_void,info:*mut Counters,size:u32)->i32;
    }
    let size=std::mem::size_of::<Counters>() as u32;
    let mut data=Counters{size,page_faults:0,peak_working_set:0,rest:[0;7]};
    // SAFETY: pseudo-handle is valid in-process, info points to a writable
    // PROCESS_MEMORY_COUNTERS of exactly the supplied byte size.
    let ok=unsafe {K32GetProcessMemoryInfo(GetCurrentProcess(),&mut data,size)};
    (ok!=0).then_some(data.peak_working_set/1024)
}

#[cfg(not(windows))]
pub fn peak_kib()->Option<usize> {
    let status=std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|line|line.strip_prefix("VmHWM:"))?.split_whitespace().next()?.parse().ok()
}
