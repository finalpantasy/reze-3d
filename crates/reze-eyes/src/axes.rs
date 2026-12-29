//! The camera behind a drawing without perspective, from edges marked along x, y and z and a known
//! length. No model is needed.
//!
//! Three picture directions of three axes at right angles fix a parallel view: as complex numbers
//! d, with w the squares of their lengths, the sum of w * d² is 0 (Gauss). So w follows from the
//! directions alone, and directions that need a negative w belong to no such view.
use crate::image::Img;
use crate::measure::{asks, length, point, two, Ask};
use crate::raster::Cam;
use glam::{Mat3, Vec2, Vec3};

const NAMES: [&str; 3] = ["x", "y", "z"];
/// A front face drawn flat has its two axes at right angles; so has every oblique drawing.
const FLAT: f32 = 3.0;
const PARALLEL: f32 = 5.0;
/// The most that two known lengths may disagree, beyond what the marks explain.
const STRETCH: f32 = 0.04;

pub struct Asked<'a> {
    pub axes: Option<&'a str>,
    pub view: Option<&'a str>,
    pub known: &'a str,
    pub points: Option<&'a str>,
    pub origin: Option<&'a str>,
    /// `above` or `below`.
    pub seen: Option<&'a str>,
    /// The picture is a photo of a real place.
    pub photo: bool,
}

pub struct Sized {
    pub name: String,
    pub axis: usize,
    pub m: f32,
    pub err: f32,
    a: Vec2,
    b: Vec2,
}

pub struct Found {
    /// In pixels of the whole picture.
    pub cam: Cam,
    /// The place of the model in the picture is known.
    pub placed: bool,
    pub kind: &'static str,
    /// Length in the picture of one meter along each axis, as a share of `cam.s`.
    pub short: [f32; 3],
    pub direction_err: f32,
    pub scale_err: f32,
    pub sizes: Vec<Sized>,
    /// Found from marked axes, not a view that was named.
    pub marked: bool,
    pub checked: Vec<String>,
    pub unchecked: Vec<String>,
    /// How far a mark is taken to be off, in pixels.
    pub mark: f32,
    guides: Vec<(usize, Vec2, Vec2)>,
    known: Vec<(Vec2, Vec2)>,
}

fn axis(s: &str) -> Option<usize> {
    NAMES.iter().position(|n| s.trim().eq_ignore_ascii_case(n))
}

/// Degrees between two directions, 0 to 90: which end comes first does not count.
fn between(a: Vec2, b: Vec2) -> f32 {
    a.perp_dot(b).abs().atan2(a.dot(b).abs()).to_degrees()
}

fn turned(d: Vec2, deg: f32) -> Vec2 {
    Vec2::from_angle(deg.to_radians()).rotate(d)
}

/// How far a direction can be off when each end is off by `mark` pixels, in degrees.
fn slack(a: Vec2, b: Vec2, mark: f32) -> f32 {
    (mark * std::f32::consts::SQRT_2 / a.distance(b).max(1.0)).atan().to_degrees()
}

/// The turn of the camera whose picture shows x, y and z along `d` (picture right, picture down).
fn turn(d: [Vec2; 3]) -> Option<Mat3> {
    let e = d.map(|d| Vec2::new(d.x * d.x - d.y * d.y, 2.0 * d.x * d.y));
    let mut w = Vec3::new(e[1].perp_dot(e[2]), e[2].perp_dot(e[0]), e[0].perp_dot(e[1]));
    if w.max_element() <= 0.0 {
        w = -w;
    }
    if w.min_element() <= 1e-6 {
        return None;
    }
    let long = (w * 2.0 / (w.x + w.y + w.z)).map(f32::sqrt);
    let right = Vec3::new(d[0].x, d[1].x, d[2].x) * long;
    let down = Vec3::new(d[0].y, d[1].y, d[2].y) * long;
    Some(Mat3::from_cols(right, down, right.cross(down)).transpose())
}

fn shares(r: &Mat3) -> [f32; 3] {
    [0, 1, 2].map(|i| r.col(i).truncate().length())
}

fn apart(a: &Mat3, b: &Mat3) -> f32 {
    let t = *a * b.transpose();
    ((t.x_axis.x + t.y_axis.y + t.z_axis.z - 1.0) * 0.5).clamp(-1.0, 1.0).acos().to_degrees()
}

fn angles(r: Mat3) -> (f32, f32, f32) {
    Cam { r, g: Vec3::ONE, c: Vec3::ZERO, shift: Vec2::ZERO, s: 1.0, k: 0.0, mid: Vec2::ZERO }.angles()
}

/// "x: 10,20 300,40; y: 10,20 10,-90": the positive end comes second. An axis may have several edges.
fn guides(s: &str) -> Result<Vec<(usize, Vec2, Vec2)>, String> {
    let mut out = Vec::new();
    for one in s.split(';').map(str::trim).filter(|x| !x.is_empty()) {
        let form = || format!("--axes '{one}': write \"x: x,y x,y; y: x,y x,y; z: x,y x,y\", the positive end second");
        let (n, p) = one.split_once(':').ok_or_else(form)?;
        let (a, b) = two(p)?;
        out.push((axis(n).ok_or_else(form)?, a, b));
    }
    for i in 0..3 {
        if !out.iter().any(|g| g.0 == i) {
            return Err(format!("--axes has no {} edge; mark one edge along each of x, y and z. A drawing that shows only two of them is a flat view: give --view front, back, right, left, top or bottom instead", NAMES[i]));
        }
    }
    Ok(out)
}

/// The mean direction of each axis and how far it can be off, in degrees.
fn directions(guides: &[(usize, Vec2, Vec2)], mark: f32, checked: &mut Vec<String>) -> Result<([Vec2; 3], [f32; 3]), String> {
    let (mut d, mut off) = ([Vec2::ZERO; 3], [0.0; 3]);
    for i in 0..3 {
        let own: Vec<_> = guides.iter().filter(|g| g.0 == i).map(|g| (g.1, g.2)).collect();
        if let Some((a, b)) = own.iter().find(|(a, b)| a.distance(*b) < 8.0 * mark) {
            return Err(format!("the {} edge is only {:.0} pixels long; mark a longer one", NAMES[i], a.distance(*b)));
        }
        let mut worst = (0.0, 0.0);
        for (n, (a, b)) in own.iter().enumerate() {
            for (p, q) in &own[..n] {
                if (*b - *a).dot(*q - *p) < 0.0 {
                    return Err(format!("the edges along {} point opposite ways; the positive end comes second in each", NAMES[i]));
                }
                let gap = between(*b - *a, *q - *p);
                let allowed = 1.0 + 2.0 * slack(*a, *b, mark).hypot(slack(*p, *q, mark));
                if gap - allowed > worst.0 - worst.1 {
                    worst = (gap, allowed);
                }
            }
        }
        if worst.0 > worst.1 {
            return Err(format!("the edges along {} are {:.1} degrees apart, so they are not parallel in the picture: it has perspective (or a mark is wrong). This needs a drawing without perspective; for a photo use compare with --lens photo, or --plane", NAMES[i], worst.0));
        }
        if own.len() > 1 {
            checked.push(format!("{} edges along {} are parallel within {:.1} degrees", own.len(), NAMES[i], worst.0.max(0.1)));
        }
        let sum: Vec2 = own.iter().map(|(a, b)| *b - *a).sum();
        d[i] = sum.normalize_or_zero();
        off[i] = (mark * std::f32::consts::SQRT_2 * (own.len() as f32).sqrt() / sum.length()).atan().to_degrees();
    }
    Ok((d, off))
}

/// Why no parallel view shows the axes this way, if none does.
fn refuse(d: &[Vec2; 3]) -> Result<Mat3, String> {
    let pairs = [(0, 1), (1, 2), (0, 2)];
    for (a, b) in pairs {
        let gap = between(d[a], d[b]);
        let (x, y) = (NAMES[a], NAMES[b]);
        if gap < PARALLEL {
            return Err(format!("the {x} and {y} edges are nearly parallel in the picture ({gap:.1} degrees apart), so the view cannot be found from them. If they really run along {x} and {y}, the drawing looks along that plane: give --view instead"));
        }
    }
    for (a, b) in pairs {
        let gap = between(d[a], d[b]);
        let (x, y) = (NAMES[a], NAMES[b]);
        if gap > 90.0 - FLAT {
            let c = NAMES[3 - a - b];
            return Err(format!("{x} and {y} are at right angles in the picture ({gap:.1} degrees) while {c} is drawn slanted: that is an oblique drawing, with a flat {x}{y} face and slanted depth, and no straight-on view looks like that. Take sizes along {x} and {y} with --view (front, right or top) and --known; depth along {c} needs a known length of its own"));
        }
    }
    turn(*d).ok_or_else(|| {
        let list: Vec<String> = pairs.iter().map(|(a, b)| format!("{}-{} {:.0}", NAMES[*a], NAMES[*b], between(d[*a], d[*b]))).collect();
        format!("no parallel view shows three edges at right angles in these directions ({} degrees between the lines). Is each edge really along its axis? Otherwise the drawing is oblique, stretched or has perspective", list.join(", "))
    })
}

fn named(s: &str) -> Result<Mat3, String> {
    let (az, el) = match s {
        "front" => (0.0, 0.0),
        "back" => (180.0, 0.0),
        "right" => (90.0, 0.0),
        "left" => (-90.0, 0.0),
        "top" => (0.0, 90.0),
        "bottom" => (0.0, -90.0),
        _ => {
            let v = s.split_once(':').and_then(|(a, e)| Some((a.trim().parse::<f32>().ok()?, e.trim().parse::<f32>().ok()?)));
            v.filter(|v| v.0.is_finite() && v.1.abs() <= 90.0)
                .ok_or(format!("--view {s}: use front, back, right (from +x), left, top, bottom or AZ:EL in degrees, for example 45:35.3"))?
        }
    };
    Ok(Cam::look(Vec3::ZERO, az, el, 1.0, 0.0, Vec2::ZERO).r)
}

/// Which axis an edge runs along.
fn along(what: &str, a: Vec2, b: Vec2, r: &Mat3, mark: f32) -> Result<usize, String> {
    let short = shares(r);
    let said = what.split_whitespace().next().and_then(axis);
    if a.distance(b) < 4.0 * mark {
        return Err(format!("{what} is only {:.0} pixels long; that is too short to measure", a.distance(b)));
    }
    let mut near: Vec<(f32, usize)> = (0..3).filter(|i| short[*i] > 0.05).map(|i| (between(r.col(i).truncate(), b - a), i)).collect();
    near.sort_by(|p, q| p.0.total_cmp(&q.0));
    if let Some(i) = said {
        near.retain(|n| n.1 == i);
        if near.is_empty() {
            return Err(format!("{what}: {} points at the viewer in this view, so it cannot be measured", NAMES[i]));
        }
    }
    let allowed = 3.0 + 2.0 * slack(a, b, mark);
    if near[0].0 > allowed {
        let hidden = (0..3).find(|i| short[*i] <= 0.05).map_or(String::new(), |i| format!(" ({} points at the viewer in this view)", NAMES[i]));
        return Err(format!("{what} does not run along {}: it is {:.1} degrees off {}{hidden}. Only edges along x, y or z can be measured; if this one is, the drawing has perspective or a mark is wrong", if said.is_some() { NAMES[near[0].1] } else { "x, y or z" }, near[0].0, NAMES[near[0].1]));
    }
    if near.len() > 1 && near[1].0 < allowed {
        return Err(format!("{what} could run along {} or {}; start its name with the axis, like \"{} {what}\"", NAMES[near[0].1], NAMES[near[1].1], NAMES[near[0].1]));
    }
    Ok(near[0].1)
}

/// Pixels per meter from the known lengths, each counted by its length in the picture.
fn scale(known: &[(Vec2, Vec2, f32, usize)], short: &[f32; 3]) -> f32 {
    known.iter().map(|(a, b, _, _)| a.distance(*b)).sum::<f32>() / known.iter().map(|(_, _, l, i)| l * short[*i]).sum::<f32>()
}

pub fn find(pic: Vec2, ask: &Asked) -> Result<Found, String> {
    let mark = (pic.max_element() / 700.0).max(1.0);
    let (mut checked, mut unchecked) = (Vec::new(), Vec::new());
    let marks = ask.axes.map(guides).transpose()?.unwrap_or_default();
    let mut known = Vec::new();
    for one in ask.known.split(';').map(str::trim).filter(|x| !x.is_empty()) {
        let (p, l) = one.split_once('=').ok_or("--known: write \"x,y x,y = 7m\"")?;
        let (a, b) = two(p.split_once(':').map_or(p, |x| x.1))?;
        known.push((a, b, length(l)?, p.split_once(':').map(|x| x.0.trim().to_string())));
    }
    let wanted = ask.points.map(asks).transpose()?.unwrap_or_default();
    let origin = match ask.origin {
        None => None,
        Some(s) => {
            let (q, p) = s.split_once('=').unwrap_or((s, "0,0,0"));
            let v: Option<Vec<f32>> = p.split(',').map(|x| x.trim().trim_end_matches('m').parse().ok().filter(|v: &f32| v.is_finite())).collect();
            let v = v.filter(|v| v.len() == 3).ok_or(format!("--origin '{s}': write x,y or x,y = X,Y,Z in meters"))?;
            Some((point(q)?, Vec3::new(v[0], v[1], v[2])))
        }
    };
    let ends = marks.iter().flat_map(|g| [g.1, g.2]).chain(known.iter().flat_map(|k| [k.0, k.1])).chain(wanted.iter().flat_map(|w| [w.a, w.b])).chain(origin.map(|o| o.0));
    if let Some(q) = ends.into_iter().find(|q| q.x < 0.0 || q.y < 0.0 || q.x > pic.x || q.y > pic.y) {
        return Err(format!("point {},{} is outside the picture ({} x {})", q.x, q.y, pic.x, pic.y));
    }

    // the view itself, and the same with each mark a little off
    let (r, others) = match (ask.axes, ask.view) {
        (Some(_), Some(_)) => return Err("give --axes or --view, not both".into()),
        (None, None) => return Err("give --axes or --view".into()),
        (None, Some(v)) => (named(v)?, Vec::new()),
        (Some(_), None) => {
            let (d, off) = directions(&marks, mark, &mut checked)?;
            let r = refuse(&d)?;
            if r.col(1).y > 0.0 {
                return Err("the positive end of y is lower in the picture than its other end; +y is up, so give the lower point first".into());
            }
            let mut others = Vec::new();
            for i in 0..3 {
                for side in [-1.0, 1.0] {
                    let mut e = d;
                    e[i] = turned(d[i], side * off[i]);
                    others.push(turn(e).ok_or("the marks are too short or too close to a flat view: a pixel more or less changes everything. Mark the longest edges you can find")?);
                }
            }
            (r, others)
        }
    };
    let short = shares(&r);
    let (_, el, roll) = angles(r);
    // two tries for each axis, one to each side: the worse one counts
    let spread = |f: &dyn Fn(&Mat3) -> f32| others.chunks(2).map(|p| f(&p[0]).max(f(&p[1])).powi(2)).sum::<f32>().sqrt();
    let direction_err = spread(&|o| apart(o, &r));

    let mut lengths = Vec::new();
    for (n, (a, b, l, name)) in known.iter().enumerate() {
        let name = name.clone().unwrap_or(if known.len() > 1 { format!("known length {}", n + 1) } else { "the known length".into() });
        lengths.push((*a, *b, *l, along(&name, *a, *b, &r, mark)?));
    }
    if lengths.is_empty() {
        return Err("--known is empty; write \"x,y x,y = 7m\", an edge along x, y or z".into());
    }
    let s = scale(&lengths, &short);
    let ends_err = |a: Vec2, b: Vec2| mark * std::f32::consts::SQRT_2 / a.distance(b);
    let long: f32 = lengths.iter().map(|k| k.0.distance(k.1)).sum();
    let scale_err = spread(&|o| (scale(&lengths, &shares(o)) / s - 1.0).abs()).hypot(mark * (2.0 * lengths.len() as f32).sqrt() / long);
    if direction_err > 8.0 || scale_err > 0.1 {
        return Err(format!("the marks leave too much open: the direction by {direction_err:.0} degrees and the scale by {:.0}%, if each is off by {mark:.1} pixels. Mark longer edges", scale_err * 100.0));
    }
    // two lengths along different axes say whether the picture is stretched or its depth is made up
    let size = |a: Vec2, b: Vec2, i: usize, r: &Mat3, s: f32| {
        let u = r.col(i).truncate();
        (b - a).dot(u).abs() / (u.length_squared() * s)
    };
    let mut worst = (0.0, 0.0, 0, 0);
    for (n, p) in lengths.iter().enumerate() {
        for (m, q) in lengths[..n].iter().enumerate() {
            let ratio = |r: &Mat3| (size(p.0, p.1, p.3, r, 1.0) / p.2) / (size(q.0, q.1, q.3, r, 1.0) / q.2);
            let gap = (ratio(&r) - 1.0).abs();
            let allowed = STRETCH + 2.0 * spread(&|o| (ratio(o) - ratio(&r)).abs()).hypot(ends_err(p.0, p.1)).hypot(ends_err(q.0, q.1));
            if gap - allowed > worst.0 - worst.1 || worst.2 == worst.3 {
                worst = (gap, allowed, m, n);
            }
        }
    }
    if worst.0 > worst.1 {
        let (p, q) = (&lengths[worst.2], &lengths[worst.3]);
        return Err(format!("the known lengths do not agree: {} m along {} and {} m along {} differ by {:.0}% in scale. The drawing is oblique, stretched or has perspective, or a mark or a length is wrong", p.2, NAMES[p.3], q.2, NAMES[q.3], worst.0 * 100.0));
    }
    let mut kinds: Vec<usize> = lengths.iter().map(|k| k.3).collect();
    kinds.sort_unstable();
    kinds.dedup();
    if worst.0 > STRETCH {
        unchecked.push(format!("the known lengths differ by {:.0}%: no more than the marks could explain, so it is let through. Check their ends, or mark longer edges", worst.0 * 100.0));
    }
    if kinds.len() > 1 {
        if worst.0 <= STRETCH {
            checked.push(format!("the known lengths along {} agree within {:.1}%", kinds.iter().map(|i| NAMES[*i]).collect::<Vec<_>>().join(" and "), (worst.0 * 100.0).max(0.1)));
        }
    } else {
        unchecked.push(format!("whether the drawing is stretched, or oblique with other angles: add a known length along another axis than {}", NAMES[kinds[0]]));
    }
    let sure_parallel = [0, 1, 2].iter().any(|i| marks.iter().filter(|g| g.0 == *i).count() > 1);
    if ask.axes.is_some() && !sure_parallel {
        if ask.photo {
            return Err("this looks like a photo of a real place, and photos have perspective. If it was taken from very far away, prove it: mark two edges far apart along the same axis in --axes. Otherwise use compare with --lens photo, or --plane".into());
        }
        unchecked.push("perspective: mark a second edge far from the first along the same axis".into());
    }
    if ask.view.is_some() {
        unchecked.push("the view: it is taken as you named it".into());
    }

    let mut sizes = Vec::new();
    for Ask { name, a, b, .. } in wanted {
        let i = along(&name, a, b, &r, mark)?;
        let m = size(a, b, i, &r, s);
        let known_err = mark * (2.0 * lengths.len() as f32).sqrt() / long;
        let err = m * spread(&|o| (size(a, b, i, o, scale(&lengths, &shares(o))) / m - 1.0).abs()).hypot(ends_err(a, b)).hypot(known_err);
        sizes.push(Sized { name, axis: i, m, err, a, b });
    }

    if let Some(want) = ask.seen {
        let is = if el >= 0.0 { "above" } else { "below" };
        if !["above", "below"].contains(&want) {
            return Err(format!("--seen {want}: use above or below"));
        }
        if want != is {
            return Err(format!("the marks make this a view from {is}, not from {want}: the positive end of the x or the z edge is at the wrong end, or x and z are swapped (seen from above, turning from +z to +x goes counterclockwise)"));
        }
        checked.push(format!("seen from {is}, as you said"));
    } else if ask.axes.is_some() {
        unchecked.push("from above or below: the lines fit both, and only the positive ends decide. Compare the sides named here with the drawing, or give --seen above|below".into());
    }
    let like = |a: f32, b: f32| (a - b).abs() < 0.005 + 0.5 * direction_err.to_radians();
    let equal = usize::from(like(short[0], short[1])) + usize::from(like(short[1], short[2])) + usize::from(like(short[0], short[2]));
    let kind = match equal {
        _ if short.iter().any(|v| *v <= 0.05) => "flat view",
        3 => "isometric",
        0 => "trimetric",
        _ => "dimetric",
    };
    if ask.axes.is_some() && roll.abs() > 2.0 + direction_err {
        checked.push(format!("y is not upright in the picture: it is turned by {roll:.1} degrees, which the camera has"));
    }
    let (mid, c) = origin.unwrap_or((pic * 0.5, Vec3::ZERO));
    let cam = Cam { r, g: Vec3::ONE, c, shift: Vec2::ZERO, s, k: 0.0, mid };
    let known = lengths.iter().map(|k| (k.0, k.1)).collect();
    Ok(Found { cam, placed: origin.is_some(), kind, short, direction_err, scale_err, sizes, marked: ask.axes.is_some(), checked, unchecked, mark, guides: marks, known })
}

/// The sides of the object that such a view shows, like "+x, +y, +z".
pub fn sides(cam: &Cam) -> String {
    let b = cam.back();
    let v: Vec<String> = (0..3).filter(|i| b[*i].abs() > 0.05).map(|i| format!("{}{}", if b[i] > 0.0 { '+' } else { '-' }, NAMES[i])).collect();
    v.join(", ")
}

fn cm(m: f32) -> String {
    let k = m.abs();
    if k >= 1.0 { format!("{m:.3} m") } else if k >= 0.01 { format!("{:.2} cm", m * 100.0) } else { format!("{:.2} mm", m * 1000.0) }
}

impl Found {
    /// The views (azimuth, elevation) that the same lines show with the ends of x, or of z, the other way round.
    pub fn mirrored(&self) -> Option<[(f32, f32); 2]> {
        let (az, el, _) = self.cam.angles();
        let over = |a: f32| (a + 180.0).rem_euclid(360.0) - 180.0;
        self.marked.then(|| [(over(180.0 - az), -el), (over(-az), -el)])
    }

    pub fn text(&self) -> String {
        let (az, el, _) = self.cam.angles();
        let from = |e: f32| if e.abs() < 1.0 { "level" } else if e > 0.0 { "from above" } else { "from below" };
        let mut t = format!("View: {}, azimuth {az:.1}, elevation {el:.1} (seen {}; the sides {} face the viewer)", self.kind, from(el), sides(&self.cam));
        if self.direction_err > 0.0 {
            t += &format!(", within about {:.1} degrees", self.direction_err);
        }
        t += &format!("\nScale: {:.2} pixels per meter, within about {:.1}%; along x, y, z {} pixels per meter in the picture\n", self.cam.s, self.scale_err * 100.0,
            self.short.map(|f| if f > 0.05 { format!("{:.2}", f * self.cam.s) } else { "-".into() }).join(", "));
        for (n, s) in self.sizes.iter().enumerate() {
            t += &format!("{}. {}: {} along {}, give or take {}\n", n + 1, s.name, cm(s.m), NAMES[s.axis], cm(s.err));
        }
        if let Some([x, z]) = self.mirrored() {
            t += &format!("If the drawing shows other sides than these, a positive end is at the wrong end. With x the other way round: azimuth {:.1}, elevation {:.1}; with z: azimuth {:.1}, elevation {:.1}\n", x.0, x.1, z.0, z.1);
        }
        self.checked.iter().for_each(|c| t += &format!("Checked: {c}\n"));
        self.unchecked.iter().for_each(|c| t += &format!("NOT checked: {c}\n"));
        t += &format!("Errors are for marks within {:.1} pixels\n", self.mark);
        t
    }

    /// The drawing with the axes on it, x red, y green, z blue; the known length yellow, what was measured numbered.
    pub fn overlay(&self, img: &Img) -> Img {
        let mut o = img.clone();
        let thick = (o.w.max(o.h) as f32 / 700.0).max(0.8);
        let color = [[225, 40, 40], [20, 150, 50], [40, 80, 230]];
        for (i, a, b) in &self.guides {
            o.line(*a, *b, thick * 1.6, color[*i]);
        }
        for (a, b) in &self.known {
            o.line(*a, *b, thick, [255, 200, 0]);
        }
        let start = if self.placed { self.cam.mid } else { self.guides.first().map_or(self.known[0].0, |g| g.1) };
        // all three the same real length, so that how much each is shortened is seen
        let reach = 0.22 * o.w.min(o.h) as f32;
        for i in 0..3 {
            let u = self.cam.r.col(i).truncate();
            if u.length() <= 0.05 {
                continue;
            }
            let (end, d) = (start + u * reach, u.normalize());
            o.line(start, end, thick * 0.8, color[i]);
            for side in [-150.0, 150.0] {
                o.line(end, end + turned(d, side) * thick * 9.0, thick * 0.8, color[i]);
            }
            let at = end + d * thick * 14.0;
            let strokes: &[[f32; 4]] = [&[[-1.0, -1.4, 1.0, 1.4], [1.0, -1.4, -1.0, 1.4]][..], &[[-1.0, -1.4, 0.0, 0.0], [1.0, -1.4, 0.0, 0.0], [0.0, 0.0, 0.0, 1.4]], &[[-1.0, -1.4, 1.0, -1.4], [1.0, -1.4, -1.0, 1.4], [-1.0, 1.4, 1.0, 1.4]]][i];
            for s in strokes {
                o.line(at + Vec2::new(s[0], s[1]) * thick * 5.0, at + Vec2::new(s[2], s[3]) * thick * 5.0, thick * 0.8, color[i]);
            }
        }
        for (n, s) in self.sizes.iter().enumerate() {
            o.line(s.a, s.b, thick, [230, 40, 200]);
            let mid = (s.a + s.b) / 2.0;
            o.badge(mid.x, mid.y, n + 1, [230, 40, 200]);
        }
        o
    }
}
