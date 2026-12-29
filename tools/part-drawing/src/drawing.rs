use crate::Triangle;
use glam::{DVec2, DVec3};
use std::{collections::BTreeMap, fmt::Write};

const EPS: f64 = 1e-8;
type Segment = [DVec3; 2];

fn bounds(points: impl Iterator<Item = DVec3>) -> Segment {
    points.fold([DVec3::INFINITY, DVec3::NEG_INFINITY], |[lo, hi], p| {
        [lo.min(p), hi.max(p)]
    })
}

// A projected triangle covers one interval of a line. Clip by its three
// half-planes and the depth plane, so even short occlusions split the stroke.
fn occluded([p, q]: Segment, [a, b, c]: Triangle) -> Option<(f64, f64)> {
    let n = (b - a).cross(c - a);
    let sign = n.z.signum();
    let (mut lo, mut hi) = (0.0_f64, 1.0_f64);
    let mut clip = |u: f64, v: f64| {
        if u < 0. && v < 0. {
            return false;
        }
        if u < 0. {
            lo = lo.max(u / (u - v))
        }
        if v < 0. {
            hi = hi.min(u / (u - v))
        }
        hi > lo
    };
    for (s, t) in [(a, b), (b, c), (c, a)] {
        let inside = |x: DVec3| sign * (t - s).truncate().perp_dot((x - s).truncate());
        if !clip(inside(p), inside(q)) {
            return None;
        }
    }
    let depth = |x: DVec3| sign * n.dot(a - x) - EPS * n.length();
    clip(depth(p), depth(q)).then_some((lo, hi))
}

// Spatial hierarchy over projected faces. Higher z is closer to the viewer.
struct Tree<'a> {
    range: Segment,
    faces: &'a [Triangle],
    children: Option<Box<[Tree<'a>; 2]>>,
}
impl<'a> Tree<'a> {
    fn new(faces: &'a mut [Triangle]) -> Self {
        let range = bounds(faces.iter().flatten().copied());
        if faces.len() <= 10 {
            return Self {
                range,
                faces,
                children: None,
            };
        }
        let span = range[1] - range[0];
        let axis = usize::from(span.y > span.x);
        let mid = faces.len() / 2;
        let center = |t: &Triangle| t[0][axis] + t[1][axis] + t[2][axis];
        faces.select_nth_unstable_by(mid, |a, b| center(a).total_cmp(&center(b)));
        let (a, b) = faces.split_at_mut(mid);
        Self {
            range,
            faces: &[],
            children: Some(Box::new([Self::new(a), Self::new(b)])),
        }
    }
    fn query(&self, edge: Segment, intervals: &mut Vec<(f64, f64)>) {
        let [a, b] = edge;
        let [lo, hi] = self.range;
        if hi.z <= a.z.min(b.z) + EPS
            || hi.x < a.x.min(b.x)
            || hi.y < a.y.min(b.y)
            || lo.x > a.x.max(b.x)
            || lo.y > a.y.max(b.y)
        {
            return;
        }
        if let Some(pair) = &self.children {
            for child in pair.iter() {
                child.query(edge, intervals)
            }
        }
        intervals.extend(self.faces.iter().filter_map(|&t| occluded(edge, t)));
    }
}

fn strokes(
    tris: &[Triangle],
    project: fn(DVec3) -> DVec3,
    center: DVec2,
    scale: f64,
) -> [String; 2] {
    // Weld duplicated positions across UV and material seams.
    let mut ids = BTreeMap::new();
    let mut vertices = Vec::new();
    let mut edges = BTreeMap::<[usize; 2], Vec<DVec3>>::new();
    let mut faces = Vec::new();
    for t in tris {
        let face = t.map(project);
        let [a, b, c] = face;
        let Some(n) = (b - a).cross(c - a).try_normalize() else {
            continue;
        };
        if n.z.abs() > EPS {
            faces.push(face)
        }
        let [i, j, k] = face.map(|p| {
            let key = p.to_array().map(|v| (v * 1e9).round() as i64);
            *ids.entry(key).or_insert_with(|| {
                vertices.push(p);
                vertices.len() - 1
            })
        });
        for (a, b) in [(i, j), (j, k), (k, i)] {
            edges.entry([a.min(b), a.max(b)]).or_default().push(n);
        }
    }
    let tree = Tree::new(&mut faces);
    let mut paths = [String::new(), String::new()];
    let mut intervals = Vec::new();
    for ([i, j], normals) in edges {
        if let [a, b] = normals.as_slice() {
            let silhouette = (a.z > EPS && b.z <= EPS)
                || (b.z > EPS && a.z <= EPS)
                || (a.z < -EPS && b.z >= -EPS)
                || (b.z < -EPS && a.z >= -EPS);
            if !silhouette && a.dot(*b) > 25_f64.to_radians().cos() {
                continue;
            }
        }
        let (p, q) = (vertices[i], vertices[j]);
        if (q - p).truncate().length() < EPS {
            continue;
        }
        intervals.clear();
        tree.query([p, q], &mut intervals);
        intervals.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        let mut draw = |hidden: bool, start: f64, end: f64| {
            if end - start < EPS {
                return;
            }
            let loc = |u| center + p.lerp(q, u).truncate() * scale;
            let (a, b) = (loc(start), loc(end));
            write!(
                paths[hidden as usize],
                "M{:.4} {:.4}L{:.4} {:.4}",
                a.x, a.y, b.x, b.y
            )
            .unwrap();
        };
        let (mut start, mut end) = (0., 0.);
        for &(lo, hi) in &intervals {
            if lo > end + EPS {
                draw(true, start, end);
                draw(false, end, lo);
                start = lo;
            }
            end = hi.max(end);
        }
        draw(true, start, end);
        draw(false, end, 1.);
    }
    paths
}

fn dimension(svg: &mut String, c: DVec2, length: f64, offset: f64, rotation: i32, value: f64) {
    let half = length / 2.;
    let y = offset + 30.;
    let label = if value < 0.01 || value >= 1e6 {
        format!("{value:.3e}")
    } else {
        format!("{value:.2}")
    };
    writeln!(svg,r#"<g class="dimension" transform="translate({} {}) rotate({rotation})">
<path d="M{} {}V{} M{half} {}V{} M{} {y}H{half} M{} {}l8 -8 M{} {}l8 -8" fill="none" stroke="currentColor"/>
<text y="{}">{label} mm</text></g>"#,c.x,c.y,-half,offset+4.,y+6.,offset+4.,y+6.,-half,-half-4.,y+4.,half-4.,y+4.,y+19.).unwrap();
}

pub fn sheet(mut tris: Vec<Triangle>) -> Result<String, String> {
    let [lo, hi] = bounds(tris.iter().flatten().copied());
    let size = hi - lo;
    let span = size.max_element();
    if !span.is_finite() || size.min_element() <= 0. {
        return Err("expected a nonempty three-dimensional part".into());
    }
    for p in tris.iter_mut().flatten() {
        *p = (*p - (lo + hi) * 0.5) / span
    }
    if tris
        .iter()
        .all(|&[a, b, c]| (b - a).cross(c - a).length_squared() == 0.)
    {
        return Err("no nondegenerate triangles".into());
    }
    let scale = (350. * span / size.x.max(size.z)).min(255. * span / size.y.max(size.z));
    let ext = size * (scale / span);
    let mm = size * 1000.;
    let mut svg = String::from(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="297mm" height="210mm" viewBox="0 0 1100 778" font-family="sans-serif" font-size="15" text-anchor="middle" color="#215e78" fill="currentColor">
<title>Part drawing • third-angle projection • millimeters</title>
<rect width="1100" height="778" fill="white"/>
<path d="M20 20H1080V758H20Z M550 20V758 M20 389H1080" stroke="#cad3d9" fill="none"/>
<text x="600" y="150" text-anchor="start" font-size="28" font-weight="bold">PART DRAWING</text>
<text x="600" y="189" text-anchor="start">Third-angle projection • Overall dimensions in mm</text>
<text x="600" y="218" text-anchor="start">Mesh reference only • Do not scale</text>
<path d="M600 270h70" stroke="#15212b" stroke-width="2"/>
<path d="M600 302h70" stroke="#617486" stroke-dasharray="6 4"/>
<text x="685" y="275" text-anchor="start">Visible edge</text>
<text x="685" y="307" text-anchor="start">Hidden edge</text>
"##,
    );
    type View = (&'static str, DVec2, fn(DVec3) -> DVec3);
    let views: [View; 3] = [
        ("Top", DVec2::new(270., 194.), |p| DVec3::new(p.x, p.z, p.y)),
        ("Front", DVec2::new(270., 567.), |p| {
            DVec3::new(p.x, -p.y, p.z)
        }),
        ("Right", DVec2::new(824., 567.), |p| {
            DVec3::new(-p.z, -p.y, p.x)
        }),
    ];
    for (name, c, project) in views {
        let [visible, hidden] = strokes(&tris, project, c, scale);
        writeln!(svg,r##"<g id="{name}"><text x="{}" y="{}" font-weight="bold">{name}</text>
<path class="hidden" stroke="#617486" stroke-width="1.2" stroke-dasharray="6 4" fill="none" d="{hidden}"/>
<path class="visible" stroke="#15212b" stroke-width="2" fill="none" d="{visible}"/>"##,c.x,c.y-146.).unwrap();
        if name == "Front" {
            dimension(&mut svg, c, ext.x, ext.y / 2., 0, mm.x);
            dimension(&mut svg, c, ext.y, ext.x / 2., -90, mm.y);
        } else if name == "Right" {
            dimension(&mut svg, c, ext.z, ext.y / 2., 0, mm.z)
        }
        svg.push_str("</g>\n");
    }
    svg.push_str("</svg>\n");
    Ok(svg)
}

#[test]
fn partial_occlusion_including_depth_crossing() {
    let v = DVec3::new;
    let face = [v(0., 0., 0.), v(1., 0., 0.), v(0., 1., 0.)];
    let edge = [v(-0.25, 0.25, -0.5), v(0.75, 0.25, 0.5)];
    let (lo, hi) = occluded(edge, face).unwrap();
    assert_eq!(lo, 0.25);
    assert!((hi - 0.5).abs() < 2. * EPS);
    assert!(occluded([face[0], face[1]], face).is_none());
}
