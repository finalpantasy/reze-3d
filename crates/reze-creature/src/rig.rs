//! Bones from points.

use glam::DVec3;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclKind {
    Chain,
    Bone,
    Leg,
}

/// One line of a `skeleton` block.
#[derive(Clone, Debug)]
pub struct Decl {
    pub kind: DeclKind,
    /// Also make the mirrored one, across x.
    pub both: bool,
    pub name: String,
    /// Bones to divide a chain into.
    pub count: Option<usize>,
    pub on: Option<String>,
    pub points: Vec<DVec3>,
}

#[derive(Clone, Debug)]
pub struct Bone {
    pub name: String,
    pub parent: Option<usize>,
    pub head: DVec3,
    pub tail: DVec3,
}

/// A helper joint that turns half as far as `child`, so the skin keeps its thickness at a bend.
#[derive(Clone, Copy, Debug)]
pub struct Bend {
    pub joint: usize,
    pub parent: usize,
    pub child: usize,
}

#[derive(Clone, Debug)]
pub struct Leg {
    /// The name in the script, without a side.
    pub pair: String,
    /// 1 left, -1 right, 0 neither.
    pub side: i8,
    pub upper: usize,
    pub lower: usize,
    pub foot: Option<usize>,
    pub toes: Option<usize>,
    /// The end of the lower bone, and the point that stands on the ground.
    pub ankle: DVec3,
    pub contact: DVec3,
}
impl Leg {
    /// Hip to ankle along the bones.
    pub fn long(&self, rig: &Rig) -> f64 {
        [self.upper, self.lower].iter().map(|b| rig.bones[*b].head.distance(rig.bones[*b].tail)).sum()
    }
    pub fn bones(&self) -> impl Iterator<Item = usize> + '_ {
        [Some(self.upper), Some(self.lower), self.foot, self.toes].into_iter().flatten()
    }
}

#[derive(Clone, Debug)]
pub struct Rig {
    pub name: String,
    /// Bone 0 is `root`, which has no length. A parent always comes before its children.
    pub bones: Vec<Bone>,
    /// Script names, with and without side, to bones.
    pub groups: BTreeMap<String, Vec<usize>>,
    pub legs: Vec<Leg>,
    pub bends: Vec<Bend>,
}

fn segment_distance(p: DVec3, a: DVec3, b: DVec3) -> f64 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_squared().max(1e-18)).clamp(0.0, 1.0);
    p.distance(a + ab * t)
}

/// Points at equal distances along a path.
fn divide(points: &[DVec3], n: usize) -> Vec<DVec3> {
    let mut far = vec![0.0];
    for w in points.windows(2) {
        far.push(far[far.len() - 1] + w[0].distance(w[1]));
    }
    let total = far[far.len() - 1];
    (0..=n)
        .map(|k| {
            let want = total * k as f64 / n as f64;
            let i = far.partition_point(|f| *f < want).clamp(1, points.len() - 1);
            let t = (want - far[i - 1]) / (far[i] - far[i - 1]).max(1e-18);
            points[i - 1].lerp(points[i], t.clamp(0.0, 1.0))
        })
        .collect()
}

impl Rig {
    pub fn build(name: &str, decls: &[Decl]) -> Result<Rig, String> {
        let first = decls
            .first()
            .and_then(|d| d.points.first())
            .ok_or(format!("skeleton '{name}' has no bones; add a line such as chain spine 6 = [..] [..]"))?;
        let mut rig = Rig {
            name: name.into(),
            bones: vec![Bone {
                name: "root".into(),
                parent: None,
                head: *first,
                tail: *first,
            }],
            groups: BTreeMap::new(),
            legs: Vec::new(),
            bends: Vec::new(),
        };
        for d in decls {
            if !d.both {
                rig.add(d, 0, &d.points)?;
                continue;
            }
            let x: f64 = d.points.iter().map(|p| p.x).sum();
            if x.abs() < 1e-9 {
                return Err(format!(
                    "'{}' is on the middle plane x = 0, so it has no mirrored side; give it an x or leave out 'both'",
                    d.name
                ));
            }
            let flip: Vec<DVec3> = d.points.iter().map(|p| DVec3::new(-p.x, p.y, p.z)).collect();
            let (left, right) = if x > 0.0 { (&d.points, &flip) } else { (&flip, &d.points) };
            rig.add(d, 1, left)?;
            rig.add(d, -1, right)?;
        }
        if rig.bones.len() > 1000 {
            return Err(format!("skeleton '{name}' has {} bones; the limit is 1000", rig.bones.len()));
        }
        Ok(rig)
    }

    fn parent_for(&self, d: &Decl, side: &str, at: DVec3) -> Result<usize, String> {
        let Some(on) = &d.on else { return Ok(0) };
        let sided = format!("{on}{side}");
        for n in [&sided, on] {
            if let Some(i) = self.bones.iter().position(|b| b.name == *n) {
                return Ok(i);
            }
            if let Some(g) = self.groups.get(n) {
                let far = |i: &usize| segment_distance(at, self.bones[*i].head, self.bones[*i].tail);
                // the later one wins a tie, so a chain goes on from the end of the last
                return Ok(*g.iter().rev().min_by(|a, b| far(a).total_cmp(&far(b))).unwrap());
            }
        }
        let have: Vec<&str> = self.groups.keys().map(String::as_str).collect();
        Err(format!(
            "'{}' sits on '{on}', which has to come first (so far: {})",
            d.name,
            if have.is_empty() { "nothing".into() } else { have.join(", ") }
        ))
    }

    fn add(&mut self, d: &Decl, side: i8, points: &[DVec3]) -> Result<(), String> {
        let end = match side {
            1 => "_l",
            -1 => "_r",
            _ => "",
        };
        let name = &d.name;
        let n = points.len();
        match d.kind {
            DeclKind::Bone if n != 2 => {
                return Err(format!("bone '{name}' needs 2 points, its start and its end, got {n}"))
            }
            DeclKind::Leg if !(3..=5).contains(&n) => {
                return Err(format!(
                    "leg '{name}' needs 3 to 5 points: hip, knee, ankle, ball of the foot, toe tip; got {n}"
                ))
            }
            _ if n < 2 => return Err(format!("chain '{name}' needs 2 or more points, got {n}")),
            _ => {}
        }
        if let Some(i) = points.windows(2).position(|w| w[0].distance(w[1]) < 1e-5) {
            return Err(format!("'{name}': points {} and {} are the same", i + 1, i + 2));
        }
        let divided;
        let points = match d.count {
            Some(0) => return Err(format!("chain '{name}' needs at least 1 bone")),
            Some(c) => {
                divided = divide(points, c.min(1000));
                &divided[..]
            }
            None => points,
        };
        let base = self.parent_for(d, end, points[0])?;
        let mut made = Vec::new();
        for (i, w) in points.windows(2).enumerate() {
            let bone = match d.kind {
                DeclKind::Bone => format!("{name}{end}"),
                DeclKind::Chain => format!("{name}_{}{end}", i + 1),
                DeclKind::Leg => format!("{name}_{}{end}", ["upper", "lower", "foot", "toes"][i]),
            };
            if self.bones.iter().any(|b| b.name == bone) {
                return Err(match bone.as_str() {
                    "root" => "the bone 'root' is made for you; use another name".into(),
                    _ => format!("there is already a bone called '{bone}'"),
                });
            }
            made.push(self.bones.len());
            self.bones.push(Bone {
                name: bone,
                parent: Some(if i == 0 { base } else { self.bones.len() - 1 }),
                head: w[0],
                tail: w[1],
            });
        }
        if d.kind == DeclKind::Leg {
            let (a, b) = (points[1] - points[0], points[2] - points[1]);
            if a.cross(b).length() < 0.02 * a.length() * b.length() {
                return Err(format!(
                    "leg '{name}' is drawn straight, so it is not clear which way the knee bends; move the knee a little that way"
                ));
            }
            self.legs.push(Leg {
                pair: name.clone(),
                side,
                upper: made[0],
                lower: made[1],
                foot: made.get(2).copied(),
                toes: made.get(3).copied(),
                ankle: points[2],
                contact: points[(points.len() - 1).min(3)],
            });
            // hip, knee and ankle
            for k in 0..made.len().min(3) {
                let parent = if k == 0 { base } else { made[k - 1] };
                if parent == 0 {
                    continue; // the root has no skin
                }
                let joint = self.bones.len();
                let child = &self.bones[made[k]];
                let bone = Bone {
                    name: format!("{}_bend", child.name),
                    parent: Some(parent),
                    head: child.head,
                    tail: child.head,
                };
                self.bones.push(bone);
                self.bends.push(Bend {
                    joint,
                    parent,
                    child: made[k],
                });
            }
        }
        self.groups.entry(name.clone()).or_default().extend(&made);
        if side != 0 {
            self.groups.insert(format!("{name}{end}"), made);
        }
        Ok(())
    }

    /// The bones a motion names: a line of the skeleton, one side of it, or one bone.
    pub fn find(&self, name: &str) -> Result<Vec<usize>, String> {
        if let Some(g) = self.groups.get(name) {
            return Ok(g.clone());
        }
        if let Some(i) = self.bones.iter().position(|b| b.name == name) {
            return Ok(vec![i]);
        }
        // one bone of a pair, both sides: hind_foot
        let side = |s: &str| self.bones.iter().position(|b| b.name.strip_suffix(s) == Some(name));
        if let (Some(l), Some(r)) = (side("_l"), side("_r")) {
            return Ok(vec![l, r]);
        }
        let have: Vec<&str> = self.groups.keys().map(String::as_str).collect();
        Err(format!("skeleton '{}' has no '{name}' (it has {})", self.name, have.join(", ")))
    }

    /// Where the hold of a bone on the skin ends. A foot lets go above its ball, so the whole
    /// sole belongs to the toes and stays flat while the heel comes up.
    pub fn skin_end(&self, bone: usize) -> DVec3 {
        let b = &self.bones[bone];
        let foot = self.legs.iter().any(|l| l.foot == Some(bone) && l.toes.is_some());
        b.head.lerp(b.tail, if foot { 0.7 } else { 1.0 })
    }

    /// Bones that carry skin: all with a length.
    pub fn solid(&self) -> impl Iterator<Item = (usize, &Bone)> {
        self.bones.iter().enumerate().filter(|(_, b)| b.head != b.tail)
    }
}
