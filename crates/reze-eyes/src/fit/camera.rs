//! Fixed intrinsics and pose, in the coordinates of the original image.
use crate::{cli, raster::Cam};
use glam::{Vec2, Vec3};
use serde_json::Value;

pub(super) fn read(value: &Value, width: usize, height: usize) -> Result<Cam, String> {
    let mut cam = if let Some(camera) = value.get("camera") {
        if camera.get("placed").is_some_and(|v| v != true) {
            return Err("camera needs an origin. Run measure-ref with --origin".into());
        }
        if let Some(sure) = value.get("camera_sure") {
            match sure.as_str() {
                Some("good" | "weak") => {}
                Some("not solved") => return Err("compare did not solve this camera".into()),
                _ => return Err("invalid camera_sure in the compare report".into()),
            }
        }
        if let Some(pic) = camera.get("picture") {
            let [w, h] = numbers(pic, "picture")?;
            // compare rounds the short side when shrinking to 1000 px and
            // again when converting back to the source pixel coordinates.
            let long = width.max(height) as f32;
            let tolerance = if long > 1000.0 { (long / 1000.0 + 1.0) * 0.5 } else { 0.0 };
            if w.max(h) != long || (w - width as f32).abs().max((h - height as f32).abs()) > tolerance {
                return Err(format!("camera picture is {w}x{h}, expected {width}x{height}"));
            }
        }
        cli::cam_from(value, 1.0).ok_or("expected a full compare or measure-ref camera report")?
    } else {
        let fields = value.as_object().ok_or("expected a camera object")?;
        for key in fields.keys() {
            if !matches!(key.as_str(), "azimuth_deg" | "elevation_deg" | "center_m" | "px_per_m" | "center_px" | "distance_m") {
                return Err(format!("unknown camera field '{key}'"));
            }
        }
        let az = number(&value["azimuth_deg"], "azimuth_deg")?;
        let el = number(&value["elevation_deg"], "elevation_deg")?;
        if !(-90.0..=90.0).contains(&el) {
            return Err("camera elevation_deg must be between -90 and 90".into());
        }
        let center = Vec3::from_array(numbers(&value["center_m"], "center_m")?);
        let scale = number(&value["px_per_m"], "px_per_m")?;
        let mid = match value.get("center_px") {
            Some(pair) => Vec2::from_array(numbers(pair, "center_px")?),
            None => Vec2::new(width as f32, height as f32) * 0.5,
        };
        let k = match value.get("distance_m") {
            Some(v) => {
                let d = number(v, "distance_m")?;
                if d <= 0.0 {
                    return Err("camera distance_m must be positive".into());
                }
                1.0 / d
            }
            None => 0.0,
        };
        Cam::look(center, az % 360.0, el, scale, k, mid)
    };
    let right = cam.r.row(0);
    let down = cam.r.row(1);
    if !cam.r.is_finite()
        || (right.length_squared() - 1.0).abs() > 1e-4
        || (down.length_squared() - 1.0).abs() > 1e-4
        || right.dot(down).abs() > 1e-4
        || !cam.g.is_finite()
        || cam.g.min_element() <= 0.0
        || !cam.c.is_finite()
        || !cam.shift.is_finite()
        || !cam.mid.is_finite()
        || !cam.k.is_finite()
        || cam.k < 0.0
        || !cam.s.is_finite()
        || cam.s <= 0.0
    {
        return Err("camera needs finite values, orthonormal axes, positive scale (px_per_m) and a valid distance".into());
    }
    // compare may explain a mismatch by stretching the geometry. The
    // solved scale depends on that stretch, so dropping it would also
    // give the fitter a false calibration.
    if (cam.g - Vec3::ONE).abs().max_element() > 1e-4 {
        return Err("compare stretched the model. Use measure-ref --origin or an independently calibrated camera".into());
    }
    if cam.k == 0.0 {
        // cos(90°) in f32 is about -4e-8. A line of sight parallel to a
        // model axis must give *exactly* the same pixels at every depth,
        // or an invisible dimension can win by moving to a bound.
        for i in 0..3 {
            let axis = cam.r.col_mut(i);
            if axis.x.abs().max(axis.y.abs()) <= f32::EPSILON {
                axis.x = 0.;
                axis.y = 0.;
            }
        }
    }
    Ok(cam)
}

fn number(v: &Value, key: &str) -> Result<f32, String> {
    v.as_f64().map(|x| x as f32).filter(|x| x.is_finite()).ok_or_else(|| format!("camera {key} must be a finite number"))
}

fn numbers<const N: usize>(v: &Value, key: &str) -> Result<[f32; N], String> {
    let a = v.as_array().filter(|a| a.len() == N).ok_or_else(|| format!("camera {key} needs {N} numbers"))?;
    let mut out = [0.0; N];
    for (x, val) in out.iter_mut().zip(a) {
        *x = number(val, key)?;
    }
    Ok(out)
}
