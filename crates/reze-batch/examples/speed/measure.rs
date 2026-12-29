//! Child-process measurements used by the speed example.

#[cfg(windows)]
mod platform {
    use serde_json::{json, Value};
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const WAIT_FAILED: u32 = 0xffff_ffff;
    const SAMPLE_TIMEOUT_MS: u32 = 10;
    const MAX_ENUM_ADAPTERS: usize = 4096;
    const LOCAL_SEGMENT: i32 = 0;
    const NON_LOCAL_SEGMENT: i32 = 1;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Luid {
        low_part: u32,
        high_part: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct AdapterInfo {
        adapter: u32,
        luid: Luid,
        source_count: u32,
        precise_present_regions_preferred: i32,
    }

    #[repr(C)]
    struct EnumAdapters2 {
        adapter_count: u32,
        adapters: *mut AdapterInfo,
    }

    #[repr(C)]
    struct CloseAdapter {
        adapter: u32,
    }

    #[repr(C)]
    struct QueryVideoMemoryInfo {
        process: *mut c_void,
        adapter: u32,
        segment_group: i32,
        budget: u64,
        current_usage: u64,
        current_reservation: u64,
        available_for_reservation: u64,
        physical_adapter_index: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
        fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn GetSystemTimes(
            idle: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    }

    // The unsafe calls below are Win32/D3DKMT FFI. Their repr(C) buffers stay
    // live for each call; child handles remain owned by ChildGuard, and KMT
    // adapter handles remain owned by AdapterHandle.
    #[link(name = "gdi32")]
    extern "system" {
        fn D3DKMTEnumAdapters2(adapters: *mut EnumAdapters2) -> i32;
        fn D3DKMTCloseAdapter(adapter: *const CloseAdapter) -> i32;
        fn D3DKMTQueryVideoMemoryInfo(info: *mut QueryVideoMemoryInfo) -> i32;
    }

    struct ChildGuard {
        child: Child,
        reaped: bool,
    }

    impl ChildGuard {
        fn new(child: Child) -> Self {
            Self { child, reaped: false }
        }
    }

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if !self.reaped {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }

    struct AdapterHandle(u32);

    impl Drop for AdapterHandle {
        fn drop(&mut self) {
            if self.0 != 0 {
                let close = CloseAdapter { adapter: self.0 };
                // D3DKMTCloseAdapter consumes the KMT adapter handle. There is
                // no useful recovery action if the driver refuses to close it.
                let _ = unsafe { D3DKMTCloseAdapter(&close) };
            }
        }
    }

    #[derive(Clone, Copy)]
    struct SystemTimes {
        idle: u64,
        kernel: u64,
        user: u64,
    }

    fn file_time_value(value: FileTime) -> u64 {
        (u64::from(value.high) << 32) | u64::from(value.low)
    }

    fn process_cpu_ms(process: *mut c_void) -> Option<f64> {
        let (mut creation, mut exit, mut kernel, mut user) = (
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
            FileTime::default(),
        );
        // SAFETY: the process handle is borrowed from the live child guard;
        // all output pointers refer to initialized locals for the duration.
        let ok = unsafe {
            GetProcessTimes(process, &mut creation, &mut exit, &mut kernel, &mut user)
        };
        if ok == 0 {
            None
        } else {
            let cpu_ticks = file_time_value(kernel).saturating_add(file_time_value(user));
            Some(cpu_ticks as f64 / 10_000.0)
        }
    }

    fn process_peak_bytes(process: *mut c_void) -> Option<u64> {
        let mut counters = ProcessMemoryCounters {
            cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
            ..Default::default()
        };
        // SAFETY: the process handle is live and counters is a writable buffer
        // whose cb field matches its repr(C) size.
        let ok = unsafe {
            K32GetProcessMemoryInfo(process, &mut counters, counters.cb)
        };
        (ok != 0).then_some(counters.peak_working_set_size as u64)
    }

    fn system_times() -> Option<SystemTimes> {
        let (mut idle, mut kernel, mut user) =
            (FileTime::default(), FileTime::default(), FileTime::default());
        // SAFETY: GetSystemTimes writes three live FILETIME-compatible locals.
        let ok = unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) };
        (ok != 0).then(|| SystemTimes {
            idle: file_time_value(idle),
            kernel: file_time_value(kernel),
            user: file_time_value(user),
        })
    }

    fn system_load_pct(start: Option<SystemTimes>, end: Option<SystemTimes>, subtract_ms: f64) -> Option<f64> {
        let (start, end) = (start?, end?);
        let kernel = end.kernel.checked_sub(start.kernel)?;
        let user = end.user.checked_sub(start.user)?;
        let idle = end.idle.checked_sub(start.idle)?;
        let total = kernel.saturating_add(user);
        if total == 0 {
            return None;
        }
        let busy = total.saturating_sub(idle).min(total);
        let other = (busy as f64 - subtract_ms * 10_000.0).max(0.0);
        Some(other * 100.0 / total as f64)
    }

    #[test]
    fn background_load_excludes_child_and_bounds_tick_rounding() {
        let start = Some(SystemTimes { idle: 1, kernel: 5, user: 2 });
        let end = Some(SystemTimes { idle: 20_001, kernel: 60_005, user: 40_002 });
        assert_eq!(system_load_pct(start, end, 0.0), Some(80.0));
        assert_eq!(system_load_pct(start, end, 3.0), Some(50.0));
        assert_eq!(system_load_pct(start, end, 8.1), Some(0.0));
        assert_eq!(system_load_pct(start, start, 0.0), None);
        assert_eq!(system_load_pct(None, end, 3.0), None);
    }

    fn close_partial_adapters(adapters: &[AdapterInfo]) {
        for info in adapters {
            if info.adapter != 0 {
                drop(AdapterHandle(info.adapter));
            }
        }
    }

    fn enumerate_adapters() -> Option<Vec<AdapterHandle>> {
        let mut capacity = 16usize;
        for _ in 0..4 {
            if capacity > MAX_ENUM_ADAPTERS {
                return None;
            }
            let mut infos = vec![AdapterInfo::default(); capacity];
            let mut request = EnumAdapters2 {
                adapter_count: capacity as u32,
                adapters: infos.as_mut_ptr(),
            };
            // SAFETY: request points at the live `infos` buffer sized to the
            // advertised capacity for the duration of the enumeration call.
            let status = unsafe { D3DKMTEnumAdapters2(&mut request) };
            let count = request.adapter_count as usize;
            if status >= 0 && count <= infos.len() {
                if infos[..count].iter().any(|info| info.adapter == 0) {
                    close_partial_adapters(&infos[..count]);
                    return None;
                }
                return Some(
                    infos[..count]
                        .iter()
                        .map(|info| AdapterHandle(info.adapter))
                        .collect(),
                );
            }

            close_partial_adapters(&infos);
            if count > capacity && count <= MAX_ENUM_ADAPTERS {
                capacity = count;
            } else {
                return None;
            }
        }
        None
    }

    fn query_video_memory(
        process: *mut c_void,
        adapter: u32,
        segment_group: i32,
    ) -> Option<u64> {
        let mut info = QueryVideoMemoryInfo {
            process,
            adapter,
            segment_group,
            budget: 0,
            current_usage: 0,
            current_reservation: 0,
            available_for_reservation: 0,
            physical_adapter_index: 0,
        };
        // SAFETY: process is the live child handle and info is a writable
        // repr(C) structure for the synchronous query.
        let status = unsafe { D3DKMTQueryVideoMemoryInfo(&mut info) };
        (status >= 0).then_some(info.current_usage)
    }

    struct GpuSampler {
        adapters: Vec<AdapterHandle>,
        samples: u64,
        local_peak: Option<u64>,
        shared_peak: Option<u64>,
    }

    impl GpuSampler {
        fn new() -> Self {
            Self {
                adapters: enumerate_adapters().unwrap_or_default(),
                samples: 0,
                local_peak: None,
                shared_peak: None,
            }
        }

        fn sample(&mut self, process: *mut c_void) {
            if self.adapters.is_empty() {
                return;
            }
            let (mut local, mut shared) = (0u64, 0u64);
            for adapter in &self.adapters {
                let Some(local_usage) =
                    query_video_memory(process, adapter.0, LOCAL_SEGMENT)
                else {
                    return;
                };
                let Some(shared_usage) =
                    query_video_memory(process, adapter.0, NON_LOCAL_SEGMENT)
                else {
                    return;
                };
                local = local.saturating_add(local_usage);
                shared = shared.saturating_add(shared_usage);
            }
            self.samples = self.samples.saturating_add(1);
            self.local_peak = Some(self.local_peak.unwrap_or(0).max(local));
            self.shared_peak = Some(self.shared_peak.unwrap_or(0).max(shared));
        }
    }

    fn wait_for_process(process: *mut c_void, gpu: &mut GpuSampler, start: Instant,
        timeout: Option<Duration>) -> io::Result<()> {
        // SAFETY: the handle comes from the live ChildGuard and is retained
        // until this wait and the following Child::wait have completed.
        match unsafe { WaitForSingleObject(process, 0) } {
            WAIT_OBJECT_0 => return Ok(()),
            WAIT_TIMEOUT => gpu.sample(process),
            WAIT_FAILED => return Err(io::Error::last_os_error()),
            other => {
                return Err(io::Error::new(
                    io::ErrorKind::Other,
                    format!("WaitForSingleObject returned unexpected status {other:#x}"),
                ));
            }
        }

        loop {
            if let Some(limit) = timeout {
                if start.elapsed() >= limit {
                    return Err(io::Error::new(io::ErrorKind::TimedOut,
                        format!("build timed out after {limit:?}")));
                }
            }
            // SAFETY: same live child process handle as the initial check.
            match unsafe { WaitForSingleObject(process, SAMPLE_TIMEOUT_MS) } {
                WAIT_OBJECT_0 => return Ok(()),
                WAIT_TIMEOUT => gpu.sample(process),
                WAIT_FAILED => return Err(io::Error::last_os_error()),
                other => {
                    return Err(io::Error::new(
                        io::ErrorKind::Other,
                        format!("WaitForSingleObject returned unexpected status {other:#x}"),
                    ));
                }
            }
        }
    }

    pub fn run(cmd: &mut Command, timeout: Option<Duration>) -> io::Result<Value> {
        // Adapter enumeration happens before the timed region. The per-child
        // memory counters still use the spawned process handle below.
        let mut gpu = GpuSampler::new();
        let system_start = system_times();
        let wall_start = Instant::now();
        let child = cmd.spawn()?;
        let mut child = ChildGuard::new(child);
        let process = child.child.as_raw_handle();

        wait_for_process(process, &mut gpu, wall_start, timeout)?;
        let status = child.child.wait()?;
        child.reaped = true;
        let wall_ms = wall_start.elapsed().as_secs_f64() * 1_000.0;
        let cpu_ms = process_cpu_ms(process);
        let peak_bytes = process_peak_bytes(process);
        let end = system_times();
        let load_pct = system_load_pct(system_start, end, 0.0);
        let background_pct = cpu_ms.and_then(|cpu| system_load_pct(system_start, end, cpu));

        Ok(json!({
            "wall_ms": wall_ms,
            "cpu_ms": cpu_ms,
            "exit": status.code().unwrap_or(-1),
            "peak_bytes": peak_bytes,
            "gpu_peak_bytes": gpu.local_peak,
            "gpu_shared_peak_bytes": gpu.shared_peak,
            "gpu_samples": gpu.samples,
            "load_pct": load_pct,
            "background_pct": background_pct,
            "load_note": "GetSystemTimes covers only the primary processor group on systems with multiple processor groups."
        }))
    }

    #[test]
    fn timeout_reaps_a_blocked_child() {
        const CHILD: &str = "REZE_SPEED_TIMEOUT_TEST_CHILD";
        if std::env::var_os(CHILD).is_some() {
            // The parent keeps the write end open until the guard reaps us.
            use io::Read;
            let _ = io::stdin().read(&mut [0u8]);
            return;
        }
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", "measure::platform::timeout_reaps_a_blocked_child"])
            .env(CHILD, "1").stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null());
        let error = run(&mut cmd, Some(Duration::from_millis(50))).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }
}

#[cfg(windows)]
pub use platform::run;

#[cfg(not(windows))]
pub fn run(_cmd: &mut std::process::Command, _timeout: Option<std::time::Duration>)
    -> std::io::Result<serde_json::Value> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "speed measurement is available only on Windows",
    ))
}
