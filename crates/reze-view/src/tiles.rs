//! Several square pictures of a model in memory, for programs that ask again and again: the card stays ready.

use std::path::Path;
use std::sync::Mutex;

use glam::Vec3;

use crate::gltf::Res;
use crate::gpu::{Camera, Gpu, Look};
use crate::model::{Bounds, Limits, Model, Pose};
use crate::shot;
use crate::sky::{Light, Sky};

/// Where to look from, in degrees as in `--views`, and the center and radius to show (None: the whole model).
#[derive(Clone, Copy, Debug)]
pub struct Tile {
    pub around: f32,
    pub up: f32,
    pub focus: Option<([f32; 3], f32)>,
}

const SHADOW_EDGE: u32 = 512;
const PASSES: usize = 32;

static CARD: Mutex<Option<Gpu>> = Mutex::new(None);

/// `patient` waits out a driver that lists no card for a moment. Only the MCP preview, which has a CPU
/// picture to fall back on at once, gives up straight away.
#[cfg(not(test))]
fn open(patient: bool) -> Res<Gpu> {
    if patient { Gpu::start(None) } else { Gpu::start_preview() }
}

fn start(patient: bool) -> Res<Gpu> {
    let mut gpu = open(patient)?;
    gpu.set_sky(Sky::new(&Light::default()), SHADOW_EDGE);
    Ok(gpu)
}

/// Check the graphics path before preparing a model when a CPU fallback
/// exists. Only a working device is retained. A later call retries a failure.
pub fn ready() -> Res<()> {
    let mut held = CARD.lock().unwrap_or_else(|e| e.into_inner());
    if held.is_none() {
        *held = Some(start(false)?);
    }
    Ok(())
}

/// One RGBA picture of `size` x `size` for each tile. The first call takes the time a card needs to start.
pub fn tiles(glb: Vec<u8>, clip: Option<&str>, at: f32, tiles: &[Tile], size: u32) -> Res<Vec<Vec<u8>>> {
    draw(prepare(glb, clip, at, None)?, tiles, size)
}

/// One model for the sheet. The part's position is available even without a graphics card.
pub struct Prepared {
    model: Model,
    moment: Option<(usize, f32)>,
    posed: Option<(Pose, Option<f32>)>,
    pub part: Option<Bounds>,
}

/// Follow a named part and its children using the same posed boxes as film.
pub fn prepare(glb: Vec<u8>, clip: Option<&str>, at: f32, part: Option<&str>) -> Res<Prepared> {
    let mut model = Model::load(glb, Path::new(""), Limits { texture_pixels: 1024, texture_bytes: 256 << 20, model_bytes: u64::MAX })?;
    let moment = shot::moment(&model, &clip.map(String::from), at.max(0.0))?;
    // Ordinary sheets only need a pose if a graphics card starts.
    let Some(name) = part else { return Ok(Prepared { model, moment, posed: None, part: None }) };
    let standing = model.standing(moment);
    let (pose, _) = model.pose(moment);
    let hit = model.find(name);
    let b = pose.placed.iter().zip(&pose.boxes)
        .filter(|(p, b)| hit[p.node as usize] && !b.is_empty())
        .fold(Bounds::EMPTY, |all, (_, b)| all.join(*b));
    Ok(Prepared { model, moment, posed: Some((pose, standing)), part: (!b.is_empty()).then_some(b) })
}

/// Draw one sheet. A resolved part takes precedence over the rest-pose focus on its tiles.
pub fn draw(prepared: Prepared, tiles: &[Tile], size: u32) -> Res<Vec<Vec<u8>>> {
    sheet(prepared, tiles, size, true)
}

/// [`draw`] for the MCP preview: no second look for a card, its caller draws on the processor instead.
pub fn draw_preview(prepared: Prepared, tiles: &[Tile], size: u32) -> Res<Vec<Vec<u8>>> {
    sheet(prepared, tiles, size, false)
}

fn sheet(prepared: Prepared, tiles: &[Tile], size: u32, patient: bool) -> Res<Vec<Vec<u8>>> {
    let mut held = CARD.lock().unwrap_or_else(|e| e.into_inner());
    // Taken out while in use, so after trouble the next call starts afresh.
    let mut gpu = match held.take() {
        Some(g) => g,
        None => start(patient)?,
    };
    let scene = match prepared.posed {
        Some((pose, floor)) => gpu.load_posed(prepared.model, pose, floor)?,
        None => gpu.load(prepared.model, prepared.moment, None)?,
    };
    let look = Look { floor: true, ..Default::default() };
    let mut t = gpu.target(size, size);
    let mut out = Vec::new();
    for tile in tiles {
        let ball = prepared.part.or_else(|| tile.focus.map(|(c, r)| {
            let (c, r) = (Vec3::from(c), r.max(1e-4) / 3f32.sqrt());
            Bounds { lo: c - r, hi: c + r }
        }));
        let cam = Camera::fit(ball.unwrap_or(scene.bounds), tile.around, tile.up, 1.0, None);
        t.done = 0;
        for set in 0..PASSES / 8 {
            gpu.light(&scene, set, ball.map(shot::around), &look);
            gpu.draw(&scene, &cam, &look, &mut t, 8);
        }
        out.push(gpu.read(&t)?);
    }
    gpu.check()?;
    drop((scene, t));
    *held = Some(gpu);
    Ok(out)
}

#[cfg(test)]
thread_local!(static ASKED: std::cell::RefCell<Vec<bool>> = Default::default());

/// Tests of this file never open a card: they note how hard it was asked for.
#[cfg(test)]
fn open(patient: bool) -> Res<Gpu> {
    ASKED.with(|a| a.borrow_mut().push(patient));
    Err("no card in this test".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_preview_gives_up_on_the_card_at_once() {
        let glb = || br#"{"asset":{"version":"2.0"}}"#.to_vec();
        let model = || prepare(glb(), None, 0.0, None).unwrap();
        assert!(draw(model(), &[], 64).is_err());
        assert!(tiles(glb(), None, 0.0, &[], 64).is_err());
        assert!(draw_preview(model(), &[], 64).is_err());
        assert!(ready().is_err());
        assert_eq!(ASKED.with(|a| a.take()), [true, true, false, false]);
    }
}
