use std::path::PathBuf;
use std::process::ExitCode;

use reze_pbr_synth::{
    generate_demo_photo, load_image_linear, resize_area, save_png_srgb, synthesize,
    write_diagnostic_sheet, write_pbr_bundle, write_preview_glb, DemoKind, MaterialClass,
    SynthConfig, SynthError,
};

struct CliArgs {
    input: Option<PathBuf>,
    max_size: Option<usize>,
    demo: DemoKind,
    demo_size: usize,
    demo_gradient: f32,
    class: Option<MaterialClass>,
    out_dir: PathBuf,
    glb_path: Option<PathBuf>,
    sheet_path: Option<PathBuf>,
    render_path: Option<PathBuf>,
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("reze-pbr-synth error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), SynthError> {
    let args = parse_args(std::env::args().skip(1))?;
    let (mut input_img, default_class) = match &args.input {
        Some(path) => (load_image_linear(path)?, MaterialClass::Masonry),
        None => (
            generate_demo_photo(args.demo, args.demo_size, args.demo_gradient),
            args.demo.material_class(),
        ),
    };
    if let Some(max_s) = args.max_size {
        if input_img.width > max_s || input_img.height > max_s {
            let scale = max_s as f32 / input_img.width.max(input_img.height) as f32;
            let nw = ((input_img.width as f32 * scale).round() as usize).max(16);
            let nh = ((input_img.height as f32 * scale).round() as usize).max(16);
            input_img = resize_area(&input_img, nw, nh);
        }
    }
    let class = args.class.unwrap_or(default_class);
    let cfg = SynthConfig::for_class(class);
    let result = synthesize(&input_img, &cfg)?;

    let pngs = write_pbr_bundle(&args.out_dir, &result, class)?;
    save_png_srgb(&args.out_dir.join("input_raw.png"), &input_img)?;
    if let Some(glb) = &args.glb_path {
        write_preview_glb(glb, &pngs)?;
    }
    if let Some(sheet) = &args.sheet_path {
        let render = match &args.render_path {
            Some(p) => Some(load_image_linear(p)?),
            None => None,
        };
        write_diagnostic_sheet(sheet, &input_img, &result, render.as_ref(), 512)?;
    }

    println!(
        "class={} size={}x{} illum_cov={:.4}->{:.4} quad_spread={:.4}->{:.4} chroma_shift={:.5} wrap_ratio={:.3}->{:.3} cut_ratio={:.3}",
        class.profile().name,
        result.albedo.width,
        result.albedo.height,
        result.delight_report.input_illum_cov,
        result.delight_report.output_illum_cov,
        result.delight_report.input_quadrant_spread,
        result.delight_report.output_quadrant_spread,
        result.delight_report.mean_chromaticity_shift,
        result.tile_report.input_wrap_ratio,
        result.tile_report.output_wrap_ratio,
        result.tile_report.cut_seam_ratio,
    );
    Ok(())
}

fn parse_args(mut it: impl Iterator<Item = String>) -> Result<CliArgs, SynthError> {
    let mut input = None;
    let mut max_size = None;
    let mut demo = DemoKind::Brick;
    let mut demo_size = 512usize;
    let mut demo_gradient = 0.40_f32;
    let mut class = None;
    let mut out_dir = PathBuf::from("out-pbr");
    let mut glb_path = None;
    let mut sheet_path = None;
    let mut render_path = None;

    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--input" | "-i" => input = Some(PathBuf::from(next_val(&mut it, &arg)?)),
            "--max-size" => {
                let s = next_val(&mut it, &arg)?
                    .parse::<usize>()
                    .map_err(|_| SynthError::InvalidParam("invalid --max-size".into()))?;
                if s < 16 {
                    return Err(SynthError::InvalidParam("--max-size must be >= 16".into()));
                }
                max_size = Some(s);
            }
            "--demo" => demo = DemoKind::parse(&next_val(&mut it, &arg)?)?,
            "--size" => {
                demo_size = next_val(&mut it, &arg)?
                    .parse::<usize>()
                    .map_err(|_| SynthError::InvalidParam("invalid --size".into()))?;
            }
            "--gradient" => {
                demo_gradient = next_val(&mut it, &arg)?
                    .parse::<f32>()
                    .map_err(|_| SynthError::InvalidParam("invalid --gradient".into()))?;
            }
            "--class" | "-c" => class = Some(MaterialClass::parse(&next_val(&mut it, &arg)?)?),
            "--out" | "-o" => out_dir = PathBuf::from(next_val(&mut it, &arg)?),
            "--glb" => glb_path = Some(PathBuf::from(next_val(&mut it, &arg)?)),
            "--sheet" => sheet_path = Some(PathBuf::from(next_val(&mut it, &arg)?)),
            "--render" => render_path = Some(PathBuf::from(next_val(&mut it, &arg)?)),
            "--help" | "-h" => {
                println!(
                    "usage: reze-pbr-synth [--input FILE.png|.jpg [--max-size N] | --demo brick|concrete|wood|metal] [--size N] [--gradient F] [--class NAME] [--out DIR] [--glb FILE.glb] [--sheet FILE.png] [--render FILE.png]"
                );
                std::process::exit(0);
            }
            other => {
                return Err(SynthError::InvalidParam(format!("unknown argument '{other}'")));
            }
        }
    }
    Ok(CliArgs {
        input,
        max_size,
        demo,
        demo_size,
        demo_gradient,
        class,
        out_dir,
        glb_path,
        sheet_path,
        render_path,
    })
}

fn next_val(it: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, SynthError> {
    it.next()
        .ok_or_else(|| SynthError::InvalidParam(format!("missing value for {flag}")))
}
