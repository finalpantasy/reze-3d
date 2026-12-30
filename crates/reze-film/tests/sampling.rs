//! Independent scalar reference and a Vulkan probe using the production WGSL.
use wgpu::naga::{
    front::wgsl,
    valid::{Capabilities, ValidationFlags, Validator},
};

const DOMAIN: u32 = 1 << 24;

fn intervals(weights: &[f32]) -> Vec<u32> {
    let count = weights.len() as u32;
    let base = DOMAIN / 64 / count;
    let total: f32 = weights.iter().sum();
    let (mut sum, mut left) = (0.0, 0);
    weights
        .iter()
        .enumerate()
        .map(|(i, weight)| {
            sum += weight;
            let k = i as u32 + 1;
            let fraction = if total > 0.0 {
                sum / total
            } else {
                k as f32 / count as f32
            };
            let right = k * base + (fraction * (DOMAIN - count * base) as f32) as u32;
            let width = right - left;
            left = right;
            width
        })
        .collect()
}

#[test]
fn full_support_and_clamped_expectation_even_for_a_short_last_group() {
    for count in [1, 9, 16, 17, 63] {
        let weights: Vec<_> = (0..count)
            .map(|i| if i == 1 { 1e25 } else { 0.0 })
            .collect();
        let mut mean = 0.0;
        let mut target = 0.0;
        for group in weights.chunks(16) {
            let group_p = group.len() as f64 / count as f64;
            let widths = intervals(group);
            assert_eq!(widths.iter().sum::<u32>(), DOMAIN);
            for (i, width) in widths.into_iter().enumerate() {
                assert!(width > 0);
                let p = width as f64 / DOMAIN as f64 * group_p;
                let inverse = DOMAIN as f64 / (width as f64 * group_p);
                let held = ((i as f64 + 1.0) * count as f64).min(80.0);
                mean += p * held * inverse / count as f64;
                target += held / count as f64;
            }
        }
        assert!((mean - target).abs() < 1e-10);
    }
}

#[test]
fn identical_lamps_have_zero_variance_with_a_singleton_tail() {
    let lamps = [1.0; 17];
    let mut variance = 0.0;
    for group in lamps.chunks(16) {
        let group_p = group.len() as f64 / lamps.len() as f64;
        for width in intervals(group) {
            let p = group_p * width as f64 / DOMAIN as f64;
            variance += p * (1.0 / p - 17.0).powi(2);
        }
    }
    assert_eq!(variance, 0.0);
}

#[test]
fn one_near_eight_far_at_32_samples() {
    let mut energy = [0.01; 9];
    energy[0] = 1.0;
    let expected = 1.08_f64;
    let rmse = |weights: &[f32]| {
        let second: f64 = intervals(weights)
            .iter()
            .zip(energy)
            .map(|(&width, x)| (x as f64).powi(2) * DOMAIN as f64 / width as f64)
            .sum();
        ((second - expected * expected) / 32.0).sqrt()
    };
    let uniform = rmse(&[1.0; 9]);
    let weighted = rmse(&energy);
    eprintln!("32 draws, analytical RMSE uniform {uniform:.6}, weighted {weighted:.6}");
    assert!(weighted < uniform / 20.0);
}

fn probe() -> String {
    let src = include_str!("../src/film.wgsl");
    let section = |a: &str, b: &str| {
        let s = &src[src.find(a).unwrap()..];
        &s[..s.find(b).unwrap()]
    };
    [
        section("struct Lamp {", "struct U {"),
        section("fn rand_word()", "fn rand1()"),
        section("fn path_chance(", "fn power2("),
        section("fn lum(", "\n"),
        r#"
struct Settings { lamp_count: u32, size: vec2u, min_samples: u32, noise: f32 }
var<private> u: Settings;
var<private> g_pcg: u32;
var<private> lamps: array<Lamp, 17>;
var<private> halves: array<vec2u, 12>;
@group(0) @binding(0) var<storage, read_write> results: array<vec4f>;
"#,
        section("fn mapped_normal(", "fn surface("),
        section("fn relief_shadow(", "/// Light sent toward v"),
        section("struct LampPick", "/// Light from the sun"),
        section("fn quiet_pixel", "// Snapshot all rows"),
        r#"
@compute @workgroup_size(32) fn probe(@builtin(global_invocation_id) id: vec3u) {
  u = Settings(9u, vec2u(4u, 3u), 16u, 0.004);
  g_pcg = id.x * 747796405u + 123u;
  for (var i = 0u; i < 9u; i++) {
    lamps[i].color = vec3f(1.0);
    lamps[i].pos.z = select(10.0, 1.0, i == 0u);
  }
  var energy = 0.0;
  var hits = 0.0;
  for (var k = 0u; k < 32u; k++) {
    let p = pick_lamp(vec3f(0.0));
    let near_lamp = p.index == 0u;
    hits += select(0.0, 1.0, near_lamp);
    energy += select(0.01, 1.0, near_lamp) * p.inverse;
  }
  let still = quiet_pixel(vec4f(16.0), 16.0);
  let noisy = quiet_pixel(vec4f(16.0, 16.0, 16.0, 32.0), 16.0);
  var valid = still && !noisy && !quiet_pixel(vec4f(0.0), 15.0);
  // A faint reflection should not turn into one full-strength flash.
  // Sweep midpoints so this checks energy and the second moment exactly.
  let faint = 1.0 / 64.0;
  let keep = path_chance(faint);
  var total = 0.0;
  var squares = 0.0;
  for (var k = 0u; k < 64u; k++) {
    if (f32(k) + 0.5) / 64.0 < keep {
      let value = faint / keep;
      total += value;
      squares += value * value;
    }
  }
  valid = valid && path_chance(0.0) == 0.0 && path_chance(1.5) == 0.95;
  valid = valid && abs(total - 1.0) < 1e-5 && squares <= 0.125;
  // A short last group must not make equal lamps return either 32 or 2.
  u.lamp_count = 17u;
  for (var k = 0u; k < 17u; k++) {
    lamps[k].color = vec3f(1.0);
    lamps[k].pos.z = 1.0;
  }
  var tail_hits = 0.0;
  for (var k = 0u; k < 32u; k++) {
    let p = pick_lamp(vec3f(0.0));
    valid = valid && p.index < 17u && abs(p.inverse - 17.0) < 0.0001;
    tail_hits += select(0.0, 1.0, p.index == 16u);
  }
  for (var k = 0u; k < 12u; k++) { halves[k].x = 1u; }
  halves[5].x = 0u;
  for (var k = 0u; k < 12u; k++) {
    let px = vec2u(k % 4u, k / 4u);
    valid = valid && (quiet_patch(px) == (px.x == 3u));
  }
  halves[5].x = 1u;
  valid = valid && quiet_patch(vec2u(0u));
  u.noise = 0.0;
  valid = valid && !quiet_pixel(vec4f(16.0), 16.0);
  // A bilinear mixture can be shorter than either input. Preserve its
  // direction, multiply XY by the scale, then normalize the whole vector.
  let rgb = 1024u;
  let short = vec3f(0.65, 0.5, 0.65);
  let direction = normalize(vec3f(1.0, 0.0, 1.0));
  valid = valid && distance(mapped_normal(short, 1.0, rgb), direction) < 1e-5;
  valid = valid && distance(mapped_normal(short, -2.0, rgb), normalize(vec3f(-2.0, 0.0, 1.0))) < 1e-5;
  valid = valid && distance(mapped_normal(vec3f(0.5), 0.0, rgb), vec3f(0.0, 0.0, 1.0)) < 1e-5;
  // A BC5 texture stores only XY. Its blue channel must have no influence.
  let xy = vec2f(0.8, 0.5);
  valid = valid && distance(mapped_normal(vec3f(xy, 0.0), 1.0, 0u), vec3f(0.6, 0.0, 0.8)) < 1e-5;
  valid = valid && distance(mapped_normal(vec3f(xy, 1.0), 1.0, 0u), vec3f(0.6, 0.0, 0.8)) < 1e-5;
  // The 45-degree slope projects twice as much light as the surface
  // beneath it at (3, 0, 1). The visibility curve maps 1/2 to 5/8.
  let up = vec3f(0.0, 0.0, 1.0);
  let grazing = normalize(vec3f(3.0, 0.0, 1.0));
  valid = valid && abs(relief_shadow(up, direction, grazing) - 0.625) < 1e-5;
  valid = valid && relief_shadow(up, direction, up) == 1.0;
  valid = valid && relief_shadow(up, direction, vec3f(1.0, 0.0, 0.0)) == 0.0;
  valid = valid && relief_shadow(up, up, grazing) == 1.0;
  valid = valid && relief_shadow(vec3f(0.0), direction, grazing) == 1.0;
  results[id.x] = vec4f(energy / 32.0, hits, select(0.0, 1.0, valid), tail_hits);
}
"#,
    ]
    .join("\n")
}

#[test]
fn probe_validates_without_a_card() {
    let text = probe();
    let module = wgsl::parse_str(&text).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&text)));
    Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .unwrap();
}

#[test]
#[ignore = "requires a Vulkan adapter"]
fn shader_samples_and_checks_neighbors() {
    use wgpu::{BufferUsages as B, *};
    let mut settings = InstanceDescriptor::new_without_display_handle();
    settings.backends = Backends::VULKAN;
    let instance = Instance::new(settings);
    let adapter =
        pollster::block_on(instance.request_adapter(&RequestAdapterOptions::default())).unwrap();
    let (device, queue) =
        pollster::block_on(adapter.request_device(&DeviceDescriptor::default())).unwrap();
    let module = device.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(probe().into()),
    });
    let pipe = device.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &module,
        entry_point: Some("probe"),
        compilation_options: Default::default(),
        cache: None,
    });
    const BYTES: u64 = 1024 * 16;
    let buffer = |usage| {
        device.create_buffer(&BufferDescriptor {
            label: None,
            size: BYTES,
            usage,
            mapped_at_creation: false,
        })
    };
    let results = buffer(B::STORAGE | B::COPY_SRC);
    let back = buffer(B::COPY_DST | B::MAP_READ);
    let group = device.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipe.get_bind_group_layout(0),
        entries: &[BindGroupEntry {
            binding: 0,
            resource: results.as_entire_binding(),
        }],
    });
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let mut pass = enc.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipe);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups(32, 1, 1);
    }
    enc.copy_buffer_to_buffer(&results, 0, &back, 0, BYTES);
    queue.submit([enc.finish()]);
    back.slice(..).map_async(MapMode::Read, |r| r.unwrap());
    device.poll(PollType::wait_indefinitely()).unwrap();
    let bytes = back.slice(..).get_mapped_range().unwrap();
    let mut sum = 0.0;
    let mut hits = 0.0;
    let mut mse = 0.0;
    let mut tail_hits = 0.0;
    for &[energy, near, valid, tail] in bytemuck::cast_slice::<_, [f32; 4]>(&bytes) {
        assert_eq!(valid, 1.0);
        tail_hits += tail;
        sum += energy;
        hits += near;
        mse += (energy - 1.08).powi(2);
    }
    eprintln!(
        "mean {}, RMSE {}, near share {}",
        sum / 1024.0,
        (mse / 1024.0).sqrt(),
        hits / 32768.0
    );
    assert!((sum / 1024.0 - 1.08).abs() < 0.003);
    assert!(hits / 32768.0 > 0.90);
    assert!((tail_hits / 32768.0 - 1.0 / 17.0).abs() < 0.006);
    assert!((mse / 1024.0).sqrt() < 0.02);
}
