//! Real sizes from a picture with one known length.
use glam::{Mat3, Vec2, Vec3};

pub fn length(s: &str) -> Result<f32, String> {
    let s = s.trim();
    let i = s.find(|c: char| c.is_ascii_alphabetic()).ok_or(format!("'{s}' needs a unit, for example 7m or 40cm"))?;
    let v: f32 = s[..i].trim().parse().map_err(|_| format!("'{s}' is not a length; write it like 7m or 40cm"))?;
    let k = match s[i..].trim() {
        "m" => 1.0,
        "cm" => 0.01,
        "mm" => 0.001,
        "in" => 0.0254,
        "ft" => 0.3048,
        u => return Err(format!("unknown unit '{u}'; use m, cm, mm, in or ft")),
    };
    if v <= 0.0 || !v.is_finite() {
        return Err(format!("'{s}' must be above zero"));
    }
    Ok(v * k)
}

pub fn point(s: &str) -> Result<Vec2, String> {
    let bad = || format!("'{s}' is not a picture point; write x,y in pixels from the top left");
    let (x, y) = s.trim().split_once(',').ok_or_else(bad)?;
    let v = Vec2::new(x.trim().parse().map_err(|_| bad())?, y.trim().parse().map_err(|_| bad())?);
    if v.is_finite() {
        Ok(v)
    } else {
        Err(bad())
    }
}

pub fn two(s: &str) -> Result<(Vec2, Vec2), String> {
    let v: Vec<&str> = s.split_whitespace().collect();
    if v.len() != 2 {
        return Err(format!("'{s}' needs two points like 120,300 480,310"));
    }
    Ok((point(v[0])?, point(v[1])?))
}

/// A flat real surface seen in the picture.
pub struct Plane {
    back: Mat3,
    r1: Vec3,
    r2: Vec3,
    t: Vec3,
    mid: Vec2,
    f: f32,
    w: f32,
    h: f32,
    pub note: Option<String>,
}

fn square_to(p: [Vec2; 4]) -> Option<Mat3> {
    let s = p[0] - p[1] + p[2] - p[3];
    let (a, b) = (p[1] - p[2], p[3] - p[2]);
    let d = a.perp_dot(b);
    if d.abs() < 1e-6 {
        return None;
    }
    let g = s.perp_dot(b) / d;
    let h = a.perp_dot(s) / d;
    let c0 = p[1] - p[0] + p[1] * g;
    let c1 = p[3] - p[0] + p[3] * h;
    Some(Mat3::from_cols(c0.extend(g), c1.extend(h), p[0].extend(1.0)))
}

impl Plane {
    /// Four corners of any real rectangle, in order round it. Its sizes need not be known.
    pub fn new(corners: [Vec2; 4], pic: Vec2) -> Result<Plane, String> {
        let mid = pic * 0.5;
        let h = square_to(corners.map(|c| c - mid)).ok_or("the four --plane corners must form a real four-sided shape")?;
        let turn = (0..4)
            .map(|i| (corners[(i + 1) % 4] - corners[i]).perp_dot(corners[(i + 2) % 4] - corners[(i + 1) % 4]).signum())
            .sum::<f32>();
        if turn.abs() < 3.5 {
            return Err("the four --plane corners cross over; give them in order round the rectangle".into());
        }
        let (a, b) = (h.x_axis, h.y_axis);
        // Perspective strength each way over the rectangle.
        let (pa, pb) = (a.z.abs(), b.z.abs());
        let lim = pic.x.max(pic.y);
        let mut note = None;
        let f = if pa < 0.012 && pb < 0.012 {
            1e4 * lim
        } else {
            let f2 = -(a.x * b.x + a.y * b.y) / (a.z * b.z);
            if pa < 0.012 || pb < 0.012 || !(f2 > (0.4 * lim).powi(2) && f2 < (12.0 * lim).powi(2)) {
                note = Some("the lens could not be read from this rectangle, a normal 40 degree lens is assumed: sizes along its two directions may be off by 10% or more against each other".into());
                1.37 * lim
            } else {
                f2.sqrt()
            }
        };
        let k = |v: Vec3| Vec3::new(v.x / f, v.y / f, v.z);
        let (r1, r2, t) = (k(a), k(b), k(h.z_axis));
        let (w, hh) = (r1.length(), r2.length());
        Ok(Plane { back: h.inverse(), r1: r1 / w, r2: r2 / hh, t, mid, f, w, h: hh, note })
    }

    fn on(&self, q: Vec2) -> Option<Vec2> {
        let v = self.back * (q - self.mid).extend(1.0);
        (v.z.abs() > 1e-9).then(|| Vec2::new(v.x / v.z * self.w, v.y / v.z * self.h))
    }

    pub fn distance(&self, a: Vec2, b: Vec2) -> Result<f32, String> {
        match (self.on(a), self.on(b)) {
            (Some(a), Some(b)) => Ok(a.distance(b)),
            _ => Err("a point lies past the horizon of the plane".into()),
        }
    }

    /// Height above the plane of `top`, straight over the plane point `foot`.
    pub fn height(&self, foot: Vec2, top: Vec2) -> Result<f32, String> {
        let p = self.on(foot).ok_or("the foot point lies past the horizon of the plane")?;
        let base = self.r1 * p.x + self.r2 * p.y + self.t;
        let n = self.r1.cross(self.r2).normalize();
        let ray = Vec3::new((top.x - self.mid.x) / self.f, (top.y - self.mid.y) / self.f, 1.0).normalize();
        // Closest approach of the ray and the upright line.
        let c = n.dot(ray);
        let d = 1.0 - c * c;
        if d < 1e-4 {
            return Err("the height points straight at the camera; it cannot be read".into());
        }
        Ok(((base.dot(ray) * c - base.dot(n)) / d).abs())
    }
}

pub struct Ask {
    pub name: String,
    pub a: Vec2,
    pub b: Vec2,
    pub up: bool,
}

/// "wheelbase: 10,20 300,20; height door: 50,400 50,200"
pub fn asks(s: &str) -> Result<Vec<Ask>, String> {
    let mut out = Vec::new();
    for (i, one) in s.split(';').map(str::trim).filter(|x| !x.is_empty()).enumerate() {
        let (name, pts) = one.split_once(':').map_or((format!("distance {}", i + 1), one), |(n, p)| (n.trim().to_string(), p));
        let (a, b) = two(pts)?;
        let up = name.starts_with("height ") || name == "height";
        out.push(Ask { name, a, b, up });
    }
    if out.is_empty() {
        return Err("--points is empty; write \"name: x,y x,y; name: x,y x,y\"".into());
    }
    Ok(out)
}

/// Measured lengths by name in meters, and what to keep in mind about them.
pub fn measure(pic: Vec2, known: &str, points: &str, plane: Option<&str>) -> Result<(Vec<(String, f32)>, Vec<String>), String> {
    let (p, l) = known.split_once('=').ok_or("--known: write \"x,y x,y = 7m\"")?;
    let (a, b) = two(p)?;
    let l = length(l)?;
    let inside = |q: Vec2| q.x >= 0.0 && q.y >= 0.0 && q.x <= pic.x && q.y <= pic.y;
    let want = asks(points)?;
    if let Some(q) = want.iter().flat_map(|w| [w.a, w.b]).chain([a, b]).find(|q| !inside(*q)) {
        return Err(format!("point {},{} is outside the picture ({} x {})", q.x, q.y, pic.x, pic.y));
    }
    if a.distance(b) < 8.0 {
        return Err("the two known points are too close together; pick a longer known length".into());
    }
    let mut notes = Vec::new();
    let pl = match plane {
        Some(s) => {
            let v: Vec<Vec2> = s.split_whitespace().map(point).collect::<Result<_, _>>()?;
            let c: [Vec2; 4] = v.try_into().map_err(|_| "--plane needs exactly four corners x,y".to_string())?;
            let p = Plane::new(c, pic)?;
            notes.extend(p.note.clone());
            Some(p)
        }
        None => {
            notes.push("sizes hold for things as far from the camera as the known length, seen square on".to_string());
            None
        }
    };
    let raw = |a: Vec2, b: Vec2| match &pl {
        Some(p) => p.distance(a, b),
        None => Ok(a.distance(b)),
    };
    if a.distance(b) < 60.0 {
        notes.push(format!("the known length is only {:.0} pixels long: every size carries about {:.0}% error", a.distance(b), 150.0 / a.distance(b)));
    }
    let k = l / raw(a, b)?.max(1e-9);
    let mut out = Vec::new();
    for w in &want {
        let v = match (&pl, w.up) {
            (Some(p), true) => p.height(w.a, w.b)?,
            _ => raw(w.a, w.b)?,
        };
        let meters = v * k;
        if !meters.is_finite() {
            return Err(format!("measurement '{}' cannot be represented as a finite length in meters", w.name));
        }
        out.push((w.name.clone(), meters));
    }
    Ok((out, notes))
}

#[cfg(test)]
mod tests {
    use super::{measure, Vec2};

    #[test]
    fn rejects_overflow_without_rejecting_zero_or_finite_lengths() {
        let pic = Vec2::new(100.0, 100.0);
        let huge = "0,0 20,0 = 300000000000000000000000000000000000000m";
        let error = measure(pic, huge, "overflow: 0,0 40,0", None).unwrap_err();
        assert!(error.contains("overflow") && error.contains("finite"), "{error}");
        let (sizes, _) = measure(pic, huge, "zero: 0,0 0,0; finite: 0,0 1,0", None).unwrap();
        assert_eq!(sizes[0].1, 0.0);
        assert!(sizes[1].1.is_finite() && sizes[1].1 > 0.0);
        let (normal, _) = measure(pic, "0,0 20,0 = 2m", "door: 0,0 40,0", None).unwrap();
        assert_eq!(normal[0].1, 4.0);
    }
}
