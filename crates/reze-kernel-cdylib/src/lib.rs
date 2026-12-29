//! Hot-reloadable geometry kernel compiled as a standalone Windows `cdylib`.

use reze_kernel_abi::{
    RezeKernelVTable, RezeStatus, REZE_ERR_BUFFER_LEN, REZE_ERR_INDEX_OOB, REZE_ERR_INVALID_ARG,
    REZE_ERR_NON_FINITE, REZE_ERR_NULL_PTR, REZE_KERNEL_ABI_MAGIC, REZE_KERNEL_ABI_VERSION,
    REZE_KERNEL_VTABLE_SIZE, REZE_OK,
};
#[cfg(feature = "stale-abi-size")]
use reze_kernel_abi::RezeKernelHeader;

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
        let (sin_t, cos_t) = theta.sin_cos();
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
            let inv_len = len_sq.sqrt().recip();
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
        let sdf = px.sin() * py.cos() + 0.5 * pz.sin();
        let d = amplitude * sdf;
        p[0] += n[0] * d;
        p[1] += n[1] * d;
        p[2] += n[2] * d;
    }

    REZE_OK
}

#[cfg_attr(feature = "stale-abi-size", allow(dead_code))]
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

#[cfg_attr(feature = "stale-abi-size", allow(dead_code))]
extern "C" fn kernel_param_tag_impl() -> u64 {
    let a = LIVE_TWIST_RATE.to_bits() as u64;
    let b = LIVE_DISPLACE_AMP.to_bits() as u64;
    let c = LIVE_DISPLACE_FREQ.to_bits() as u64;
    a ^ (b.rotate_left(21)) ^ (c.rotate_left(42))
}

const EFFECTIVE_MAGIC: u64 = if cfg!(feature = "stale-abi-magic") {
    0xDEAD_BEEF_DEAD_BEEF
} else {
    REZE_KERNEL_ABI_MAGIC
};

const EFFECTIVE_VERSION: u32 = if cfg!(feature = "stale-abi-version") {
    REZE_KERNEL_ABI_VERSION + 99
} else {
    REZE_KERNEL_ABI_VERSION
};

#[cfg_attr(feature = "stale-abi-size", allow(dead_code))]
static KERNEL_VTABLE: RezeKernelVTable = RezeKernelVTable {
    abi_magic: EFFECTIVE_MAGIC,
    abi_version: EFFECTIVE_VERSION,
    struct_size: REZE_KERNEL_VTABLE_SIZE,
    twist_warp: twist_warp_impl,
    recompute_normals: recompute_normals_impl,
    eval_sdf_displace: eval_sdf_displace_impl,
    apply_live_sculpt_step: apply_live_sculpt_step_impl,
    kernel_param_tag: kernel_param_tag_impl,
};

#[cfg(feature = "stale-abi-size")]
static STALE_SMALL_HEADER: RezeKernelHeader = RezeKernelHeader {
    abi_magic: REZE_KERNEL_ABI_MAGIC,
    abi_version: REZE_KERNEL_ABI_VERSION,
    struct_size: core::mem::size_of::<RezeKernelHeader>() as u32,
};

#[no_mangle]
pub extern "C" fn reze_kernel_vtable() -> *const RezeKernelVTable {
    #[cfg(feature = "stale-abi-size")]
    {
        (&STALE_SMALL_HEADER as *const RezeKernelHeader).cast()
    }
    #[cfg(not(feature = "stale-abi-size"))]
    {
        &KERNEL_VTABLE as *const RezeKernelVTable
    }
}
