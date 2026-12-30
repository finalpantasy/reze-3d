//! The graphics card: starting it, the drawing loop and reading the picture back.

use std::cell::Cell;
use std::collections::VecDeque;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::kept::{self, Kept};
use crate::scene::Stage;
use crate::sky::Sky;
use crate::tree::{self, Rays};
use crate::Res;

pub const MOST_PICTURES: u32 = 1008;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
pub struct Uniforms {
    pub eye: [f32; 3], pub spread: f32,
    pub right: [f32; 3], pub lens: f32,
    pub up: [f32; 3], pub focus: f32,
    pub fwd: [f32; 3], pub ground: f32,
    pub size: [u32; 2], pub row0: u32, pub rows: u32,
    pub first: u32, pub count: u32, pub min_samples: u32, pub noise: f32,
    pub bounces: u32, pub ground_kind: u32, pub glow_count: u32, pub lamp_count: u32,
    pub pdf_size: [u32; 2], pub glow_total: f32, pub sky_up: f32,
    pub clamp_to: f32, pub env_height: f32, pub sun_half: f32, pub haze: f32,
    pub sun_dir: [f32; 3], pub backdrop: u32,
    pub sun: [f32; 3], pub fade: f32,
    pub floor: [f32; 4],
    pub middle: [f32; 3], pub blades: u32,
    pub glints: [[f32; 4]; 4],
    pub glint_light: [f32; 4],
}

pub fn bind(binding: u32, resource: wgpu::BindingResource) -> wgpu::BindGroupEntry { wgpu::BindGroupEntry { binding, resource } }

struct Film { w: u32, h: u32, group: wgpu::BindGroup, halves: wgpu::Buffer, back: wgpu::Buffer, tally: wgpu::Buffer }

/// What it takes to put things on the card, from any thread.
#[derive(Clone)]
pub struct Door {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// Of what the shader reads of the model.
    pub model: wgpu::BindGroupLayout,
    pub white: wgpu::TextureView,
    pub linear: wgpu::Sampler,
    /// By its ray tracing cores, or how our own tree is made (`Auto`: as suits the model).
    pub rays: Rays,
    /// When the work began, if its steps are to be told.
    pub begun: Option<Instant>,
    trouble: Arc<Mutex<Option<String>>>,
}

impl Door {
    /// For --times.
    pub fn tell(&self, what: &str) { if let Some(t) = self.begun { eprintln!("{:8.1} ms  {what}", t.elapsed().as_secs_f64() * 1e3); } }

    pub fn check(&self) -> Res<()> { self.trouble.lock().unwrap().take().map_or(Ok(()), Err) }

    pub fn wait(&self) -> Res<()> {
        self.device.poll(wgpu::PollType::wait_indefinitely()).map_err(|e| format!("the graphics card did not answer: {e}"))?;
        self.check()
    }

    fn until(&self, i: wgpu::SubmissionIndex) -> Res<()> {
        self.device.poll(wgpu::PollType::Wait { submission_index: Some(i), timeout: None }).map_err(|e| format!("the graphics card did not answer: {e}"))?;
        self.check()
    }

    /// In bites, so that no second full copy waits in memory.
    pub fn upload(&self, data: &[u8], usage: wgpu::BufferUsages) -> Res<wgpu::Buffer> {
        let most = self.device.limits().max_storage_buffer_binding_size.min(self.device.limits().max_buffer_size);
        if data.len() as u64 > most { return Err(format!("the model needs a {} MB list; this card takes at most {} MB", data.len() >> 20, most >> 20)); }
        let b = self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size: (data.len().max(80) as u64).next_multiple_of(16), usage: usage | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        for (i, part) in data.chunks(32 << 20).enumerate() {
            self.queue.write_buffer(&b, i as u64 * (32 << 20), part);
            self.queue.submit([]);
            if data.len() > 32 << 20 { self.wait()?; }
        }
        self.check()?;
        Ok(b)
    }

    /// A list the shader reads as a picture of whole numbers, 16 bytes a place, `WIDE` places a row.
    pub fn list(&self, data: &[u8]) -> Res<wgpu::Texture> {
        let row = tree::WIDE * 16;
        let (height, most) = (data.len().div_ceil(row).max(1) as u32, self.device.limits().max_texture_dimension_2d);
        if height > most { return Err(format!("the model needs a {} MB list; this card takes at most {} MB", data.len() >> 20, (most as usize * row) >> 20)); }
        let t = self.device.create_texture(&wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width: tree::WIDE as u32, height, depth_or_array_layers: 1 }, mip_level_count: 1, sample_count: 1, dimension: wgpu::TextureDimension::D2, format: wgpu::TextureFormat::Rgba32Uint, usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST, view_formats: &[] });
        self.check()?;
        for (i, part) in data.chunks(row * 256).enumerate() {
            self.relist(&t, i as u32 * 256, part);
            self.queue.submit([]);
            if data.len() > row * 256 { self.wait()?; }
        }
        self.check()?;
        Ok(t)
    }

    /// Writes a list anew from the start of one of its rows; what is left of the last row becomes zeros.
    pub fn relist(&self, t: &wgpu::Texture, from: u32, data: &[u8]) {
        let row = tree::WIDE * 16;
        let whole = data.len() / row * row;
        let put = |y: u32, data: &[u8]| if !data.is_empty() {
            let rows = (data.len() / row) as u32;
            self.queue.write_texture(wgpu::TexelCopyTextureInfo { texture: t, mip_level: 0, origin: wgpu::Origin3d { x: 0, y, z: 0 }, aspect: wgpu::TextureAspect::All }, data, wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row as u32), rows_per_image: Some(rows) }, wgpu::Extent3d { width: tree::WIDE as u32, height: rows, depth_or_array_layers: 1 });
        };
        put(from, &data[..whole]);
        let mut last = data[whole..].to_vec();
        if !last.is_empty() { last.resize(row, 0); }
        put(from + (whole / row) as u32, &last);
    }
}

// Keep the general path for ground, direct sun, punctual lamps and any material
// that may transmit light. Mesh emitters are still sampled in both programs.
fn opaque_studio(opaque: bool, lamps: u32, ground: u32, sun_half: f32) -> bool {
    opaque && lamps == 0 && ground == 0 && sun_half == 0.0
}

pub struct Card {
    pub door: Door,
    pub name: String,
    pub pci: String,
    layouts: [wgpu::BindGroupLayout; 2],
    sky: wgpu::Sampler,
    module: wgpu::ShaderModule,
    plan: wgpu::PipelineLayout,
    draw: std::cell::RefCell<std::collections::HashMap<(&'static str, [bool; 4]), wgpu::ComputePipeline>>,
    kept: Option<(wgpu::PipelineCache, Kept)>,
    prepare: wgpu::ComputePipeline,
    uniforms: wgpu::Buffer,
    film: Option<Film>,
    env: Option<(wgpu::BindGroup, [u32; 2])>,
    /// Milliseconds for one sample on a million pixels, as last seen.
    pace: Cell<f64>,
}

impl std::ops::Deref for Card {
    type Target = Door;
    fn deref(&self) -> &Door { &self.door }
}

/// A job on the card should take about this long, so that the desktop keeps moving.
const JOB_MS: f64 = 14.0;

const CORES: wgpu::Features = wgpu::Features::EXPERIMENTAL_RAY_QUERY;

fn needed() -> wgpu::Features {
    wgpu::Features::TEXTURE_COMPRESSION_BC | wgpu::Features::TEXTURE_BINDING_ARRAY
        | wgpu::Features::PARTIALLY_BOUND_BINDING_ARRAY | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING
}

// The software path uses our own tree. Its layouts bind nine scene buffers,
// the environment sampling table and five film buffers in the same compute stage.
fn software_limits(limits: &wgpu::Limits) -> Res<()> {
    if limits.max_storage_buffers_per_shader_stage < 15 {
        return Err(format!("film needs 15 storage buffers per compute stage. This software Vulkan driver offers {}",
            limits.max_storage_buffers_per_shader_stage));
    }
    if limits.max_binding_array_elements_per_shader_stage < MOST_PICTURES {
        return Err(format!("film needs {MOST_PICTURES} texture array entries. This software Vulkan driver offers {}",
            limits.max_binding_array_elements_per_shader_stage));
    }
    Ok(())
}

impl Card {
    /// `keep`: the folder where programs made once are kept.
    pub fn start(prefer: Option<&str>, rays: Rays, keep: Option<&Path>) -> Res<Card> {
        let software = reze_view::driver::software(prefer);
        if software && rays == Rays::Cores {
            return Err("--card software uses CPU Vulkan. Use --rays auto, tree or flat".into());
        }
        let cores = |a: &wgpu::Adapter| a.features().contains(CORES);
        // The unit inside a processor is only taken when it is asked for by name or has the cores.
        let fits = |a: &wgpu::Adapter| {
            if !a.features().contains(needed()) { return false; }
            if software { return software_limits(&a.limits()).is_ok(); }
            let eligible = match rays {
                Rays::Cores => cores(a),
                _ => cores(a) || prefer.is_some() || a.get_info().device_type == wgpu::DeviceType::DiscreteGpu,
            };
            eligible && prefer.is_none_or(|p| a.get_info().name.to_lowercase().contains(&p.to_lowercase()))
        };
        let look = || {
            let mut d = wgpu::InstanceDescriptor::new_without_display_handle();
            d.backends = wgpu::Backends::VULKAN;
            d.flags = if std::env::var_os("REZE_VIEW_CHECK").is_some() { wgpu::InstanceFlags::VALIDATION } else { wgpu::InstanceFlags::empty() };
            let instance = wgpu::Instance::new(d);
            let mut all = pollster::block_on(instance.enumerate_adapters(wgpu::Backends::VULKAN));
            all.retain(|a| (a.get_info().device_type == wgpu::DeviceType::Cpu) == software);
            (instance, all)
        };
        let (_instance, mut all) = reze_view::driver::opened(look, |(_, all)| all.iter().any(fits));
        if software && !all.iter().any(fits) {
            if let Some(a) = all.iter().find(|a| a.features().contains(needed())) {
                software_limits(&a.limits())?;
            }
            return Err("film needs a software Vulkan device with BC textures and binding arrays. Try a recent Mesa Lavapipe driver".into());
        }
        all.sort_by_key(|a| (!cores(a), a.get_info().device_type != wgpu::DeviceType::DiscreteGpu));
        let names: Vec<String> = all.iter().map(|a| a.get_info().name).collect();
        let adapter = all.into_iter().find(fits)
            .ok_or_else(|| format!("film needs a graphics card{}{}; this PC has: {}", if rays == Rays::Cores { " with ray tracing cores" } else { "" }, prefer.map_or(String::new(), |p| format!(" named '{p}'")), names.join(", ")))?;
        let info = adapter.get_info();
        let rays = match rays { Rays::Auto if !software && cores(&adapter) => Rays::Cores, r => r };
        let own = rays != Rays::Cores;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: None, required_features: needed() | if own { wgpu::Features::empty() } else { CORES } | (adapter.features() & wgpu::Features::PIPELINE_CACHE), required_limits: adapter.limits(), memory_hints: wgpu::MemoryHints::MemoryUsage, trace: wgpu::Trace::Off,
            // SAFETY: ray queries are marked experimental; the shader keeps to what they allow.
            experimental_features: if own { wgpu::ExperimentalFeatures::disabled() } else { unsafe { wgpu::ExperimentalFeatures::enabled() } },
        })).map_err(|e| format!("{} did not start (often: no card memory left): {e}", info.name))?;
        let trouble = Arc::new(Mutex::new(None));
        let t = trouble.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            let text = match e { wgpu::Error::OutOfMemory { .. } => "not enough free card memory; try a smaller --size".to_string(), e => format!("graphics error: {}", e.to_string().replace('\n', " ")) };
            t.lock().unwrap().get_or_insert(text);
        }));
        let t = trouble.clone();
        device.set_device_lost_callback(move |why, text| if why != wgpu::DeviceLostReason::Destroyed { t.lock().unwrap().get_or_insert(format!("the graphics card stopped answering: {text}")); });

        // REZE_FILM_SHADER: a shader file read from disk while working on it.
        let text = std::env::var("REZE_FILM_SHADER").ok().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_else(|| include_str!("film.wgsl").into());
        let text = if own { tree::shader(&text)? } else { text };
        let kept = keep.filter(|_| device.features().contains(wgpu::Features::PIPELINE_CACHE)).zip(wgpu::util::pipeline_cache_key(&info)).map(|(folder, card)| {
            let (kept, data) = Kept::open(folder, &card, kept::key(&card, &format!("{} {}", info.driver, info.driver_info), &text));
            // SAFETY: the data is what the same card and driver gave, unchanged; Kept checks both.
            (unsafe { device.create_pipeline_cache(&wgpu::PipelineCacheDescriptor { label: None, data: data.as_deref(), fallback: true }) }, kept)
        });
        let cache = kept.as_ref().map(|k| &k.0);
        // SAFETY: the shader is our own; every index it uses is checked while the model is read.
        let module = unsafe { device.create_shader_module_trusted(wgpu::ShaderModuleDescriptor { label: None, source: wgpu::ShaderSource::Wgsl(text.into()) }, wgpu::ShaderRuntimeChecks::unchecked()) };
        let e = |binding: u32, ty: wgpu::BindingType, count: Option<u32>| wgpu::BindGroupLayoutEntry { binding, visibility: wgpu::ShaderStages::COMPUTE, ty, count: count.and_then(NonZeroU32::new) };
        let store = |read_only| wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None };
        let smp = wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering);
        let tex = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Float { filterable: true }, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let lay = |entries: &[wgpu::BindGroupLayoutEntry]| device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: None, entries });
        let list = wgpu::BindingType::Texture { sample_type: wgpu::TextureSampleType::Uint, view_dimension: wgpu::TextureViewDimension::D2, multisampled: false };
        let mut first = vec![e(0, if own { list } else { wgpu::BindingType::AccelerationStructure { vertex_return: false } }, None)];
        first.extend((1..7).map(|i| e(i, store(true), None)));
        first.extend([e(7, smp, None), e(8, tex, Some(MOST_PICTURES)), e(9, store(true), None), e(10, store(true), None)]);
        if own { first.extend([e(11, list, None), e(12, store(true), None)]); }
        let uniform = wgpu::BindingType::Buffer { ty: wgpu::BufferBindingType::Uniform, has_dynamic_offset: false, min_binding_size: None };
        let layouts = [lay(&first), lay(&[e(0, uniform, None), e(1, tex, None), e(2, store(true), None), e(3, smp, None)]), lay(&[0, 1, 2, 3, 4].map(|i| e(i, store(false), None)))];
        let plan = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(&layouts[0]), Some(&layouts[1]), Some(&layouts[2])], immediate_size: 0 });
        let prepare = program(&device, &plan, &module, "prepare", &[], cache);
        let sampler = |v| device.create_sampler(&wgpu::SamplerDescriptor { address_mode_u: wgpu::AddressMode::Repeat, address_mode_v: v, mag_filter: wgpu::FilterMode::Linear, min_filter: wgpu::FilterMode::Linear, mipmap_filter: wgpu::MipmapFilterMode::Linear, ..Default::default() });
        let white = device.create_texture_with_data(&queue, &flat(1, 1, 1, wgpu::TextureFormat::Rgba8Unorm), Default::default(), &[255; 4]).create_view(&Default::default());
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor { label: None, size: std::mem::size_of::<Uniforms>() as u64, usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST, mapped_at_creation: false });
        let (linear, sky) = (sampler(wgpu::AddressMode::Repeat), sampler(wgpu::AddressMode::ClampToEdge));
        let [model, light, film] = layouts;
        let door = Door { device, queue, model, white, linear, rays, begun: None, trouble };
        let card = Card { name: info.name, pci: info.device_pci_bus_id, door, layouts: [light, film], sky, module, plan, draw: Default::default(), kept, prepare, uniforms, film: None, env: None, pace: Cell::new(0.0) };
        card.check()?;
        Ok(card)
    }

    /// Keeps the programs made so far for the next start.
    pub fn keep(&mut self) {
        if let Some((cache, kept)) = &mut self.kept { if let Some(data) = cache.get_data() { kept.save(&data); } }
    }

    pub fn set_sky(&mut self, sky: &Sky, floor: bool) -> Res<()> {
        let half = |v: f32| {
            let v = v.clamp(0.0, 65000.0);
            if v < 6.2e-5 { (v * 16_777_216.0 + 0.5) as u16 } else { ((v.to_bits() + 0x1000 >> 13) - (112 << 10)) as u16 }
        };
        let px: Vec<[u16; 4]> = sky.px.iter().map(|p| [half(p.x), half(p.y), half(p.z), 0x3c00]).collect();
        let t = self.device.create_texture_with_data(&self.queue, &flat(sky.w as u32, sky.h as u32, 1, wgpu::TextureFormat::Rgba16Float), Default::default(), bytemuck::cast_slice(&px));
        let (pw, ph, table) = sky.table(floor);
        let table = self.upload(bytemuck::cast_slice(&table), wgpu::BufferUsages::STORAGE)?;
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layouts[0], entries: &[
            bind(0, self.uniforms.as_entire_binding()), bind(1, wgpu::BindingResource::TextureView(&t.create_view(&Default::default()))), bind(2, table.as_entire_binding()), bind(3, wgpu::BindingResource::Sampler(&self.sky)),
        ] });
        self.env = Some((group, [pw, ph]));
        self.check()
    }

    fn make_film(&mut self, w: u32, h: u32) -> Res<()> {
        if self.film.as_ref().is_some_and(|f| (f.w, f.h) == (w, h)) { return Ok(()); }
        self.film = None;
        use wgpu::BufferUsages as B;
        let n = w as u64 * h as u64;
        let buf = |size, usage| self.device.create_buffer(&wgpu::BufferDescriptor { label: None, size, usage, mapped_at_creation: false });
        let sums = [(); 3].map(|_| buf(n * 16, B::STORAGE));
        let (halves, tally, back) = (buf(n * 24, B::STORAGE | B::COPY_SRC), buf(16, B::STORAGE | B::COPY_SRC | B::COPY_DST), buf(n * 24 + 16, B::MAP_READ | B::COPY_DST));
        self.check()?;
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor { label: None, layout: &self.layouts[1], entries: &[&sums[0], &sums[1], &sums[2], &halves, &tally].iter().enumerate().map(|(i, b)| bind(i as u32, b.as_entire_binding())).collect::<Vec<_>>() });
        self.film = Some(Film { w, h, group, halves, back, tally });
        self.check()
    }

    fn step(&self, scene: &Stage, u: &Uniforms, pipe: &wgpu::ComputePipeline, groups: (u32, u32)) -> Res<wgpu::SubmissionIndex> {
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::bytes_of(u));
        let mut enc = self.device.create_command_encoder(&Default::default());
        {
            let mut p = enc.begin_compute_pass(&Default::default());
            p.set_pipeline(pipe);
            p.set_bind_group(0, &scene.group, &[]);
            p.set_bind_group(1, &self.env.as_ref().ok_or("there is no sky")?.0, &[]);
            p.set_bind_group(2, &self.film.as_ref().ok_or("there is no film")?.group, &[]);
            p.dispatch_workgroups(groups.0, groups.1, 1);
        }
        Ok(self.queue.submit([enc.finish()]))
    }

    /// How far in front of the camera the model is at a point of the picture (0 to 1 each way), along the view.
    pub fn distance(&mut self, scene: &Stage, u: &Uniforms, x: f32, y: f32) -> Res<Option<f32>> {
        self.make_film(u.size[0], u.size[1])?;
        let film = self.film.as_ref().unwrap();
        self.queue.write_buffer(&film.tally, 0, &[0; 16]);
        let reach = self.drawing("reach", scene, false);
        self.step(scene, &Uniforms { first: (x * 65535.0) as u32, count: (y * 65535.0) as u32, ..*u }, &reach, (1, 1))?;
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(&film.tally, 0, &film.back, 0, 16);
        self.queue.submit([enc.finish()]);
        let word = self.read(16, |b| u32::from_le_bytes([b[8], b[9], b[10], b[11]]))?;
        Ok((word != 0).then(|| f32::from_bits(word)))
    }

    fn read<T>(&self, bytes: u64, f: impl FnOnce(&[u8]) -> T) -> Res<T> {
        let back = &self.film.as_ref().unwrap().back;
        back.slice(..bytes).map_async(wgpu::MapMode::Read, |_| ());
        self.wait()?;
        let out = f(&back.slice(..bytes).get_mapped_range().map_err(|e| format!("reading the picture back failed: {e}"))?);
        back.unmap();
        Ok(out)
    }

    /// A program that follows rays, made for what this scene has.
    fn drawing(&self, entry: &'static str, scene: &Stage, studio: bool) -> wgpu::ComputePipeline {
        let (lights, sheen, flat) = (scene.lights(), scene.sheen, scene.flat);
        let all = [("FLAT", flat as u8 as f64), ("LIGHTS", lights as u8 as f64), ("SHEEN", sheen as u8 as f64), ("OPAQUE_STUDIO", studio as u8 as f64)];
        // Only the rays of our own tree know FLAT, and only drawing uses the other switches.
        let constants = &all[if self.rays == Rays::Cores { 1 } else { 0 }..if entry == "draw" { all.len() } else { 1 }];
        self.draw.borrow_mut().entry((entry, [flat, lights, sheen, studio])).or_insert_with(|| program(&self.device, &self.plan, &self.module, entry, constants, self.kept.as_ref().map(|k| &k.0))).clone()
    }

    /// Adds samples `first..first + count` to the film. `until`: stop there once 32 samples are in. Gives how many it holds.
    pub fn expose(&mut self, scene: &Stage, u: &Uniforms, first: u32, count: u32, until: Option<Instant>) -> Res<u32> {
        let [w, h] = u.size;
        self.make_film(w, h)?;
        if first == 0 { self.queue.write_buffer(&self.film.as_ref().unwrap().tally, 0, &[0; 16]); }
        let mut u = Uniforms { pdf_size: self.env.as_ref().ok_or("there is no sky")?.1, glow_count: scene.glow_count, glow_total: scene.glow_total, lamp_count: scene.lamp_count, ..*u };
        let studio = opaque_studio(scene.opaque, scene.lamp_count, u.ground_kind, u.sun_half);
        let draw = self.drawing("draw", scene, studio);
        self.check()?;
        let fresh = self.pace.get() == 0.0;
        if fresh { self.tell("program ready"); }
        let million = w as f64 * h as f64 / 1e6;
        if self.pace.get() == 0.0 {
            // Never timed: one sample on a band across the middle, thrown away.
            let rows = (h / 8).clamp(8, 128);
            let from = Instant::now();
            for round in 0..2 {
                let t = Instant::now();
                (u.row0, u.rows, u.first, u.count) = ((h - rows) / 2, rows, 0, 1);
                let i = self.step(scene, &u, &draw, (w.div_ceil(8), rows.div_ceil(8)))?;
                self.until(i)?;
                if round == 1 || from.elapsed().as_millis() > 200 { self.pace.set((t.elapsed().as_secs_f64() * 1e3 / (w as f64 * rows as f64 / 1e6)).max(0.2)); break; }
            }
        }
        if fresh { self.tell("first light"); }
        let mut flying: VecDeque<(wgpu::SubmissionIndex, Instant, f64)> = VecDeque::new();
        let mut classify = None;
        let mut done = first;
        while done < first + count {
            if done >= 32 && until.is_some_and(|t| Instant::now() > t) { break; }
            let whole = self.pace.get() * million;
            u.first = done;
            u.count = ((JOB_MS / whole) as u32).clamp(1, 16).min(first + count - done);
            // Queue order freezes one convergence map across all bands, even
            // when a neighbor lies in a different dispatch or workgroup.
            if done > 0 && done >= u.min_samples && u.noise > 0.0 {
                let pipe = classify.get_or_insert_with(|| program(&self.device, &self.plan, &self.module, "classify", &[], self.kept.as_ref().map(|k| &k.0)));
                self.step(scene, &u, pipe, (w.div_ceil(8), h.div_ceil(8)))?;
            }
            // One sample too heavy for a job is drawn in bands.
            let bands = ((whole * u.count as f64 / JOB_MS / 1.5).ceil() as u32).clamp(1, h / 8);
            let tall = h.div_ceil(bands).next_multiple_of(8);
            let mut row = 0;
            while row < h {
                (u.row0, u.rows) = (row, tall.min(h - row));
                let i = self.step(scene, &u, &draw, (w.div_ceil(8), u.rows.div_ceil(8)))?;
                flying.push_back((i, Instant::now(), u.count as f64 * w as f64 * u.rows as f64 / 1e6));
                row += tall;
                if flying.len() >= 4 {
                    let (i, sent, _) = flying.pop_front().unwrap();
                    self.until(i)?;
                    let work: f64 = flying.iter().map(|f| f.2).sum::<f64>().max(1e-9);
                    let now = sent.elapsed().as_secs_f64() * 1e3 / 4.0 / (work / 3.0);
                    self.pace.set(self.pace.get() * 0.7 + now.clamp(0.05, 1e5) * 0.3);
                }
            }
            done += u.count;
        }
        while let Some((i, ..)) = flying.pop_front() { self.until(i)?; }
        Ok(done)
    }

    /// The film as averages: color, surface color and normal, half floats of 8 bytes a pixel.
    pub fn take(&mut self, scene: &Stage, u: &Uniforms) -> Res<Vec<u8>> {
        let film = self.film.as_ref().ok_or("there is no film")?;
        let bytes = film.w as u64 * film.h as u64 * 24;
        self.step(scene, u, &self.prepare, (film.w.div_ceil(8), film.h.div_ceil(8)))?;
        let mut enc = self.device.create_command_encoder(&Default::default());
        enc.copy_buffer_to_buffer(&film.halves, 0, &film.back, 0, bytes);
        enc.copy_buffer_to_buffer(&film.tally, 0, &film.back, bytes, 16);
        self.queue.submit([enc.finish()]);
        let (data, tally) = self.read(bytes + 16, |b| (b[..bytes as usize].to_vec(), [0, 1].map(|i| u32::from_le_bytes(b[bytes as usize + i * 4..][..4].try_into().unwrap()))))?;
        if tally[0] == 0 { return Err("the camera does not see the model; check --camera".into()); }
        if tally[1] as u64 > film.w as u64 * film.h as u64 / 50 { return Err(format!("broken picture: {} samples were not numbers", tally[1])); }
        Ok(data)
    }
}

/// A picture with its smaller copies. Trouble shows at the card's next `check`.
pub fn picture(device: &wgpu::Device, queue: &wgpu::Queue, w: u32, h: u32, format: wgpu::TextureFormat, levels: &[Vec<u8>]) -> wgpu::TextureView {
    let d = flat(w, h, levels.len() as u32, format);
    let t = device.create_texture(&wgpu::TextureDescriptor { usage: d.usage | wgpu::TextureUsages::COPY_DST, ..d });
    let (block, bytes) = (format.block_dimensions().0, format.block_copy_size(None).unwrap_or(4));
    for (i, data) in levels.iter().enumerate() {
        let size = wgpu::Extent3d { width: (w >> i).max(1).next_multiple_of(block), height: (h >> i).max(1).next_multiple_of(block), depth_or_array_layers: 1 };
        let lay = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size.width / block * bytes), rows_per_image: Some(size.height / block) };
        queue.write_texture(wgpu::TexelCopyTextureInfo { texture: &t, mip_level: i as u32, origin: wgpu::Origin3d::ZERO, aspect: wgpu::TextureAspect::All }, data, lay, size);
    }
    t.create_view(&Default::default())
}

fn flat(width: u32, height: u32, mip_level_count: u32, format: wgpu::TextureFormat) -> wgpu::TextureDescriptor<'static> {
    wgpu::TextureDescriptor { label: None, size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 }, mip_level_count, sample_count: 1, dimension: wgpu::TextureDimension::D2, format, usage: wgpu::TextureUsages::TEXTURE_BINDING, view_formats: &[] }
}

fn program(device: &wgpu::Device, layout: &wgpu::PipelineLayout, module: &wgpu::ShaderModule, entry: &str, constants: &[(&str, f64)], cache: Option<&wgpu::PipelineCache>) -> wgpu::ComputePipeline {
    device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None, layout: Some(layout), module, entry_point: Some(entry),
        compilation_options: wgpu::PipelineCompilationOptions { constants, zero_initialize_workgroup_memory: false }, cache,
    })
}

#[cfg(test)]
mod tests {
    use wgpu::naga::{front::wgsl, valid::{Capabilities, ValidationFlags, Validator}};

    #[test]
    fn studio_shortcut_requires_opaque_shapes_and_no_other_sources_or_ground() {
        use super::opaque_studio;
        assert!(opaque_studio(true, 0, 0, 0.0));
        assert!(!opaque_studio(false, 0, 0, 0.0));
        assert!(!opaque_studio(true, 1, 0, 0.0));
        for ground in 1..=4 {
            assert!(!opaque_studio(true, 0, ground, 0.0));
        }
        assert!(!opaque_studio(true, 0, 0, 0.001));
    }

    #[test]
    fn software_vulkan_explains_incompatible_requests_before_drawing() {
        use super::{software_limits, Card, Rays, MOST_PICTURES};
        let e = Card::start(Some("software"), Rays::Cores, None).err().unwrap();
        assert!(e.contains("--rays"), "{e}");
        let mut limits = wgpu::Limits {
            max_storage_buffers_per_shader_stage: 15,
            max_binding_array_elements_per_shader_stage: MOST_PICTURES,
            ..Default::default()
        };
        software_limits(&limits).unwrap();
        limits.max_storage_buffers_per_shader_stage = 10;
        let e = software_limits(&limits).unwrap_err();
        assert!(e.contains("10") && e.contains("15"), "{e}");
        limits.max_storage_buffers_per_shader_stage = 48;
        limits.max_binding_array_elements_per_shader_stage = MOST_PICTURES - 1;
        assert!(software_limits(&limits).unwrap_err().contains("texture"));
    }

    /// Without a card. Reads the file as it is now, so no new build is needed after a change to it.
    #[test]
    fn the_shader_is_sound() {
        let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/film.wgsl")).unwrap();
        for text in [crate::tree::shader(&text).unwrap(), text] {
            let options = wgsl::Options { capabilities: Capabilities::all(), ..wgsl::Options::new() };
            let module = wgsl::Frontend::new_with_options(options).parse(&text).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
            Validator::new(ValidationFlags::all(), Capabilities::all()).validate(&module).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
        }
    }
}
