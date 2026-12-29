//! Box tree over the triangles of a model: nearest surface, rays, overlaps.
use crate::raster::bary;
use crate::scene::Model;
use glam::Vec3;

struct Node {
    lo: Vec3,
    hi: Vec3,
    /// Leaf: first item and count. Inner: right child and 0.
    at: u32,
    n: u32,
}

pub struct Bvh {
    nodes: Vec<Node>,
    items: Vec<u32>,
}

fn tri(m: &Model, t: u32) -> [Vec3; 3] {
    m.tris[t as usize].map(|v| m.pos[v as usize])
}

/// The middle of every triangle.
pub fn middles(m: &Model) -> Vec<Vec3> {
    m.tris.iter().map(|t| t.iter().map(|v| m.pos[*v as usize]).sum::<Vec3>() / 3.0).collect()
}

impl Bvh {
    pub fn new(m: &Model) -> Bvh {
        let mid = middles(m);
        let mut b = Bvh { nodes: Vec::new(), items: (0..m.tris.len() as u32).collect() };
        let n = b.items.len();
        if bounds_regroup_safe(&m.pos) {
            b.split_bottom_up(m, &mid, 0, n);
        } else {
            b.split(m, &mid, 0, n);
        }
        b
    }

    /// Only these triangles, at least one. Looking for the nearest spot on one piece in the tree of the
    /// whole model walks through everything that lies in between. `mid` comes from [`middles`].
    pub fn of(m: &Model, mid: &[Vec3], items: Vec<u32>) -> Bvh {
        assert!(!items.is_empty(), "a tree needs a triangle");
        let n = items.len();
        let mut b = Bvh { nodes: Vec::new(), items };
        b.split(m, mid, 0, n);
        b
    }

    fn split(&mut self, m: &Model, mid: &[Vec3], from: usize, to: usize) {
        let (mut lo, mut hi, mut clo, mut chi) = (Vec3::INFINITY, Vec3::NEG_INFINITY, Vec3::INFINITY, Vec3::NEG_INFINITY);
        for t in &self.items[from..to] {
            for p in tri(m, *t) {
                lo = lo.min(p);
                hi = hi.max(p);
            }
            clo = clo.min(mid[*t as usize]);
            chi = chi.max(mid[*t as usize]);
        }
        let me = self.nodes.len();
        self.nodes.push(Node { lo, hi, at: from as u32, n: (to - from) as u32 });
        if to - from <= 6 {
            return;
        }
        let s = chi - clo;
        let a = if s.x >= s.y && s.x >= s.z { 0 } else if s.y >= s.z { 1 } else { 2 };
        let half = (to - from) / 2;
        self.items[from..to].select_nth_unstable_by(half, |x, y| mid[*x as usize][a].total_cmp(&mid[*y as usize][a]).then(x.cmp(y)));
        self.split(m, mid, from, from + half);
        self.nodes[me].at = self.nodes.len() as u32;
        self.nodes[me].n = 0;
        self.split(m, mid, from + half, to);
    }

    // Same item partition/split topology. World bounds do not choose split axis.
    // Called only when all model positions finite and zero signs unambiguous.
    fn split_bottom_up(&mut self, m: &Model, mid: &[Vec3], from: usize, to: usize) {
        let me = self.nodes.len();
        self.nodes.push(Node { lo: Vec3::INFINITY, hi: Vec3::NEG_INFINITY, at: from as u32, n: (to - from) as u32 });
        if to - from <= 6 {
            let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
            for t in &self.items[from..to] {
                for p in tri(m, *t) { lo = lo.min(p); hi = hi.max(p); }
            }
            self.nodes[me].lo = lo;
            self.nodes[me].hi = hi;
            return;
        }
        let (mut clo, mut chi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for t in &self.items[from..to] {
            clo = clo.min(mid[*t as usize]);
            chi = chi.max(mid[*t as usize]);
        }
        let s = chi - clo;
        let a = if s.x >= s.y && s.x >= s.z { 0 } else if s.y >= s.z { 1 } else { 2 };
        let half = (to - from) / 2;
        self.items[from..to].select_nth_unstable_by(half, |x, y| mid[*x as usize][a].total_cmp(&mid[*y as usize][a]).then(x.cmp(y)));
        self.split_bottom_up(m, mid, from, from + half);
        let right = self.nodes.len();
        self.nodes[me].at = right as u32;
        self.nodes[me].n = 0;
        self.split_bottom_up(m, mid, from + half, to);
        let lo = self.nodes[me + 1].lo.min(self.nodes[right].lo);
        let hi = self.nodes[me + 1].hi.max(self.nodes[right].hi);
        self.nodes[me].lo = lo;
        self.nodes[me].hi = hi;
    }

    /// Every triangle whose box meets this one.
    pub fn touching(&self, m: &Model, lo: Vec3, hi: Vec3, mut f: impl FnMut(u32)) {
        let mut st = vec![0u32];
        while let Some(i) = st.pop() {
            let n = &self.nodes[i as usize];
            if n.lo.cmpgt(hi).any() || n.hi.cmplt(lo).any() {
                continue;
            }
            if n.n == 0 {
                st.push(n.at);
                st.push(i + 1);
                continue;
            }
            for t in &self.items[n.at as usize..(n.at + n.n) as usize] {
                let [a, b, c] = tri(m, *t);
                if !(a.min(b).min(c).cmpgt(hi).any() || a.max(b).max(c).cmplt(lo).any()) {
                    f(*t);
                }
            }
        }
    }

    /// Nearest allowed triangle closer than `max`: distance, triangle, point.
    pub fn nearest(&self, m: &Model, p: Vec3, max: f32, ok: impl Fn(u32) -> bool) -> Option<(f32, u32, Vec3)> {
        let mut best = (max, None);
        let gap = |n: &Node| (p.clamp(n.lo, n.hi) - p).length();
        let mut st = vec![0u32];
        while let Some(i) = st.pop() {
            let n = &self.nodes[i as usize];
            if gap(n) >= best.0 {
                continue;
            }
            if n.n == 0 {
                let (l, r) = (i + 1, n.at);
                if gap(&self.nodes[l as usize]) < gap(&self.nodes[r as usize]) {
                    st.extend([r, l]);
                } else {
                    st.extend([l, r]);
                }
                continue;
            }
            for t in &self.items[n.at as usize..(n.at + n.n) as usize] {
                if !ok(*t) {
                    continue;
                }
                let q = closest(p, tri(m, *t));
                let d = q.distance(p);
                if d < best.0 {
                    best = (d, Some((*t, q)));
                }
            }
        }
        best.1.map(|(t, q)| (best.0, t, q))
    }

    /// First allowed triangle along a ray within `max`: distance and triangle.
    pub fn ray(&self, m: &Model, o: Vec3, d: Vec3, max: f32, ok: impl Fn(u32) -> bool) -> Option<(f32, u32)> {
        let inv = d.recip();
        let mut best = (max, None);
        let mut st = vec![0u32];
        while let Some(i) = st.pop() {
            let n = &self.nodes[i as usize];
            let (a, b) = ((n.lo - o) * inv, (n.hi - o) * inv);
            let (near, far) = (a.min(b).max_element(), a.max(b).min_element());
            if near > far.max(0.0) || near > best.0 || far < 0.0 {
                continue;
            }
            if n.n == 0 {
                st.extend([n.at, i + 1]);
                continue;
            }
            for t in &self.items[n.at as usize..(n.at + n.n) as usize] {
                let [a, b, c] = tri(m, *t);
                let (e, f) = (b - a, c - a);
                let h = d.cross(f);
                let det = e.dot(h);
                if det.abs() < 1e-14 {
                    continue;
                }
                let s = (o - a) / det;
                let u = s.dot(h);
                let q = s.cross(e);
                let v = d.dot(q);
                let k = f.dot(q);
                if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && k > 0.0 && k < best.0 && ok(*t) {
                    best = (k, Some(*t));
                }
            }
        }
        best.1.map(|t| (best.0, t))
    }

    /// Optional held-surface lookup over this exact immutable tree/model.
    /// The predicate must be the frozen, pure held-triangle test. On scratch
    /// refusal callers use the ordinary nearest query with the same predicate.
    pub(crate) fn held_nearest<'a,F:Fn(u32)->bool>(&'a self,m:&'a Model,cap:usize,held:F)->Option<HeldNearest<'a,F>> {
        let count=self.nodes.len();
        if count==0 || count>cap {return None;}
        let mut any=Vec::new();
        any.try_reserve_exact(count).ok()?;
        if any.capacity()>cap {return None;}
        any.resize(count,0u8);
        for i in (0..count).rev() {
            let n=&self.nodes[i];
            if n.n==0 {
                let l=i.checked_add(1)?;
                let r=n.at as usize;
                if l>=count || r>=count || r<=l {return None;}
                any[i]=any[l]|any[r];
            } else {
                let from=n.at as usize;
                let to=from.checked_add(n.n as usize)?;
                for &t in self.items.get(from..to)? {
                    let piece=*m.tri_piece.get(t as usize)?;
                    if piece as usize>=m.pieces.len() {return None;}
                    any[i] |= held(t) as u8;
                }
            }
        }
        Some(HeldNearest{tree:self,model:m,any,held})
    }

}


/// One byte per existing BVH node: whether it contains any held triangle.
/// No changes to bounds, children, triangle items, or ordinary queries.
pub(crate) struct HeldNearest<'a,F> {
    tree:&'a Bvh,
    model:&'a Model,
    any:Vec<u8>,
    held:F,
}
impl<F:Fn(u32)->bool> HeldNearest<'_,F> {
    pub(crate) fn nearest(&self, p: Vec3, max: f32) -> Option<(f32, u32, Vec3)> {
        let m = self.model;
        let mut best = (max, None);
        let gap = |n: &Node| (p.clamp(n.lo, n.hi) - p).length();
        let mut st = vec![0u32];
        while let Some(i) = st.pop() {
            if self.any[i as usize] == 0 { continue; }
            let n = &self.tree.nodes[i as usize];
            if gap(n) >= best.0 {
                continue;
            }
            if n.n == 0 {
                let (l, r) = (i + 1, n.at);
                if gap(&self.tree.nodes[l as usize]) < gap(&self.tree.nodes[r as usize]) {
                    st.extend([r, l]);
                } else {
                    st.extend([l, r]);
                }
                continue;
            }
            for t in &self.tree.items[n.at as usize..(n.at + n.n) as usize] {
                if !(self.held)(*t) {
                    continue;
                }
                let q = closest(p, tri(m, *t));
                let d = q.distance(p);
                if d < best.0 {
                    best = (d, Some((*t, q)));
                }
            }
        }
        best.1.map(|(t, q)| (best.0, t, q))
    }

}

fn closest(p: Vec3, [a, b, c]: [Vec3; 3]) -> Vec3 {
    let n = (b - a).cross(c - a);
    if n.length_squared() > 1e-24 {
        let q = p - n * ((p - a).dot(n) / n.length_squared());
        let inside = |x: Vec3, y: Vec3| (y - x).cross(q - x).dot(n) >= 0.0;
        if inside(a, b) && inside(b, c) && inside(c, a) {
            return q;
        }
    }
    let on = |x: Vec3, y: Vec3| x + (y - x) * ((p - x).dot(y - x) / (y - x).length_squared().max(1e-24)).clamp(0.0, 1.0);
    [on(a, b), on(b, c), on(c, a)].into_iter().min_by(|x, y| x.distance_squared(p).total_cmp(&y.distance_squared(p))).unwrap_or(a)
}

/// Spread points over a triangle list: corners first, then middles.
pub fn points_on(m: &Model, tris: &[u32], most: usize) -> Vec<(Vec3, u32)> {
    let step = (tris.len() * 4 / most.max(1)).max(1);
    let mut out = Vec::new();
    for t in tris.iter().step_by(step) {
        let p = tri(m, *t);
        out.extend(p.map(|v| (v, *t)));
        out.push(((p[0] + p[1] + p[2]) / 3.0, *t));
    }
    let _ = bary;
    out
}

// Min/max of finite values is independent of grouping unless equal zero values
// have different signed-zero bits (backend/compiler tie behavior). Fall back
// conservatively for mixed zeros anywhere on an axis, even if they would not
// occur at a bound. All inputs used by world bounds are m.pos.
fn bounds_regroup_safe(pos: &[Vec3]) -> bool {
    let mut signs = [0u8;3];
    for p in pos {
        if !p.is_finite() { return false; }
        for (axis,x) in p.to_array().into_iter().enumerate() {
            if x == 0.0 {
                signs[axis] |= if x.is_sign_negative() { 2 } else { 1 };
                if signs[axis] == 3 { return false; }
            }
        }
    }
    true
}

#[cfg(test)]
mod bounds_guard_tests {
    use super::*;
    #[test]
    fn finite_and_zero_sign_cases() {
        assert!(bounds_regroup_safe(&[Vec3::new(-0.0,1.0,3.0),Vec3::new(-0.0,0.0,-4.0)]));
        assert!(bounds_regroup_safe(&[Vec3::new(-0.0,0.0,1.0),Vec3::new(-0.0,0.0,-1.0)]));
        assert!(!bounds_regroup_safe(&[Vec3::new(-0.0,1.0,1.0),Vec3::new(0.0,2.0,2.0)]));
        assert!(!bounds_regroup_safe(&[Vec3::new(1.0,f32::NAN,0.0)]));
        assert!(!bounds_regroup_safe(&[Vec3::new(1.0,0.0,f32::INFINITY)]));
    }
}

// Detached regression: direct stock/candidate builders, not environment switches.
#[cfg(test)]
mod bounds_tree_tests {
    use super::*;
    #[test]
    fn odd_splits_duplicate_centers_signed_zero_and_query_order() {
        for count in [1usize,6,7,12,13,99] {
            for negative_zero in [false,true] {
                let z=if negative_zero {-0.0} else {0.0};
                let mut pos=Vec::new();
                let mut tris=Vec::new();
                for k in 0..count {
                    // Intentional duplicate centroids and boxes; no mixed zero per axis.
                    let x=(k%5) as f32-2.0;
                    let y=(k%3) as f32+1.0;
                    let a=pos.len() as u32;
                    pos.extend([Vec3::new(x,y,z),Vec3::new(x+0.5,y,z),Vec3::new(x,y+0.5,z)]);
                    tris.push([a,a+1,a+2]);
                }
                let m=Model {
                    pos, tris, nrm:vec![], uv:vec![], weld:vec![], tri_n:vec![], tri_piece:vec![],
                    parts:vec![], pieces:vec![], mats:vec![], texs:vec![], edges:vec![], groups:vec![],
                    lo:Vec3::ZERO,hi:Vec3::ONE,size:1.0,notes:vec![],fine_print:vec![],
                };
                assert!(bounds_regroup_safe(&m.pos));
                let mid:Vec<Vec3>=m.tris.iter().map(|t| t.iter().map(|v|m.pos[*v as usize]).sum::<Vec3>()/3.0).collect();
                let mut old=Bvh{nodes:vec![],items:(0..count as u32).collect()};
                let mut new=Bvh{nodes:vec![],items:(0..count as u32).collect()};
                old.split(&m,&mid,0,count);
                new.split_bottom_up(&m,&mid,0,count);
                assert_eq!(old.items,new.items);
                assert_eq!(old.nodes.len(),new.nodes.len());
                for (a,b) in old.nodes.iter().zip(&new.nodes) {
                    assert_eq!((a.lo.to_array().map(f32::to_bits),a.hi.to_array().map(f32::to_bits),a.at,a.n),
                               (b.lo.to_array().map(f32::to_bits),b.hi.to_array().map(f32::to_bits),b.at,b.n));
                }
                for q in [Vec3::new(-1.75,1.25,0.2),Vec3::new(0.5,3.25,1.0),Vec3::new(100.0,100.0,2.0)] {
                    let collect=|b:&Bvh| {let mut v=Vec::new();b.touching(&m,q-Vec3::ONE,q+Vec3::ONE,|t|v.push(t));v};
                    assert_eq!(collect(&old),collect(&new));
                    let near=|b:&Bvh| b.nearest(&m,q,200.0,|t|t%3!=1).map(|(d,t,p)|(d.to_bits(),t,p.to_array().map(f32::to_bits)));
                    assert_eq!(near(&old),near(&new));
                    let ray=|b:&Bvh| b.ray(&m,q,Vec3::NEG_Z,200.0,|t|t%3!=1).map(|(d,t)|(d.to_bits(),t));
                    assert_eq!(ray(&old),ray(&new));
                }
            }
        }
    }
}

#[cfg(test)]
mod held_nearest_tests {
    use super::*;
    use crate::scene::{Piece,NONE};
    fn fixture(z:f32)->Model {
        let lo=Vec3::new(0.0,0.0,z);
        let hi=Vec3::new(1.0,1.0,z);
        let mut pieces=Vec::new();
        for i in 0..2u32 {
            pieces.push(Piece{part:0,mat:0,lo,hi,tris:vec![i],area:0.5,edge_closed:false,winding_conflicts:0,winding_witness:NONE});
        }
        Model{pos:vec![lo,Vec3::new(1.0,0.0,z),Vec3::new(0.0,1.0,z)],tris:vec![[0,1,2],[0,1,2]],nrm:vec![],uv:vec![],weld:vec![],
              tri_n:vec![Vec3::Z;2],tri_piece:vec![0,1],parts:vec![],pieces,mats:vec![],texs:vec![],edges:vec![],groups:vec![],
              lo,hi,size:1.0,notes:vec![],fine_print:vec![]}
    }
    fn node(m:&Model,at:u32,n:u32)->Node {Node{lo:m.lo,hi:m.hi,at,n}}
    fn bits(x:Option<(f32,u32,Vec3)>)->Option<(u32,u32,[u32;3])> {
        x.map(|(d,t,p)|(d.to_bits(),t,p.to_array().map(f32::to_bits)))
    }
    #[test]
    fn held_nearest_sparse_empty_tie_and_strict_max() {
        for z in [0.0,-0.0] {
            let m=fixture(z);
            let b=Bvh{nodes:vec![node(&m,2,0),node(&m,0,1),node(&m,1,1)],items:vec![0,1]};
            let q=Vec3::new(0.25,0.25,1.0);
            assert_eq!(b.nearest(&m,q,2.0,|_|true).unwrap().1,1); // equal gaps: right first
            assert!(b.held_nearest(&m,0,|_|true).is_none());
            assert!(b.held_nearest(&m,2,|_|true).is_none());
            for (allowed,expected) in [(0u32,vec![0,0,0]),(1,vec![1,1,0]),(2,vec![1,0,1]),(3,vec![1,1,1])] {
                let ok=|t:u32|allowed&(1<<m.tri_piece[t as usize])!=0;
                let h=b.held_nearest(&m,64,ok).unwrap();
                assert_eq!(h.any,expected);
                for sample in [q,Vec3::new(0.0,-0.0,z),Vec3::new(-0.0,0.0,z),Vec3::new(100.0,100.0,2.0)] {
                    for max in [0.0,1.0,2.0,200.0] {
                        assert_eq!(bits(b.nearest(&m,sample,max,ok)),bits(h.nearest(sample,max)));
                    }
                }
            }
            let single=Bvh{nodes:vec![node(&m,0,2)],items:vec![1,0]};
            let h=single.held_nearest(&m,64,|_|true).unwrap();
            assert_eq!(h.nearest(q,2.0).unwrap().1,1); // same leaf: item order
            assert!(h.nearest(q,1.0).is_none());
            let empty=Bvh{nodes:vec![],items:vec![]};
            assert!(empty.held_nearest(&m,64,|_|true).is_none());
        }
    }
}
