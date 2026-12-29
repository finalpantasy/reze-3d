//! Zero-dependency hot-reloadable geometry kernel compiled as a standalone `cdylib`.
//! Inline `#[repr(C)]` vtable layout is ABI-compatible with `reze-kernel-abi` v1.
//!
//! Supports both standard `std` builds (default Cargo workspace) and `#![no_std]`
//! direct-`rustc` builds (`--cfg reze_no_std -C panic=abort`).

#![allow(unexpected_cfgs)]
#![cfg_attr(all(reze_no_std, not(test)), no_std)]

use core::mem::size_of;

#[cfg(reze_no_std)]
#[panic_handler]
fn reze_micro_panic(_info: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(reze_no_std)]
#[no_mangle]
pub extern "system" fn _DllMainCRTStartup(
    _hinst: *const u8,
    _reason: u32,
    _reserved: *const u8,
) -> i32 {
    1
}

#[cfg(reze_no_std)]
#[link(name = "vcruntime")]
extern "C" {}

#[cfg(reze_no_std)]
#[link(name = "ucrt")]
extern "C" {
    fn sinf(x: f32) -> f32;
    fn cosf(x: f32) -> f32;
    fn sqrtf(x: f32) -> f32;
}

#[inline(always)]
fn f32_sin_cos(x: f32) -> (f32, f32) {
    #[cfg(reze_no_std)]
    unsafe {
        (sinf(x), cosf(x))
    }
    #[cfg(not(reze_no_std))]
    {
        x.sin_cos()
    }
}

#[inline(always)]
fn f32_sin(x: f32) -> f32 {
    #[cfg(reze_no_std)]
    unsafe {
        sinf(x)
    }
    #[cfg(not(reze_no_std))]
    {
        x.sin()
    }
}

#[inline(always)]
fn f32_cos(x: f32) -> f32 {
    #[cfg(reze_no_std)]
    unsafe {
        cosf(x)
    }
    #[cfg(not(reze_no_std))]
    {
        x.cos()
    }
}

#[inline(always)]
fn f32_sqrt(x: f32) -> f32 {
    #[cfg(reze_no_std)]
    unsafe {
        sqrtf(x)
    }
    #[cfg(not(reze_no_std))]
    {
        x.sqrt()
    }
}

pub const REZE_KERNEL_ABI_MAGIC: u64 = 0x4C4E_524B_455A_4552;
pub const REZE_KERNEL_ABI_VERSION: u32 = 1;

pub type RezeStatus = i32;

pub const REZE_OK: RezeStatus = 0;
pub const REZE_ERR_NULL_PTR: RezeStatus = -1;
pub const REZE_ERR_INVALID_ARG: RezeStatus = -2;
pub const REZE_ERR_BUFFER_LEN: RezeStatus = -3;
pub const REZE_ERR_NON_FINITE: RezeStatus = -4;
pub const REZE_ERR_INDEX_OOB: RezeStatus = -5;

#[repr(C)]
#[derive(Clone, Copy)]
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

const LIVE_TWIST_RATE: f32 = 0.35;
const LIVE_DISPLACE_AMP: f32 = 0.045;
const LIVE_DISPLACE_FREQ: f32 = 3.00;

#[inline]
fn validate_xyz_len(vertex_count: usize) -> Result<usize, RezeStatus> {
    if vertex_count == 0 {
        return Err(REZE_ERR_INVALID_ARG);
    }
    vertex_count.checked_mul(3).ok_or(REZE_ERR_BUFFER_LEN)
}

unsafe extern "C" fn twist_warp_impl(
    positions_xyz: *mut f32,
    vertex_count: usize,
    twist_rate: f32,
) -> RezeStatus {
    if positions_xyz.is_null() {
        return REZE_ERR_NULL_PTR;
    }
    if !twist_rate.is_finite() {
        return REZE_ERR_NON_FINITE;
    }
    let float_len = match validate_xyz_len(vertex_count) {
        Ok(n) => n,
        Err(code) => return code,
    };

    let pos = unsafe { core::slice::from_raw_parts_mut(positions_xyz, float_len) };
    for chunk in pos.chunks_exact_mut(3) {
        let x = chunk[0];
        let y = chunk[1];
        let z = chunk[2];
        let theta = y * twist_rate;
        let (sin_t, cos_t) = f32_sin_cos(theta);
        chunk[0] = x * cos_t - z * sin_t;
        chunk[2] = x * sin_t + z * cos_t;
    }
    REZE_OK
}

unsafe extern "C" fn recompute_normals_impl(
    positions_xyz: *const f32,
    vertex_count: usize,
    indices: *const u32,
    index_count: usize,
    out_normals_xyz: *mut f32,
) -> RezeStatus {
    if positions_xyz.is_null() || indices.is_null() || out_normals_xyz.is_null() {
        return REZE_ERR_NULL_PTR;
    }
    if index_count == 0 || index_count % 3 != 0 {
        return REZE_ERR_INVALID_ARG;
    }
    let float_len = match validate_xyz_len(vertex_count) {
        Ok(n) => n,
        Err(code) => return code,
    };

    let pos = unsafe { core::slice::from_raw_parts(positions_xyz, float_len) };
    let idx = unsafe { core::slice::from_raw_parts(indices, index_count) };
    let norm = unsafe { core::slice::from_raw_parts_mut(out_normals_xyz, float_len) };

    norm.fill(0.0);

    for tri in idx.chunks_exact(3) {
        let i0 = tri[0] as usize;
        let i1 = tri[1] as usize;
        let i2 = tri[2] as usize;
        if i0 >= vertex_count || i1 >= vertex_count || i2 >= vertex_count {
            return REZE_ERR_INDEX_OOB;
        }
        let b0 = i0 * 3;
        let b1 = i1 * 3;
        let b2 = i2 * 3;

        let e1x = pos[b1] - pos[b0];
        let e1y = pos[b1 + 1] - pos[b0 + 1];
        let e1z = pos[b1 + 2] - pos[b0 + 2];

        let e2x = pos[b2] - pos[b0];
        let e2y = pos[b2 + 1] - pos[b0 + 1];
        let e2z = pos[b2 + 2] - pos[b0 + 2];

        let fnx = e1y * e2z - e1z * e2y;
        let fny = e1z * e2x - e1x * e2z;
        let fnz = e1x * e2y - e1y * e2x;

        norm[b0] += fnx;
        norm[b0 + 1] += fny;
        norm[b0 + 2] += fnz;

        norm[b1] += fnx;
        norm[b1 + 1] += fny;
        norm[b1 + 2] += fnz;

        norm[b2] += fnx;
        norm[b2 + 1] += fny;
        norm[b2 + 2] += fnz;
    }

    for n in norm.chunks_exact_mut(3) {
        let len_sq = n[0] * n[0] + n[1] * n[1] + n[2] * n[2];
        if len_sq > 1.0e-20 {
            let inv_len = f32_sqrt(len_sq).recip();
            n[0] *= inv_len;
            n[1] *= inv_len;
            n[2] *= inv_len;
        } else {
            n[0] = 0.0;
            n[1] = 1.0;
            n[2] = 0.0;
        }
    }

    REZE_OK
}

unsafe extern "C" fn eval_sdf_displace_impl(
    positions_xyz: *mut f32,
    normals_xyz: *const f32,
    vertex_count: usize,
    amplitude: f32,
    frequency: f32,
) -> RezeStatus {
    if positions_xyz.is_null() || normals_xyz.is_null() {
        return REZE_ERR_NULL_PTR;
    }
    if !amplitude.is_finite() || !frequency.is_finite() {
        return REZE_ERR_NON_FINITE;
    }
    let float_len = match validate_xyz_len(vertex_count) {
        Ok(n) => n,
        Err(code) => return code,
    };

    let pos = unsafe { core::slice::from_raw_parts_mut(positions_xyz, float_len) };
    let norm = unsafe { core::slice::from_raw_parts(normals_xyz, float_len) };

    for (p, n) in pos.chunks_exact_mut(3).zip(norm.chunks_exact(3)) {
        let px = p[0] * frequency;
        let py = p[1] * frequency;
        let pz = p[2] * frequency;
        let sdf = f32_sin(px) * f32_cos(py) + 0.5 * f32_sin(pz);
        let d = amplitude * sdf;
        p[0] += n[0] * d;
        p[1] += n[1] * d;
        p[2] += n[2] * d;
    }

    REZE_OK
}

unsafe extern "C" fn apply_live_sculpt_step_impl(
    positions_xyz: *mut f32,
    normals_xyz: *mut f32,
    vertex_count: usize,
    indices: *const u32,
    index_count: usize,
) -> RezeStatus {
    let rc = unsafe { twist_warp_impl(positions_xyz, vertex_count, LIVE_TWIST_RATE) };
    if rc != REZE_OK {
        return rc;
    }
    let rc = unsafe {
        recompute_normals_impl(
            positions_xyz,
            vertex_count,
            indices,
            index_count,
            normals_xyz,
        )
    };
    if rc != REZE_OK {
        return rc;
    }
    let rc = unsafe {
        eval_sdf_displace_impl(
            positions_xyz,
            normals_xyz,
            vertex_count,
            LIVE_DISPLACE_AMP,
            LIVE_DISPLACE_FREQ,
        )
    };
    if rc != REZE_OK {
        return rc;
    }
    unsafe {
        recompute_normals_impl(
            positions_xyz,
            vertex_count,
            indices,
            index_count,
            normals_xyz,
        )
    }
}

extern "C" fn kernel_param_tag_impl() -> u64 {
    let a = LIVE_TWIST_RATE.to_bits() as u64;
    let b = LIVE_DISPLACE_AMP.to_bits() as u64;
    let c = LIVE_DISPLACE_FREQ.to_bits() as u64;
    a ^ (b.rotate_left(21)) ^ (c.rotate_left(42))
}

static KERNEL_VTABLE: RezeKernelVTable = RezeKernelVTable {
    abi_magic: REZE_KERNEL_ABI_MAGIC,
    abi_version: REZE_KERNEL_ABI_VERSION,
    struct_size: REZE_KERNEL_VTABLE_SIZE,
    twist_warp: twist_warp_impl,
    recompute_normals: recompute_normals_impl,
    eval_sdf_displace: eval_sdf_displace_impl,
    apply_live_sculpt_step: apply_live_sculpt_step_impl,
    kernel_param_tag: kernel_param_tag_impl,
};

#[no_mangle]
pub extern "C" fn reze_kernel_vtable() -> *const RezeKernelVTable {
    &KERNEL_VTABLE as *const RezeKernelVTable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn micro_kernel_vtable_and_sculpt_work() {
        let vt = unsafe { &*reze_kernel_vtable() };
        assert_eq!(vt.abi_magic, REZE_KERNEL_ABI_MAGIC);
        assert_eq!(vt.abi_version, REZE_KERNEL_ABI_VERSION);
        assert_eq!(vt.struct_size, REZE_KERNEL_VTABLE_SIZE);
        assert_ne!((vt.kernel_param_tag)(), 0);

        let mut pos = [0.0f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let mut norm = [0.0f32; 9];
        let idx = [0u32, 1, 2];
        let rc = unsafe {
            (vt.apply_live_sculpt_step)(pos.as_mut_ptr(), norm.as_mut_ptr(), 3, idx.as_ptr(), 3)
        };
        assert_eq!(rc, REZE_OK);
        assert!(pos.iter().all(|v| v.is_finite()));
        assert!(norm.iter().all(|v| v.is_finite()));
    }
}
