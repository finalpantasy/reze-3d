//! Stable `#[repr(C)]` ABI contract between the REZE host and hot-reloadable
//! `cdylib` geometry kernels.

use core::fmt;
use core::mem::size_of;

/// ASCII `"REZEKRNL"` in little-endian u64.
pub const REZE_KERNEL_ABI_MAGIC: u64 = 0x4C4E_524B_455A_4552;

/// Current vtable ABI version. Bump on any breaking layout/semantic change.
pub const REZE_KERNEL_ABI_VERSION: u32 = 1;

/// Exported C symbol name in `reze-kernel-cdylib`.
pub const REZE_KERNEL_VTABLE_SYMBOL: &[u8] = b"reze_kernel_vtable\0";

pub type RezeStatus = i32;

pub const REZE_OK: RezeStatus = 0;
pub const REZE_ERR_NULL_PTR: RezeStatus = -1;
pub const REZE_ERR_INVALID_ARG: RezeStatus = -2;
pub const REZE_ERR_BUFFER_LEN: RezeStatus = -3;
pub const REZE_ERR_NON_FINITE: RezeStatus = -4;
pub const REZE_ERR_INDEX_OOB: RezeStatus = -5;

/// Fixed 16-byte header at offset 0 of [`RezeKernelVTable`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RezeKernelHeader {
    pub abi_magic: u64,
    pub abi_version: u32,
    pub struct_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct RezeKernelVTable {
    pub abi_magic: u64,
    pub abi_version: u32,
    pub struct_size: u32,

    pub twist_warp: unsafe extern "C" fn(
        positions_xyz: *mut f32,
        vertex_count: usize,
        twist_rate: f32,
    ) -> RezeStatus,

    pub recompute_normals: unsafe extern "C" fn(
        positions_xyz: *const f32,
        vertex_count: usize,
        indices: *const u32,
        index_count: usize,
        out_normals_xyz: *mut f32,
    ) -> RezeStatus,

    pub eval_sdf_displace: unsafe extern "C" fn(
        positions_xyz: *mut f32,
        normals_xyz: *const f32,
        vertex_count: usize,
        amplitude: f32,
        frequency: f32,
    ) -> RezeStatus,

    pub apply_live_sculpt_step: unsafe extern "C" fn(
        positions_xyz: *mut f32,
        normals_xyz: *mut f32,
        vertex_count: usize,
        indices: *const u32,
        index_count: usize,
    ) -> RezeStatus,

    pub kernel_param_tag: extern "C" fn() -> u64,
}

pub const REZE_KERNEL_VTABLE_SIZE: u32 = size_of::<RezeKernelVTable>() as u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AbiValidationError {
    NullVTablePtr,
    BadMagic { expected: u64, actual: u64 },
    VersionMismatch { expected: u32, actual: u32 },
    StructSizeMismatch { expected: u32, actual: u32 },
}

impl fmt::Display for AbiValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Self::NullVTablePtr => write!(f, "reze_kernel_vtable returned null pointer"),
            Self::BadMagic { expected, actual } => write!(
                f,
                "ABI magic mismatch: expected 0x{expected:016X}, got 0x{actual:016X}"
            ),
            Self::VersionMismatch { expected, actual } => {
                write!(f, "ABI version mismatch: expected {expected}, got {actual}")
            }
            Self::StructSizeMismatch { expected, actual } => write!(
                f,
                "ABI struct_size mismatch: expected {expected} bytes, got {actual} bytes"
            ),
        }
    }
}

impl std::error::Error for AbiValidationError {}

/// Validates an untrusted raw pointer returned by `reze_kernel_vtable()`.
///
/// # Safety
/// `raw_ptr` must either be null or point to at least `size_of::<RezeKernelHeader>()`
/// readable, properly aligned bytes belonging to the loaded kernel module.
pub unsafe fn validate_raw_vtable(
    raw_ptr: *const u8,
) -> Result<RezeKernelVTable, AbiValidationError> {
    if raw_ptr.is_null() {
        return Err(AbiValidationError::NullVTablePtr);
    }

    let header_ptr = raw_ptr as *const RezeKernelHeader;
    let header = unsafe { header_ptr.read() };

    if header.abi_magic != REZE_KERNEL_ABI_MAGIC {
        return Err(AbiValidationError::BadMagic {
            expected: REZE_KERNEL_ABI_MAGIC,
            actual: header.abi_magic,
        });
    }
    if header.abi_version != REZE_KERNEL_ABI_VERSION {
        return Err(AbiValidationError::VersionMismatch {
            expected: REZE_KERNEL_ABI_VERSION,
            actual: header.abi_version,
        });
    }
    if header.struct_size != REZE_KERNEL_VTABLE_SIZE {
        return Err(AbiValidationError::StructSizeMismatch {
            expected: REZE_KERNEL_VTABLE_SIZE,
            actual: header.struct_size,
        });
    }

    let vtable_ptr = raw_ptr as *const RezeKernelVTable;
    Ok(unsafe { vtable_ptr.read() })
}
