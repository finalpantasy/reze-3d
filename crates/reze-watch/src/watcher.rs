use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct WatchEvent {
    pub path: PathBuf,
    pub detected_at: Instant,
    pub backend: &'static str,
}

#[cfg(windows)]
mod win_impl {
    use super::WatchEvent;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::mpsc::Sender;
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    type Handle = *mut core::ffi::c_void;
    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;

    const FILE_LIST_DIRECTORY: u32 = 0x0001;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const FILE_SHARE_DELETE: u32 = 0x0000_0004;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

    const FILE_NOTIFY_CHANGE_FILE_NAME: u32 = 0x0000_0001;
    const FILE_NOTIFY_CHANGE_SIZE: u32 = 0x0000_0008;
    const FILE_NOTIFY_CHANGE_LAST_WRITE: u32 = 0x0000_0010;

    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_OBJECT_1: u32 = 0x0000_0001;
    const INFINITE: u32 = 0xFFFF_FFFF;
    const ERROR_IO_PENDING: u32 = 997;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: Handle,
    }

    #[repr(C)]
    struct FileNotifyInformation {
        next_entry_offset: u32,
        action: u32,
        file_name_length: u32,
        file_name: [u16; 1],
    }

    #[repr(align(4))]
    struct AlignedBuf([u8; 64 * 1024]);

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const core::ffi::c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: Handle,
        ) -> Handle;

        fn CreateEventW(
            lp_event_attributes: *const core::ffi::c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> Handle;

        fn SetEvent(h_event: Handle) -> i32;
        fn ResetEvent(h_event: Handle) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
        fn GetLastError() -> u32;

        fn ReadDirectoryChangesW(
            h_directory: Handle,
            lp_buffer: *mut core::ffi::c_void,
            n_buffer_length: u32,
            b_watch_subtree: i32,
            dw_notify_filter: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut Overlapped,
            lp_completion_routine: *const core::ffi::c_void,
        ) -> i32;

        fn WaitForMultipleObjects(
            n_count: u32,
            lp_handles: *const Handle,
            b_wait_all: i32,
            dw_milliseconds: u32,
        ) -> u32;

        fn GetOverlappedResult(
            h_file: Handle,
            lp_overlapped: *mut Overlapped,
            lp_number_of_bytes_transferred: *mut u32,
            b_wait: i32,
        ) -> i32;

        fn CancelIoEx(h_file: Handle, lp_overlapped: *mut Overlapped) -> i32;
    }

    fn to_wide_null(s: &OsStr) -> Vec<u16> {
        let mut v: Vec<u16> = s.encode_wide().collect();
        v.push(0);
        v
    }

    struct SendHandle(Handle);
    unsafe impl Send for SendHandle {}
    unsafe impl Sync for SendHandle {}

    pub struct OsDirWatcher {
        stop_event: SendHandle,
        join: Option<JoinHandle<()>>,
    }

    impl OsDirWatcher {
        pub fn start(target_file: &Path, tx: Sender<WatchEvent>) -> Result<Self, String> {
            let parent = match target_file.parent() {
                Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                _ => PathBuf::from("."),
            };
            let target_name = target_file
                .file_name()
                .ok_or_else(|| format!("target '{}' has no file name", target_file.display()))?
                .to_string_lossy()
                .to_ascii_lowercase();
            let target_abs = target_file.to_path_buf();

            let stop_raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if stop_raw.is_null() {
                return Err("CreateEventW(stop) failed".to_string());
            }
            let stop_event = SendHandle(stop_raw);
            let stop_for_thread = SendHandle(stop_raw);

            let ready = Arc::new((Mutex::new(Option::<Result<(), String>>::None), Condvar::new()));
            let ready_c = Arc::clone(&ready);

            let join = thread::spawn(move || {
                let stop_for_thread = stop_for_thread;
                let notify_ready = |res: Result<(), String>| {
                    let (lk, cv) = &*ready_c;
                    if let Ok(mut g) = lk.lock() {
                        *g = Some(res);
                        cv.notify_all();
                    }
                };

                let wide_dir = to_wide_null(parent.as_os_str());
                let dir_handle = unsafe {
                    CreateFileW(
                        wide_dir.as_ptr(),
                        FILE_LIST_DIRECTORY,
                        FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                        ptr::null(),
                        OPEN_EXISTING,
                        FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED,
                        ptr::null_mut(),
                    )
                };
                if dir_handle == INVALID_HANDLE_VALUE || dir_handle.is_null() {
                    let err = unsafe { GetLastError() };
                    notify_ready(Err(format!(
                        "CreateFileW('{}') failed with Win32 error {err}",
                        parent.display()
                    )));
                    return;
                }

                let io_event = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
                if io_event.is_null() {
                    unsafe {
                        CloseHandle(dir_handle);
                    }
                    notify_ready(Err("CreateEventW(io) failed".to_string()));
                    return;
                }

                let mut buf = Box::new(AlignedBuf([0u8; 64 * 1024]));
                let mut overlapped = Overlapped {
                    internal: 0,
                    internal_high: 0,
                    offset: 0,
                    offset_high: 0,
                    h_event: io_event,
                };
                let filter =
                    FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_SIZE | FILE_NOTIFY_CHANGE_LAST_WRITE;

                let issue_read = |ov: &mut Overlapped, b: &mut AlignedBuf| -> Result<(), u32> {
                    unsafe {
                        ResetEvent(io_event);
                        *ov = Overlapped {
                            internal: 0,
                            internal_high: 0,
                            offset: 0,
                            offset_high: 0,
                            h_event: io_event,
                        };
                        let mut bytes_ret = 0u32;
                        let ok = ReadDirectoryChangesW(
                            dir_handle,
                            b.0.as_mut_ptr() as *mut core::ffi::c_void,
                            b.0.len() as u32,
                            0,
                            filter,
                            &mut bytes_ret,
                            ov as *mut Overlapped,
                            ptr::null(),
                        );
                        if ok != 0 {
                            Ok(())
                        } else {
                            let err = GetLastError();
                            if err == ERROR_IO_PENDING {
                                Ok(())
                            } else {
                                Err(err)
                            }
                        }
                    }
                };

                if let Err(err) = issue_read(&mut overlapped, &mut buf) {
                    unsafe {
                        CloseHandle(io_event);
                        CloseHandle(dir_handle);
                    }
                    notify_ready(Err(format!(
                        "initial ReadDirectoryChangesW failed with Win32 error {err}"
                    )));
                    return;
                }

                // Armed and listening in kernel before unblocking caller.
                notify_ready(Ok(()));

                let handles = [io_event, stop_for_thread.0];
                loop {
                    let wait = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) };
                    if wait == WAIT_OBJECT_1 {
                        unsafe {
                            CancelIoEx(dir_handle, &mut overlapped);
                            // Windows may still write into the buffer until the cancelled read has ended.
                            let mut ignored = 0u32;
                            GetOverlappedResult(dir_handle, &mut overlapped, &mut ignored, 1);
                        }
                        break;
                    }
                    if wait != WAIT_OBJECT_0 {
                        break;
                    }

                    let mut transferred = 0u32;
                    let ok = unsafe {
                        GetOverlappedResult(dir_handle, &mut overlapped, &mut transferred, 0)
                    };
                    if ok == 0 {
                        break;
                    }

                    let detected_at = Instant::now();
                    let mut matched = false;
                    let len = (transferred as usize).min(buf.0.len());
                    let mut off = 0usize;
                    while off + std::mem::size_of::<FileNotifyInformation>() <= len {
                        let info_ptr =
                            unsafe { buf.0.as_ptr().add(off) as *const FileNotifyInformation };
                        let info = unsafe { &*info_ptr };
                        let name_bytes = info.file_name_length as usize;
                        let name_start = off + 12;
                        if name_start + name_bytes <= len && name_bytes >= 2 {
                            let u16_len = name_bytes / 2;
                            let slice = unsafe {
                                std::slice::from_raw_parts(
                                    buf.0.as_ptr().add(name_start) as *const u16,
                                    u16_len,
                                )
                            };
                            let fname = String::from_utf16_lossy(slice).to_ascii_lowercase();
                            if fname == target_name {
                                matched = true;
                            }
                        }
                        if info.next_entry_offset == 0 {
                            break;
                        }
                        let next = off.saturating_add(info.next_entry_offset as usize);
                        if next <= off {
                            break;
                        }
                        off = next;
                    }

                    if matched {
                        let _ = tx.send(WatchEvent {
                            path: target_abs.clone(),
                            detected_at,
                            backend: "ReadDirectoryChangesW",
                        });
                    }

                    if issue_read(&mut overlapped, &mut buf).is_err() {
                        break;
                    }
                }

                unsafe {
                    CloseHandle(io_event);
                    CloseHandle(dir_handle);
                }
            });

            let (lk, cv) = &*ready;
            let mut g = lk.lock().map_err(|_| "watcher mutex poisoned".to_string())?;
            while g.is_none() {
                g = cv.wait(g).map_err(|_| "watcher condvar poisoned".to_string())?;
            }
            match g.take().unwrap() {
                Ok(()) => Ok(Self {
                    stop_event,
                    join: Some(join),
                }),
                Err(e) => {
                    let _ = join.join();
                    unsafe {
                        CloseHandle(stop_event.0);
                    }
                    Err(e)
                }
            }
        }
    }

    impl Drop for OsDirWatcher {
        fn drop(&mut self) {
            unsafe {
                SetEvent(self.stop_event.0);
            }
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
            unsafe {
                CloseHandle(self.stop_event.0);
            }
        }
    }
}

#[cfg(not(windows))]
mod poll_impl {
    use super::WatchEvent;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::Arc;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant, SystemTime};

    pub struct OsDirWatcher {
        stop: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl OsDirWatcher {
        pub fn start(target_file: &Path, tx: Sender<WatchEvent>) -> Result<Self, String> {
            let stop = Arc::new(AtomicBool::new(false));
            let stop_c = Arc::clone(&stop);
            let p = target_file.to_path_buf();
            let mut last_mod: Option<SystemTime> = fs::metadata(&p).and_then(|m| m.modified()).ok();
            let join = thread::spawn(move || {
                while !stop_c.load(Ordering::Acquire) {
                    thread::sleep(Duration::from_millis(2));
                    if let Ok(meta) = fs::metadata(&p) {
                        if let Ok(m) = meta.modified() {
                            if last_mod != Some(m) {
                                last_mod = Some(m);
                                let _ = tx.send(WatchEvent {
                                    path: p.clone(),
                                    detected_at: Instant::now(),
                                    backend: "mtime_poll",
                                });
                            }
                        }
                    }
                }
            });
            Ok(Self {
                stop,
                join: Some(join),
            })
        }
    }

    impl Drop for OsDirWatcher {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }
}

pub struct FileWatcher {
    _os: Box<dyn Send>,
    rx: Receiver<WatchEvent>,
}

impl FileWatcher {
    pub fn start(target_file: &Path) -> Result<Self, String> {
        // Both the native directory watcher and polling fallback watch a
        // filename in an existing directory, including a file created later.
        let parent = target_file.parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        if !parent.is_dir() {
            return Err(format!("watch parent directory '{}' does not exist or is not a directory", parent.display()));
        }
        let (tx, rx) = mpsc::channel();
        #[cfg(windows)]
        let os = Box::new(win_impl::OsDirWatcher::start(target_file, tx)?);
        #[cfg(not(windows))]
        let os = Box::new(poll_impl::OsDirWatcher::start(target_file, tx)?);
        Ok(Self { _os: os, rx })
    }

    /// Waits for a file-save event, coalescing rapid burst notifications within `debounce`.
    pub fn wait_event(&self, timeout: Duration, debounce: Duration) -> Option<WatchEvent> {
        let mut latest = match self.rx.recv_timeout(timeout) {
            Ok(ev) => ev,
            Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => return None,
        };
        if !debounce.is_zero() {
            let deadline = Instant::now() + debounce;
            loop {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                match self.rx.recv_timeout(rem) {
                    Ok(ev) => latest = ev,
                    Err(_) => break,
                }
            }
        }
        // Drain any already-queued instantaneous duplicates
        while let Ok(ev) = self.rx.try_recv() {
            latest = ev;
        }
        Some(latest)
    }

    pub fn backend_name() -> &'static str {
        if cfg!(windows) {
            "ReadDirectoryChangesW"
        } else {
            "mtime_poll"
        }
    }
}

/// Keeps a backup of a file in memory and guarantees byte-exact SHA-256 restoration on Drop.
pub struct FileRestoreGuard {
    pub path: PathBuf,
    orig_bytes: Vec<u8>,
    pub orig_sha256: String,
    restored: bool,
}

impl FileRestoreGuard {
    pub fn new(path: PathBuf) -> Result<Self, String> {
        let orig_bytes = std::fs::read(&path)
            .map_err(|e| format!("failed reading '{}' for guard: {e}", path.display()))?;
        let orig_sha256 = crate::salsa::sha256_bytes(&orig_bytes);
        Ok(Self {
            path,
            orig_bytes,
            orig_sha256,
            restored: false,
        })
    }

    pub fn orig_text(&self) -> Result<String, String> {
        String::from_utf8(self.orig_bytes.clone())
            .map_err(|e| format!("non-utf8 '{}': {e}", self.path.display()))
    }

    pub fn write_str(&self, content: &str) -> Result<(), String> {
        std::fs::write(&self.path, content.as_bytes())
            .map_err(|e| format!("failed writing '{}': {e}", self.path.display()))
    }

    pub fn restore(mut self) -> Result<(), String> {
        self.restore_inner()?;
        self.restored = true;
        Ok(())
    }

    fn restore_inner(&self) -> Result<(), String> {
        std::fs::write(&self.path, &self.orig_bytes)
            .map_err(|e| format!("failed restoring '{}': {e}", self.path.display()))?;
        let after = crate::salsa::sha256_file_opt(&self.path)?;
        if after != self.orig_sha256 {
            return Err(format!(
                "SHA-256 mismatch restoring '{}': expected {}, got {}",
                self.path.display(),
                self.orig_sha256,
                after
            ));
        }
        Ok(())
    }
}

impl Drop for FileRestoreGuard {
    fn drop(&mut self) {
        if !self.restored {
            if let Err(e) = self.restore_inner() {
                eprintln!("{e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn os_watcher_detects_real_disk_write_quickly() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("reze_watch_test_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("kernel.rs");
        fs::write(&target, "const X: f32 = 0.1;\n").unwrap();

        let watcher = FileWatcher::start(&target).expect("watcher start");
        let t0 = Instant::now();
        fs::write(&target, "const X: f32 = 0.2;\n").unwrap();
        let ev = watcher
            .wait_event(Duration::from_secs(2), Duration::from_millis(0))
            .expect("expected ReadDirectoryChangesW event");
        let detect_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(
            ev.path.file_name().unwrap().to_string_lossy().to_ascii_lowercase(),
            "kernel.rs"
        );
        assert!(detect_ms < 500.0, "watch detection took too long: {detect_ms:.2} ms");
        drop(watcher);
        let _ = fs::remove_dir_all(&dir);
    }
}
