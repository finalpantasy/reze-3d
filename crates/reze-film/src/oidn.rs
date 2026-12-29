//! Intel's Open Image Denoise 2.x, loaded from a folder when a picture is to be cleaned.

use std::ffi::{c_char, c_void, CStr};
use std::path::{Path, PathBuf};
use std::ptr::null;

use libloading::Library;

use crate::Res;

type H = *mut c_void;
const HALF3: i32 = 259;
const ON_CARD: i32 = 2;
const HOST: i32 = 1;

macro_rules! api {
    ($($name:ident: fn($($a:ty),*) $(-> $r:ty)?;)*) => {
        #[allow(non_snake_case)]
        struct Api { $($name: unsafe extern "C" fn($($a),*) $(-> $r)?,)* _lib: Library }
        impl Api {
            // SAFETY: the signatures are those of the library's public C header (oidn.h, 2.x).
            unsafe fn load(lib: Library) -> Res<Self> {
                Ok(Self { $($name: *lib.get::<unsafe extern "C" fn($($a),*) $(-> $r)?>(concat!(stringify!($name), "\0").as_bytes()).map_err(|_| concat!("the noise cleaner lacks ", stringify!($name), "; version 2 is needed"))?,)* _lib: lib })
            }
        }
    };
}
api! {
    oidnNewDevice: fn(i32) -> H;
    oidnNewDeviceByPCIAddress: fn(i32, i32, i32, i32) -> H;
    oidnCommitDevice: fn(H);
    oidnReleaseDevice: fn(H);
    oidnGetDeviceInt: fn(H, *const c_char) -> i32;
    oidnGetDeviceError: fn(H, *mut *const c_char) -> i32;
    oidnNewBufferWithStorage: fn(H, usize, i32) -> H;
    oidnWriteBuffer: fn(H, usize, usize, *const c_void);
    oidnReadBuffer: fn(H, usize, usize, *mut c_void);
    oidnReleaseBuffer: fn(H);
    oidnNewFilter: fn(H, *const c_char) -> H;
    oidnReleaseFilter: fn(H);
    oidnSetFilterImage: fn(H, *const c_char, H, i32, usize, usize, usize, usize, usize);
    oidnSetFilterBool: fn(H, *const c_char, bool);
    oidnSetFilterInt: fn(H, *const c_char, i32);
    oidnCommitFilter: fn(H);
    oidnExecuteFilter: fn(H);
}

#[cfg(windows)]
const NAME: &str = "OpenImageDenoise.dll";
#[cfg(not(windows))]
const NAME: &str = "libOpenImageDenoise.so.2";

/// REZE_OIDN, a folder beside the program, or the copy an installed Blender brings.
fn folder() -> Option<PathBuf> {
    let mut all: Vec<PathBuf> = std::env::var_os("REZE_OIDN").map(PathBuf::from).into_iter().collect();
    if let Some(own) = std::env::current_exe().ok().and_then(|p| p.parent().map(Path::to_path_buf)) { all.extend([own.join("oidn"), own]); }
    if let Some(p) = std::env::var_os("ProgramFiles") {
        let mut found: Vec<PathBuf> = std::fs::read_dir(Path::new(&p).join("Blender Foundation")).into_iter().flatten().flatten().map(|d| d.path().join("blender.shared")).collect();
        found.sort();
        found.reverse();
        all.extend(found);
    }
    all.into_iter().find(|d| d.join(NAME).is_file())
}

#[cfg(windows)]
fn open(file: &Path) -> Result<Library, libloading::Error> {
    use libloading::os::windows::{Library as Own, LOAD_WITH_ALTERED_SEARCH_PATH};
    // SAFETY: a well-known library whose loading runs only its own start code.
    unsafe { Own::load_with_flags(file, LOAD_WITH_ALTERED_SEARCH_PATH) }.map(Into::into)
}
#[cfg(not(windows))]
fn open(file: &Path) -> Result<Library, libloading::Error> {
    // SAFETY: as above.
    unsafe { Library::new(file) }
}

pub struct Cleaner { api: Api, device: H, work: Option<Work>, pub on_card: bool }
struct Work { w: usize, h: usize, bufs: [H; 4], filters: Vec<H> }
// SAFETY: the library may be used from any thread, and a Cleaner is only ever used from one at a time.
unsafe impl Send for Cleaner {}

impl Cleaner {
    /// `pci`: the card the picture is drawn on, as "domain:bus:device.function".
    pub fn new(pci: &str) -> Res<Self> {
        let dir = folder().ok_or("Open Image Denoise was not found; set REZE_OIDN to its folder")?;
        let file = std::path::absolute(dir.join(NAME)).map_err(|e| e.to_string())?;
        // Its part for processors, used where the card is too old for it, looks for this one only beside the program.
        #[cfg(windows)]
        if let Ok(threads) = open(&file.with_file_name("tbb12.dll")) { std::mem::forget(threads); }
        let lib = open(&file).map_err(|e| format!("{} will not load: {e}", file.display()))?;
        // SAFETY: see Api::load; every call below follows the library's manual.
        let api = unsafe { Api::load(lib)? };
        let n: Vec<i32> = pci.split([':', '.']).filter_map(|x| i32::from_str_radix(x, 16).ok()).collect();
        let mut device = if n.len() == 4 { unsafe { (api.oidnNewDeviceByPCIAddress)(n[0], n[1], n[2], n[3]) } } else { std::ptr::null_mut() };
        if device.is_null() { device = unsafe { (api.oidnNewDevice)(0) }; }
        if device.is_null() { return Err("the noise cleaner found nothing to run on".into()); }
        unsafe { (api.oidnCommitDevice)(device) };
        let on_card = unsafe { (api.oidnGetDeviceInt)(device, c"type".as_ptr()) } != 1;
        let c = Self { api, device, work: None, on_card };
        c.check("start")?;
        Ok(c)
    }

    fn check(&self, what: &str) -> Res<()> {
        let mut text: *const c_char = null();
        if unsafe { (self.api.oidnGetDeviceError)(self.device, &mut text) } == 0 { return Ok(()); }
        let text = if text.is_null() { "no reason given".into() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy() };
        Err(format!("the noise cleaner could not {what}: {text}"))
    }

    fn drop_work(&mut self) {
        if let Some(w) = self.work.take() {
            unsafe {
                w.filters.iter().for_each(|f| (self.api.oidnReleaseFilter)(*f));
                w.bufs.iter().filter(|b| !b.is_null()).for_each(|b| (self.api.oidnReleaseBuffer)(*b));
            }
        }
    }

    fn size(&mut self, w: usize, h: usize) -> Res<()> {
        if self.work.as_ref().is_some_and(|k| (k.w, k.h) == (w, h)) { return Ok(()); }
        self.drop_work();
        let a = &self.api;
        let bufs = [(); 4].map(|_| unsafe { (a.oidnNewBufferWithStorage)(self.device, w * h * 8, if self.on_card { ON_CARD } else { HOST }) });
        let mut filters = Vec::new();
        let image = |f: H, name: &CStr, i: usize| unsafe { (a.oidnSetFilterImage)(f, name.as_ptr(), bufs[i], HALF3, w, h, 0, 8, w * 8) };
        // Color 0, surface color 1, normal 2, spare 3. The guides are cleaned first and then trusted; each
        // step writes where the last one read.
        let steps: [(&[(&CStr, usize)], usize); 3] = [(&[(c"albedo", 1)], 3), (&[(c"normal", 2)], 1), (&[(c"color", 0), (c"albedo", 3), (c"normal", 1)], 2)];
        for (inputs, output) in steps {
            unsafe {
                let f = (a.oidnNewFilter)(self.device, c"RT".as_ptr());
                inputs.iter().for_each(|(n, i)| image(f, n, *i));
                image(f, c"output", output);
                (a.oidnSetFilterInt)(f, c"quality".as_ptr(), 6);
                if inputs.len() == 3 { (a.oidnSetFilterBool)(f, c"hdr".as_ptr(), true); (a.oidnSetFilterBool)(f, c"cleanAux".as_ptr(), true); }
                (a.oidnCommitFilter)(f);
                filters.push(f);
            }
        }
        self.work = Some(Work { w, h, bufs, filters });
        self.check("get ready (often: no card memory left)")
    }

    /// `planes`: color, surface color and normal, one after the other, as half floats of 8 bytes a pixel.
    pub fn clean(&mut self, w: usize, h: usize, planes: &[u8]) -> Res<Vec<u8>> {
        let bytes = w * h * 8;
        if planes.len() < bytes * 3 { return Err("too little picture for the noise cleaner".into()); }
        if let Err(e) = self.size(w, h) { self.drop_work(); return Err(e); }
        let (a, work) = (&self.api, self.work.as_ref().unwrap());
        let mut out = vec![0u8; bytes];
        unsafe {
            for i in 0..3 { (a.oidnWriteBuffer)(work.bufs[i], 0, bytes, planes[i * bytes..].as_ptr().cast()); }
            work.filters.iter().for_each(|f| (a.oidnExecuteFilter)(*f));
            (a.oidnReadBuffer)(work.bufs[2], 0, bytes, out.as_mut_ptr().cast());
        }
        self.check("clean the picture")?;
        Ok(out)
    }
}

impl Drop for Cleaner {
    fn drop(&mut self) {
        self.drop_work();
        unsafe { (self.api.oidnReleaseDevice)(self.device) };
    }
}
