//! Shared world-space geometry. Only the broad phase uses axis-aligned boxes.
use crate::{Part, Triangle};
use glam::DVec3;

pub struct Face {
    pub tri: Triangle,
    pub normal: DVec3,
    pub part: usize,
    pub shell: usize,
}

impl Face {
    pub fn edge(&self, k: usize) -> DVec3 {
        self.tri[(k + 1) % 3] - self.tri[k]
    }
}

pub fn faces(parts: &mut [Part]) -> Vec<Face> {
    let mut out = Vec::new();
    for (part, mesh) in parts.iter_mut().enumerate() {
        for tri in std::mem::take(&mut mesh.triangles) {
            let [a, b, c] = tri;
            if let Some(normal) = (b - a).cross(c - a).try_normalize() {
                out.push(Face {
                    tri,
                    normal,
                    part,
                    shell: out.len(),
                });
            }
        }
    }
    out
}

/// A balanced tree over triangle centers. A line query expands each box by
/// the radius; it also visits distant end faces of solids enclosing the bore.
struct Node {
    lo: DVec3,
    hi: DVec3,
    range: std::ops::Range<usize>,
    children: Option<Box<[Node; 2]>>,
}

pub struct Index {
    ids: Vec<usize>,
    root: Node,
}

impl Index {
    pub fn new(faces: &[Face]) -> Self {
        let mut ids: Vec<_> = (0..faces.len()).collect();
        let root = Node::build(&mut ids, 0, faces);
        Self { ids, root }
    }

    pub fn query(&self, p: DVec3, axis: DVec3, r: f64) -> Vec<usize> {
        let mut out = vec![];
        self.root.visit(&self.ids, p, axis, r, &mut out);
        out
    }
}

impl Node {
    fn build(ids: &mut [usize], start: usize, faces: &[Face]) -> Self {
        let mut lo = DVec3::splat(f64::INFINITY);
        let mut hi = -lo;
        for &i in ids.iter() {
            for p in faces[i].tri {
                lo = lo.min(p);
                hi = hi.max(p);
            }
        }
        let range = start..start + ids.len();
        let children = (ids.len() > 24).then(|| {
            let k = (hi - lo).max_position();
            let mid = ids.len() / 2;
            let center = |i: usize| faces[i].tri.iter().map(|p| p[k]).sum::<f64>();
            ids.select_nth_unstable_by(mid, |&a, &b| center(a).total_cmp(&center(b)));
            let (a, b) = ids.split_at_mut(mid);
            Box::new([
                Self::build(a, start, faces),
                Self::build(b, start + mid, faces),
            ])
        });
        Self {
            lo,
            hi,
            range,
            children,
        }
    }

    fn visit(&self, ids: &[usize], p: DVec3, axis: DVec3, r: f64, out: &mut Vec<usize>) {
        let (mut near, mut far) = (f64::NEG_INFINITY, f64::INFINITY);
        for k in 0..3 {
            let low = self.lo[k] - p[k] - r;
            let high = self.hi[k] - p[k] + r;
            if axis[k].abs() < 1e-15 {
                if low > 0. || high < 0. {
                    return;
                }
            } else {
                let a = low / axis[k];
                let b = high / axis[k];
                near = near.max(a.min(b));
                far = far.min(a.max(b));
                if far < near {
                    return;
                }
            }
        }
        if let Some(pair) = &self.children {
            for child in pair.iter() {
                child.visit(ids, p, axis, r, out);
            }
        } else {
            out.extend_from_slice(&ids[self.range.clone()]);
        }
    }
}
