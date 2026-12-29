//! Batch58 PNG validation, task validation and sampled fan-motion regression contracts.
mod common;
use common::*;
use reze_judge::{judge, spec};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

const PNG_SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

fn task_text(checks: &str, maps_free: bool) -> String {
    let sizes = if maps_free { "[32768]" } else { "[32768,32768,32768]" };
    format!(
        "task = 9057\nname = \"batch57-synthetic\"\nsize = [1.0,1.0,1.0]\norigin = \"free\"\ntriangles = 1000\nimage_sizes = {sizes}\nparts = [\"body\"]\nchecks = {checks}\nmaps_free = {maps_free}\n"
    )
}

fn base_scene() -> Scene {
    let mut s = Scene::new();
    s.part("body", None, [0., 0., 0.], vec![bx([-0.5,-0.5,-0.5],[0.5,0.5,0.5],TEXTURED)]);
    s
}

// Rebuild test chunks with correct CRC, so malformed payloads cannot be
// rejected solely because the test accidentally broke framing/CRC.
fn chunk(out: &mut Vec<u8>, kind: [u8;4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(&kind);
    out.extend_from_slice(data);
    let mut crc = !0u32;
    for &b in kind.iter().chain(data) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & 0u32.wrapping_sub(crc & 1));
        }
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}
fn chunks(p: &[u8]) -> Vec<([u8;4],Vec<u8>)> {
    assert!(p.starts_with(&PNG_SIG));
    let mut i = 8;
    let mut out = Vec::new();
    while i < p.len() {
        let n = u32::from_be_bytes(p[i..i+4].try_into().unwrap()) as usize;
        let k = p[i+4..i+8].try_into().unwrap();
        out.push((k,p[i+8..i+8+n].to_vec()));
        i += 12+n;
    }
    assert_eq!(i,p.len());
    out
}
fn rebuild(c: &[([u8;4],Vec<u8>)]) -> Vec<u8> {
    let mut b = PNG_SIG.to_vec();
    for (k,data) in c { chunk(&mut b,*k,data); }
    b
}
fn dimensions(good: &[u8], w: u32, h: u32) -> Vec<u8> {
    let mut c=chunks(good);
    assert_eq!(c[0].0,*b"IHDR");
    c[0].1[..4].copy_from_slice(&w.to_be_bytes());
    c[0].1[4..8].copy_from_slice(&h.to_be_bytes());
    rebuild(&c)
}
fn negatives(good:&[u8])->Vec<(&'static str,Vec<u8>)> {
    let mut signature=good.to_vec(); signature[4]^=1;
    let mut bad_crc=good.to_vec();*bad_crc.last_mut().unwrap()^=1;
    let mut trailing=good.to_vec();trailing.extend_from_slice(b"tail");
    let mut bad_idat=chunks(good);
    let last=bad_idat.iter().rposition(|(k,_)|k==b"IDAT").unwrap();
    bad_idat[last].1.extend_from_slice(b"junk");
    let mut apng=chunks(good);
    apng.insert(1,(*b"acTL",vec![0,0,0,1,0,0,0,0]));
    vec![
        ("false-signature",signature),
        ("IHDR-only",good[..33].to_vec()),
        ("missing-IEND",good[..good.len()-12].to_vec()),
        ("bad-IEND-CRC",bad_crc),
        ("trailing-after-IEND",trailing),
        ("trailing-compressed-stream",rebuild(&bad_idat)),
        ("declared-pixels-not-in-stream",dimensions(good,16,16)),
        ("dimension-limit",dimensions(good,32768,32768)),
        ("pixel-limit",dimensions(good,16384,16384)),
        ("APNG-not-static-texture",rebuild(&apng)),
    ]
}
fn c4_fails(scene:&Scene,t:&spec::Spec,at:&str,case:&str) {
    let r=judge(&scene.glb(),t);
    assert!(r.fails.iter().any(|f|f.check=="C4" && f.at==at
        && !f.measured.is_empty() && !f.allowed.is_empty()),
        "{case}: expected C4 at {at}, actual {}",r.fails.iter().map(|f|f.to_string()).collect::<Vec<_>>().join("; "));
}

#[test]
fn c4_full_png_decode_red_not_header_size_only() {
    let t:spec::Spec=toml::from_str(&task_text("[\"C4\"]",false)).unwrap();
    let good=base_scene();
    assert!(judge(&good.glb(),&t).fails.is_empty(),"valid RGB8 fixture");
    // Valid alternate bit-depth/color type must still be accepted.
    let mut rgba16=Vec::new();
    {
        let mut enc=png::Encoder::new(&mut rgba16,8,8);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Sixteen);
        enc.write_header().unwrap().write_image_data(&vec![0x80u8;8*8*8]).unwrap();
    }
    let mut alt=good.clone();alt.images[0]=rgba16;
    assert!(judge(&alt.glb(),&t).fails.is_empty(),"valid RGBA16 normalized control");
    // Each case keeps old header's square, POT dimensions within the
    // deliberately generous budget; no large allocations needed for fixtures.
    for (case,bad) in negatives(&good.images[0]) {
        let mut s=good.clone();s.images[0]=bad;
        c4_fails(&s,&t,"image 0",case);
    }
}

#[test]
fn c4_maps_free_only_exempts_count_not_decode_red() {
    let t:spec::Spec=toml::from_str(&task_text("[\"C4\"]",true)).unwrap();
    let mut good=base_scene();
    assert!(judge(&good.glb(),&t).fails.is_empty(),"valid color and free maps");
    // Normal map counts as free but must nevertheless fully decode.
    good.images[1].extend_from_slice(b"tail");
    c4_fails(&good,&t,"image 1","malformed-free-normal");
}

static TEMP: AtomicU64 = AtomicU64::new(0);
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        loop {
            let p=std::env::temp_dir().join(format!("reze-judge-red-{}-{}",std::process::id(),TEMP.fetch_add(1,Ordering::Relaxed)));
            match std::fs::create_dir(&p) {
                Ok(())=>return Self(p),
                Err(e) if e.kind()==std::io::ErrorKind::AlreadyExists=>continue,
                Err(e)=>panic!("temporary test dir: {e}"),
            }
        }
    }
    fn write(&self,name:&str,data:impl AsRef<[u8]>)->PathBuf {
        let p=self.0.join(name);std::fs::write(&p,data).unwrap();p
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        // Only own explicitly created one-level fixture files, then its dir.
        for name in ["task.toml","model.glb","broken.glb"] {
            let _=std::fs::remove_file(self.0.join(name));
        }
        let _=std::fs::remove_dir(&self.0);
    }
}
fn cli(task:&Path,model:&Path)->Output{
    Command::new(env!("CARGO_BIN_EXE_reze-judge")).arg(task).arg(model).arg("--json").output().unwrap()
}
fn report(o:&Output,exit:i32)->Value {
    assert_eq!(o.status.code(),Some(exit),"stdout {} stderr {}",String::from_utf8_lossy(&o.stdout),String::from_utf8_lossy(&o.stderr));
    let v:Value=serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["pass"].as_bool(),Some(exit==0));
    assert!(v["fails"].is_array());
    v
}
#[test]
fn judge_cli_full_png_header_forgery_and_invalid_file_red() {
    let d=Temp::new();
    let t=d.write("task.toml",task_text("[\"C4\"]",false));
    let good=base_scene();let p=d.write("model.glb",good.glb());
    assert!(report(&cli(&t,&p),0)["fails"].as_array().unwrap().is_empty());
    let mut s=good.clone();s.images[0].truncate(33);d.write("model.glb",s.glb());
    let v=report(&cli(&t,&p),1);
    assert!(v["fails"].as_array().unwrap().iter().any(|f|f["check"]=="C4" && f["at"]=="image 0"));
    // A malformed GLB is a model failure rather than a false pass. This
    // preserves actual CLI's documented exit1; absent file is could-not-run2.
    let b=d.write("broken.glb",b"not a glb");
    let v=report(&cli(&t,&b),1);
    assert!(v["fails"].as_array().unwrap().iter().any(|f|f["check"]=="C1"));
    let missing=cli(&t,&d.0.join("not-present.glb"));
    assert_eq!(missing.status.code(),Some(2));
    assert!(String::from_utf8_lossy(&missing.stderr).contains("cannot read"));
}

#[test]
fn unknown_check_id_task_deserialization_refuses_unknown_id_red() {
    for bad in [r#"["C11"]"#,r#"["C4","C11"]"#,r#"["c4"]"#,r#"["C4 "]"#] {
        let err=match toml::from_str::<spec::Spec>(&task_text(bad,false)) {
            Ok(_)=>panic!("unknown checks {bad} parsed successfully"),
            Err(e)=>e.to_string(),
        };
        assert!(err.to_lowercase().contains("unknown check"),"{err}");
    }
    // X-only tasks intentionally use checks=[] today. Preserve them.
    assert!(toml::from_str::<spec::Spec>(&task_text("[]",false)).is_ok());
}

#[test]
fn unknown_check_id_refuses_direct_judge_rather_than_empty_pass_red() {
    let good=base_scene();
    for bad in ["C11","c4","C4 ","C404"] {
        let mut t:spec::Spec=toml::from_str(&task_text("[\"C4\"]",false)).unwrap();
        assert!(judge(&good.glb(),&t).fails.is_empty());
        // Programmatic mutation is possible because Spec fields are public.
        t.checks.push(bad.into());
        let r=judge(&good.glb(),&t);
        assert!(r.fails.iter().any(|f|f.measured.to_lowercase().contains("unknown check")
            && f.measured.contains(bad) && f.at.to_lowercase().contains("task")),
            "unknown {bad:?} must not be silently dropped");
        // Invalid task takes precedence over a malformed file, so a caller
        // must never mistake task refusal for a model-specific assessment.
        let bad_glb=judge(b"not a GLB",&t);
        assert_eq!(bad_glb.fails.len(),1);
        assert_eq!(bad_glb.fails[0].check,"TASK");
        assert!(bad_glb.fails[0].measured.contains(bad));
    }
}

#[test]
fn unknown_check_id_cli_refuses_task_exit2_red() {
    let d=Temp::new();let p=d.write("model.glb",base_scene().glb());
    for bad in [r#"["C11"]"#,r#"["C4","C11"]"#,r#"["c4"]"#,r#"["C4 "]"#] {
        let t=d.write("task.toml",task_text(bad,false));
        let out=cli(&t,&p);
        assert_eq!(out.status.code(),Some(2),"unknown checks {bad}: {}",String::from_utf8_lossy(&out.stdout));
        assert!(out.stdout.is_empty(),"invalid task may not emit a successful report");
        let err=String::from_utf8_lossy(&out.stderr);
        assert!(err.to_lowercase().contains("unknown check"),"{err}");
    }
    let t=d.write("task.toml",task_text("[\"C4\"]",false));
    assert!(report(&cli(&t,&p),0)["fails"].as_array().unwrap().is_empty());
}

// Fan lane uses the actual built-in Task04's fan clip/rule, not an invented
// angle or axis. Other checks unrelated to this focused contract are omitted.
fn fan_task() -> spec::Spec {
    let mut t=spec::find("task04").unwrap();
    t.checks=vec!["C7".into()];
    t.clip.retain(|c|c.name=="fans");
    t.x.retain(|x|x.get("clip").and_then(toml::Value::as_str)==Some("fans"));
    t.parts=["engine_l","engine_r","fan_l","fan_r"].iter().map(|s|s.to_string()).collect();
    t
}
fn fans() -> Scene {
    let mut s=Scene::new();
    s.node("carrier",None,[0.;3],vec![]);
    for (side,x) in [("l",-1.0),("r",1.0)] {
        s.part(&format!("engine_{side}"),Some("carrier"),[x,0.,0.],vec![bx([x-0.3,-0.3,-0.3],[x+0.3,0.3,0.3],PLAIN)]);
        s.node(&format!("fan_pivot_{side}"),Some(&format!("engine_{side}")),[0.,0.,0.],vec![]);
        s.part(&format!("fan_{side}"),Some(&format!("fan_pivot_{side}")),[x,0.,0.],vec![bx([x-0.2,-0.08,-0.04],[x+0.2,0.08,0.04],PLAIN)]);
    }
    s
}
fn fan_fails(s:&Scene,name:&str)->bool {
    judge(&s.glb(),&fan_task()).fails.iter().any(|f|f.at.contains(name) && f.at.contains("fans") && !f.measured.is_empty() && !f.allowed.is_empty())
}
#[test]
fn fans_actual_sampled_rotation_each_named_fan_not_channel_presence_red() {
    let mut static_scene=fans();
    static_scene.channel("fans",turn("fan_l",0,1.,8,|_|0.));
    static_scene.channel("fans",turn("fan_r",1,1.,8,|_|0.));
    assert!(fan_fails(&static_scene,"fan_l") && fan_fails(&static_scene,"fan_r"),"constant channels are not fan motion");
    let mut one=static_scene.clone();
    *one.channel_mut("fans","fan_l")=turn("fan_l",0,1.,8,|f|360.*f);
    assert!(!fan_fails(&one,"fan_l") && fan_fails(&one,"fan_r"),"each fan must move, not just one");
    let mut both=one.clone();
    *both.channel_mut("fans","fan_r")=turn("fan_r",2,1.,16,|f|720.*f);
    assert!(judge(&both.glb(),&fan_task()).fails.is_empty(),"both spin; no specified axis or turn count");
    // A change from q to -q is the same rotation; not evidence of motion.
    let mut sign=static_scene.clone();
    sign.channel_mut("fans","fan_l").keys=vec![(0.,vec![0.,0.,0.,1.]),(0.5,vec![0.,0.,0.,-1.]),(1.,vec![0.,0.,0.,1.])];
    assert!(fan_fails(&sign,"fan_l"));
}
#[test]
fn fans_relative_to_engine_not_common_carrier_or_translation_red() {
    let mut shared=fans();
    shared.channel("fans",turn("carrier",2,1.,8,|f|360.*f));
    assert!(fan_fails(&shared,"fan_l") && fan_fails(&shared,"fan_r"),"whole assembly rotation is not fan rotation");
    let mut inherited=fans();
    inherited.channel("fans",turn("fan_pivot_l",2,1.,8,|f|360.*f));
    inherited.channel("fans",turn("fan_pivot_r",1,1.,8,|f|360.*f));
    assert!(judge(&inherited.glb(),&fan_task()).fails.is_empty(),"actual motion through dedicated rotor pivots counts");
    // Two channels exist, but their equal-and-opposite parent/child rotations
    // cancel relative to the engine, so left fan in fact remains static.
    inherited.channel("fans",turn("fan_l",2,1.,8,|f|-360.*f));
    assert!(fan_fails(&inherited,"fan_l") && !fan_fails(&inherited,"fan_r"));
    let mut shift=fans();
    shift.channel("fans",slide("fan_l",1.,8,|f|[0.1*(f*std::f32::consts::TAU).sin(),0.,0.]));
    shift.channel("fans",turn("fan_r",1,1.,8,|f|360.*f));
    assert!(fan_fails(&shift,"fan_l"),"translation is not fan rotational motion");
}

#[test]
fn fans_missing_reference_and_scale_only_are_refused() {
    let mut missing=fans();
    missing.get("engine_l").name="not_engine_l".into();
    missing.channel("fans",turn("fan_l",0,1.,8,|f|360.*f));
    missing.channel("fans",turn("fan_r",2,1.,8,|f|360.*f));
    assert!(fan_fails(&missing,"fan_l"),"missing engine frame must not prove motion");
    let mut scale=fans();
    scale.channel("fans",Channel {
        node: "fan_l".into(), path: "scale",
        keys: vec![(0.,vec![1.,1.,1.]),(0.5,vec![2.,0.5,1.]),(1.,vec![1.,1.,1.])],
    });
    scale.channel("fans",turn("fan_r",1,1.,8,|f|360.*f));
    assert!(fan_fails(&scale,"fan_l"),"positive nonuniform scale alone is not rotation");
    assert!(!fan_fails(&scale,"fan_r"));
}

#[test]
fn fan_group_requires_mesh_motion_not_merely_a_wrapper_transform() {
    let mut child=fans();
    let prims=std::mem::take(&mut child.get("fan_l").prims);
    child.node("fan_l_blades",Some("fan_l"),[0.;3],prims);
    child.channel("fans",turn("fan_l_blades",2,1.,8,|f|360.*f));
    child.channel("fans",turn("fan_r",1,1.,8,|f|360.*f));
    assert!(judge(&child.glb(),&fan_task()).fails.is_empty(),"unnamed mesh-bearing rotor child really moves");
    // Wrapper rotates, mesh child counter-rotates; the world geometry
    // orientation remains stationary relative to the engine.
    child.channel("fans",turn("fan_l",2,1.,8,|f|-360.*f));
    assert!(fan_fails(&child,"fan_l") && !fan_fails(&child,"fan_r"));
}

#[test]
fn tiny_rotating_child_does_not_prove_stationary_main_fan_motion() {
    let mut s=fans();
    s.part("fan_l_badge",Some("fan_l"),[-1.,0.,0.],
        vec![bx([-1.005,-0.005,-0.005],[-0.995,0.005,0.005],PLAIN)]);
    s.channel("fans",turn("fan_l_badge",2,1.,8,|f|360.*f));
    s.channel("fans",turn("fan_r",1,1.,8,|f|360.*f));
    assert!(fan_fails(&s,"fan_l"),"tiny decorative child cannot prove the main fan rotates");
    // The same child does not prevent a real main rotor from passing.
    s.channel("fans",turn("fan_l",2,1.,8,|f|360.*f));
    assert!(judge(&s.glb(),&fan_task()).fails.is_empty());
}
