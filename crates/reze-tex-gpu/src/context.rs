//! Persistent Vulkan compute context (`wgpu` 30.0.2) and `512x512` VRAM-tile-streaming
//! execution engine (`max resident GPU working set < 96 MB` even for `4096x4096` `8x8` tiles).

use crate::bvh_uv::{GpuMeshPackage, UV_GRID_DIM};
use crate::finish_prep::{prepare_finish_job, prepare_legacy_job, PreparedBakeJob};
use bytemuck::{Pod, Zeroable};
use reze_tex::bake::MeshBakeOptions;
use reze_tex::recipes::{compute_stats, RawMaps};
use reze_types::finish::{Layer, Mark};
use reze_types::{MeshData, RezeError, RezeResult, TextureRecipe};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::Instant;

pub const TILE_DIM: u32 = 512;
pub const TILE_HALO: u32 = 16;
pub const PADDED_DIM: u32 = TILE_DIM + 2 * TILE_HALO; // 544

const N_PAD: usize = (PADDED_DIM * PADDED_DIM) as usize; // 295,936
const N_OUT: usize = (TILE_DIM * TILE_DIM) as usize; // 262,144
const MAX_MASK_STACK: usize = 4;
const PASS_STRIDE: usize = 256;
const MAX_PASS_SLOTS: usize = 256;

fn gpu_trace_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("REZE_GPU_TRACE").is_ok_and(|v| v != "0" && !v.is_empty()))
}

macro_rules! gtrace {
    ($($arg:tt)*) => {
        if gpu_trace_on() {
            eprintln!("[reze-gpu] {}", format_args!($($arg)*));
        }
    };
}

/// Hard ceiling enforced for total resident GPU buffer allocations (`96 MiB`).
pub const MAX_RESIDENT_VRAM_BYTES: usize = 96 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DilationMode {
    /// Exact 6-pass 4-neighbor priority dilation matching `reze_tex::finish::bake`.
    ExactSixPass,
    /// Tile-border-aware Jump-Flooding Algorithm (JFA) up to `max_dist <= TILE_HALO` (`16`).
    JumpFlood { max_dist: u32 },
}

#[derive(Debug, Clone, Copy)]
pub struct GpuFinishConfig {
    /// Casts 1 BVH occlusion ray per projected text/image stamp texel to prevent bleed-through.
    pub stamp_bvh_occlusion: bool,
    /// Computes 4x rotated-grid supersampled coverage in the UV raster pass.
    pub supersample_coverage: bool,
    /// Optional GPU BVH cosine-hemisphere cavity AO blend strength (`0.0` = match `finish.rs` base AO).
    pub raycast_ao_strength: f32,
    /// Number of cosine-weighted hemisphere rays per texel when BVH cavity AO is active.
    pub ao_rays: u32,
    /// UV gutter dilation mode (`ExactSixPass` for `finish.rs` parity, `JumpFlood` for JFA).
    pub dilation: DilationMode,
}

impl Default for GpuFinishConfig {
    fn default() -> Self {
        Self {
            stamp_bvh_occlusion: true,
            supersample_coverage: true,
            raycast_ao_strength: 0.0,
            ao_rays: 16,
            dilation: DilationMode::ExactSixPass,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct GpuTileMetrics {
    pub size: u32,
    pub tile_dim: u32,
    pub halo_px: u32,
    pub tiles_x: u32,
    pub tiles_y: u32,
    pub tile_count: u32,
    pub tile_working_gpu_bytes: usize,
    pub static_gpu_bytes: usize,
    pub peak_resident_vram_bytes: usize,
    pub prep_ms: f64,
    pub upload_ms: f64,
    pub gpu_tiles_ms: f64,
    pub readback_ms: f64,
    pub total_ms: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RasterUniforms {
    tile_rect: [u32; 4],
    cfg: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct DilateUniforms {
    tile_rect: [u32; 4],
    cfg: [u32; 4],
}

/// Reusable fixed-size (`~30.5 MiB`) GPU working buffers for streaming `512x512` (`544x544` padded) tiles.
struct TileWorkerPool {
    tile_hit_buf: wgpu::Buffer,
    tile_pbr_a: wgpu::Buffer,
    tile_pbr_b: wgpu::Buffer,
    tile_pbr_saved: wgpu::Buffer,
    tile_mask_buf: wgpu::Buffer,
    tile_jfa_a: wgpu::Buffer,
    tile_jfa_b: wgpu::Buffer,
    tile_out_gpu: wgpu::Buffer,
    tile_staging: [wgpu::Buffer; 2],
    raster_ubuf: wgpu::Buffer,
    pass_ubuf: wgpu::Buffer,
    dilate_ubufs: [wgpu::Buffer; 10],
    working_bytes: usize,
}

impl TileWorkerPool {
    fn new(device: &wgpu::Device) -> Self {
        use wgpu::BufferUsages as U;
        let mut total = 0usize;
        let mut alloc = |label: &str, size: usize, usage: U| -> wgpu::Buffer {
            let aligned = size.max(64).next_multiple_of(16);
            total += aligned;
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: aligned as u64,
                usage,
                mapped_at_creation: false,
            })
        };

        let tile_hit_buf = alloc("reze_tile_hits", N_PAD * 16, U::STORAGE);
        let tile_pbr_a = alloc("reze_tile_pbr_a", N_PAD * 12, U::STORAGE | U::COPY_SRC);
        let tile_pbr_b = alloc("reze_tile_pbr_b", N_PAD * 12, U::STORAGE | U::COPY_DST);
        let tile_pbr_saved = alloc("reze_tile_pbr_saved", N_PAD * 12, U::STORAGE | U::COPY_DST);
        let tile_mask_buf = alloc("reze_tile_mask_stack", MAX_MASK_STACK * N_PAD * 4, U::STORAGE);
        let tile_jfa_a = alloc("reze_tile_jfa_a", N_PAD * 4, U::STORAGE);
        let tile_jfa_b = alloc("reze_tile_jfa_b", N_PAD * 4, U::STORAGE);
        let tile_out_gpu = alloc("reze_tile_out", N_OUT * 12, U::STORAGE | U::COPY_SRC);
        let tile_staging = [
            alloc("reze_tile_stage_0", N_OUT * 12, U::COPY_DST | U::MAP_READ),
            alloc("reze_tile_stage_1", N_OUT * 12, U::COPY_DST | U::MAP_READ),
        ];
        let raster_ubuf = alloc(
            "reze_raster_u",
            std::mem::size_of::<RasterUniforms>(),
            U::UNIFORM | U::COPY_DST,
        );
        let pass_ubuf = alloc(
            "reze_pass_u",
            MAX_PASS_SLOTS * PASS_STRIDE,
            U::UNIFORM | U::COPY_DST,
        );
        let dilate_ubufs = std::array::from_fn(|i| {
            alloc(
                &format!("reze_dilate_u_{i}"),
                std::mem::size_of::<DilateUniforms>(),
                U::UNIFORM | U::COPY_DST,
            )
        });

        Self {
            tile_hit_buf,
            tile_pbr_a,
            tile_pbr_b,
            tile_pbr_saved,
            tile_mask_buf,
            tile_jfa_a,
            tile_jfa_b,
            tile_out_gpu,
            tile_staging,
            raster_ubuf,
            pass_ubuf,
            dilate_ubufs,
            working_bytes: total,
        }
    }
}

pub struct GpuBakeContext {
    adapter_name: String,
    device: wgpu::Device,
    queue: wgpu::Queue,
    trouble: Arc<Mutex<Option<String>>>,
    raster_bgl: wgpu::BindGroupLayout,
    raster_pipe: wgpu::ComputePipeline,
    shade_bgl: wgpu::BindGroupLayout,
    base_ao_pipe: wgpu::ComputePipeline,
    stamps_pipe: wgpu::ComputePipeline,
    layer_basic_pipe: wgpu::ComputePipeline,
    layer_rust_pipe: wgpu::ComputePipeline,
    layer_water_pipe: wgpu::ComputePipeline,
    mask_simple_pipe: wgpu::ComputePipeline,
    mask_bvh_pipe: wgpu::ComputePipeline,
    mask_grid_pipe: wgpu::ComputePipeline,
    mask_letters_pipe: wgpu::ComputePipeline,
    coat_blend_pipe: wgpu::ComputePipeline,
    pack_tangent_pipe: wgpu::ComputePipeline,
    legacy_pipe: wgpu::ComputePipeline,
    dilate_bgl: wgpu::BindGroupLayout,
    dilate_4n_pipe: wgpu::ComputePipeline,
    jfa_init_pipe: wgpu::ComputePipeline,
    jfa_step_pipe: wgpu::ComputePipeline,
    jfa_apply_pipe: wgpu::ComputePipeline,
    crop_pipe: wgpu::ComputePipeline,
    ao_pipe: OnceLock<Result<(wgpu::BindGroupLayout, wgpu::ComputePipeline), String>>,
    pool: Mutex<TileWorkerPool>,
}

fn bgl_entry(binding: u32, uniform: bool, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    bgl_entry_dyn(binding, uniform, read_only, false)
}

fn bgl_entry_dyn(
    binding: u32,
    uniform: bool,
    read_only: bool,
    dynamic: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: if uniform {
                wgpu::BufferBindingType::Uniform
            } else {
                wgpu::BufferBindingType::Storage { read_only }
            },
            has_dynamic_offset: dynamic,
            min_binding_size: if dynamic {
                std::num::NonZeroU64::new(std::mem::size_of::<crate::finish_prep::ShadeUniforms>() as u64)
            } else {
                None
            },
        },
        count: None,
    }
}

impl GpuBakeContext {
    /// Returns the shared lazy-initialized Vulkan compute context, or an error if `REZE_GPU=off`
    /// or no Vulkan GPU adapter is available.
    pub fn shared() -> Result<Arc<Self>, String> {
        if std::env::var("REZE_GPU").is_ok_and(|v| v == "off" || v == "0") {
            return Err("GPU baking disabled by REZE_GPU=off".to_string());
        }
        static SHARED: OnceLock<Result<Arc<GpuBakeContext>, String>> = OnceLock::new();
        SHARED.get_or_init(|| Self::new().map(Arc::new)).clone()
    }

    /// Creates a fresh Vulkan compute context with small `4..16 MiB` suballocation blocks
    /// so driver memory footprint stays `< 96 MB`.
    pub fn new() -> Result<Self, String> {
        Self::init_with_backends(wgpu::Backends::VULKAN, false)
    }

    pub(crate) fn init_with_backends(
        backends: wgpu::Backends,
        allow_cpu: bool,
    ) -> Result<Self, String> {
        let t_init = Instant::now();
        gtrace!("init: creating Instance");
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::empty(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let mut adapters = pollster::block_on(instance.enumerate_adapters(backends));
        if !allow_cpu {
            adapters.retain(|a| a.get_info().device_type != wgpu::DeviceType::Cpu);
        }
        adapters.sort_by_key(|a| a.get_info().device_type != wgpu::DeviceType::DiscreteGpu);

        let adapter = adapters
            .into_iter()
            .next()
            .ok_or_else(|| "no Vulkan GPU adapter available".to_string())?;
        let info = adapter.get_info();
        gtrace!(
            "init: picked adapter '{}' in {:.1} ms; requesting device",
            info.name,
            t_init.elapsed().as_secs_f64() * 1000.0
        );

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("reze-tex-gpu"),
            required_features: wgpu::Features::empty(),
            required_limits: adapter.limits(),
            memory_hints: wgpu::MemoryHints::Manual {
                suballocated_device_memory_block_size: (4 << 20)..(16 << 20),
            },
            trace: wgpu::Trace::Off,
            experimental_features: wgpu::ExperimentalFeatures::disabled(),
        }))
        .map_err(|e| format!("Vulkan device init failed on {}: {e}", info.name))?;

        let trouble = Arc::new(Mutex::new(None::<String>));
        {
            let t = trouble.clone();
            device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
                let msg = match e {
                    wgpu::Error::OutOfMemory { .. } => "Vulkan GPU out of memory".to_string(),
                    other => format!("Vulkan error: {other}"),
                };
                t.lock().unwrap_or_else(|p| p.into_inner()).get_or_insert(msg);
            }));
        }
        {
            let t = trouble.clone();
            device.set_device_lost_callback(move |_, why| {
                t.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get_or_insert(format!("Vulkan device lost: {why}"));
            });
        }

        let t_pipe = Instant::now();
        gtrace!(
            "init: device ready in {:.1} ms; compiling WGSL modules",
            t_init.elapsed().as_secs_f64() * 1000.0
        );
        let raster_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("uv_raster_tile"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/uv_raster_tile.wgsl").into()),
        });
        let shade_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("finish_shade_tile"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/finish_shade_tile.wgsl").into()),
        });
        let dilate_mod = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("gutter_dilate_tile"),
            source: wgpu::ShaderSource::Wgsl(
                include_str!("shaders/gutter_dilate_tile.wgsl").into(),
            ),
        });

        let raster_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("raster_bgl"),
            entries: &[
                bgl_entry(0, true, true),
                bgl_entry(1, false, true),
                bgl_entry(2, false, true),
                bgl_entry(3, false, true),
                bgl_entry(4, false, false),
            ],
        });
        let shade_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shade_bgl"),
            entries: &[
                bgl_entry_dyn(0, true, true, true),
                bgl_entry(1, false, true),
                bgl_entry(2, false, true),
                bgl_entry(3, false, true),
                bgl_entry(4, false, true),
                bgl_entry(5, false, true),
                bgl_entry(6, false, true),
                bgl_entry(7, false, true),
                bgl_entry(8, false, false),
                bgl_entry(9, false, false),
                bgl_entry(10, false, false),
                bgl_entry(11, false, false),
            ],
        });
        let dilate_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("dilate_bgl"),
            entries: &[
                bgl_entry(0, true, true),
                bgl_entry(1, false, true),
                bgl_entry(2, false, false),
                bgl_entry(3, false, true),
                bgl_entry(4, false, false),
            ],
        });

        let make_pipe = |label: &str, bgl: &wgpu::BindGroupLayout, module: &wgpu::ShaderModule, ep: &str| {
            let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: &[Some(bgl)],
                immediate_size: 0,
            });
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                module,
                entry_point: Some(ep),
                compilation_options: Default::default(),
                cache: None,
            })
        };

        let timed_pipe = |label: &str, bgl: &wgpu::BindGroupLayout, module: &wgpu::ShaderModule, ep: &str| {
            let tp = Instant::now();
            gtrace!("init: compiling {label}...");
            let p = make_pipe(label, bgl, module, ep);
            gtrace!("init: {label} ready ({:.1} ms)", tp.elapsed().as_secs_f64() * 1000.0);
            p
        };

        let raster_pipe = timed_pipe("raster_pipe", &raster_bgl, &raster_mod, "main");
        let base_ao_pipe = timed_pipe("base_ao", &shade_bgl, &shade_mod, "cs_base_ao");
        let stamps_pipe = timed_pipe("stamps", &shade_bgl, &shade_mod, "cs_stamps");
        let layer_basic_pipe = timed_pipe("layer_basic", &shade_bgl, &shade_mod, "cs_layer_basic");
        let layer_rust_pipe = timed_pipe("layer_rust", &shade_bgl, &shade_mod, "cs_layer_rust");
        let layer_water_pipe = timed_pipe("layer_water", &shade_bgl, &shade_mod, "cs_layer_water");
        let mask_simple_pipe = timed_pipe("mask_simple", &shade_bgl, &shade_mod, "cs_mask_simple");
        let mask_bvh_pipe = timed_pipe("mask_bvh", &shade_bgl, &shade_mod, "cs_mask_bvh");
        let mask_grid_pipe = timed_pipe("mask_grid", &shade_bgl, &shade_mod, "cs_mask_grid");
        let mask_letters_pipe = timed_pipe("mask_letters", &shade_bgl, &shade_mod, "cs_mask_letters");
        let coat_blend_pipe = timed_pipe("coat_blend", &shade_bgl, &shade_mod, "cs_coat_blend");
        let pack_tangent_pipe = timed_pipe("pack_tangent", &shade_bgl, &shade_mod, "cs_pack_tangent");
        let legacy_pipe = timed_pipe("legacy_pipe", &shade_bgl, &shade_mod, "main_legacy");
        let dilate_4n_pipe = timed_pipe("dilate_4n", &dilate_bgl, &dilate_mod, "dilate_step_4n");
        let jfa_init_pipe = timed_pipe("jfa_init", &dilate_bgl, &dilate_mod, "jfa_init");
        let jfa_step_pipe = timed_pipe("jfa_step", &dilate_bgl, &dilate_mod, "jfa_step");
        let jfa_apply_pipe = timed_pipe("jfa_apply", &dilate_bgl, &dilate_mod, "jfa_apply");
        let crop_pipe = timed_pipe("crop_tile", &dilate_bgl, &dilate_mod, "crop_tile");
        gtrace!("init: all pipes ready (+{:.1} ms)", t_pipe.elapsed().as_secs_f64() * 1000.0);

        let pool = TileWorkerPool::new(&device);
        if let Some(err) = trouble.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Err(err);
        }

        Ok(Self {
            adapter_name: info.name,
            device,
            queue,
            trouble,
            raster_bgl,
            raster_pipe,
            shade_bgl,
            base_ao_pipe,
            stamps_pipe,
            layer_basic_pipe,
            layer_rust_pipe,
            layer_water_pipe,
            mask_simple_pipe,
            mask_bvh_pipe,
            mask_grid_pipe,
            mask_letters_pipe,
            coat_blend_pipe,
            pack_tangent_pipe,
            legacy_pipe,
            dilate_bgl,
            dilate_4n_pipe,
            jfa_init_pipe,
            jfa_step_pipe,
            jfa_apply_pipe,
            crop_pipe,
            ao_pipe: OnceLock::new(),
            pool: Mutex::new(pool),
        })
    }

    pub(crate) fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub(crate) fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub(crate) fn check_health_str(&self) -> Result<(), String> {
        if let Some(err) = self.trouble.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Err(err);
        }
        Ok(())
    }

    pub(crate) fn upload_ao_buffer(&self, label: &str, bytes: &[u8]) -> RezeResult<(wgpu::Buffer, usize)> {
        self.upload_static_buffer(label, bytes)
    }

    pub(crate) fn ao_pipeline(&self) -> Result<(wgpu::BindGroupLayout, wgpu::ComputePipeline), String> {
        self.ao_pipe
            .get_or_init(|| {
                let module = self.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some("ao_hidden"),
                    source: wgpu::ShaderSource::Wgsl(include_str!("shaders/ao_hidden.wgsl").into()),
                });
                let bgl = self.device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                    label: Some("ao_bgl"),
                    entries: &[
                        bgl_entry(0, true, true),
                        bgl_entry(1, false, true),
                        bgl_entry(2, false, true),
                        bgl_entry(3, false, true),
                        bgl_entry(4, false, false),
                    ],
                });
                let layout = self.device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some("ao_pipe_layout"),
                    bind_group_layouts: &[Some(&bgl)],
                    immediate_size: 0,
                });
                let pipe = self.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("ao_hidden_pipe"),
                    layout: Some(&layout),
                    module: &module,
                    entry_point: Some("main"),
                    compilation_options: Default::default(),
                    cache: None,
                });
                self.check_health_str()?;
                Ok((bgl, pipe))
            })
            .clone()
    }

    /// Builds a reusable Vulkan BVH scene for batch `hidden()` AO queries.
    pub fn ao_scene(
        self: &Arc<Self>,
        triangles: &[[[f64; 3]; 3]],
        max_bytes: u64,
    ) -> Result<crate::ao::AoScene, String> {
        crate::ao::AoScene::new(Arc::clone(self), triangles, max_bytes)
    }

    pub fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    fn check_health(&self) -> RezeResult<()> {
        if let Some(err) = self.trouble.lock().unwrap_or_else(|p| p.into_inner()).clone() {
            return Err(RezeError::texture(err));
        }
        Ok(())
    }

    fn upload_static_buffer(&self, label: &str, bytes: &[u8]) -> RezeResult<(wgpu::Buffer, usize)> {
        let max_bind = self
            .device
            .limits()
            .max_storage_buffer_binding_size
            .min(self.device.limits().max_buffer_size) as usize;
        let alloc_len = bytes.len().max(64).next_multiple_of(16);
        if alloc_len > max_bind {
            return Err(RezeError::texture(format!(
                "GPU buffer '{label}' ({} MiB) exceeds device binding limit ({} MiB)",
                alloc_len >> 20,
                max_bind >> 20
            )));
        }
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: alloc_len as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        // Stream upload in <= 16 MiB chunks so staging memory never spikes.
        const CHUNK: usize = 16 << 20;
        for (ci, part) in bytes.chunks(CHUNK).enumerate() {
            if !part.is_empty() {
                self.queue.write_buffer(&buf, (ci * CHUNK) as u64, part);
            }
        }
        self.queue.submit([]);
        self.check_health()?;
        Ok((buf, alloc_len))
    }

    /// Bakes a `TextureRecipe::Finish` recipe onto `mesh` at `size x size` via `512x512` VRAM tile streaming.
    #[allow(clippy::too_many_arguments)]
    pub fn bake_finish_gpu(
        &self,
        mesh: &MeshData,
        size: u32,
        base: &TextureRecipe,
        layers: &[Layer],
        marks: &[Mark],
        seed: u64,
        cfg: GpuFinishConfig,
    ) -> RezeResult<(RawMaps, GpuTileMetrics)> {
        validate_bake_size(size)?;
        let t0 = Instant::now();
        gtrace!("bake_finish_gpu: size={size} building GpuMeshPackage");
        let mesh_pkg = GpuMeshPackage::build(mesh, size, false)?;
        gtrace!(
            "bake_finish_gpu: mesh_pkg ready (+{:.1} ms), preparing job",
            t0.elapsed().as_secs_f64() * 1000.0
        );
        let job = prepare_finish_job(
            mesh,
            mesh_pkg.lo,
            mesh_pkg.hi,
            mesh_pkg.diag,
            mesh_pkg.bvh.nodes.len() as u32,
            mesh_pkg.bvh.tris.len() as u32,
            size,
            base,
            layers,
            marks,
            seed,
            cfg.stamp_bvh_occlusion,
            cfg.supersample_coverage,
            cfg.raycast_ao_strength,
            cfg.ao_rays,
        )?;
        let prep_ms = t0.elapsed().as_secs_f64() * 1000.0;
        self.execute_tiled_job(&mesh_pkg, &job, size, cfg.dilation, prep_ms, t0, u64::MAX)
    }

    /// Drop-in GPU equivalent of `reze_tex::bake_mesh_raw_maps` supporting BOTH `TextureRecipe::Finish`
    /// and legacy `MeshBakeOptions` recipes via `512x512` VRAM tile streaming.
    /// Vulkan-only; returns `Err` on unsupported/over-budget/decals with NO hidden CPU fallback.
    pub fn bake_mesh_raw_maps_gpu(
        &self,
        mesh: &MeshData,
        opts: &MeshBakeOptions,
    ) -> RezeResult<RawMaps> {
        self.bake_mesh_raw_maps_gpu_budget(mesh, opts, MAX_RESIDENT_VRAM_BYTES as u64)
    }

    /// Same as `bake_mesh_raw_maps_gpu` with an explicit pre-allocation GPU byte budget.
    pub fn bake_mesh_raw_maps_gpu_budget(
        &self,
        mesh: &MeshData,
        opts: &MeshBakeOptions,
        max_bytes: u64,
    ) -> RezeResult<RawMaps> {
        let pre_est = estimate_bake_bytes(mesh, opts.size);
        if max_bytes == 0 || pre_est > max_bytes {
            return Err(RezeError::texture(format!(
                "GPU bake exceeds max_bytes budget before allocation (estimated {pre_est} B > {max_bytes} B)"
            )));
        }
        let cfg = match &opts.base_recipe {
            TextureRecipe::Finish { .. } => GpuFinishConfig::default(),
            _ => GpuFinishConfig {
                dilation: DilationMode::JumpFlood {
                    max_dist: (opts.size / 64).clamp(4, 16),
                },
                ..GpuFinishConfig::default()
            },
        };
        let (raw, _) = self.bake_mesh_raw_maps_with_metrics_budget(mesh, opts, cfg, max_bytes)?;
        Ok(raw)
    }

    pub fn bake_mesh_raw_maps_with_metrics(
        &self,
        mesh: &MeshData,
        opts: &MeshBakeOptions,
        cfg: GpuFinishConfig,
    ) -> RezeResult<(RawMaps, GpuTileMetrics)> {
        self.bake_mesh_raw_maps_with_metrics_budget(mesh, opts, cfg, u64::MAX)
    }

    pub fn bake_mesh_raw_maps_with_metrics_budget(
        &self,
        mesh: &MeshData,
        opts: &MeshBakeOptions,
        cfg: GpuFinishConfig,
        max_bytes: u64,
    ) -> RezeResult<(RawMaps, GpuTileMetrics)> {
        if opts.base_recipe.contains_card_atlas() {
            return Err(RezeError::texture(
                "card atlas cannot be a mesh bake base: RGB-only bake loses alpha",
            ));
        }
        validate_bake_size(opts.size)?;
        let pre_est = estimate_bake_bytes(mesh, opts.size);
        if max_bytes == 0 || pre_est > max_bytes {
            return Err(RezeError::texture(format!(
                "GPU bake exceeds max_bytes budget before allocation (estimated {pre_est} B > {max_bytes} B)"
            )));
        }
        let t0 = Instant::now();
        if let TextureRecipe::Finish {
            base,
            layers,
            marks,
        } = &opts.base_recipe
        {
            let mesh_pkg = GpuMeshPackage::build(mesh, opts.size, false)?;
            let job = prepare_finish_job(
                mesh,
                mesh_pkg.lo,
                mesh_pkg.hi,
                mesh_pkg.diag,
                mesh_pkg.bvh.nodes.len() as u32,
                mesh_pkg.bvh.tris.len() as u32,
                opts.size,
                base,
                layers,
                marks,
                opts.seed,
                cfg.stamp_bvh_occlusion,
                cfg.supersample_coverage,
                cfg.raycast_ao_strength,
                cfg.ao_rays,
            )?;
            let prep_ms = t0.elapsed().as_secs_f64() * 1000.0;
            return self.execute_tiled_job(
                &mesh_pkg,
                &job,
                opts.size,
                cfg.dilation,
                prep_ms,
                t0,
                max_bytes,
            );
        }

        if !opts.decals.is_empty() {
            return Err(RezeError::texture(
                "GPU legacy decal baking is unsupported; no hidden CPU fallback",
            ));
        }

        let mesh_pkg = GpuMeshPackage::build(mesh, opts.size, true)?;
        let job = prepare_legacy_job(
            mesh_pkg.lo,
            mesh_pkg.hi,
            mesh_pkg.diag,
            mesh_pkg.bvh.tris.len() as u32,
            opts.size,
            &opts.base_recipe,
            opts.edge_wear,
            opts.cavity_ao,
            opts.height_weathering,
            opts.ground_y,
            opts.mud_color,
            &opts.decals,
            opts.seed,
            cfg.ao_rays.max(16),
        )?;
        let prep_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let dilation = DilationMode::JumpFlood {
            max_dist: (opts.size / 64).clamp(4, 16),
        };
        self.execute_tiled_job(&mesh_pkg, &job, opts.size, dilation, prep_ms, t0, max_bytes)
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_tiled_job(
        &self,
        mesh_pkg: &GpuMeshPackage,
        job: &PreparedBakeJob,
        size: u32,
        dilation: DilationMode,
        prep_ms: f64,
        t0: Instant,
        max_bytes: u64,
    ) -> RezeResult<(RawMaps, GpuTileMetrics)> {
        self.check_health()?;
        let pool = self.pool.lock().unwrap_or_else(|p| p.into_inner());

        // Pre-allocation budget check BEFORE uploading static buffers.
        let est_static = (mesh_pkg.byte_len() + job.static_gpu_bytes()) as u64;
        let est_peak = (pool.working_bytes as u64).saturating_add(est_static);
        if est_peak > max_bytes {
            return Err(RezeError::texture(format!(
                "GPU bake exceeds max_bytes budget before static buffer upload ({est_peak} B > {max_bytes} B)"
            )));
        }

        // Upload static per-bake buffers ONCE.
        let t_up = Instant::now();
        let mut all_nodes = Vec::with_capacity(mesh_pkg.bvh.nodes.len() + job.extra_bvh_nodes.len());
        all_nodes.extend_from_slice(&mesh_pkg.bvh.nodes);
        all_nodes.extend_from_slice(&job.extra_bvh_nodes);

        let mut all_btris = Vec::with_capacity(mesh_pkg.bvh.tris.len() + job.extra_bvh_tris.len());
        all_btris.extend_from_slice(&mesh_pkg.bvh.tris);
        all_btris.extend_from_slice(&job.extra_bvh_tris);

        let mut static_bytes = 0usize;
        let (rtris_buf, b0) =
            self.upload_static_buffer("render_tris", bytemuck::cast_slice(&mesh_pkg.render_tris))?;
        static_bytes += b0;
        let (bnodes_buf, b1) =
            self.upload_static_buffer("bvh_nodes", bytemuck::cast_slice(&all_nodes))?;
        static_bytes += b1;
        let (btris_buf, b2) =
            self.upload_static_buffer("bvh_tris", bytemuck::cast_slice(&all_btris))?;
        static_bytes += b2;
        let (uv_heads_buf, b3) = self
            .upload_static_buffer("uv_bin_heads", bytemuck::cast_slice(&mesh_pkg.uv_bin_heads))?;
        static_bytes += b3;
        let (uv_tris_buf, b4) =
            self.upload_static_buffer("uv_bin_tris", bytemuck::cast_slice(&mesh_pkg.uv_bin_tris))?;
        static_bytes += b4;
        let (atlas_buf, b5) = self
            .upload_static_buffer("tile_atlas", bytemuck::cast_slice(&job.tile_atlas.words))?;
        static_bytes += b5;
        let (pack_buf, b6) =
            self.upload_static_buffer("scene_pack", bytemuck::cast_slice(&job.scene_pack))?;
        static_bytes += b6;
        let (pics_buf, b7) =
            self.upload_static_buffer("pictures", bytemuck::cast_slice(&job.pictures))?;
        static_bytes += b7;

        let destroy_statics = || {
            rtris_buf.destroy();
            bnodes_buf.destroy();
            btris_buf.destroy();
            uv_heads_buf.destroy();
            uv_tris_buf.destroy();
            atlas_buf.destroy();
            pack_buf.destroy();
            pics_buf.destroy();
        };

        let peak_resident_vram_bytes = pool.working_bytes + static_bytes;
        let upload_ms = t_up.elapsed().as_secs_f64() * 1000.0;
        gtrace!(
            "job: size={size} static={} B working={} B peak={} B upload={upload_ms:.1} ms prep={prep_ms:.1} ms",
            static_bytes,
            pool.working_bytes,
            peak_resident_vram_bytes
        );

        let raster_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("raster_bg"),
            layout: &self.raster_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: pool.raster_ubuf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: rtris_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: uv_heads_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: uv_tris_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: pool.tile_hit_buf.as_entire_binding(),
                },
            ],
        });

        let shade_bg = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shade_bg"),
            layout: &self.shade_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: &pool.pass_ubuf,
                        offset: 0,
                        size: std::num::NonZeroU64::new(
                            std::mem::size_of::<crate::finish_prep::ShadeUniforms>() as u64,
                        ),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: rtris_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: bnodes_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: btris_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: pool.tile_hit_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: atlas_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: pack_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 7,
                    resource: pics_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 8,
                    resource: pool.tile_pbr_a.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 9,
                    resource: pool.tile_pbr_b.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 10,
                    resource: pool.tile_pbr_saved.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 11,
                    resource: pool.tile_mask_buf.as_entire_binding(),
                },
            ],
        });

        let make_dilate_bg = |u_idx: usize,
                              src_pbr: &wgpu::Buffer,
                              dst_pbr: &wgpu::Buffer,
                              src_jfa: &wgpu::Buffer,
                              dst_jfa: &wgpu::Buffer| {
            self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("dilate_bg"),
                layout: &self.dilate_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: pool.dilate_ubufs[u_idx].as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: src_pbr.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: dst_pbr.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: src_jfa.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: dst_jfa.as_entire_binding(),
                    },
                ],
            })
        };

        let tiles_x = size.div_ceil(TILE_DIM);
        let tiles_y = size.div_ceil(TILE_DIM);
        let tile_count = tiles_x * tiles_y;
        let wg_pad = PADDED_DIM.div_ceil(16);

        let s_usize = size as usize;
        let total_px = s_usize * s_usize;
        let mut albedo_rgb = vec![0u8; total_px * 3];
        let mut normal_rgb = vec![0u8; total_px * 3];
        let mut orm_rgb = vec![0u8; total_px * 3];

        type PendingTile = (
            usize,
            u32,
            u32,
            u32,
            u32,
            u64,
            wgpu::SubmissionIndex,
            mpsc::Receiver<bool>,
        );
        let mut pending: Option<PendingTile> = None;
        let mut gpu_tiles_ms = 0.0f64;
        let mut readback_ms = 0.0f64;

        let harvest_tile = |item: PendingTile,
                            alb: &mut [u8],
                            nrm: &mut [u8],
                            orm: &mut [u8],
                            rb_acc: &mut f64|
         -> RezeResult<()> {
            let t_rb = Instant::now();
            let (slot, tx0, ty0, tw, th, copy_bytes, sub_idx, rx) = item;
            gtrace!("harvest slot={slot} rect=({tx0},{ty0},{tw}x{th}) bytes={copy_bytes} poll(Wait)...");
            self.device
                .poll(wgpu::PollType::Wait {
                    submission_index: Some(sub_idx),
                    timeout: Some(std::time::Duration::from_secs(30)),
                })
                .map_err(|e| RezeError::texture(format!("Vulkan poll failed: {e}")))?;
            gtrace!("harvest slot={slot} poll(Wait) ok (+{:.1} ms), waiting map_async", t_rb.elapsed().as_secs_f64() * 1000.0);
            let deadline = Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let _ = self.device.poll(wgpu::PollType::Poll);
                self.check_health()?;
                match rx.recv_timeout(std::time::Duration::from_micros(250)) {
                    Ok(true) => break,
                    Ok(false) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(RezeError::texture(
                            "failed to map tile readback buffer from Vulkan device",
                        ));
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if Instant::now() >= deadline {
                            return Err(RezeError::texture(
                                "timed out waiting for Vulkan tile readback mapping",
                            ));
                        }
                    }
                }
            }
            gtrace!("harvest slot={slot} map_async ok (+{:.1} ms)", t_rb.elapsed().as_secs_f64() * 1000.0);
            let stg = &pool.tile_staging[slot];
            {
                let view = stg
                    .slice(..copy_bytes)
                    .get_mapped_range()
                    .map_err(|e| RezeError::texture(format!("failed to read mapped tile: {e}")))?;
                let words: &[[u32; 3]] = bytemuck::cast_slice(&view);
                let tw_u = tw as usize;
                let th_u = th as usize;
                let tx0_u = tx0 as usize;
                let ty0_u = ty0 as usize;
                for ly in 0..th_u {
                    let dst_row_start = ((ty0_u + ly) * s_usize + tx0_u) * 3;
                    let src_row_start = ly * tw_u;
                    for lx in 0..tw_u {
                        let [w0, w1, w2] = words[src_row_start + lx];
                        let d = dst_row_start + lx * 3;
                        alb[d] = (w0 & 0xFF) as u8;
                        alb[d + 1] = ((w0 >> 8) & 0xFF) as u8;
                        alb[d + 2] = ((w0 >> 16) & 0xFF) as u8;
                        nrm[d] = (w1 & 0xFF) as u8;
                        nrm[d + 1] = ((w1 >> 8) & 0xFF) as u8;
                        nrm[d + 2] = ((w1 >> 16) & 0xFF) as u8;
                        orm[d] = (w2 & 0xFF) as u8;
                        orm[d + 1] = ((w2 >> 8) & 0xFF) as u8;
                        orm[d + 2] = ((w2 >> 16) & 0xFF) as u8;
                    }
                }
            }
            stg.unmap();
            *rb_acc += t_rb.elapsed().as_secs_f64() * 1000.0;
            Ok(())
        };

        for tile_idx in 0..tile_count {
            let t_tile = Instant::now();
            let tx = tile_idx % tiles_x;
            let ty = tile_idx / tiles_x;
            let tx0 = tx * TILE_DIM;
            let ty0 = ty * TILE_DIM;
            let tw = (size - tx0).min(TILE_DIM);
            let th = (size - ty0).min(TILE_DIM);
            let slot = (tile_idx as usize) % 2;

            // If `slot` would reuse an unharvested buffer (not possible with 1-tile lookahead since
            // `pending` is `(tile_idx - 1) % 2 != slot`, harvested right after submission below),
            // we write uniforms and submit tile `tile_idx` while `tile_idx - 1` maps!
            let ru = RasterUniforms {
                tile_rect: [tx0, ty0, size, PADDED_DIM],
                cfg: [
                    TILE_HALO,
                    u32::from(!job.is_finish),
                    job.uniforms.mode_cfg[2],
                    UV_GRID_DIM as u32,
                ],
            };
            let mut su = job.uniforms;
            su.tile_rect = [tx0, ty0, size, PADDED_DIM];

            let mut pass_buf = vec![0u8; 0];
            let mut ops: Vec<ShadeOp> = Vec::new();
            let push_pass = |buf: &mut Vec<u8>, u: crate::finish_prep::ShadeUniforms| -> RezeResult<u32> {
                let slot_i = buf.len() / PASS_STRIDE;
                if slot_i >= MAX_PASS_SLOTS {
                    return Err(RezeError::texture(
                        "recipe exceeds 256 GPU compute passes per tile",
                    ));
                }
                let off = buf.len();
                buf.resize(off + PASS_STRIDE, 0);
                let bytes = bytemuck::bytes_of(&u);
                buf[off..off + bytes.len()].copy_from_slice(bytes);
                Ok((slot_i * PASS_STRIDE) as u32)
            };

            if !job.is_finish {
                let off = push_pass(&mut pass_buf, su)?;
                ops.push(ShadeOp::Dispatch(PassKind::Legacy, off));
            } else {
                build_finish_pass_schedule(
                    &job.scene_pack,
                    su,
                    &mut pass_buf,
                    &mut ops,
                    &push_pass,
                )?;
            }

            self.queue
                .write_buffer(&pool.raster_ubuf, 0, bytemuck::bytes_of(&ru));
            self.queue.write_buffer(&pool.pass_ubuf, 0, &pass_buf);

            let mut enc = self
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("reze_tile_enc"),
                });

            // Stage (a): UV barycentric rasterization
            {
                let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("uv_raster"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.raster_pipe);
                cpass.set_bind_group(0, &raster_bg, &[]);
                cpass.dispatch_workgroups(wg_pad, wg_pad, 1);
            }

            // Stage (b) + (c): Focused flat compute passes (`base`, `stamps`, `layers`, `masks`, `coat_blend`, `pack`)
            let pbr_copy_bytes = (N_PAD * 12) as u64;
            for op in ops {
                match op {
                    ShadeOp::CopyAToB => {
                        enc.copy_buffer_to_buffer(&pool.tile_pbr_a, 0, &pool.tile_pbr_b, 0, pbr_copy_bytes);
                    }
                    ShadeOp::CopyAToSaved => {
                        enc.copy_buffer_to_buffer(&pool.tile_pbr_a, 0, &pool.tile_pbr_saved, 0, pbr_copy_bytes);
                    }
                    ShadeOp::Dispatch(kind, dyn_off) => {
                        let pipe = match kind {
                            PassKind::BaseAo => &self.base_ao_pipe,
                            PassKind::Stamps => &self.stamps_pipe,
                            PassKind::LayerBasic => &self.layer_basic_pipe,
                            PassKind::LayerRust => &self.layer_rust_pipe,
                            PassKind::LayerWater => &self.layer_water_pipe,
                            PassKind::MaskSimple => &self.mask_simple_pipe,
                            PassKind::MaskBvh => &self.mask_bvh_pipe,
                            PassKind::MaskGrid => &self.mask_grid_pipe,
                            PassKind::MaskLetters => &self.mask_letters_pipe,
                            PassKind::CoatBlend => &self.coat_blend_pipe,
                            PassKind::PackTangent => &self.pack_tangent_pipe,
                            PassKind::Legacy => &self.legacy_pipe,
                        };
                        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("finish_pass"),
                            timestamp_writes: None,
                        });
                        cpass.set_pipeline(pipe);
                        cpass.set_bind_group(0, &shade_bg, &[dyn_off]);
                        cpass.dispatch_workgroups(wg_pad, wg_pad, 1);
                    }
                }
            }

            // Stage (d): Tile-border-aware UV gutter dilation + 512x512 interior crop
            // (Both `cs_pack_tangent` and `main_legacy` write packed `u32[3]` into `tile_pbr_b`.)
            let final_padded_pbr = match dilation {
                DilationMode::ExactSixPass => {
                    let du = DilateUniforms {
                        tile_rect: [tx0, ty0, size, PADDED_DIM],
                        cfg: [TILE_HALO, tw, th, 0],
                    };
                    self.queue
                        .write_buffer(&pool.dilate_ubufs[0], 0, bytemuck::bytes_of(&du));
                    let bg_ba = make_dilate_bg(
                        0,
                        &pool.tile_pbr_b,
                        &pool.tile_pbr_a,
                        &pool.tile_jfa_a,
                        &pool.tile_jfa_b,
                    );
                    let bg_ab = make_dilate_bg(
                        0,
                        &pool.tile_pbr_a,
                        &pool.tile_pbr_b,
                        &pool.tile_jfa_a,
                        &pool.tile_jfa_b,
                    );
                    for pass_i in 0..6 {
                        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("dilate_4n"),
                            timestamp_writes: None,
                        });
                        cpass.set_pipeline(&self.dilate_4n_pipe);
                        cpass.set_bind_group(0, if pass_i % 2 == 0 { &bg_ba } else { &bg_ab }, &[]);
                        cpass.dispatch_workgroups(wg_pad, wg_pad, 1);
                    }
                    // 6 passes (even) ends back in `tile_pbr_b`
                    &pool.tile_pbr_b
                }
                DilationMode::JumpFlood { max_dist } => {
                    let md = max_dist.clamp(1, TILE_HALO);
                    let du_init = DilateUniforms {
                        tile_rect: [tx0, ty0, size, PADDED_DIM],
                        cfg: [TILE_HALO, tw, th, 0],
                    };
                    self.queue
                        .write_buffer(&pool.dilate_ubufs[0], 0, bytemuck::bytes_of(&du_init));
                    let bg_init = make_dilate_bg(
                        0,
                        &pool.tile_pbr_b,
                        &pool.tile_pbr_a,
                        &pool.tile_jfa_b,
                        &pool.tile_jfa_a,
                    );
                    {
                        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("jfa_init"),
                            timestamp_writes: None,
                        });
                        cpass.set_pipeline(&self.jfa_init_pipe);
                        cpass.set_bind_group(0, &bg_init, &[]);
                        cpass.dispatch_workgroups(wg_pad, wg_pad, 1);
                    }
                    let steps = [8u32, 4, 2, 1];
                    for (si, &st) in steps.iter().enumerate() {
                        let du_st = DilateUniforms {
                            tile_rect: [tx0, ty0, size, PADDED_DIM],
                            cfg: [TILE_HALO, tw, th, st],
                        };
                        self.queue.write_buffer(
                            &pool.dilate_ubufs[1 + si],
                            0,
                            bytemuck::bytes_of(&du_st),
                        );
                        let (sj, dj) = if si % 2 == 0 {
                            (&pool.tile_jfa_a, &pool.tile_jfa_b)
                        } else {
                            (&pool.tile_jfa_b, &pool.tile_jfa_a)
                        };
                        let bg_st =
                            make_dilate_bg(1 + si, &pool.tile_pbr_b, &pool.tile_pbr_a, sj, dj);
                        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("jfa_step"),
                            timestamp_writes: None,
                        });
                        cpass.set_pipeline(&self.jfa_step_pipe);
                        cpass.set_bind_group(0, &bg_st, &[]);
                        cpass.dispatch_workgroups(wg_pad, wg_pad, 1);
                    }
                    let du_ap = DilateUniforms {
                        tile_rect: [tx0, ty0, size, PADDED_DIM],
                        cfg: [TILE_HALO, tw, th, md],
                    };
                    self.queue
                        .write_buffer(&pool.dilate_ubufs[5], 0, bytemuck::bytes_of(&du_ap));
                    let bg_ap = make_dilate_bg(
                        5,
                        &pool.tile_pbr_b,
                        &pool.tile_pbr_a,
                        &pool.tile_jfa_a,
                        &pool.tile_jfa_b,
                    );
                    {
                        let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                            label: Some("jfa_apply"),
                            timestamp_writes: None,
                        });
                        cpass.set_pipeline(&self.jfa_apply_pipe);
                        cpass.set_bind_group(0, &bg_ap, &[]);
                        cpass.dispatch_workgroups(wg_pad, wg_pad, 1);
                    }
                    &pool.tile_pbr_a
                }
            };

            let du_crop = DilateUniforms {
                tile_rect: [tx0, ty0, size, PADDED_DIM],
                cfg: [TILE_HALO, tw, th, 0],
            };
            self.queue
                .write_buffer(&pool.dilate_ubufs[7], 0, bytemuck::bytes_of(&du_crop));
            let bg_crop = make_dilate_bg(
                7,
                final_padded_pbr,
                &pool.tile_out_gpu,
                &pool.tile_jfa_a,
                &pool.tile_jfa_b,
            );
            {
                let mut cpass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor {
                    label: Some("crop_tile"),
                    timestamp_writes: None,
                });
                cpass.set_pipeline(&self.crop_pipe);
                cpass.set_bind_group(0, &bg_crop, &[]);
                cpass.dispatch_workgroups(tw.div_ceil(16), th.div_ceil(16), 1);
            }

            let copy_bytes = (tw as u64) * (th as u64) * 12;
            enc.copy_buffer_to_buffer(
                &pool.tile_out_gpu,
                0,
                &pool.tile_staging[slot],
                0,
                copy_bytes,
            );
            gtrace!("tile {tile_idx}/{tile_count} slot={slot} ({tx0},{ty0},{tw}x{th}) submitting");
            let sub_idx = self.queue.submit([enc.finish()]);
            let (tx_ch, rx_ch) = mpsc::channel();
            pool.tile_staging[slot]
                .slice(..copy_bytes)
                .map_async(wgpu::MapMode::Read, move |res| {
                    let _ = tx_ch.send(res.is_ok());
                });
            gpu_tiles_ms += t_tile.elapsed().as_secs_f64() * 1000.0;
            gtrace!("tile {tile_idx}/{tile_count} submitted (+{:.1} ms)", t_tile.elapsed().as_secs_f64() * 1000.0);

            if let Some(prev) =
                pending.replace((slot, tx0, ty0, tw, th, copy_bytes, sub_idx, rx_ch))
            {
                if let Err(e) = harvest_tile(
                    prev,
                    &mut albedo_rgb,
                    &mut normal_rgb,
                    &mut orm_rgb,
                    &mut readback_ms,
                ) {
                    destroy_statics();
                    return Err(e);
                }
            }
        }

        if let Some(last) = pending {
            if let Err(e) = harvest_tile(
                last,
                &mut albedo_rgb,
                &mut normal_rgb,
                &mut orm_rgb,
                &mut readback_ms,
            ) {
                destroy_statics();
                return Err(e);
            }
        }

        // Immediately release all static per-bake GPU buffers so zero stale VRAM remains.
        destroy_statics();
        drop(pool);
        self.check_health()?;

        let stats = compute_stats(&albedo_rgb, &normal_rgb, &orm_rgb);
        let raw = RawMaps {
            albedo_rgb,
            normal_rgb,
            orm_rgb,
            stats,
        };

        let metrics = GpuTileMetrics {
            size,
            tile_dim: TILE_DIM,
            halo_px: TILE_HALO,
            tiles_x,
            tiles_y,
            tile_count,
            tile_working_gpu_bytes: self
                .pool
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .working_bytes,
            static_gpu_bytes: static_bytes,
            peak_resident_vram_bytes,
            prep_ms,
            upload_ms,
            gpu_tiles_ms,
            readback_ms,
            total_ms: t0.elapsed().as_secs_f64() * 1000.0,
        };

        Ok((raw, metrics))
    }
}

#[derive(Clone, Copy)]
enum PassKind {
    BaseAo,
    Stamps,
    LayerBasic,
    LayerRust,
    LayerWater,
    MaskSimple,
    MaskBvh,
    MaskGrid,
    MaskLetters,
    CoatBlend,
    PackTangent,
    Legacy,
}

#[derive(Clone, Copy)]
enum ShadeOp {
    CopyAToB,
    CopyAToSaved,
    Dispatch(PassKind, u32),
}

fn emit_mask_passes(
    scene_pack: &[u32],
    base_u: crate::finish_prep::ShadeUniforms,
    mask_id: u32,
    pass_buf: &mut Vec<u8>,
    ops: &mut Vec<ShadeOp>,
    push_pass: &impl Fn(&mut Vec<u8>, crate::finish_prep::ShadeUniforms) -> RezeResult<u32>,
) -> RezeResult<()> {
    use crate::finish_prep as fp;
    if mask_id == u32::MAX {
        return Ok(());
    }
    let mh = base_u.pack_b[1] as usize + (mask_id as usize) * 16;
    let mut pc = scene_pack[mh + 14] as usize;
    let pc_end = scene_pack[mh + 15] as usize;
    let mut sp = 0u32;
    while pc < pc_end {
        let op = scene_pack[pc];
        let (kind, next_pc, push_delta) = match op {
            fp::OP_ALL | fp::OP_ZERO => (PassKind::MaskSimple, pc + 1, 1i32),
            fp::OP_RAMP | fp::OP_NOISE => (PassKind::MaskSimple, pc + 6, 1),
            fp::OP_FACING | fp::OP_IN_BALL => (PassKind::MaskSimple, pc + 5, 1),
            fp::OP_IN_BOX => (PassKind::MaskSimple, pc + 7, 1),
            fp::OP_POINT => (PassKind::MaskSimple, pc + 4, 1),
            fp::OP_PART | fp::OP_CURVED => (PassKind::MaskBvh, pc + 4, 1),
            fp::OP_LINES => (PassKind::MaskGrid, pc + 3, 1),
            fp::OP_STRIPE | fp::OP_STREAKS => (PassKind::MaskGrid, pc + 5, 1),
            fp::OP_SPOTS => (PassKind::MaskGrid, pc + 4, 1),
            fp::OP_LETTERS => (PassKind::MaskLetters, pc + 2, 1),
            fp::OP_NOT => (PassKind::MaskSimple, pc + 1, 0),
            fp::OP_TIMES => (PassKind::MaskSimple, pc + 2, 0),
            fp::OP_ANY2 | fp::OP_BOTH2 => (PassKind::MaskSimple, pc + 1, -1),
            other => return Err(RezeError::texture(format!("unknown mask opcode {other}"))),
        };
        if push_delta > 0 && sp as usize >= MAX_MASK_STACK {
            return Err(RezeError::texture(
                "mask expression nesting exceeds 4-slot GPU stack",
            ));
        }
        let mut u = base_u;
        u.mode_cfg[3] = sp;
        u.pack_c[2] = pc as u32;
        u.pack_c[3] = mask_id;
        let off = push_pass(pass_buf, u)?;
        ops.push(ShadeOp::Dispatch(kind, off));
        sp = ((sp as i32) + push_delta).max(0) as u32;
        pc = next_pc;
    }
    Ok(())
}

fn emit_scene_layers(
    scene_pack: &[u32],
    base_u: crate::finish_prep::ShadeUniforms,
    scene_id: u32,
    is_root: bool,
    pass_buf: &mut Vec<u8>,
    ops: &mut Vec<ShadeOp>,
    push_pass: &impl Fn(&mut Vec<u8>, crate::finish_prep::ShadeUniforms) -> RezeResult<u32>,
) -> RezeResult<()> {
    let sh = base_u.pack_a[1] as usize + (scene_id as usize) * 16;
    let l_start = scene_pack[sh + 3];
    let l_cnt = scene_pack[sh + 4];
    let s_start = scene_pack[sh + 5];
    let s_cnt = scene_pack[sh + 6];
    let first_marks = if is_root {
        scene_pack[sh + 11].min(s_cnt)
    } else {
        s_cnt
    };
    let last_look = if is_root { scene_pack[sh + 12] } else { u32::MAX };

    let mut ub = base_u;
    if !is_root {
        ub.mode_cfg[2] &= !4u32;
    } else {
        ub.mode_cfg[2] |= 4u32;
    }
    ub.pack_c[2] = scene_id;
    ops.push(ShadeOp::Dispatch(PassKind::BaseAo, push_pass(pass_buf, ub)?));

    let emit_stamps = |from: u32,
                       to: u32,
                       st_start: u32,
                       pb: &mut Vec<u8>,
                       out_ops: &mut Vec<ShadeOp>|
     -> RezeResult<()> {
        if from < to {
            let mut us = base_u;
            us.mode_cfg[1] = st_start;
            us.pack_c[2] = from;
            us.pack_c[3] = to;
            out_ops.push(ShadeOp::Dispatch(PassKind::Stamps, push_pass(pb, us)?));
        }
        Ok(())
    };

    let mut inked = first_marks;
    emit_stamps(0, inked, s_start, pass_buf, ops)?;

    for rel_i in 0..l_cnt {
        let abs_i = l_start + rel_i;
        let lb = base_u.pack_a[2] as usize + (abs_i as usize) * 12;
        let kind = scene_pack[lb];
        let has_coat = scene_pack[lb + 6] != 0;
        let mask_id = scene_pack[lb + 7];
        let look_sid = scene_pack[lb + 8];
        let coat_marks = scene_pack[lb + 11];

        if has_coat && look_sid != u32::MAX {
            if is_root {
                let up_to = coat_marks.clamp(inked, s_cnt);
                emit_stamps(inked, up_to, s_start, pass_buf, ops)?;
                inked = inked.max(coat_marks.min(s_cnt));
                ops.push(ShadeOp::CopyAToSaved);
                emit_scene_layers(scene_pack, base_u, look_sid, false, pass_buf, ops, push_pass)?;
                emit_mask_passes(scene_pack, base_u, mask_id, pass_buf, ops, push_pass)?;
                let mut uc = base_u;
                uc.mode_cfg[1] = 2; // before = pbr_saved
                uc.pack_c[3] = abs_i;
                ops.push(ShadeOp::Dispatch(PassKind::CoatBlend, push_pass(pass_buf, uc)?));
                if rel_i == last_look {
                    emit_stamps(inked, s_cnt, s_start, pass_buf, ops)?;
                }
            } else {
                ops.push(ShadeOp::CopyAToB);
                let mut ul = base_u;
                ul.mode_cfg[2] &= !4u32;
                ul.pack_c[2] = look_sid;
                ops.push(ShadeOp::Dispatch(PassKind::BaseAo, push_pass(pass_buf, ul)?));
                emit_mask_passes(scene_pack, base_u, mask_id, pass_buf, ops, push_pass)?;
                let mut uc = base_u;
                uc.mode_cfg[1] = 1; // before = pbr_b
                uc.pack_c[3] = abs_i;
                ops.push(ShadeOp::Dispatch(PassKind::CoatBlend, push_pass(pass_buf, uc)?));
            }
            continue;
        }

        if has_coat {
            ops.push(ShadeOp::CopyAToB);
        }
        let pass_kind = match kind {
            2 => PassKind::LayerRust,
            6..=8 => PassKind::LayerWater,
            0 | 1 | 3..=5 => PassKind::LayerBasic,
            _ => continue,
        };
        let mut u = base_u;
        u.mode_cfg[1] = rel_i;
        u.pack_c[2] = scene_id;
        u.pack_c[3] = abs_i;
        ops.push(ShadeOp::Dispatch(pass_kind, push_pass(pass_buf, u)?));
        if has_coat {
            emit_mask_passes(scene_pack, base_u, mask_id, pass_buf, ops, push_pass)?;
            let mut uc = base_u;
            uc.mode_cfg[1] = 1; // before = pbr_b
            uc.pack_c[3] = abs_i;
            ops.push(ShadeOp::Dispatch(PassKind::CoatBlend, push_pass(pass_buf, uc)?));
        }
    }
    Ok(())
}

fn build_finish_pass_schedule(
    scene_pack: &[u32],
    base_u: crate::finish_prep::ShadeUniforms,
    pass_buf: &mut Vec<u8>,
    ops: &mut Vec<ShadeOp>,
    push_pass: &impl Fn(&mut Vec<u8>, crate::finish_prep::ShadeUniforms) -> RezeResult<u32>,
) -> RezeResult<()> {
    emit_scene_layers(scene_pack, base_u, 0, true, pass_buf, ops, push_pass)?;
    ops.push(ShadeOp::Dispatch(
        PassKind::PackTangent,
        push_pass(pass_buf, base_u)?,
    ));
    Ok(())
}

pub fn validate_bake_size(size: u32) -> RezeResult<()> {
    if !size.is_power_of_two() || !(64..=4096).contains(&size) {
        return Err(RezeError::texture(format!(
            "bake size {size} must be a power of two in [64, 4096]"
        )));
    }
    Ok(())
}

/// Conservative pre-allocation GPU byte estimate for a tiled finish/legacy bake
/// (working tile pool + mesh BVH/UV buffers + minimum base tile atlas).
pub fn estimate_bake_bytes(mesh: &MeshData, size: u32) -> u64 {
    // Fixed 512x512 (544x544 padded) working pool (~31 MiB).
    let pool_bytes = (N_PAD * (16 + 12 * 3 + MAX_MASK_STACK * 4 + 4 * 2)
        + N_OUT * (12 * 3)
        + MAX_PASS_SLOTS * PASS_STRIDE) as u64;
    let tris = mesh.indices.len() as u64;
    // render_tris (192B) + bvh_tris (64B) + ~bvh_nodes (32B) + uv heads (~128 KiB)
    let mesh_bytes = tris.saturating_mul(192 + 64 + 32) + (UV_GRID_DIM * UV_GRID_DIM * 8) as u64;
    // Single tile atlas floor: lossless RAW9 up to 2048, BC4x4 (52B/16px) above 2048.
    let s = size.clamp(512, 4096) as u64;
    let atlas_bytes = if s <= 2048 {
        s * s * 9
    } else {
        let bx = s.div_ceil(4);
        bx * bx * 52
    };
    pool_bytes
        .saturating_add(mesh_bytes)
        .saturating_add(atlas_bytes)
}
