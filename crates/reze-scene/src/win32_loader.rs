use reze_kernel_abi::{
    validate_raw_vtable, AbiValidationError, RezeKernelVTable, REZE_KERNEL_VTABLE_SYMBOL,
};
#[cfg(windows)]
use std::ffi::OsStr;
#[cfg(unix)]
use std::ffi::{CStr, CString};
use std::fs;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Instant;
use std::sync::{Mutex, atomic::{AtomicU64, Ordering}};

static SHADOW_DIR_LOCK: Mutex<()> = Mutex::new(());
static SHADOW_HOST_SEQ: AtomicU64 = AtomicU64::new(0);

type HModule = *mut core::ffi::c_void;
type FarProc = *const core::ffi::c_void;

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> HModule;
    fn FreeLibrary(h_lib_module: HModule) -> i32;
    fn GetProcAddress(h_module: HModule, lp_proc_name: *const u8) -> FarProc;
    fn GetLastError() -> u32;
}

#[cfg(unix)]
#[cfg_attr(target_os = "linux", link(name = "dl"))]
extern "C" {
    fn dlopen(filename: *const core::ffi::c_char, flags: core::ffi::c_int) -> HModule;
    fn dlclose(handle: HModule) -> core::ffi::c_int;
    fn dlsym(handle: HModule, symbol: *const core::ffi::c_char) -> FarProc;
    fn dlerror() -> *const core::ffi::c_char;
}

#[cfg(unix)]
fn last_dlerror() -> String {
    let ptr = unsafe { dlerror() };
    if ptr.is_null() {
        "dynamic loader returned no diagnostic".into()
    } else {
        // dlerror is thread-local; copy immediately before further loader calls.
        unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned()
    }
}

#[cfg(windows)]
fn to_wide_null(path: &Path) -> Vec<u16> {
    let os: &OsStr = path.as_os_str();
    os.encode_wide().chain(core::iter::once(0)).collect()
}

struct LoadedModule {
    handle: HModule,
    loaded_path: PathBuf,
}

impl LoadedModule {
    #[cfg(windows)]
    unsafe fn load_raw(path: &Path) -> Result<Self, String> {
        let wide = to_wide_null(path);
        let handle = unsafe { LoadLibraryW(wide.as_ptr()) };
        if handle.is_null() {
            let err = unsafe { GetLastError() };
            return Err(format!(
                "LoadLibraryW failed for '{}' (Win32 error {err})",
                path.display()
            ));
        }
        Ok(Self {
            handle,
            loaded_path: path.to_path_buf(),
        })
    }

    #[cfg(unix)]
    unsafe fn load_raw(path: &Path) -> Result<Self, String> {
        let path_c = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| format!("library path contains NUL: '{}'", path.display()))?;
        // RTLD_NOW resolves symbols before a candidate may become active.
        let handle = unsafe { dlopen(path_c.as_ptr(), 2) };
        if handle.is_null() {
            return Err(format!("dlopen failed for '{}': {}", path.display(), last_dlerror()));
        }
        Ok(Self { handle, loaded_path: path.to_path_buf() })
    }

    #[cfg(unix)]
    unsafe fn resolve_vtable(&self) -> Result<RezeKernelVTable, LoadError> {
        // Clear old loader diagnostics before resolving the one ABI symbol.
        unsafe { dlerror() };
        let sym = unsafe { dlsym(self.handle, REZE_KERNEL_VTABLE_SYMBOL.as_ptr().cast()) };
        if sym.is_null() {
            return Err(LoadError::MissingUnixSymbol {
                symbol: "reze_kernel_vtable".into(), reason: last_dlerror(),
            });
        }
        let get_vtable: unsafe extern "C" fn() -> *const u8 = unsafe { core::mem::transmute(sym) };
        let raw_ptr = unsafe { get_vtable() };
        unsafe { validate_raw_vtable(raw_ptr) }.map_err(LoadError::Abi)
    }

    #[cfg(windows)]
    unsafe fn resolve_vtable(&self) -> Result<RezeKernelVTable, LoadError> {
        let sym = unsafe { GetProcAddress(self.handle, REZE_KERNEL_VTABLE_SYMBOL.as_ptr()) };
        if sym.is_null() {
            let err = unsafe { GetLastError() };
            return Err(LoadError::MissingSymbol {
                symbol: "reze_kernel_vtable".to_string(),
                win32_error: err,
            });
        }
        let get_vtable: unsafe extern "C" fn() -> *const u8 = unsafe { core::mem::transmute(sym) };
        let raw_ptr = unsafe { get_vtable() };
        unsafe { validate_raw_vtable(raw_ptr) }.map_err(LoadError::Abi)
    }
}

impl Drop for LoadedModule {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                #[cfg(windows)]
                FreeLibrary(self.handle);
                #[cfg(unix)]
                dlclose(self.handle);
            }
            self.handle = core::ptr::null_mut();
        }
        let _ = fs::remove_file(&self.loaded_path);
    }
}

#[derive(Debug)]
pub enum LoadError {
    SourceMissing(PathBuf),
    CopyFailed(String),
    LoadLibrary(String),
    #[cfg(windows)]
    MissingSymbol { symbol: String, win32_error: u32 },
    #[cfg(unix)]
    MissingUnixSymbol { symbol: String, reason: String },
    Abi(AbiValidationError),
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SourceMissing(p) => write!(f, "source DLL not found: {}", p.display()),
            Self::CopyFailed(e) => write!(f, "shadow copy failed: {e}"),
            Self::LoadLibrary(m) => write!(f, "{m}"),
            #[cfg(windows)]
            Self::MissingSymbol {
                symbol,
                win32_error,
            } => write!(f, "GetProcAddress('{symbol}') failed (Win32 {win32_error})"),
            #[cfg(unix)]
            Self::MissingUnixSymbol { symbol, reason } => write!(f, "dlsym('{symbol}') failed: {reason}"),
            Self::Abi(e) => write!(f, "ABI validation rejected DLL: {e}"),
        }
    }
}

pub struct ReloadMetrics {
    pub generation: u64,
    pub shadow_copy_ms: f64,
    pub load_ms: f64,
    pub validate_ms: f64,
    pub total_ms: f64,
    pub loaded_path: PathBuf,
    pub param_tag: u64,
}

pub struct KernelHost {
    /// Made by the first load: most runs never load a kernel, and a run that ends without tidying
    /// up must not leave an empty folder behind.
    shadow_dir: Option<PathBuf>,
    generation: u64,
    active_module: Option<LoadedModule>,
    active_vtable: Option<RezeKernelVTable>,
}

impl KernelHost {
    pub fn new() -> std::io::Result<Self> {
        // a killed run can leave its folder, and its process number can come round again
        if SHADOW_HOST_SEQ.load(Ordering::Relaxed) == 0 {
            let _lock = SHADOW_DIR_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
            if SHADOW_HOST_SEQ.load(Ordering::Relaxed) == 0 {
                let _ = fs::remove_dir_all(Self::process_dir());
            }
        }
        Ok(Self { shadow_dir: None, generation: 0, active_module: None, active_vtable: None })
    }

    fn process_dir() -> PathBuf {
        std::env::temp_dir().join(format!("reze_kernel_shadow_{}", std::process::id()))
    }

    fn shadow_dir(&mut self) -> std::io::Result<PathBuf> {
        if let Some(dir) = &self.shadow_dir {
            return Ok(dir.clone());
        }
        let parent = Self::process_dir();
        let _lock = SHADOW_DIR_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        fs::create_dir_all(&parent)?;
        let shadow_dir = loop {
            let seq = SHADOW_HOST_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!("host_{seq}"));
            match fs::create_dir(&candidate) {
                Ok(()) => break candidate,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        self.shadow_dir = Some(shadow_dir.clone());
        Ok(shadow_dir)
    }

    pub fn vtable(&self) -> Option<&RezeKernelVTable> {
        self.active_vtable.as_ref()
    }

    pub fn reload(&mut self, source_dll: &Path) -> Result<ReloadMetrics, LoadError> {
        let t_total = Instant::now();
        if !source_dll.exists() {
            return Err(LoadError::SourceMissing(source_dll.to_path_buf()));
        }
        let next_gen = self.generation + 1;
        let t_copy = Instant::now();
        let shadow_dir = self.shadow_dir().map_err(|e| LoadError::CopyFailed(e.to_string()))?;
        let dst = shadow_dir.join(format!(
            "reze_kernel_pid{}_gen_{next_gen}{}",
            std::process::id(), std::env::consts::DLL_SUFFIX
        ));
        fs::copy(source_dll, &dst).map_err(|e| LoadError::CopyFailed(e.to_string()))?;
        let shadow_copy_ms = t_copy.elapsed().as_secs_f64() * 1000.0;

        let t_load = Instant::now();
        let candidate = unsafe { LoadedModule::load_raw(&dst) }.map_err(|m| {
            let _ = fs::remove_file(&dst);
            LoadError::LoadLibrary(m)
        })?;
        let load_ms = t_load.elapsed().as_secs_f64() * 1000.0;

        let t_val = Instant::now();
        let vtable = match unsafe { candidate.resolve_vtable() } {
            Ok(vt) => vt,
            Err(err) => {
                drop(candidate);
                return Err(err);
            }
        };
        let validate_ms = t_val.elapsed().as_secs_f64() * 1000.0;

        let param_tag = (vtable.kernel_param_tag)();
        let loaded_path = candidate.loaded_path.clone();

        self.active_vtable = Some(vtable);
        self.active_module = Some(candidate);
        self.generation = next_gen;

        let total_ms = t_total.elapsed().as_secs_f64() * 1000.0;
        Ok(ReloadMetrics {
            generation: next_gen,
            shadow_copy_ms,
            load_ms,
            validate_ms,
            total_ms,
            loaded_path,
            param_tag,
        })
    }
}

impl Drop for KernelHost {
    fn drop(&mut self) {
        self.active_vtable = None;
        self.active_module = None;
        let Some(dir) = self.shadow_dir.take() else { return };
        let _lock = SHADOW_DIR_LOCK.lock().unwrap_or_else(|poison| poison.into_inner());
        let _ = fs::remove_dir_all(&dir);
        // Only the final host removes the common process directory.
        if let Some(parent) = dir.parent() {
            let _ = fs::remove_dir(parent);
        }
    }
}
