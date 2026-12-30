//! Drawing. Light comes from many single directions spread over the sky, each with its own small shadow picture;
//! passes with slightly shifted pixels and different directions are averaged. That gives soft shadows, shade in
//! corners and smooth edges from one simple method.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3, Vec4};
use wgpu::util::DeviceExt;

use crate::gltf::Res;
use crate::model::{Bounds, Kind, Limits, Model, Placed, Pose, SamplerKey, WrapMode, SampleFilter, MipFilter};
use crate::sky::{self, Sky};
use crate::texture::{Form, Texture};

/// Light directions with a shadow at any one time.
pub const LAMPS: usize = 32;
/// Directions one pass looks at.
pub const PER_PASS: usize = 16;
const HDR: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const SHADOW: wgpu::TextureFormat = wgpu::TextureFormat::Depth16Unorm;
const NAME: wgpu::TextureFormat = wgpu::TextureFormat::R32Uint;
const FLOOR_MAP: u32 = 256;
const SLOT: u64 = 256;
const SLOTS: u64 = 256;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Eye {
    vp: [[f32; 4]; 4],
    back: [[f32; 4]; 4],
    at: [f32; 4],
    look: [f32; 4],
    floor: [f32; 4],
    area: [f32; 4],
    up: [f32; 4],
    part: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Lamp {
    vp: [[f32; 4]; 4],
    dir: [f32; 4],
    light: [f32; 4],
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Camera {
    pub center: Vec3,
    /// Degrees: around from the front, and up.
    pub az: f32,
    pub el: f32,
    pub distance: f32,
    /// Height of the picture in meters when all rays are parallel.
    pub ortho: Option<f32>,
    /// Degrees the picture is turned: level lines rise to the right.
    pub roll: f32,
}

const FOV: f32 = 30.0;

impl Camera {
    pub fn back(&self) -> Vec3 {
        sky::direction(self.az, self.el.clamp(-89.9, 89.9))
    }
    pub fn eye(&self) -> Vec3 {
        self.center + self.back() * self.distance
    }
    pub fn right_up(&self) -> (Vec3, Vec3) {
        let b = self.back();
        let r = Vec3::Y.cross(b).normalize();
        (r, b.cross(r))
    }
    /// Meters a pixel covers at the center.
    pub fn pixel(&self, height: u32) -> f32 {
        self.ortho.unwrap_or(2.0 * self.distance * (FOV.to_radians() * 0.5).tan()) / height as f32
    }

    /// Fits a box in the picture.
    pub fn fit(b: Bounds, az: f32, el: f32, aspect: f32, ortho: Option<f32>) -> Camera {
        let mut c = Camera { center: b.center(), az, el, distance: 0.0, ortho, roll: 0.0 };
        let (back, (right, up)) = (c.back(), c.right_up());
        let ty = (FOV.to_radians() * 0.5).tan() * 0.92;
        for p in b.corners() {
            let p = p - c.center;
            c.distance = c.distance.max(p.dot(back) + (p.dot(up).abs() / ty).max(p.dot(right).abs() / (ty * aspect)));
        }
        c.distance = c.distance.max(b.size().length() * 0.05).max(1e-4);
        c
    }

    fn matrix(&self, scene: Bounds, aspect: f32) -> Mat4 {
        let (eye, back) = (self.eye(), self.back());
        let turn = Mat4::from_rotation_z(self.roll.to_radians()) * Mat4::look_at_rh(eye, self.center, Vec3::Y);
        let reach = scene.corners().iter().map(|c| (eye - *c).dot(back)).fold(self.distance, f32::max);
        if let Some(h) = self.ortho {
            let r = (reach + scene.size().length()) * 2.0;
            return Mat4::orthographic_rh(-h * 0.5 * aspect, h * 0.5 * aspect, -h * 0.5, h * 0.5, r, -r) * turn;
        }
        let near = (self.distance * 0.02).min(scene.size().length() * 0.01).max(1e-5);
        Mat4::perspective_rh(FOV.to_radians(), aspect, (reach * 1.5).max(near * 10.0), near) * turn
    }
}

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Look {
    pub clay: bool,
    pub wire: bool,
    pub floor: bool,
    /// Node to light up, plus 1.
    pub marked: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Job {
    Solid,
    Cut,
    Blend,
    Dim,
    Add,
    Shadow,
    ShadowCut,
    Wire,
    Name,
    Floor,
    FloorMap,
}

/// Which faces are skipped: 0 none, 1 back, 2 front (for mirrored parts).
type Skip = u8;

struct Draw {
    kind: Kind,
    skip: Skip,
    material: u32,
    prim: usize,
    at: Range<u32>,
    bounds: Bounds,
    // Distinct from culling/shadow/scene bounds; only the clear sort uses it.
    sort_center: Vec3,
}

pub struct Scene {
    pub model: Model,
    pub pose: Pose,
    pub bounds: Bounds,
    pub triangles: u64,
    pub floor: f32,
    draws: Vec<Draw>,
    words: wgpu::Buffer,
    shapes: wgpu::Buffer,
    placed: wgpu::Buffer,
    joints: wgpu::Buffer,
    short: wgpu::Buffer,
    long: wgpu::Buffer,
    base: wgpu::BindGroup,
    materials: Vec<wgpu::BindGroup>,
    pub bytes: u64,
}

struct Lights {
    sky: Sky,
    lamps: wgpu::Buffer,
    layers: Vec<wgpu::TextureView>,
    floor: wgpu::TextureView,
    group: wgpu::BindGroup,
    /// The same without the floor map, for the pass that draws that map.
    bare: wgpu::BindGroup,
    edge: u32,
    /// Meters one shadow dot covers.
    dot: f32,
    area: [f32; 4],
}

pub struct Target {
    pub width: u32,
    pub height: u32,
    pass: wgpu::TextureView,
    depth: wgpu::Texture,
    /// Depth of an earlier pass; with the average so far it gives reflections of the model in itself.
    seen: wgpu::Texture,
    mirror: wgpu::BindGroup,
    sum: wgpu::TextureView,
    copy: wgpu::BindGroup,
    show: wgpu::BindGroup,
    /// Passes averaged so far.
    pub done: usize,
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub name: String,
    ids: (u32, u32),
    trouble: Arc<Mutex<Option<String>>>,
    layouts: [wgpu::BindGroupLayout; 5],
    plans: [wgpu::PipelineLayout; 4],
    shader: wgpu::ShaderModule,
    post: wgpu::ShaderModule,
    pipes: HashMap<(Job, Skip), wgpu::RenderPipeline>,
    copy: wgpu::RenderPipeline,
    show: Vec<(wgpu::TextureFormat, wgpu::RenderPipeline)>,
    eyes: wgpu::Buffer,
    params: wgpu::Buffer,
    text: wgpu::Texture,
    text_on: bool,
    white: wgpu::TextureView,
    samplers: HashMap<SamplerKey, wgpu::Sampler>,
    lights: Option<Lights>,
    lines: bool,
    /// Bytes asked for textures and buffers that stay.
    fixed: u64,
}

/// Translate the exact effective glTF sampler tuple to a WebGPU descriptor.
fn material_sampler(key: SamplerKey) -> wgpu::SamplerDescriptor<'static> {
    let wrap = |mode| match mode { WrapMode::Repeat => wgpu::AddressMode::Repeat, WrapMode::Clamp => wgpu::AddressMode::ClampToEdge, WrapMode::Mirror => wgpu::AddressMode::MirrorRepeat };
    let filter = |mode| match mode { SampleFilter::Nearest => wgpu::FilterMode::Nearest, SampleFilter::Linear => wgpu::FilterMode::Linear };
    wgpu::SamplerDescriptor {
        address_mode_u: wrap(key.wrap[0]), address_mode_v: wrap(key.wrap[1]),
        mag_filter: filter(key.mag), min_filter: filter(key.min),
        mipmap_filter: match key.mip { MipFilter::None | MipFilter::Nearest => wgpu::MipmapFilterMode::Nearest, MipFilter::Linear => wgpu::MipmapFilterMode::Linear },
        // Vulkan GL_NEAREST/GL_LINEAR emulation: nearest mip + LOD max 0.25
        // always selects mip 0 while allowing distinct min vs mag filtering.
        // A max of 0.0 can select the magnification filter for minified samples.
        // https://docs.vulkan.org/spec/latest/chapters/samplers.html
        lod_max_clamp: if key.mip == MipFilter::None { 0.25 } else { 32.0 },
        anisotropy_clamp: key.anisotropy,
        ..Default::default()
    }
}
/// Eight material samplers plus comparison shadow and sky samplers.
fn check_material_sampler_limits(limits: &wgpu::Limits) -> Res<()> {
    if limits.max_samplers_per_shader_stage < 10 || limits.max_bindings_per_bind_group < 16 {
        return Err(format!("graphics device cannot bind eight independent material samplers (need 10 samplers/stage and 16 bindings/group; have {} and {})", limits.max_samplers_per_shader_stage, limits.max_bindings_per_bind_group));
    }
    Ok(())
}

pub fn texture_limits(vram: u64) -> Limits {
    Limits { texture_pixels: 2048, texture_bytes: vram, model_bytes: vram }
}

/// The part of the limit that is not the model: shadows, the picture itself and the driver's own needs.
pub fn overhead(edge: u32, width: u32, height: u32) -> u64 {
    LAMPS as u64 * edge as u64 * edge as u64 * 2 + width as u64 * height as u64 * 32 + (70 << 20)
}

const ORM_SAMPLE_REUSE:u32=1<<14; // bit10 reserved by RGB normal lane; preserve all other bits
const MR:usize=1;const AO:usize=3;
fn can_reuse_orm(m:&crate::model::Material,l:&crate::model::Look,tex:&[Texture])->bool{
 let Some(slot)=l.pictures[MR] else{return false;};
 if l.pictures[AO]!=Some(slot)||l.samplers[MR]!=l.samplers[AO]||m.flags&((1<<MR)|(1<<AO))!=((1<<MR)|(1<<AO)){return false;}
 // A pre-existing reserved flag is not accepted; don't take over another lane.
 if m.flags&ORM_SAMPLE_REUSE!=0||m.pad!=[0,0]||((m.second_uv>>MR)&1)!=((m.second_uv>>AO)&1){return false;}
 let Some(t)=tex.get(slot)else{return false;};
 // BC5 possible future independent ORM channels must stay on stock shader;
 // no Data role substitution or implicit non-linear format.
 if t.role!=crate::texture::Role::Data||!matches!(t.form,Form::Rgba8|Form::Bc1|Form::Bc7){return false;}
 m.moves[2*MR..2*MR+2].iter().flatten().zip(m.moves[2*AO..2*AO+2].iter().flatten()).all(|(a,b)|a.is_finite()&&b.is_finite()&&a.to_bits()==b.to_bits())
}
fn orm_upload_copy(model:&Model,enabled:bool)->Result<(Vec<crate::model::Material>,usize),String>{
 if model.materials.len()!=model.looks.len()||model.materials.iter().any(|m|m.flags&ORM_SAMPLE_REUSE!=0){return Err("reserved viewer ORM bit or material/Look mismatch".into());}
 let mut ms=model.materials.clone();let mut count=0;
 if enabled{for (m,l) in ms.iter_mut().zip(&model.looks){if can_reuse_orm(m,l,&model.textures){m.flags|=ORM_SAMPLE_REUSE;count+=1;}}}
 Ok((ms,count))
}

impl Gpu {
    /// Use a Vulkan GPU unless the caller explicitly chooses "software".
    pub fn start(prefer: Option<&str>) -> Res<Gpu> {
        Gpu::start_told(prefer, &|_| ())
    }

    /// `tell` hears about each step.
    pub fn start_told(prefer: Option<&str>, tell: &dyn Fn(&str)) -> Res<Gpu> {
        let software = crate::driver::software(prefer);
        Self::start_told_inner(prefer.filter(|_| !software), tell, software)
    }

    /// A preview has an immediate CPU fallback. The next preview can try
    /// the driver again, without sleeping on every machine with no card.
    #[cfg_attr(test, allow(dead_code))] // tiles.rs tests never open a card
    pub(crate) fn start_preview() -> Res<Gpu> {
        Self::open(None, &|_| (), false, &[])
    }

    fn start_told_inner(prefer: Option<&str>, tell: &dyn Fn(&str), software: bool) -> Res<Gpu> {
        Self::open(prefer, tell, software, &[50, 100, 200, 400, 800])
    }

    fn open(prefer: Option<&str>, tell: &dyn Fn(&str), software: bool, retry_ms: &[u64]) -> Res<Gpu> {
        let open = || {
            let mut d = wgpu::InstanceDescriptor::new_without_display_handle();
            d.backends = wgpu::Backends::VULKAN;
            d.flags = if std::env::var_os("REZE_VIEW_CHECK").is_some() { wgpu::InstanceFlags::VALIDATION } else { wgpu::InstanceFlags::empty() };
            wgpu::Instance::new(d)
        };
        // The driver may list no card for a moment while others open it too, so look one at a time and look again.
        static ONE: Mutex<()> = Mutex::new(());
        let (instance, mut all) = {
            let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
            let mut delays = retry_ms.iter();
            loop {
                let look = || {
                    let instance = open();
                    let mut all = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
                    // A processor posing as a card would take minutes for what a card does at once.
                    all.retain(|a| (a.get_info().device_type == wgpu::DeviceType::Cpu) == software);
                    (instance, all)
                };
                let (instance, all) = crate::driver::opened(look, |(_, all)| all.iter().any(|a| prefer.is_none_or(|p| a.get_info().name.to_lowercase().contains(&p.to_lowercase()))));
                if !all.is_empty() {
                    break (instance, all);
                }
                let Some(&pause) = delays.next() else { break (instance, all) };
                std::thread::sleep(std::time::Duration::from_millis(pause));
            }
        };
        tell("  driver open");
        let rank = |a: &wgpu::Adapter| match a.get_info().device_type {
            wgpu::DeviceType::DiscreteGpu => 0,
            wgpu::DeviceType::IntegratedGpu => 1,
            _ => 2,
        };
        all.sort_by_key(rank);
        if let Some(want) = prefer {
            let names: Vec<String> = all.iter().map(|a| a.get_info().name).collect();
            all.retain(|a| a.get_info().name.to_lowercase().contains(&want.to_lowercase()));
            if all.is_empty() {
                return Err(format!("no graphics card named '{want}'; this PC has: {}", names.join(", ")));
            }
        }
        let adapter = all.into_iter().next().ok_or(if software {
            "no software Vulkan device was found. Install a CPU Vulkan driver such as Mesa Lavapipe"
        } else {
            "no graphics card with Vulkan was found; update its driver"
        })?;
        tell("  card found");
        let info = adapter.get_info();
        let have = adapter.features();
        check_material_sampler_limits(&adapter.limits())?;
        let want = (wgpu::Features::TEXTURE_COMPRESSION_BC | wgpu::Features::POLYGON_MODE_LINE) & have;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: None,
            required_features: want,
            required_limits: adapter.limits(),
            memory_hints: wgpu::MemoryHints::Manual { suballocated_device_memory_block_size: 4 << 20..32 << 20 },
            trace: wgpu::Trace::Off,
            experimental_features: Default::default(),
        })).map_err(|e| format!("{} did not start (often: no card memory left): {e}", info.name))?;
        tell("  card open");
        let trouble = Arc::new(Mutex::new(None));
        let t = trouble.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            let text = match e {
                wgpu::Error::OutOfMemory { .. } => "not enough free card memory; try a smaller --vram or --size".to_string(),
                e => format!("graphics error: {}", e.to_string().replace('\n', " ")),
            };
            t.lock().unwrap().get_or_insert(text);
        }));

        use wgpu::ShaderStages as S;
        let entry = |binding, visibility, ty| wgpu::BindGroupLayoutEntry { binding, visibility, ty, count: None };
        let store = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only: true }, has_dynamic_offset: false, min_binding_size: None };
        let tex = |view_dimension, filterable| wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable }, view_dimension, multisampled: false };
        let filter = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let flat = wgpu::TextureViewDimension::D2;
        let layout = |entries: &[_]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
        let mut first = vec![entry(0, S::VERTEX_FRAGMENT, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: NonZeroU64::new(std::mem::size_of::<Eye>() as u64) })];
        first.extend((1..6).map(|i| entry(i, S::VERTEX_FRAGMENT, store)));
        let mut second: Vec<_> = (0..8).map(|i| entry(i, S::FRAGMENT, tex(flat, true))).collect();
        second.extend((8..16).map(|i| entry(i, S::FRAGMENT, filter)));
        let layouts = [
            layout(&first),
            layout(&second),
            layout(&[
                entry(0, S::FRAGMENT, store),
                entry(1, S::FRAGMENT, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: wgpu::TextureViewDimension::D2Array, multisampled: false }),
                entry(2, S::FRAGMENT, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison)),
                entry(3, S::FRAGMENT, tex(wgpu::TextureViewDimension::D2Array, true)),
                entry(4, S::FRAGMENT, filter),
                entry(5, S::FRAGMENT, tex(flat, true)),
            ]),
            layout(&[
                entry(0, S::FRAGMENT, wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None }),
                entry(1, S::FRAGMENT, tex(flat, false)),
                entry(2, S::FRAGMENT, tex(flat, false)),
            ]),
            layout(&[
                entry(0, S::FRAGMENT, tex(flat, false)),
                entry(1, S::FRAGMENT, wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Depth, view_dimension: flat, multisampled: false }),
            ]),
        ];
        let plan = |g: &[Option<&wgpu::BindGroupLayout>]| device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: g, immediate_size: 0 });
        let plans = [plan(&[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])]), plan(&[Some(&layouts[0]), Some(&layouts[1])]), plan(&[Some(&layouts[3])]), plan(&[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2]), Some(&layouts[4])])];
        // SAFETY: both shaders are our own; every index they use is checked while loading the model.
        let module = |text: &str| unsafe {
            device.create_shader_module_trusted(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(text.into()) }, wgpu::ShaderRuntimeChecks::unchecked())
        };
        let (shader, post) = std::thread::scope(|s| {
            let a = s.spawn(|| module(include_str!("shader.wgsl")));
            let b = module(include_str!("post.wgsl"));
            (a.join().unwrap(), b)
        });
        tell("  shaders read");
        let buffer = |size, usage| device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let eyes = buffer(SLOT * SLOTS, wgpu::BufferUsages::UNIFORM);
        let params = buffer(16, wgpu::BufferUsages::UNIFORM);
        let text = make_text(&device, 8, 8);
        let white = device.create_texture_with_data(&queue, &flat_texture(1, 1, 1, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING), Default::default(), &[255; 4]).create_view(&Default::default());
        let samplers = HashMap::new();
        let copy = full(&device, &plans[2], &post, "fs_copy", HDR, true);
        let lines = have.contains(wgpu::Features::POLYGON_MODE_LINE);
        let mut gpu = Gpu {
            device, queue, instance, name: info.name, ids: (info.vendor, info.device), adapter, trouble, layouts, plans, shader, post, pipes: HashMap::new(), copy,
            show: Vec::new(), eyes, params, text, text_on: false, white, samplers, lights: None, lines, fixed: 0,
        };
        gpu.ready(&[(Job::Solid, 1), (Job::Shadow, 0), (Job::Floor, 0), (Job::FloorMap, 0)]);
        gpu.show_on(wgpu::TextureFormat::Rgba8Unorm);
        gpu.check()?;
        Ok(gpu)
    }

    pub fn check(&self) -> Res<()> {
        self.trouble.lock().unwrap().take().map_or(Ok(()), Err)
    }

    pub fn wait(&self) -> Res<()> {
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("the graphics card did not answer: {e}"))?;
        self.check()
    }

    pub fn can_draw_lines(&self) -> bool {
        self.lines
    }

    /// Card memory this process holds and may hold, as Windows counts it.
    pub fn memory(&self) -> Option<(u64, u64)> {
        card_memory(self.ids)
    }

    pub fn show_on(&mut self, format: wgpu::TextureFormat) {
        if !self.show.iter().any(|s| s.0 == format) {
            self.show.push((format, full(&self.device, &self.plans[2], &self.post, "fs_show", format, false)));
        }
    }

    fn ready(&mut self, keys: &[(Job, Skip)]) {
        let new: Vec<_> = keys.iter().filter(|k| !self.pipes.contains_key(k)).copied().collect();
        let this = &*self;
        let made: Vec<_> = std::thread::scope(|s| {
            let jobs: Vec<_> = new.iter().map(|k| s.spawn(move || this.pipe(*k))).collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        self.pipes.extend(new.into_iter().zip(made));
    }

    fn pipe(&self, (job, skip): (Job, Skip)) -> wgpu::RenderPipeline {
        let (vs, fs, plan) = match job {
            Job::Solid => ("vs", Some("fs_solid"), 3),
            Job::Cut => ("vs", Some("fs_cut"), 3),
            Job::Blend => ("vs", Some("fs_blend"), 3),
            Job::Dim => ("vs", Some("fs_dim"), 3),
            Job::Add => ("vs", Some("fs_add"), 3),
            Job::Shadow => ("vs_depth", None, 1),
            Job::ShadowCut => ("vs", Some("fs_shadow"), 1),
            Job::Wire => ("vs", Some("fs_wire"), 1),
            Job::Name => ("vs", Some("fs_name"), 1),
            Job::Floor => ("vs_full", Some("fs_floor"), 0),
            Job::FloorMap => ("vs_full", Some("fs_floor_map"), 0),
        };
        let mix = |src, dst| {
            let c = wgpu::BlendComponent { src_factor: src, dst_factor: dst, operation: wgpu::BlendOperation::Add };
            Some(wgpu::BlendState { color: c, alpha: c })
        };
        use wgpu::BlendFactor as F;
        let (format, blend) = match job {
            Job::Blend => (HDR, mix(F::One, F::OneMinusSrcAlpha)),
            Job::Dim => (HDR, mix(F::Zero, F::Src)),
            Job::Add => (HDR, mix(F::One, F::One)),
            Job::Wire => (HDR, mix(F::SrcAlpha, F::OneMinusSrcAlpha)),
            Job::Name => (NAME, None),
            Job::FloorMap => (wgpu::TextureFormat::R16Float, None),
            _ => (HDR, None),
        };
        let shadow = matches!(job, Job::Shadow | Job::ShadowCut);
        let depth = match job {
            Job::FloorMap => None,
            _ if shadow => Some((SHADOW, true, wgpu::CompareFunction::LessEqual, wgpu::DepthBiasState { constant: 2, slope_scale: 1.5, clamp: 0.0 })),
            Job::Wire => Some((DEPTH, false, wgpu::CompareFunction::GreaterEqual, wgpu::DepthBiasState { constant: 40, slope_scale: 0.6, clamp: 0.0 })),
            _ => Some((DEPTH, !matches!(job, Job::Blend | Job::Dim | Job::Add | Job::Floor), wgpu::CompareFunction::GreaterEqual, Default::default())),
        };
        let targets = [Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })];
        let options = wgpu::PipelineCompilationOptions { zero_initialize_workgroup_memory: false, ..Default::default() };
        self.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&self.plans[plan]),
            vertex: wgpu::VertexState { module: &self.shader, entry_point: Some(vs), compilation_options: options.clone(), buffers: &[] },
            primitive: wgpu::PrimitiveState {
                cull_mode: [None, Some(wgpu::Face::Back), Some(wgpu::Face::Front)][skip as usize],
                polygon_mode: if job == Job::Wire { wgpu::PolygonMode::Line } else { wgpu::PolygonMode::Fill },
                ..Default::default()
            },
            depth_stencil: depth.map(|(format, write, compare, bias)| wgpu::DepthStencilState { format, depth_write_enabled: Some(write), depth_compare: Some(compare), stencil: Default::default(), bias }),
            multisample: Default::default(),
            fragment: fs.map(|fs| wgpu::FragmentState { module: &self.shader, entry_point: Some(fs), compilation_options: options, targets: if shadow { &[] } else { &targets } }),
            multiview_mask: None,
            cache: None,
        })
    }

    fn upload(&self, data: &[u8], usage: wgpu::BufferUsages) -> Res<wgpu::Buffer> {
        let most = if usage.contains(wgpu::BufferUsages::STORAGE) { self.device.limits().max_storage_buffer_binding_size.min(self.device.limits().max_buffer_size) } else { self.device.limits().max_buffer_size };
        if data.len() as u64 > most {
            return Err(format!("the model needs a {} MB list; this card takes at most {} MB", data.len() >> 20, most >> 20));
        }
        let b = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (data.len().max(80) as u64).next_multiple_of(16), usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        // In bites, so that no second full copy waits in memory.
        for (i, part) in data.chunks(32 << 20).enumerate() {
            let at = i as u64 * (32 << 20);
            let whole = part.len() / 4 * 4;
            self.queue.write_buffer(&b, at, &part[..whole]);
            if whole < part.len() {
                let mut end = [0u8; 4];
                end[..part.len() - whole].copy_from_slice(&part[whole..]);
                self.queue.write_buffer(&b, at + whole as u64, &end);
            }
            if data.len() > 32 << 20 {
                self.queue.submit([]);
                self.wait()?;
            }
        }
        Ok(b)
    }

    pub(crate) fn check_texture_support(&self, model: &Model) -> Res<()> {
        let limit = self.device.limits().max_texture_dimension_2d;
        if let Some(t) = model.textures.iter().find(|t| t.width.max(t.height) > limit) {
            return Err(format!("{}x{} texture exceeds the {limit} pixel edge limit of card '{}'", t.width, t.height, self.name));
        }
        check_texture_formats(&self.name, self.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC), &model.textures)
    }

    pub fn load(&mut self, mut model: Model, moment: Option<(usize, f32)>, floor: Option<f32>) -> Res<Scene> {
        self.check_texture_support(&model)?;
        let standing = model.standing(moment);
        let (pose, _) = model.pose(moment);
        self.upload_posed(model, pose, floor.or(standing))
    }

    /// The packed corners in `model` and the boxes in `pose` must describe the same instant.
    pub(crate) fn load_posed(&mut self, model: Model, pose: Pose, floor: Option<f32>) -> Res<Scene> {
        self.check_texture_support(&model)?;
        self.upload_posed(model, pose, floor)
    }

    fn upload_posed(&mut self, mut model: Model, pose: Pose, floor: Option<f32>) -> Res<Scene> {
        use wgpu::BufferUsages as U;
        if pose.placed.is_empty() {
            return Err("there is nothing to show: no shapes with triangles are in the scene".into());
        }
        let words = self.upload(bytemuck::cast_slice(&model.words), U::STORAGE)?;
        let short = self.upload(bytemuck::cast_slice(&model.short), U::INDEX)?;
        let long = self.upload(bytemuck::cast_slice(&model.long), U::INDEX)?;
        // Viewer only: share the ORM read when the two bindings and UVs are exact.
        // Model (also used by film) is never mutated.
        let (render_materials, _) = orm_upload_copy(&model, true)?;
        let mats = self.upload(bytemuck::cast_slice(&render_materials), U::STORAGE)?;
        let shapes = self.upload(&shape_bytes(&model), U::STORAGE)?;
        let placed = self.upload(&vec![0; pose.placed.len() * std::mem::size_of::<Placed>()], U::STORAGE)?;
        let joints = self.upload(&vec![0; pose.joints.len() * 48], U::STORAGE)?;
        let texture_bytes: u64 = model.textures.iter().map(|t| t.bytes()).sum();
        let mut pending = 0;
        let views = model.textures.iter_mut().map(|t| {
            use wgpu::TextureFormat as T;
            let color = t.role.is_color();
            let format = match t.form {
                Form::Rgba8 => if color { T::Rgba8UnormSrgb } else { T::Rgba8Unorm },
                Form::Bc1 => if color { T::Bc1RgbaUnormSrgb } else { T::Bc1RgbaUnorm },
                Form::Bc3 => T::Bc3RgbaUnormSrgb,
                Form::Bc5 => T::Bc5RgUnorm,
                Form::Bc7 => if color { T::Bc7RgbaUnormSrgb } else { T::Bc7RgbaUnorm },
            };
            let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
            let mut d = flat_texture(t.width, t.height, 1, format, usage);
            d.mip_level_count = t.levels.len() as u32;
            let texture = self.device.create_texture(&d);
            // Release each source mip as soon as it has been queued. An 8K
            // RGBA8 chain alone would cost 341 MiB to concatenate.
            for (i, data) in std::mem::take(&mut t.levels).into_iter().enumerate() {
                let mip = i as u32;
                let size = d.mip_level_size(mip).ok_or("invalid texture level")?;
                texture_rows(format, size, &data, |y, part, layout, extent| {
                    if pending + part.len() > TEXTURE_BATCH {
                        self.queue.submit([]);
                        self.wait()?;
                        pending = 0;
                    }
                    let mut to = texture.as_image_copy();
                    to.mip_level = mip;
                    to.origin.y = y;
                    self.queue.write_texture(to, part, layout, extent);
                    pending += part.len();
                    Ok(())
                })?;
            }
            Ok(texture.create_view(&Default::default()))
        }).collect::<Res<Vec<_>>>()?;
        let bytes = words.size() + short.size() + long.size() + texture_bytes + mats.size() + shapes.size() + placed.size() + joints.size();
        let base = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layouts[0], entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding { buffer: &self.eyes, offset: 0, size: NonZeroU64::new(std::mem::size_of::<Eye>() as u64) }) },
            bind(1, words.as_entire_binding()),
            bind(2, shapes.as_entire_binding()),
            bind(3, placed.as_entire_binding()),
            bind(4, joints.as_entire_binding()),
            bind(5, mats.as_entire_binding()),
        ] });
        // Cache immutable sampler objects per device, not per image or material.
        // The tuple preserves role-specific addressing, min/mag and mip policy.
        for look in &model.looks {
            for key in look.samplers {
                self.samplers.entry(key).or_insert_with(|| self.device.create_sampler(&material_sampler(key)));
            }
        }
        let materials = model.looks.iter().map(|l| {
            let mut e: Vec<_> = l.pictures.iter().enumerate().map(|(i, p)| bind(i as u32, wgpu::BindingResource::TextureView(p.map_or(&self.white, |p| &views[p])))).collect();
            e.extend(l.samplers.iter().enumerate().map(|(i, key)| bind(8 + i as u32, wgpu::BindingResource::Sampler(&self.samplers[key]))));
            self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layouts[1], entries: &e })
        }).collect();
        if !model.prims.iter().any(|p| p.morphs()) {
            model.words = Vec::new();
        }
        (model.short, model.long) = (Vec::new(), Vec::new());
        let bounds = pose.bounds();
        let triangles = pose.placed.iter().map(|p| model.prims[p.prim as usize].triangles).sum();
        let mut s = Scene { model, pose, bounds, triangles, floor: floor.unwrap_or(bounds.lo.y), draws: Vec::new(), words, shapes, placed, joints, short, long, base, materials, bytes };
        self.place(&mut s);
        self.check()?;
        Ok(s)
    }

    /// Moves everything to a moment of a clip.
    pub fn pose(&mut self, s: &mut Scene, moment: Option<(usize, f32)>) {
        let (pose, changed) = s.model.pose(moment);
        s.pose = pose;
        for p in &changed {
            let prim = &s.model.prims[*p];
            let from = prim.shape.base as usize;
            let len = prim.corners() * prim.shape.stride as usize;
            self.queue.write_buffer(&s.words, from as u64 * 4, bytemuck::cast_slice(&s.model.words[from..from + len]));
        }
        if !changed.is_empty() {
            self.queue.write_buffer(&s.shapes, 0, &shape_bytes(&s.model));
        }
        self.place(s);
    }

    /// Orders the parts for drawing and sends their places.
    fn place(&mut self, s: &mut Scene) {
        let key = |i: usize| {
            let p = &s.pose.placed[i];
            let prim = &s.model.prims[p.prim as usize];
            let l = &s.model.looks[prim.shape.material as usize];
            let skip = if l.both_sides { 0 } else { 1 + p.mirrored as u8 };
            (l.kind, skip, prim.shape.material, p.prim)
        };
        let mut order: Vec<usize> = (0..s.pose.placed.len()).collect();
        order.sort_by_key(|i| key(*i));
        let placed: Vec<Placed> = order.iter().map(|i| s.pose.placed[*i]).collect();
        let mut draws: Vec<Draw> = Vec::new();
        for (n, &i) in order.iter().enumerate() {
            let (kind, skip, material, prim) = key(i);
            let b = s.pose.boxes[i];
            let mut sort_center = b.center();
            // Static unskinned geometry only; do not touch the pose or bounds.
            let instance = &s.pose.placed[i];
            if kind == Kind::Clear && instance.joints == u32::MAX {
                if let Some(own) = s.model.prims[prim as usize].sort_bounds {
                    let center = own.center().extend(1.0);
                    let world = Vec3::new(
                        Vec4::from_array(instance.rows[0]).dot(center),
                        Vec4::from_array(instance.rows[1]).dot(center),
                        Vec4::from_array(instance.rows[2]).dot(center),
                    );
                    if world.is_finite() { sort_center = world; }
                }
            }
            match draws.last_mut() {
                // See-through parts are drawn far to near, so each stays on its own.
                Some(d) if kind != Kind::Clear && (d.kind, d.skip, d.prim) == (kind, skip, prim as usize) => {
                    d.at.end += 1;
                    d.bounds = d.bounds.join(b);
                }
                _ => draws.push(Draw { kind, skip, material, prim: prim as usize, at: n as u32..n as u32 + 1, bounds: b, sort_center }),
            }
        }
        self.queue.write_buffer(&s.placed, 0, bytemuck::cast_slice(&placed));
        if !s.pose.joints.is_empty() {
            self.queue.write_buffer(&s.joints, 0, bytemuck::cast_slice(&s.pose.joints));
        }
        let mut need = Vec::new();
        for d in &draws {
            match d.kind {
                Kind::Solid => need.push((Job::Solid, d.skip)),
                Kind::Cut => need.extend([(Job::Cut, d.skip), (Job::ShadowCut, 0)]),
                Kind::Clear if !s.model.looks[d.material as usize].transmits => {
                    need.extend([(Job::Blend, d.skip), (Job::ShadowCut, 0)]);
                }
                Kind::Clear => need.extend([(Job::Dim, d.skip), (Job::Add, d.skip), (Job::ShadowCut, 0)]),
            }
        }
        need.sort_by_key(|k| (k.0 as u8, k.1));
        need.dedup();
        self.ready(&need);
        s.draws = draws;
        s.bounds = s.pose.bounds();
    }

    pub fn set_sky(&mut self, sky: Sky, edge: u32) {
        let make = |w, h, layers, format, usage| self.device.create_texture(&flat_texture(w, h, layers, format, usage | wgpu::TextureUsages::TEXTURE_BINDING));
        let draw = wgpu::TextureUsages::RENDER_ATTACHMENT;
        let shadow = make(edge, edge, LAMPS as u32, SHADOW, draw);
        let layers = (0..LAMPS as u32).map(|i| shadow.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2), base_array_layer: i, array_layer_count: Some(1), ..Default::default() })).collect();
        let floor = make(FLOOR_MAP, FLOOR_MAP, 1, wgpu::TextureFormat::R16Float, draw).create_view(&Default::default());
        let picture = self.device.create_texture_with_data(&self.queue, &flat_texture(sky::WIDE as u32, sky::HIGH as u32, sky::LAYERS as u32, HDR, wgpu::TextureUsages::TEXTURE_BINDING), Default::default(), bytemuck::cast_slice(&sky.texels)).create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        let lamps = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (LAMPS * std::mem::size_of::<Lamp>()) as u64, usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let smooth = wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, address_mode_u: wgpu::AddressMode::Repeat, ..Default::default() };
        let compare = self.device.create_sampler(&wgpu::SamplerDescriptor { compare: Some(wgpu::CompareFunction::LessEqual), address_mode_u: wgpu::AddressMode::ClampToEdge, ..smooth.clone() });
        let smooth = self.device.create_sampler(&smooth);
        let all = shadow.create_view(&wgpu::TextureViewDescriptor { dimension: Some(wgpu::TextureViewDimension::D2Array), ..Default::default() });
        let group = |floor: &wgpu::TextureView| self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layouts[2], entries: &[
            bind(0, lamps.as_entire_binding()),
            bind(1, wgpu::BindingResource::TextureView(&all)),
            bind(2, wgpu::BindingResource::Sampler(&compare)),
            bind(3, wgpu::BindingResource::TextureView(&picture)),
            bind(4, wgpu::BindingResource::Sampler(&smooth)),
            bind(5, wgpu::BindingResource::TextureView(floor)),
        ] });
        let (group, bare) = (group(&floor), group(&self.white));
        self.fixed = LAMPS as u64 * edge as u64 * edge as u64 * 2 + (sky.texels.len() * 8) as u64;
        self.lights = Some(Lights { sky, lamps, layers, floor, group, bare, edge, dot: 0.0, area: [0.0; 4] });
    }

    pub fn fixed_bytes(&self) -> u64 {
        self.fixed
    }

    fn eye(&self, s: &Scene, vp: Mat4, look: &Look) -> Eye {
        let l = self.lights.as_ref().unwrap();
        Eye {
            vp: vp.to_cols_array_2d(),
            back: vp.inverse().to_cols_array_2d(),
            at: [0.0; 4],
            look: [0.0, 0.0, 0.0, l.dot],
            floor: [s.floor, look.floor as u32 as f32, sky::GROUND, 0.176],
            area: l.area,
            up: l.sky.up.extend(LAMPS as f32).into(),
            part: [0, LAMPS as u32, look.clay as u32, look.marked],
        }
    }

    /// Takes the next set of light directions and draws their shadows. `near`: the only part that needs them, for close-ups.
    pub fn light(&mut self, s: &Scene, set: usize, near: Option<Bounds>, look: &Look) {
        let l = self.lights.as_mut().unwrap();
        let all = s.bounds;
        let mut eyes = Vec::new();
        let mut lamps = Vec::new();
        l.dot = 0.0;
        let fit = near.map_or(all, |n| Bounds { lo: n.lo.max(all.lo), hi: n.hi.min(all.hi) });
        let fit = if fit.is_empty() { all } else { fit };
        for r in l.sky.rays(set * LAMPS, LAMPS) {
            let up = if r.dir.y.abs() > 0.9 { Vec3::Z } else { Vec3::Y };
            let turn = Mat4::look_to_rh(all.center(), -r.dir, up);
            let (f, a) = (fit.moved(&turn), all.moved(&turn));
            let side = |lo: f32, hi: f32| {
                let pad = ((hi - lo) * 0.02).max(1e-4) + all.size().length() * 1e-3;
                (lo - pad, hi + pad)
            };
            let ((x0, x1), (y0, y1)) = (side(f.lo.x, f.hi.x), side(f.lo.y, f.hi.y));
            let deep = (a.hi.z - a.lo.z).max(1e-4);
            let vp = Mat4::orthographic_rh(x0, x1, y0, y1, -a.hi.z - deep * 0.01, -a.lo.z + deep * 0.01) * turn;
            l.dot = l.dot.max((x1 - x0).max(y1 - y0) / l.edge as f32);
            lamps.push(Lamp { vp: vp.to_cols_array_2d(), dir: r.dir.extend(0.0).into(), light: r.light.extend(0.0).into() });
            eyes.push(vp);
        }
        self.queue.write_buffer(&l.lamps, 0, bytemuck::cast_slice(&lamps));
        // The shade reaches past the model as far as it is tall, and a bit more.
        let grow = (all.hi.y - s.floor).max(0.0) * 1.5 + all.size().length() * 0.1;
        let (lo, size) = (Vec3::new(all.lo.x - grow, 0.0, all.lo.z - grow), all.size() + grow * 2.0);
        l.area = [lo.x, lo.z, 1.0 / size.x, 1.0 / size.z];

        let mut list: Vec<Eye> = eyes.iter().enumerate().map(|(i, vp)| {
            let mut e = self.eye(s, *vp, look);
            e.part[0] = i as u32;
            e
        }).collect();
        list.push(self.eye(s, Mat4::IDENTITY, look));
        self.send(&list);
        let l = self.lights.as_ref().unwrap();
        let mut enc = self.device.create_command_encoder(&Default::default());
        for (i, view) in l.layers.iter().enumerate() {
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                depth_stencil_attachment: Some(depth(view, 1.0)),
                ..Default::default()
            });
            self.draw_all(&mut p, s, i, |k| Some(if k == Kind::Solid { Job::Shadow } else { Job::ShadowCut }), None, true);
        }
        {
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(color(&l.floor, true))], ..Default::default() });
            p.set_pipeline(&self.pipes[&(Job::FloorMap, 0)]);
            p.set_bind_group(0, &s.base, &[LAMPS as u32 * SLOT as u32]);
            p.set_bind_group(1, &s.materials[0], &[]);
            p.set_bind_group(2, &l.bare, &[]);
            p.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
    }

    fn send(&self, eyes: &[Eye]) {
        let mut bytes = vec![0u8; eyes.len() * SLOT as usize];
        for (e, to) in eyes.iter().zip(bytes.chunks_exact_mut(SLOT as usize)) {
            to[..std::mem::size_of::<Eye>()].copy_from_slice(bytemuck::bytes_of(e));
        }
        self.queue.write_buffer(&self.eyes, 0, &bytes);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_all(&self, p: &mut wgpu::RenderPass<'_>, s: &Scene, slot: usize, job: impl Fn(Kind) -> Option<Job>, view: Option<&Mat4>, both: bool) {
        p.set_bind_group(0, &s.base, &[(slot as u64 * SLOT) as u32]);
        let (mut pipe, mut material, mut wide) = (None, u32::MAX, None);
        for d in &s.draws {
            let Some(j) = job(d.kind) else { continue };
            if view.is_some_and(|m| outside(m, &d.bounds)) {
                continue;
            }
            let k = (j, if both { 0 } else { d.skip });
            if pipe != Some(k) {
                p.set_pipeline(&self.pipes[&k]);
                pipe = Some(k);
            }
            self.draw_one(p, s, d, &mut material, &mut wide);
        }
    }

    fn draw_one(&self, p: &mut wgpu::RenderPass<'_>, s: &Scene, d: &Draw, material: &mut u32, wide: &mut Option<bool>) {
        if *material != d.material {
            p.set_bind_group(1, &s.materials[d.material as usize], &[]);
            *material = d.material;
        }
        for r in &s.model.prims[d.prim].runs {
            if *wide != Some(r.wide) {
                if r.wide { p.set_index_buffer(s.long.slice(..), wgpu::IndexFormat::Uint32) } else { p.set_index_buffer(s.short.slice(..), wgpu::IndexFormat::Uint16) }
                *wide = Some(r.wide);
            }
            p.draw_indexed(r.first..r.first + r.count, r.base_vertex, d.at.clone());
        }
    }

    pub fn target(&self, width: u32, height: u32) -> Target {
        let keep = |format, usage| self.device.create_texture(&flat_texture(width, height, 1, format, usage));
        let make = |format, usage| keep(format, usage).create_view(&Default::default());
        use wgpu::TextureUsages as U;
        let pass = make(HDR, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING);
        let sum = make(HDR, U::RENDER_ATTACHMENT | U::TEXTURE_BINDING);
        let depth = keep(DEPTH, U::RENDER_ATTACHMENT | U::COPY_SRC);
        let seen = keep(DEPTH, U::COPY_DST | U::TEXTURE_BINDING);
        let mirror = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layouts[4], entries: &[
            bind(0, wgpu::BindingResource::TextureView(&sum)),
            bind(1, wgpu::BindingResource::TextureView(&seen.create_view(&Default::default()))),
        ] });
        let copy = self.post_group(&pass);
        let show = self.post_group(&sum);
        Target { width, height, pass, depth, seen, mirror, sum, copy, show, done: 0 }
    }

    fn post_group(&self, from: &wgpu::TextureView) -> wgpu::BindGroup {
        self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layouts[3], entries: &[
            bind(0, self.params.as_entire_binding()),
            bind(1, wgpu::BindingResource::TextureView(from)),
            bind(2, wgpu::BindingResource::TextureView(&self.text.create_view(&Default::default()))),
        ] })
    }

    /// Adds `passes` more passes to the average in `t`.
    pub fn draw(&mut self, s: &Scene, cam: &Camera, look: &Look, t: &mut Target, passes: usize) {
        let mut more = Vec::new();
        if look.wire && self.lines {
            more.push((Job::Wire, 0));
        }
        self.ready(&more);
        let aspect = t.width as f32 / t.height as f32;
        let vp = cam.matrix(s.bounds, aspect);
        // The very first pass has nothing to mirror yet: it is drawn, looked at by the second one and then dropped.
        let first = (t.done == 0) as usize;
        let eyes: Vec<Eye> = (0..passes + first).map(|k| {
            let n = t.done + k.saturating_sub(first);
            let (x, y) = shift(n);
            let vp = Mat4::from_translation(Vec3::new(x * 2.0 / t.width as f32, y * 2.0 / t.height as f32, 0.0)) * vp;
            let mut e = self.eye(s, vp, look);
            // Seen from under the floor there is none: hollow undersides would be black.
            if if cam.ortho.is_some() { cam.back().y < 0.0 } else { cam.eye().y < s.floor } {
                e.floor[1] = 0.0;
            }
            e.at = cam.eye().extend(cam.ortho.is_some() as u32 as f32).into();
            let to = -cam.back();
            e.look = [to.x, to.y, to.z, e.look[3]];
            e.part[0] = ((n * PER_PASS) % LAMPS) as u32;
            e.part[1] = PER_PASS as u32;
            e.part[2] |= (n as u32 & 0xffff) << 8;
            if first == 0 || k > 0 {
                e.part[2] |= 4;
            }
            e
        }).collect();
        self.send(&eyes);
        // Far to near, for parts one can see through.
        let mut clear: Vec<&Draw> = s.draws.iter().filter(|d| d.kind == Kind::Clear && !outside(&vp, &d.bounds)).collect();
        let away = |d: &Draw| (d.sort_center - cam.eye()).dot(-cam.back());
        clear.sort_by(|a, b| away(b).total_cmp(&away(a)));
        let lights = &self.lights.as_ref().unwrap().group;
        let mut enc = self.device.create_command_encoder(&Default::default());
        let far = t.depth.create_view(&Default::default());
        for k in 0..passes + first {
            {
                let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(color(&t.pass, true))], depth_stencil_attachment: Some(depth(&far, 0.0)), ..Default::default() });
                p.set_bind_group(2, lights, &[]);
                p.set_bind_group(3, &t.mirror, &[]);
                self.draw_all(&mut p, s, k, |k| match k { Kind::Solid => Some(Job::Solid), Kind::Cut => Some(Job::Cut), Kind::Clear => None }, Some(&vp), false);
                p.set_bind_group(1, &s.materials[0], &[]);
                p.set_bind_group(2, lights, &[]);
                p.set_pipeline(&self.pipes[&(Job::Floor, 0)]);
                p.draw(0..3, 0..1);
                p.set_bind_group(3, &t.mirror, &[]);
                let (mut material, mut wide) = (u32::MAX, None);
                for d in &clear {
                    let jobs: &[Job] = if s.model.looks[d.material as usize].transmits {
                        &[Job::Dim, Job::Add]
                    } else {
                        &[Job::Blend]
                    };
                    for &j in jobs {
                        p.set_pipeline(&self.pipes[&(j, d.skip)]);
                        self.draw_one(&mut p, s, d, &mut material, &mut wide);
                    }
                }
                if look.wire && self.lines {
                    self.draw_all(&mut p, s, k, |_| Some(Job::Wire), Some(&vp), true);
                }
            }
            if first == 1 && k == 0 {
                enc.copy_texture_to_texture(t.depth.as_image_copy(), t.seen.as_image_copy(), t.depth.size());
            }
            let n = (t.done + k.saturating_sub(first)) as f64;
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(color(&t.sum, n == 0.0))], ..Default::default() });
            let part = 1.0 / (n + 1.0);
            p.set_blend_constant(wgpu::Color { r: part, g: part, b: part, a: part });
            p.set_pipeline(&self.copy);
            p.set_bind_group(0, &t.copy, &[]);
            p.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
        t.done += passes;
    }

    /// Puts the finished average on a texture of the given format.
    pub fn show(&self, t: &Target, to: &wgpu::TextureView, format: wgpu::TextureFormat) {
        self.queue.write_buffer(&self.params, 0, bytemuck::cast_slice(&[1f32, 1.0, self.text_on as u32 as f32, 0.0]));
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(color(to, true))], ..Default::default() });
            let pipe = self.show.iter().find(|s| s.0 == format).expect("show_on was called for this format");
            p.set_pipeline(&pipe.1);
            p.set_bind_group(0, &t.show, &[]);
            p.draw(0..3, 0..1);
        }
        self.queue.submit([enc.finish()]);
    }

    /// Text or marks shown over the top left corner; premultiplied RGBA. None takes it away.
    pub fn overlay(&mut self, picture: Option<(u32, u32, &[u8])>, t: &mut Target) {
        self.text_on = picture.is_some();
        let Some((w, h, px)) = picture else { return };
        if (self.text.width(), self.text.height()) != (w, h) {
            self.text = make_text(&self.device, w, h);
            t.show = self.post_group(&t.sum);
        }
        self.queue.write_texture(self.text.as_image_copy(), px, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(w * 4), rows_per_image: None }, self.text.size());
    }

    /// The picture as RGBA bytes.
    pub fn read(&self, t: &Target) -> Res<Vec<u8>> {
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let out = self.device.create_texture(&flat_texture(t.width, t.height, 1, format, wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC));
        self.show(t, &out.create_view(&Default::default()), format);
        let raw = self.fetch(&out, 4)?;
        out.destroy();
        Ok(raw)
    }

    fn fetch(&self, from: &wgpu::Texture, per: u32) -> Res<Vec<u8>> {
        let (w, h) = (from.width() * per, from.height());
        let row = w.next_multiple_of(256);
        let b = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: row as u64 * h as u64, usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ, mapped_at_creation: false });
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_texture_to_buffer(from.as_image_copy(), wgpu::TexelCopyBufferInfo { buffer: &b, layout: wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None } }, from.size());
        self.queue.submit([enc.finish()]);
        b.slice(..).map_async(wgpu::MapMode::Read, |_| {});
        self.wait()?;
        let data = b.slice(..).get_mapped_range().map_err(|e| format!("the picture could not be read back: {e}"))?;
        Ok(data.chunks_exact(row as usize).flat_map(|r| r[..w as usize].iter().copied()).collect())
    }

    /// The node seen at a pixel: draws only that one pixel.
    pub fn name_at(&mut self, s: &Scene, cam: &Camera, size: (u32, u32), x: f32, y: f32) -> Res<Option<usize>> {
        self.ready(&[(Job::Name, 0), (Job::Name, 1), (Job::Name, 2)]);
        let (w, h) = (size.0 as f32, size.1 as f32);
        let (nx, ny) = ((x + 0.5) / w * 2.0 - 1.0, 1.0 - (y + 0.5) / h * 2.0);
        let zoom = Mat4::from_scale(Vec3::new(w, h, 1.0)) * Mat4::from_translation(Vec3::new(-nx, -ny, 0.0));
        let vp = zoom * cam.matrix(s.bounds, w / h);
        self.send(&[self.eye(s, vp, &Look::default())]);
        let make = |format, usage| self.device.create_texture(&flat_texture(1, 1, 1, format, usage | wgpu::TextureUsages::RENDER_ATTACHMENT));
        let (out, z) = (make(NAME, wgpu::TextureUsages::COPY_SRC), make(DEPTH, wgpu::TextureUsages::empty()));
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let (view, z) = (out.create_view(&Default::default()), z.create_view(&Default::default()));
            let mut p = enc.begin_render_pass(&wgpu::RenderPassDescriptor { color_attachments: &[Some(color(&view, true))], depth_stencil_attachment: Some(depth(&z, 0.0)), ..Default::default() });
            self.draw_all(&mut p, s, 0, |_| Some(Job::Name), Some(&vp), false);
        }
        self.queue.submit([enc.finish()]);
        let raw = self.fetch(&out, 4)?;
        let id = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
        Ok((id > 0).then(|| id as usize - 1))
    }
}

/// A shift inside and a little beyond the pixel, denser in its middle, for smooth edges.
fn shift(n: usize) -> (f32, f32) {
    let f = |mut i: usize, b: usize| {
        let (mut v, mut s) = (0.0, 1.0);
        while i > 0 {
            s /= b as f32;
            v += s * (i % b) as f32;
            i /= b;
        }
        v
    };
    let tent = |u: f32| if u < 0.5 { (2.0 * u).sqrt() - 1.0 } else { 1.0 - (2.0 - 2.0 * u).sqrt() };
    (tent(f(n + 1, 2)) * 0.85, tent(f(n + 1, 3)) * 0.85)
}

/// Whether a box lies wholly beyond one side of the picture.
fn outside(vp: &Mat4, b: &Bounds) -> bool {
    let c = b.corners().map(|p| *vp * p.extend(1.0));
    let all = |f: &dyn Fn(&Vec4) -> bool| c.iter().all(f);
    all(&|p| p.x < -p.w * 1.01) || all(&|p| p.x > p.w * 1.01) || all(&|p| p.y < -p.w * 1.01) || all(&|p| p.y > p.w * 1.01)
}

fn shape_bytes(m: &Model) -> Vec<u8> {
    m.prims.iter().flat_map(|p| bytemuck::bytes_of(&p.shape).to_vec()).collect()
}

fn bind(binding: u32, resource: wgpu::BindingResource<'_>) -> wgpu::BindGroupEntry<'_> {
    wgpu::BindGroupEntry { binding, resource }
}

const TEXTURE_BATCH: usize = 32 << 20;

// A compressed mip occupies complete blocks even when its logical size is
// 1x1. Layout strides count block rows, while origins and extents use texels.
fn texture_rows(
    format: wgpu::TextureFormat,
    size: wgpu::Extent3d,
    data: &[u8],
    mut send: impl FnMut(u32, &[u8], wgpu::TexelCopyBufferLayout, wgpu::Extent3d) -> Res<()>,
) -> Res<()> {
    let physical = size.physical_size(format);
    let (bw, bh) = format.block_dimensions();
    let stride = physical.width / bw * format.block_copy_size(None).ok_or("unknown texture block size")?;
    let rows = physical.height / bh;
    if stride == 0 || rows == 0 || u64::from(rows) * u64::from(stride) != data.len() as u64 {
        return Err(format!("invalid {:?} texture level {}x{} ({} bytes)", format, size.width, size.height, data.len()));
    }
    let stride = stride as usize;
    let batch = (TEXTURE_BATCH / stride).max(1) * stride;
    let mut y = 0;
    for part in data.chunks(batch) {
        let lines = (part.len() / stride) as u32;
        let layout = wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(stride as u32),
            rows_per_image: Some(lines),
        };
        send(y, part, layout, wgpu::Extent3d { height: lines * bh, ..physical })?;
        y += lines * bh;
    }
    Ok(())
}

fn flat_texture(width: u32, height: u32, layers: u32, format: wgpu::TextureFormat, usage: wgpu::TextureUsages) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width, height, depth_or_array_layers: layers }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage, view_formats: &[] }
}

fn make_text(device: &wgpu::Device, w: u32, h: u32) -> wgpu::Texture {
    device.create_texture(&flat_texture(w, h, 1, wgpu::TextureFormat::Rgba8Unorm, wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST))
}

fn color(view: &wgpu::TextureView, clear: bool) -> wgpu::RenderPassColorAttachment<'_> {
    let load = if clear { wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT) } else { wgpu::LoadOp::Load };
    wgpu::RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: wgpu::Operations { load, store: wgpu::StoreOp::Store } }
}

fn depth(view: &wgpu::TextureView, far: f32) -> wgpu::RenderPassDepthStencilAttachment<'_> {
    wgpu::RenderPassDepthStencilAttachment { view, depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(far), store: wgpu::StoreOp::Store }), stencil_ops: None }
}

fn full(device: &wgpu::Device, plan: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, fs: &str, format: wgpu::TextureFormat, average: bool) -> wgpu::RenderPipeline {
    let c = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Constant, dst_factor: wgpu::BlendFactor::OneMinusConstant, operation: wgpu::BlendOperation::Add };
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: None,
        layout: Some(plan),
        vertex: wgpu::VertexState { module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState { module, entry_point: Some(fs), compilation_options: Default::default(), targets: &[Some(wgpu::ColorTargetState { format, blend: average.then_some(wgpu::BlendState { color: c, alpha: c }), write_mask: wgpu::ColorWrites::ALL })] }),
        multiview_mask: None,
        cache: None,
    })
}

/// All rendering entry points, including MCP thumbnail tiles, share the
/// same refusal: unsupported BC textures must not become silent white.
fn check_texture_formats(name: &str, has_bc: bool, textures: &[Texture]) -> Res<()> {
    if !has_bc {
        if let Some(t) = textures.iter().find(|t| t.form != Form::Rgba8) {
            return Err(format!("card '{name}' does not support {:?} {}x{} texture {:?}; cannot display it faithfully; use a smaller --texture-max to avoid viewer compression or provide supported source textures", t.form,t.width,t.height,t.role));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn card_memory(ids: (u32, u32)) -> Option<(u64, u64)> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory1, DXGI_ERROR_NOT_FOUND, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, DXGI_QUERY_VIDEO_MEMORY_INFO};
    // SAFETY: plain queries; every returned handle is checked and released by its owner.
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        // wgpu currently exposes the vendor/device IDs here, not an exact
        // adapter LUID. Never trust a budget from an ambiguous duplicate GPU.
        let mut matched = None;
        for i in 0.. {
            let a = match f.EnumAdapters1(i) {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(_) => return None,
            };
            let d = a.GetDesc1().ok()?;
            if (d.VendorId, d.DeviceId) == ids {
                if matched.is_some() { return None; }
                matched = Some(a);
            }
        }
        let a = matched?;
        let mut m = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        a.cast::<IDXGIAdapter3>().ok()?.QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut m).ok()?;
        Some((m.CurrentUsage, m.Budget))
    }
}

#[cfg(not(windows))]
fn card_memory(_: (u32, u32)) -> Option<(u64, u64)> {
    None
}

impl Scene {
    pub fn node_bounds(&self, node: usize) -> Bounds {
        self.pose.placed.iter().zip(&self.pose.boxes).filter(|(p, _)| p.node as usize == node).fold(Bounds::EMPTY, |a, (_, b)| if b.is_empty() { a } else { a.join(*b) })
    }
}

#[cfg(test)]
mod material_sampler_tests {
    use super::*;
    /// Drawing tests are skipped on a machine with no card; a broken shader is not.
    #[test]
    fn shaders_are_valid_without_a_card() {
        for (name, text) in [("shader", include_str!("shader.wgsl")), ("post", include_str!("post.wgsl"))] {
            let module = wgpu::naga::front::wgsl::parse_str(text).unwrap_or_else(|e| panic!("{name}: {}", e.emit_to_string(text)));
            let all = wgpu::naga::valid::Capabilities::all();
            wgpu::naga::valid::Validator::new(wgpu::naga::valid::ValidationFlags::all(), all).validate(&module).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }
    #[test]
    fn exact_descriptor_and_nonmip_clamp() {
        use SampleFilter::{Nearest,Linear};
        let key=SamplerKey{wrap:[WrapMode::Mirror,WrapMode::Clamp],mag:Nearest,min:Linear,mip:MipFilter::None,anisotropy:1};
        let d=material_sampler(key);
        assert_eq!(d.address_mode_u,wgpu::AddressMode::MirrorRepeat);assert_eq!(d.address_mode_v,wgpu::AddressMode::ClampToEdge);assert_eq!(d.mag_filter,wgpu::FilterMode::Nearest);assert_eq!(d.min_filter,wgpu::FilterMode::Linear);assert_eq!(d.mipmap_filter,wgpu::MipmapFilterMode::Nearest);assert_eq!(d.lod_max_clamp,0.25);assert_eq!(d.anisotropy_clamp,1);
        let d=material_sampler(SamplerKey::default());assert_eq!(d.mipmap_filter,wgpu::MipmapFilterMode::Linear);assert_eq!(d.lod_max_clamp,32.0);assert_eq!(d.anisotropy_clamp,8);
    }
    #[test]
    #[ignore = "requires explicitly available software Vulkan CPU adapter; not a physical GPU proof"]
    fn software_vulkan_actual_role_bindings_and_draw() {
        use serde_json::json;
        let mut g=Gpu::start_told_inner(None,&|_| (),true).expect("software Vulkan CPU adapter");
        let info=g.adapter.get_info();assert_eq!(info.device_type,wgpu::DeviceType::Cpu);
        eprintln!("software Vulkan only: {} ({:?}, {:?})",info.name,info.backend,info.device_type);
        // This small asymmetric PNG and triangle carry all 8 texture roles.
        let file=json!({"asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],"nodes":[{"mesh":0}],"extensionsUsed":["KHR_materials_clearcoat","KHR_materials_transmission"],"meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1,"TEXCOORD_0":2,"TEXCOORD_1":3},"material":0}]}],"buffers":[{"byteLength":120,"uri":"data:application/octet-stream;base64,AAAAAAAAAAAAAAAAAACAPwAAAAAAAAAAAAAAAAAAgD8AAAAAAAAAAAAAAAAAAIA/AAAAAAAAAAAAAIA/AAAAAAAAAAAAAIA/mpkZPgAAgD6amVk/mpmZPs3MTD5mZmY/7FE4P65H4T24HgU+KVxPP3sUbj8K1yM/"}],"bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36},{"buffer":0,"byteOffset":36,"byteLength":36},{"buffer":0,"byteOffset":72,"byteLength":24},{"buffer":0,"byteOffset":96,"byteLength":24}],"accessors":[{"bufferView":0,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"},{"bufferView":2,"componentType":5126,"count":3,"type":"VEC2"},{"bufferView":3,"componentType":5126,"count":3,"type":"VEC2"}],"images":[{"uri":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAYAAACp8Z5+AAAAT0lEQVR4nAFEALv/ABMNA/9GGBT/eSMl/6wuNv8AGjgg/01DMf+ATkL/s1lT/wAhYz3/VG5O/4d5X/+6hHD/ACiOWv9bmWv/jqR8/8Gvjf/RbSDxTTeLCwAAAABJRU5ErkJggg=="}],"textures":(0..8).map(|i|json!({"source":0,"sampler":i})).collect::<Vec<_>>(),"samplers":[{"wrapS":10497,"magFilter":9728,"minFilter":9728},{"wrapS":33648,"minFilter":9729},{"wrapT":33071,"minFilter":9984},{"minFilter":9985},{"minFilter":9986},{"minFilter":9987},{},{"wrapS":33648,"wrapT":33648}],"materials":[{"alphaMode":"MASK","alphaCutoff":0.3,"doubleSided":true,"pbrMetallicRoughness":{"baseColorTexture":{"index":0},"metallicRoughnessTexture":{"index":1,"texCoord":1}},"normalTexture":{"index":2,"texCoord":1},"occlusionTexture":{"index":3},"emissiveTexture":{"index":4},"emissiveFactor":[0.05,0.05,0.05],"extensions":{"KHR_materials_clearcoat":{"clearcoatFactor":0.2,"clearcoatTexture":{"index":5},"clearcoatRoughnessFactor":0.3,"clearcoatRoughnessTexture":{"index":6}},"KHR_materials_transmission":{"transmissionFactor":0.0,"transmissionTexture":{"index":7}}}}]});
        let m=Model::load(serde_json::to_vec(&file).unwrap(),std::path::Path::new(""),Limits{texture_pixels:1024,texture_bytes:64<<20,model_bytes:u64::MAX}).unwrap();
        assert_eq!(m.materials[0].flags&255,255);
        let expected=m.looks.iter().flat_map(|l|l.samplers).collect::<std::collections::HashSet<_>>().len();
        // Safe shader-module validation also covers the actual included WGSL.
        let _safe=g.device.create_shader_module(wgpu::ShaderModuleDescriptor{label:Some("sampler role safe validation"),source:wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into())});
        let scene=g.load(m,None,None).expect("create actual material bind groups");assert_eq!(g.samplers.len(),expected);
        g.set_sky(Sky::new(&sky::Light::default()),64);
        let look=Look::default();let camera=Camera::fit(scene.bounds,0.0,0.0,1.0,None);let mut target=g.target(32,32);
        g.light(&scene,0,None,&look);g.draw(&scene,&camera,&look,&mut target,1);
        let pixels=g.read(&target).expect("actual software Vulkan readback");assert_eq!(pixels.len(),32*32*4);g.check().unwrap();
        eprintln!("actual software Vulkan pipeline/bindings/shadow/draw/readback: {} sampler tuples, {} RGBA bytes (not pixel semantic parity)",g.samplers.len(),pixels.len());
    }
    #[test]
    #[ignore = "requires software Vulkan CPU adapter; explicitly checks no-mip min/mag filtering semantics"]
    fn software_vulkan_nomip_min_mag_gradient_probe() {
        let g=Gpu::start_told_inner(None,&|_| (),true).unwrap();
        let info=g.adapter.get_info();assert_eq!(info.device_type,wgpu::DeviceType::Cpu);
        eprintln!("software Vulkan gradient probe only: {} ({:?})",info.name,info.backend);
        let mut d=flat_texture(2,2,1,wgpu::TextureFormat::Rgba8Unorm,wgpu::TextureUsages::TEXTURE_BINDING);d.mip_level_count=2;
        // Asymmetric level-zero sample near the four-texel boundary: nearest=0,
        // linear about 0.5; mip 1 is distinguishably 0.75 and must never appear.
        let texture=g.device.create_texture_with_data(&g.queue,&d,wgpu::util::TextureDataOrder::MipMajor,&[0,0,0,255,255,255,255,255,255,255,255,255,0,0,0,255,192,192,192,255]);
        let view=texture.create_view(&Default::default());
        let shader=g.device.create_shader_module(wgpu::ShaderModuleDescriptor{label:Some("no-mip distinct min/mag probe"),source:wgpu::ShaderSource::Wgsl(r#"
            @group(0) @binding(0) var img:texture_2d<f32>;
            @group(0) @binding(1) var smp:sampler;
            @group(0) @binding(2) var<storage,read_write> result:array<vec4f,2>;
            @compute @workgroup_size(1) fn main(){
                result[0]=textureSampleGrad(img,smp,vec2f(0.49),vec2f(1.0,0.0),vec2f(0.0,1.0));
                result[1]=textureSampleGrad(img,smp,vec2f(0.49),vec2f(0.001,0.0),vec2f(0.0,0.001));
            }"#.into())});
        let pipeline=g.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor{label:None,layout:None,module:&shader,entry_point:Some("main"),compilation_options:Default::default(),cache:None});
        for (min,mag,expected) in [(SampleFilter::Nearest,SampleFilter::Linear,[0.0,0.5]),(SampleFilter::Linear,SampleFilter::Nearest,[0.5,0.0])] {
            let sam=g.device.create_sampler(&material_sampler(SamplerKey{wrap:[WrapMode::Clamp;2],min,mag,mip:MipFilter::None,anisotropy:1}));
            let result=g.device.create_buffer(&wgpu::BufferDescriptor{label:None,size:32,usage:wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_SRC,mapped_at_creation:false});
            let read=g.device.create_buffer(&wgpu::BufferDescriptor{label:None,size:32,usage:wgpu::BufferUsages::MAP_READ|wgpu::BufferUsages::COPY_DST,mapped_at_creation:false});
            let group=g.device.create_bind_group(&wgpu::BindGroupDescriptor{label:None,layout:&pipeline.get_bind_group_layout(0),entries:&[bind(0,wgpu::BindingResource::TextureView(&view)),bind(1,wgpu::BindingResource::Sampler(&sam)),bind(2,result.as_entire_binding())]});
            let mut enc=g.device.create_command_encoder(&Default::default());{let mut pass=enc.begin_compute_pass(&Default::default());pass.set_pipeline(&pipeline);pass.set_bind_group(0,&group,&[]);pass.dispatch_workgroups(1,1,1);}enc.copy_buffer_to_buffer(&result,0,&read,0,32);g.queue.submit([enc.finish()]);read.slice(..).map_async(wgpu::MapMode::Read, |_| {});g.wait().unwrap();let mapped=read.slice(..).get_mapped_range().unwrap();let f: &[f32]=bytemuck::cast_slice(&mapped);let actual=[f[0],f[4]];eprintln!("nonmip min={min:?} mag={mag:?} large/small gradient actual={actual:?}, expected={expected:?}");assert!((actual[0]-expected[0]).abs()<0.03&&(actual[1]-expected[1]).abs()<0.03,"distinct min/mag selection was not honored");drop(mapped);read.unmap();g.check().unwrap();
        }
    }
    #[test]
    fn named_insufficient_sampler_limits() {
        let mut l=wgpu::Limits::default();assert!(check_material_sampler_limits(&l).is_ok());l.max_samplers_per_shader_stage=9;assert!(check_material_sampler_limits(&l).unwrap_err().contains("10 samplers/stage"));l.max_samplers_per_shader_stage=10;l.max_bindings_per_bind_group=15;assert!(check_material_sampler_limits(&l).is_err());l.max_bindings_per_bind_group=16;assert!(check_material_sampler_limits(&l).is_ok());
    }
}

#[cfg(test)]
mod complex_4k_preview_tests {
    use super::*;
    #[test]
    fn upload_strips_cover_physical_block_rows_once() {
        use wgpu::TextureFormat as F;
        for (format, w, h, stride, rows, block) in [
            (F::Rgba8UnormSrgb, 8191, 1026, 32764, 1026, 1),
            (F::Bc1RgbaUnorm, 2, 1, 8, 1, 4),
            (F::Bc3RgbaUnormSrgb, 19, 9, 80, 3, 4),
            (F::Bc5RgUnorm, 1, 9, 16, 3, 4),
            (F::Bc7RgbaUnorm, 9, 1, 48, 1, 4),
        ] {
            let size = wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 };
            let data = vec![1u8; (rows * stride) as usize];
            let mut used = 0;
            texture_rows(format, size, &data, |y, part, layout, extent| {
                assert!(part.len() <= TEXTURE_BATCH);
                assert_eq!(part.as_ptr(), data[used..].as_ptr());
                assert_eq!(y, used as u32 / stride * block);
                assert_eq!(extent.width, w.next_multiple_of(block));
                assert_eq!(extent.height, part.len() as u32 / stride * block);
                assert_eq!(layout.bytes_per_row, Some(stride));
                assert_eq!(layout.rows_per_image, Some(extent.height / block));
                used += part.len();
                Ok(())
            }).unwrap();
            assert_eq!(used, data.len());
            assert!(texture_rows(format, size, &data[1..], |_, _, _, _| unreachable!()).is_err());
        }
    }
    #[test]
    fn shared_upload_guard_refuses_unsupported_bc() {
        use crate::texture::Role;
        let mut t = Texture { width:4096,height:4096,form:Form::Bc1,role:Role::Color,levels:Vec::new() };
        assert!(check_texture_formats("fixture",false,std::slice::from_ref(&t)).unwrap_err().contains("cannot display it faithfully"));
        assert!(check_texture_formats("fixture",true,std::slice::from_ref(&t)).is_ok());
        t.form=Form::Rgba8;
        assert!(check_texture_formats("fixture",false,std::slice::from_ref(&t)).is_ok());
    }
    #[test]
    #[ignore = "explicit all-4K GLB and software Vulkan CPU adapter required"]
    fn software_vulkan_packed_4k_budget_upload() {
        let source=std::path::PathBuf::from(std::env::var_os("REZE_VIEW_4K_FIXTURE").expect("supply actual all-4K GLB"));
        let model=Model::load(std::fs::read(&source).unwrap(),source.parent().unwrap(),Limits{texture_pixels:4096,texture_bytes:64<<20,model_bytes:u64::MAX}).unwrap();
        assert_eq!(model.textures.len(),3);
        assert!(model.textures.iter().all(|t|t.width==4096&&t.height==4096&&t.form!=Form::Rgba8));
        assert_eq!(model.textures.iter().map(|t|t.bytes()).sum::<u64>(),44739296);
        let mut g=Gpu::start_told_inner(None,&|_|(),true).unwrap();
        assert_eq!(g.adapter.get_info().device_type,wgpu::DeviceType::Cpu);
        if !g.device.features().contains(wgpu::Features::TEXTURE_COMPRESSION_BC) {
            let result=g.load(model,None,None);
            assert!(matches!(result,Err(e) if e.contains("cannot display it faithfully")));
            eprintln!("software Vulkan adapter lacks BC: named refusal, no upload or white presentation");
            return;
        }
        let scene=g.load(model,None,None).expect("packed 4K software Vulkan upload");
        g.set_sky(Sky::new(&sky::Light::default()),64);
        let look=Look::default();let cam=Camera::fit(scene.bounds,35.,25.,1.,None);
        let mut target=g.target(32,32);g.light(&scene,0,None,&look);g.draw(&scene,&cam,&look,&mut target,1);
        let pixels=g.read(&target).unwrap();assert_eq!(pixels.len(),32*32*4);g.check().unwrap();
        eprintln!("software Vulkan BC upload/draw: three 4096x4096 packed textures, 44739296 bytes within 64MiB; not lossless or physical GPU");
    }
    #[test]
    #[ignore = "explicit native 4K truck GLB and software Vulkan CPU adapter required"]
    fn software_vulkan_complex_native_4k_preview() {
        use std::{fs::File, path::PathBuf};
        let source = PathBuf::from(std::env::var_os("REZE_VIEW_COMPLEX4K_GLB").expect("supply actual native 4K truck GLB"));
        let bytes = std::fs::read(&source).unwrap();
        let args = vec![source.to_string_lossy().into_owned()];
        let options = crate::shot::options(&args, |_, _| Ok(false)).unwrap();
        assert_eq!(options.size, (1280, 720));
        let (_, limits) = crate::shot::budget(&options).unwrap();
        assert_eq!(limits.texture_pixels, 4096);
        let mut model = Model::load(bytes, source.parent().unwrap(), limits).unwrap();
        assert_eq!(model.textures.len(), 3);
        assert!(model.textures.iter().all(|t| t.width == 4096 && t.height == 4096 && t.form == Form::Rgba8 && t.levels.len() == 13));
        let texture_bytes: u64 = model.textures.iter().map(|t| t.bytes()).sum();
        assert_eq!(texture_bytes, 268435452);
        assert!(model.notes.iter().any(|n| n.contains("loaded=4096x4096")));
        crate::shot::check_model_allocation(&mut model, None, limits.texture_bytes).unwrap();
        let (nontexture, planned_texture) = crate::shot::model_allocation(&mut model, None);
        assert_eq!(planned_texture, texture_bytes);

        // Test-only CPU Vulkan adapter path, never a production display fallback.
        let mut g = Gpu::start_told_inner(None, &|_| (), true).expect("software Vulkan CPU adapter");
        let info = g.adapter.get_info();
        assert_eq!(info.device_type, wgpu::DeviceType::Cpu);
        let scene = g.load(model, None, None).expect("validated native 4K texture upload");
        assert_eq!(scene.triangles, 78990);
        assert_eq!(scene.bytes, nontexture + texture_bytes, "exact padded GPU buffer and texture payload accounting");
        g.set_sky(Sky::new(&sky::Light::default()), 128);
        let look = Look::default();
        let (w,h) = (640,360);
        let camera = Camera::fit(scene.bounds,55.0,18.0,w as f32/h as f32,None);
        let mut target = g.target(w,h);
        g.light(&scene, 0, None, &look);
        g.draw(&scene, &camera, &look, &mut target, 1);
        let pixels = g.read(&target).expect("complex software Vulkan readback");
        assert_eq!(pixels.len(), (w*h*4) as usize);
        assert!(pixels.chunks_exact(4).any(|p| p != &pixels[..4]), "nonuniform picture");
        g.check().unwrap();
        eprintln!("{} ({:?}): {} actual source triangles, 3 native 4096x4096 textures, {} bytes decoded/uploaded, scene {} bytes, {}x{} readback; software Vulkan smoke only", info.name, info.device_type, scene.triangles, texture_bytes, scene.bytes, w,h);
        if let Some(path) = std::env::var_os("REZE_VIEW_COMPLEX4K_PNG") {
            let mut enc = png::Encoder::new(File::create(path).unwrap(), w,h);
            enc.set_color(png::ColorType::Rgba);enc.set_depth(png::BitDepth::Eight);
            enc.write_header().unwrap().write_image_data(&pixels).unwrap();
        }
    }
}

#[cfg(test)]
mod orm_sample_reuse_guard_test {
    use super::*;
    use crate::model::{Material,Look as MaterialLook};
    use crate::texture::Role;
fn fixture()->(Material,MaterialLook,Vec<Texture>){
 let mut m=Material::zeroed();m.flags=(1<<MR)|(1<<AO);m.moves[2*MR]=[1.,-0.,0.,0.];m.moves[2*MR+1]=[0.,1.,0.,0.];m.moves[2*AO]=m.moves[2*MR];m.moves[2*AO+1]=m.moves[2*MR+1];
 let mut l=MaterialLook{kind:Kind::Solid,both_sides:false,transmits:false,pictures:[None;8],samplers:[SamplerKey::default();8]};l.pictures[MR]=Some(0);l.pictures[AO]=Some(0);
 let t=||Texture{width:4,height:4,form:Form::Rgba8,role:Role::Data,levels:vec![vec![0;64]]};(m,l,vec![t(),t()])
}
#[test]
fn exact_orm_sample_reuse_guard(){
 let (m,l,t)=fixture();assert!(can_reuse_orm(&m,&l,&t));
 // Same effective UV1 is just as valid as same UV0; unrelated normal flag allowed.
 let mut m1=m;m1.second_uv=(1<<MR)|(1<<AO);m1.flags|=1<<10;assert!(can_reuse_orm(&m1,&l,&t));
 for form in [Form::Bc1,Form::Bc7]{let(mut m,l,mut t)=fixture();t[0].form=form;m.flags|=1<<10;assert!(can_reuse_orm(&m,&l,&t));}
 for fault in 0..22 {
  let (mut m,mut l,mut t)=fixture();match fault{
   0=>l.pictures[MR]=None,1=>l.pictures[AO]=None,2=>l.pictures[AO]=Some(1),3=>{l.pictures[MR]=Some(999);l.pictures[AO]=Some(999);},
   4=>m.flags&=!(1<<MR),5=>m.flags&=!(1<<AO),6=>l.samplers[AO].wrap[0]=WrapMode::Clamp,7=>l.samplers[AO].wrap[1]=WrapMode::Mirror,
   8=>l.samplers[AO].mag=SampleFilter::Nearest,9=>l.samplers[AO].min=SampleFilter::Nearest,10=>l.samplers[AO].mip=MipFilter::None,11=>l.samplers[AO].anisotropy=1,
   12=>m.second_uv|=1<<AO,13=>m.moves[2*AO][2]=0.125,14=>m.moves[2*AO+1][0]=0.3,15=>m.moves[2*AO][1]=0.0,
   16=>{m.moves[2*MR][0]=f32::INFINITY;m.moves[2*AO][0]=f32::INFINITY;},17=>{m.moves[2*MR][0]=f32::NAN;m.moves[2*AO][0]=f32::NAN;},
   18=>m.pad[0]=1,19=>m.pad[1]=1,20=>t[0].form=Form::Bc5,21=>t[0].role=Role::Color,_=>unreachable!()}
  assert!(!can_reuse_orm(&m,&l,&t),"guard fault {fault}");
 }
 let (mut m,l,mut t)=fixture();t[0].form=Form::Bc3;assert!(!can_reuse_orm(&m,&l,&t));t[0].form=Form::Rgba8;m.flags|=ORM_SAMPLE_REUSE;assert!(!can_reuse_orm(&m,&l,&t));
}
}

#[cfg(test)]
mod dot_metal_transmission_shadow_tests {
use super::*;
    #[test]
    #[ignore="detached native4K ORM/transmission source; software Vulkan shadow readback"]
    fn dot_metal_transmission_shadow_native() {
        let root=std::path::PathBuf::from(std::env::var_os("DOT_METAL_SHADOW_FIXTURES").unwrap());
        let mode=std::env::var("DOT_METAL_SHADOW_MODE").unwrap();assert!(matches!(mode.as_str(),"stock"|"fixed"));
        let out=std::env::var_os("DOT_METAL_SHADOW_OUT").map(std::path::PathBuf::from);
        let mut g=Gpu::start_told_inner(None,&|_|(),true).unwrap();let info=g.adapter.get_info();assert_eq!(info.device_type,wgpu::DeviceType::Cpu);
        g.set_sky(Sky::new(&sky::Light::default()),128);let look=Look::default();
        let shadow_layer=g.lights.as_ref().unwrap().sky.rays(0,LAMPS).iter().enumerate()
            .max_by(|(_,a),(_,b)|a.dir.z.total_cmp(&b.dir.z)).unwrap().0;
        // Sample actual depth attachment (no product texture usage changes).
        let shader=g.device.create_shader_module(wgpu::ShaderModuleDescriptor{label:Some("actual transmission-shadow depth readback"),
            source:wgpu::ShaderSource::Wgsl(r#"
                @group(0) @binding(0) var depth_map:texture_depth_2d;
                @group(0) @binding(1) var<storage,read_write> raw:array<u32>;
                @compute @workgroup_size(8,8) fn main(@builtin(global_invocation_id) p:vec3u){
                  if p.x<128u && p.y<128u {raw[p.y*128u+p.x]=bitcast<u32>(textureLoad(depth_map,vec2i(p.xy),0));}
                }"#.into())});
        let pipe=g.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor{label:None,layout:None,module:&shader,entry_point:Some("main"),compilation_options:Default::default(),cache:None});
        let nbytes=128u64*128*4;
        let store=g.device.create_buffer(&wgpu::BufferDescriptor{label:None,size:nbytes,usage:wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_SRC,mapped_at_creation:false});
        let read=g.device.create_buffer(&wgpu::BufferDescriptor{label:None,size:nbytes,usage:wgpu::BufferUsages::COPY_DST|wgpu::BufferUsages::MAP_READ,mapped_at_creation:false});
        // The inputs, all distinct where mapped, independently exercise
        // material factors, MR BLUE, transmission RED, and alpha coverage.
        let cases=[
          ("metal-solid",1.0,Some(255u8),0.0,Some(255u8),1.0,false),
          ("metal-through",1.0,Some(255),1.0,Some(255),1.0,false),
          ("metal-factor-half-through",1.0,Some(255),0.5,Some(255),1.0,false),
          ("metal-map-half-through",1.0,Some(255),1.0,Some(128),1.0,false),
          ("metal-map-zero-through",1.0,Some(255),1.0,Some(0),1.0,false),
          ("dielectric-via-map",1.0,Some(0),1.0,Some(255),1.0,false),
          ("dielectric-via-factor",0.0,Some(255),1.0,Some(255),1.0,false),
          ("mixed-via-map",1.0,Some(128),1.0,Some(255),1.0,false),
          ("mixed-via-factor",0.5,Some(255),1.0,Some(255),1.0,false),
          ("metal-blend-solid",1.0,Some(255),0.0,Some(255),0.5,true),
          ("metal-blend-through",1.0,Some(255),1.0,Some(255),0.5,true),
          ("dielectric-blend-through",0.0,Some(255),1.0,Some(255),0.5,true),
          ("metal-no-orm",1.0,None,1.0,Some(255),1.0,false),
          ("metal-no-transmission-map",1.0,Some(255),1.0,None,1.0,false),
        ];
        let mut depths=Vec::new();
        for (name,mf,blue,tf,red,alpha,blend) in cases {
            let model=Model::load(std::fs::read(root.join(format!("{name}.glb"))).unwrap(),&root,Limits{texture_pixels:4096,texture_bytes:384<<20,model_bytes:u64::MAX}).unwrap();
            assert_eq!(model.textures.len(),blue.is_some() as usize+red.is_some() as usize);
            let m=model.materials[0];let look_m=&model.looks[0];
            assert_eq!((m.metal,m.through,m.base[3]),(mf,tf,alpha));
            assert_eq!(m.cutoff,if blend{-2.0}else{-1.0});
            for (slot,value,channel) in [(1usize,blue,2usize),(7usize,red,0usize)] {
                assert_eq!(look_m.pictures[slot].is_some(),value.is_some());
                if let Some(value)=value {
                    let t=&model.textures[look_m.pictures[slot].unwrap()];
                    assert_eq!((t.width,t.height,t.form,t.role),(4096,4096,Form::Rgba8,crate::texture::Role::Data));
                    assert_eq!(t.levels[0][channel],value);
                    assert_eq!(m.second_uv&(1<<slot)!=0,slot==1);
                    assert_eq!(look_m.samplers[slot].mip,MipFilter::None);
                    assert_eq!(look_m.samplers[slot].min,if slot==1{SampleFilter::Nearest}else{SampleFilter::Linear});
                }
            }
            let scene=g.load(model,None,None).unwrap();assert_eq!(scene.triangles,2);
            g.light(&scene,0,None,&look);
            let group=g.device.create_bind_group(&wgpu::BindGroupDescriptor{label:None,layout:&pipe.get_bind_group_layout(0),entries:[
                bind(0,wgpu::BindingResource::TextureView(&g.lights.as_ref().unwrap().layers[shadow_layer])),
                bind(1,store.as_entire_binding())].as_slice()});
            let mut e=g.device.create_command_encoder(&Default::default());
            {let mut pass=e.begin_compute_pass(&Default::default());pass.set_pipeline(&pipe);pass.set_bind_group(0,&group,&[]);pass.dispatch_workgroups(16,16,1);}
            e.copy_buffer_to_buffer(&store,0,&read,0,nbytes);g.queue.submit([e.finish()]);
            read.slice(..).map_async(wgpu::MapMode::Read,|_|{});g.wait().unwrap();
            let mapped=read.slice(..).get_mapped_range().unwrap();let raw=mapped.to_vec();drop(mapped);read.unmap();g.check().unwrap();
            assert_eq!(raw.len(),128*128*4);
            let depth=raw.chunks_exact(4).map(|q|u32::from_le_bytes(q.try_into().unwrap())).collect::<Vec<_>>();
            assert!(depth.iter().all(|&p|f32::from_bits(p).is_finite()&&f32::from_bits(p)>=0.&&f32::from_bits(p)<=1.));
            if let Some(dir)=&out{std::fs::write(dir.join(format!("{mode}-{name}.shadow.f32le")),&raw).unwrap();}
            depths.push(depth);
        }
        let clear=1.0f32.to_bits();let ref_depth=&depths[0];
        let total=ref_depth.iter().filter(|&&x|x!=clear).count();
        assert!(total>1000,"opaque reference must cover enough actual shadow samples");
        for (i,(name,mf,blue,tf,red,alpha,blend)) in cases.into_iter().enumerate() {
            let metal=f64::from(mf)*blue.map_or(1.0,|x|f64::from(x)/255.);
            let transmission=f64::from(tf)*red.map_or(1.0,|x|f64::from(x)/255.);
            let a=if blend{f64::from(alpha)}else{1.0};
            let expected=a*(1.0-0.9*transmission*if mode=="fixed"{1.0-metal}else{1.0});
            assert!(depths[i].iter().zip(ref_depth).all(|(&got,&reference)|got==clear||got==reference),"no depth movement or new shadow texels");
            let covered=depths[i].iter().filter(|&&x|x!=clear).count();let actual=covered as f64/total as f64;
            println!("{mode} {name}: actual depth coverage {covered}/{total}={actual:.6}; expected stochastic mean {expected:.6}; layer {shadow_layer}; adapter {}",info.name);
            if expected==1.0 {assert_eq!(&depths[i],ref_depth,"fully opaque material must cast full exact reference shadow");}
            else {assert!((actual-expected).abs()<0.04,"actual stochastic shadow coverage follows existing heuristic");}
        }
        assert_eq!(depths[5],depths[6],"metallic factor or MR blue zero is equivalent dielectric");
        if mode=="fixed"{assert_eq!(depths[9],depths[10],"alpha-as-coverage unchanged on opaque metal despite transmission");}
    }

}

#[cfg(test)]
mod dot_blend_sortbounds_tests {
use super::*;
    // Identical receipt test can be appended to stock and candidate.
    // Compares every packed geometry byte, not just a hash. Tiny fixtures
    // permit raw vectors; texture cap intentionally irrelevant to geometry.
    #[test]
    #[ignore="explicit fixture and output folder for exact stock/candidate geometry receipt"]
    fn dot_blend_sortbounds_geometry_receipt() {
        use serde_json::json;
        let root=std::path::PathBuf::from(std::env::var_os("DOT_BLEND_ORDER_FIXTURES").unwrap());
        let out=std::path::PathBuf::from(std::env::var_os("DOT_BLEND_GEOMETRY_OUT").unwrap());
        let mode=std::env::var("DOT_BLEND_GEOMETRY_MODE").unwrap();
        assert!(matches!(mode.as_str(),"stock"|"sortbounds"));
        let mut cases=Vec::new();
        for name in ["merged-near-first","split-compact-near-first","split-shared-near-first","pbr-split-near-first"] {
            let mut m=Model::load(std::fs::read(root.join(format!("{name}.glb"))).unwrap(),&root,Limits{texture_pixels:64,texture_bytes:4<<20,model_bytes:u64::MAX}).unwrap();
            let (pose,changed)=m.pose(None);assert!(changed.is_empty());
            let prims=m.prims.iter().map(|p|json!({
                "shape_bytes":bytemuck::bytes_of(&p.shape).to_vec(),
                "bounds_lo":p.bounds.lo.to_array().map(f32::to_bits),"bounds_hi":p.bounds.hi.to_array().map(f32::to_bits),
                "triangles":p.triangles,
                "runs":p.runs.iter().map(|r|json!([r.first,r.count,r.base_vertex,r.wide])).collect::<Vec<_>>()
            })).collect::<Vec<_>>();
            cases.push(json!({"case":name,"words":m.words,"short":m.short,"long":m.long,"prims":prims,
                "placed_bytes":bytemuck::cast_slice::<_,u8>(&pose.placed).to_vec(),
                "boxes":pose.boxes.iter().map(|b|json!([b.lo.to_array().map(f32::to_bits),b.hi.to_array().map(f32::to_bits)])).collect::<Vec<_>>() }));
        }
        std::fs::write(out.join(format!("{mode}-geometry.json")),serde_json::to_vec_pretty(&cases).unwrap()).unwrap();
        println!("{mode}: 4 exact geometry and unchanged broad bounds/placement receipts");
    }

    #[test]
    #[ignore="detached native4K alpha-blend ordering fixtures, software Vulkan"]
    fn dot_blend_sortbounds_native_candidate() {
        let root=std::path::PathBuf::from(std::env::var_os("DOT_BLEND_ORDER_FIXTURES").unwrap());
        let mode="sortbounds";
        let out=std::env::var_os("DOT_BLEND_ORDER_OUT").map(std::path::PathBuf::from);
        let mut g=Gpu::start_told_inner(None,&|_|(),true).unwrap();
        let info=g.adapter.get_info();assert_eq!(info.device_type,wgpu::DeviceType::Cpu);
        g.set_sky(Sky::new(&sky::Light::default()),128);
        let look=Look::default();let (w,h)=(513u32,513u32);
        // Read pre-tone-map, averaged linear HDR from the actual renderer
        // target rather than estimating emitted light from an sRGB PNG.
        let module=g.device.create_shader_module(wgpu::ShaderModuleDescriptor{
            label:Some("alpha blend linear HDR readback"),source:wgpu::ShaderSource::Wgsl(r#"
                @group(0) @binding(0) var hdr:texture_2d<f32>;
                @group(0) @binding(1) var<storage,read_write> result:array<vec4f>;
                @compute @workgroup_size(8,8) fn main(@builtin(global_invocation_id) p:vec3u) {
                  if p.x<17u && p.y<17u {
                    result[p.y*17u+p.x]=textureLoad(hdr,vec2i(p.xy)+vec2i(248,248),0);
                  }
                }"#.into())});
        let pipe=g.device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor{
            label:None,layout:None,module:&module,entry_point:Some("main"),compilation_options:Default::default(),cache:None});
        let nbytes=17u64*17*16;
        let store=g.device.create_buffer(&wgpu::BufferDescriptor{label:None,size:nbytes,usage:wgpu::BufferUsages::STORAGE|wgpu::BufferUsages::COPY_SRC,mapped_at_creation:false});
        let read=g.device.create_buffer(&wgpu::BufferDescriptor{label:None,size:nbytes,usage:wgpu::BufferUsages::COPY_DST|wgpu::BufferUsages::MAP_READ,mapped_at_creation:false});
        let names=["merged-far-first","merged-near-first","split-compact-far-first","split-compact-near-first",
                   "split-shared-far-first","split-shared-near-first","same-color-far-first","same-color-near-first",
                   "nonoverlap-far-first","nonoverlap-near-first","pbr-merged-far-first","pbr-merged-near-first","pbr-split-near-first"];
        let az=0.0f32;
        {
            let mut means=Vec::new();let mut raws=Vec::new();let mut pictures=Vec::new();
            for name in names {
                let model=Model::load(std::fs::read(root.join(format!("{name}.glb"))).unwrap(),&root,Limits{texture_pixels:4096,texture_bytes:256<<20,model_bytes:u64::MAX}).unwrap();
                assert_eq!(model.textures.len(),1);let t=&model.textures[0];
                assert_eq!((t.width,t.height,t.form,t.role),(4096,4096,Form::Rgba8,crate::texture::Role::Cutout(0)));
                assert_eq!(&t.levels[0][..4],&[255,255,255,if name.starts_with("pbr"){128}else{255}]);
                assert_eq!(model.materials[1].cutoff,-2.0);
                let scene=g.load(model,None,None).unwrap();assert_eq!(scene.triangles,6);
                let clear:Vec<_>=scene.draws.iter().filter(|d|d.kind==Kind::Clear).collect();
                if name.contains("split-compact")||name.contains("pbr-split") {
                    assert_eq!(clear.len(),2);assert!((clear[0].bounds.center().z-clear[1].bounds.center().z).abs()>0.09);
                } else if name.contains("split-shared") {
                    assert_eq!(clear.len(),2);assert_eq!(clear[0].bounds.center().z.to_bits(),clear[1].bounds.center().z.to_bits());
                    assert!((clear[0].sort_center.z-clear[1].sort_center.z).abs()>0.09,"distinct referenced sorting centers; original broad bounds untouched");
                } else {assert_eq!(clear.len(),1);assert_eq!(scene.model.prims[clear[0].prim].runs.len(),1);}
                if !name.contains("split-shared") {assert!(clear.iter().all(|d|d.sort_center==d.bounds.center()));}
                println!("{name} original bounds center z {:?}, sort center z {:?}",clear.iter().map(|d|d.bounds.center().z).collect::<Vec<_>>(),clear.iter().map(|d|d.sort_center.z).collect::<Vec<_>>());
                let cam=Camera::fit(scene.bounds,az,0.,1.,Some(2.4));let mut target=g.target(w,h);
                g.light(&scene,0,None,&look);g.draw(&scene,&cam,&look,&mut target,4);
                let pixels=g.read(&target).unwrap();g.check().unwrap();
                let group=g.device.create_bind_group(&wgpu::BindGroupDescriptor{
                    label:None,layout:&pipe.get_bind_group_layout(0),entries:&[bind(0,wgpu::BindingResource::TextureView(&target.sum)),bind(1,store.as_entire_binding())]});
                let mut e=g.device.create_command_encoder(&Default::default());
                {let mut pass=e.begin_compute_pass(&Default::default());pass.set_pipeline(&pipe);pass.set_bind_group(0,&group,&[]);pass.dispatch_workgroups(3,3,1);}
                e.copy_buffer_to_buffer(&store,0,&read,0,nbytes);g.queue.submit([e.finish()]);
                read.slice(..).map_async(wgpu::MapMode::Read,|_|{});g.wait().unwrap();
                let mapped=read.slice(..).get_mapped_range().unwrap();let raw=mapped.to_vec();drop(mapped);read.unmap();g.check().unwrap();
                let mut mean=[0.0f64;3];
                assert_eq!(raw.len(),17*17*16);
                for p in raw.chunks_exact(16) {
                    let val=|c:usize|f32::from_le_bytes(p[c*4..c*4+4].try_into().unwrap());
                    assert_eq!(val(3),1.0);for c in 0..3{assert!(val(c).is_finite());mean[c]+=f64::from(val(c))/289.;}
                }
                println!("{mode} az={az} {name} actual pre-tone-map RGB mean {mean:?}, adapter={}",info.name);
                if let Some(dir)=&out {
                    std::fs::write(dir.join(format!("{mode}-az{az:.0}-{name}.hdr-roi.f32le")), &raw).unwrap();
                    let mut enc=png::Encoder::new(std::fs::File::create(dir.join(format!("{mode}-az{az:.0}-{name}.png"))).unwrap(),w,h);
                    enc.set_color(png::ColorType::Rgba);enc.set_depth(png::BitDepth::Eight);
                    enc.write_header().unwrap().write_image_data(&pixels).unwrap();
                }
                means.push(mean);raws.push(raw);pictures.push(pixels);
            }
            // Exact linear Porter-Duff over of unlit half-alpha foregrounds.
            // One merged draw still cannot sort its own triangles. The split
            // shared accessor case is corrected without changing broad bounds.
            for (j,expected) in [(0,[0.5,0.25,0.25]),(1,[0.25,0.5,0.25]),(2,[0.5,0.25,0.25]),
                                 (3,[0.5,0.25,0.25]),(4,[0.5,0.25,0.25]),(5,[0.5,0.25,0.25]),
                                 (6,[0.75,0.,0.25]),(7,[0.75,0.,0.25])]{
                for c in 0..3{assert!((means[j][c]-expected[c]).abs()<0.001,"{} actual HDR over order",names[j]);}
            }
            assert_ne!(raws[0],raws[1]);assert_eq!(raws[0],raws[2]);assert_eq!(raws[0],raws[3]);
            assert_eq!(raws[0],raws[4]);assert_eq!(raws[0],raws[5]);
            assert_eq!(raws[6],raws[7],"same color is commutative");
            assert_eq!(pictures[8],pictures[9],"spatially nonoverlapping panes independent of submission order");
            // PBR variant is a matched native split-draw reference, not an
            // independent BRDF implementation. Roughness .6 excludes SSR.
            let delta=|a:usize,b:usize|(0..3).map(|c|(means[a][c]-means[b][c]).abs()).fold(0.0f64,f64::max);
            let good=delta(10,12);let bad=delta(11,12);
            println!("PBR center HDR max delta: merged far-first vs split={good}, merged near-first vs split={bad}");
            assert!(bad>0.005 && good<bad*0.2,"PBR split-order control isolates the practical compositing defect");
        }
    }

    #[test]
    #[ignore="detached static sort metadata admission fixtures"]
    fn dot_blend_sortbounds_scope() {
        let root=std::path::PathBuf::from(std::env::var_os("DOT_BLEND_SORT_SCOPE_FIXTURES").unwrap());
        for name in ["opaque-first-dedup","animated","morphed","skinned"] {
            let m=Model::load(std::fs::read(root.join(format!("{name}.glb"))).unwrap(),&root,Limits{texture_pixels:64,texture_bytes:4<<20,model_bytes:u64::MAX}).unwrap();
            let clear:Vec<_>=m.prims.iter().filter(|p|m.looks[p.shape.material as usize].kind==Kind::Clear).collect();
            assert_eq!(clear.len(),2);
            if name=="opaque-first-dedup" {
                assert!(clear.iter().all(|p|p.sort_bounds.is_some()));
                let opaque_duplicate=m.prims.iter().find(|p|p.shape.material==0 && p.sort_bounds.is_some()).unwrap();
                assert!(clear.iter().any(|p|p.shape.base==opaque_duplicate.shape.base),"opaque-first dedup shares packed stream");
                let delta=(clear[0].sort_bounds.unwrap().center().z-clear[1].sort_bounds.unwrap().center().z).abs();
                assert!(delta>0.09);
            } else {
                assert!(clear.iter().all(|p|p.sort_bounds.is_none()),"{name}: outside static sort admission");
                match name{
                    "animated"=>assert!(!m.clips.is_empty()),
                    "morphed"=>assert!(clear.iter().all(|p|p.morphs())),
                    "skinned"=>assert!(clear.iter().all(|p|p.shape.flags&crate::model::SKIN!=0)),
                    _=>unreachable!(),
                }
            }
            println!("{name}: static sort metadata admission verified");
        }
    }

}
