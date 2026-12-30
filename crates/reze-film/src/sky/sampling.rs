//! Check the production environment sampler and random sequence on a Vulkan adapter.
use super::Sky;
use glam::Vec3;
use wgpu::{util::DeviceExt, BufferUsages as Usage};

fn shader() -> String {
    let text = include_str!("../film.wgsl");
    let section = |from: &str, to: &str| {
        let rest = &text[text.find(from).unwrap()..];
        &rest[..rest.find(to).unwrap()]
    };
    [
        section("struct SkyCell {", "\n"), "\n",
        section("var<private> g_seed:", "fn rand_word()"),
        r#"
const PI = 3.141592653589793;
struct Params { pdf_size: vec2u }
var<private> u: Params;
@group(0) @binding(0) var<storage, read_write> results: array<vec4f>;
@group(0) @binding(1) var<storage, read> sky_table: array<SkyCell>;
"#,
        section("struct SkySample", "fn cone("),
        r#"
@compute @workgroup_size(32)
fn probe(@builtin(global_invocation_id) id: vec3u) {
    u.pdf_size = vec2u(64u, 32u);
    g_seed = hash(id.x);
    var total = vec4f(0.0);
    for (var k = 0u; k < 32u; k++) {
        g_index = k; g_dim = 2u;
        let s = sky_sample();
        total += vec4f(max(s.d, vec3f(0.0)), 0.25) / (PI * s.pdf);
    }
    results[id.x] = total / 32.0;
}
"#,
    ].concat()
}

/// A unit white sky gives unit diffuse light on all three axes. The last
/// channel integrates the whole sphere with no cosine term.
#[test]
#[ignore = "requires a Vulkan adapter, including software Vulkan"]
fn diffuse_light_is_stable_on_each_axis_at_32_samples() {
    let sky = Sky { w: 64, h: 32, px: vec![Vec3::ONE; 64 * 32], sun: None, up: Vec3::ONE, notes: vec![] };
    let (_, _, data) = sky.table(false);
    let mut settings = wgpu::InstanceDescriptor::new_without_display_handle();
    settings.backends = wgpu::Backends::VULKAN;
    let instance = wgpu::Instance::new(settings);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: None, source: wgpu::ShaderSource::Wgsl(shader().into()),
    });
    let program = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: None, layout: None, module: &module, entry_point: Some("probe"),
        compilation_options: Default::default(), cache: None,
    });
    let table = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: None, contents: bytemuck::cast_slice(&data), usage: Usage::STORAGE,
    });
    const BYTES: u64 = 1024 * 16;
    let buffer = |usage| device.create_buffer(&wgpu::BufferDescriptor {
        label: None, size: BYTES, usage, mapped_at_creation: false,
    });
    let results = buffer(Usage::STORAGE | Usage::COPY_SRC);
    let read = buffer(Usage::COPY_DST | Usage::MAP_READ);
    let inputs = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &program.get_bind_group_layout(0),
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: results.as_entire_binding() },
            wgpu::BindGroupEntry { binding: 1, resource: table.as_entire_binding() },
        ],
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&program);
        pass.set_bind_group(0, &inputs, &[]);
        pass.dispatch_workgroups(32, 1, 1);
    }
    encoder.copy_buffer_to_buffer(&results, 0, &read, 0, BYTES);
    queue.submit([encoder.finish()]);
    read.slice(..).map_async(wgpu::MapMode::Read, |result| result.unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let bytes = read.slice(..).get_mapped_range().unwrap();
    let light: &[[f32; 4]] = bytemuck::cast_slice(&bytes);
    for axis in 0..4 {
        let errors = light.iter().map(|v| f64::from(v[axis]) - 1.0);
        let bias = errors.clone().sum::<f64>() / light.len() as f64;
        let rms = (errors.map(|e| e * e).sum::<f64>() / light.len() as f64).sqrt();
        assert!(bias.abs() < 0.01, "axis {axis}, bias {bias}");
        let budget = if axis == 3 { 0.001 } else { 0.08 };
        assert!(rms < budget, "axis {axis}, RMS {rms}");
    }
}
