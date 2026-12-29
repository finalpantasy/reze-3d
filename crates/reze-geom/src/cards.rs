//! Deterministic, area-weighted open ribbons rooted on an input surface.
use glam::{DVec3, Vec3};
use reze_ops::GeomOp;
use reze_types::{MeshData, RezeError, RezeResult};

pub const MAX_CARDS: usize = 200_000;

/// Cards are intentionally open even if their origin-dependent signed volume is positive.
pub fn contains_cards(op: &GeomOp) -> bool {
    match op {
        GeomOp::SurfaceCards { .. } => true,
        GeomOp::LinearArray { inner, .. }
        | GeomOp::PolarArray { inner, .. }
        | GeomOp::Mirror { inner, .. }
        | GeomOp::Transform { inner, .. }
        | GeomOp::Twist { inner, .. }
        | GeomOp::Taper { inner, .. }
        | GeomOp::Bend { inner, .. }
        | GeomOp::Warp { inner, .. }
        | GeomOp::FormulaWarp { inner, .. }
        | GeomOp::CreaseNormals { inner, .. }
        | GeomOp::ProjectUv { inner, .. }
        | GeomOp::UnwrapUv { inner, .. }
        | GeomOp::Bevel { inner, .. }
        | GeomOp::Subdiv { inner, .. }
        | GeomOp::WeightedNormals { inner, .. } => contains_cards(inner),
        GeomOp::Merge { ops } => ops.iter().any(contains_cards),
        GeomOp::Boolean { lhs, rhs, .. } => contains_cards(lhs) || contains_cards(rhs),
        GeomOp::Modify { inner, with } => contains_cards(inner) || with.other().is_some_and(contains_cards),
        _ => false,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CardOptions {
    /// Cards per square metre of source surface.
    pub density: f64,
    pub length: f64,
    pub width: f64,
    /// Maximum sideways displacement at the tip, in units of length (0..=1).
    pub spread: f64,
    pub seed: u64,
    /// Atlas cells per side (1, 2 or 4).
    pub tiles: u32,
}

pub fn validate_options(o: CardOptions) -> RezeResult<()> {
    if ![o.density, o.length, o.width].iter().all(|v| v.is_finite() && *v > 0.) {
        return Err(RezeError::invalid("surface_cards density, length and width must be finite and positive"));
    }
    if !o.spread.is_finite() || !(0.0..=1.0).contains(&o.spread) {
        return Err(RezeError::invalid("surface_cards spread must be in 0..=1"));
    }
    if ![1, 2, 4].contains(&o.tiles) {
        return Err(RezeError::invalid("surface_cards tiles must be 1, 2 or 4"));
    }
    Ok(())
}

// SplitMix64: independent of global randomness and parallel scheduling.
fn next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e3779b97f4a7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
    z ^ (z >> 31)
}
fn unit(s: &mut u64) -> f64 {
    (next(s) >> 11) as f64 / 9007199254740992.0
}
fn point(p: [f32; 3]) -> DVec3 {
    DVec3::from_array(p.map(f64::from))
}

/// Only creates the cards; the caller retains and renders the source separately.
/// Triangle winding determines outward direction. Roots are barycentric points of
/// real source triangles, not samples on a bounding box or projected sphere.
pub fn scatter_cards(source: &MeshData, o: CardOptions) -> RezeResult<MeshData> {
    source.refuse_uv1("surface_cards replacement geometry")?;
    validate_options(o)?;
    let mut area = 0.0;
    // Keep the original index order to make sampling reproducible.
    let mut cumulative = Vec::<(f64, [u32; 3])>::new();
    for &tri in &source.indices {
        let mut p = [DVec3::ZERO; 3];
        for i in 0..3 {
            p[i] = point(*source.positions.get(tri[i] as usize)
                .ok_or_else(|| RezeError::geom("surface_cards source index out of bounds"))?);
            if !p[i].is_finite() {
                return Err(RezeError::geom("surface_cards source has a non-finite position"));
            }
        }
        let a = (p[1]-p[0]).cross(p[2]-p[0]).length()*0.5;
        if a > 0.0 {
            area += a;
            cumulative.push((area, tri));
        }
    }
    if !area.is_finite() || area <= 0.0 {
        return Err(RezeError::geom("surface_cards requires a source with positive triangle area"));
    }
    let count = (area * o.density).round().max(1.0);
    if !count.is_finite() || count > MAX_CARDS as f64 {
        return Err(RezeError::invalid("surface_cards exceeds the 200000-card cap; lower density or split the surface"));
    }
    let count = count as usize;
    let mut mesh = MeshData {
        positions: Vec::with_capacity(7*count),
        uvs: Vec::with_capacity(7*count),
        normals: Vec::with_capacity(7*count),
        indices: Vec::with_capacity(5*count),
        mat_slots: vec![0;5*count],
        ..Default::default()
    };
    let mut seed = o.seed;
    let tiles = f64::from(o.tiles);
    for _ in 0..count {
        let sample = unit(&mut seed)*area;
        let i = cumulative.partition_point(|(a,_)| *a <= sample).min(cumulative.len()-1);
        let [a,b,c] = cumulative[i].1.map(|i| point(source.positions[i as usize]));
        // sqrt makes the sample uniform over triangle area, not triangle edges.
        let t = unit(&mut seed).sqrt();
        let k = unit(&mut seed);
        let root = a*(1.-t) + b*(t*(1.-k)) + c*(t*k);
        let n = (b-a).cross(c-a).normalize();
        let reference = if n.x.abs() < 0.9 {DVec3::X} else {DVec3::Y};
        let u = n.cross(reference).normalize();
        let v = n.cross(u);
        let theta = unit(&mut seed) * std::f64::consts::TAU;
        let (s,c) = theta.sin_cos();
        let bend = u*c + v*s;
        let side = n.cross(bend);
        let lean = o.spread * (0.5+0.5*unit(&mut seed));
        let cell = (next(&mut seed) % u64::from(o.tiles*o.tiles)) as u32;
        let col = f64::from(cell % o.tiles);
        let row = f64::from(cell / o.tiles);
        // glTF V points down. Atlas root/tip occupy the central 76% vertically.
        let uv = |x:f64,y:f64| [((col+x)/tiles) as f32,((row+y)/tiles) as f32];
        let base = mesh.positions.len() as u32;
        mesh.positions.push(root.as_vec3().to_array());
        mesh.uvs.push(uv(0.5,0.88));
        for (h,w) in [(1./3.,1.),(2./3.,0.80),(1.,0.18)] {
            let center = root + n*(o.length*h) + bend*(o.length*lean*h*h);
            for (sign,x) in [(-1.,0.),(1.,1.)] {
                mesh.positions.push((center+side*(sign*o.width*w*0.5)).as_vec3().to_array());
                mesh.uvs.push(uv(x,0.88-0.76*h));
            }
        }
        let tris = [[0,1,2],[1,3,2],[2,3,4],[3,5,4],[4,5,6]];
        let mut normal_sum = [DVec3::ZERO;7];
        for tri in tris {
            // Check actual f32 geometry: very small cards on huge coordinates may
            // collapse after conversion, even when the f64 construction is fine.
            let [p,q,r] = tri.map(|i| point(mesh.positions[base as usize+i as usize]));
            let cross = (q-p).cross(r-p);
            if !cross.is_finite() || cross.length_squared() <= 0.0 {
                return Err(RezeError::geom("surface_cards triangle collapsed or overflowed; adjust dimensions or source origin"));
            }
            mesh.indices.push(tri.map(|i|base+i));
            for i in tri {normal_sum[i as usize]+=cross;}
        }
        for n in normal_sum {
            let normal: Vec3 = n.normalize().as_vec3();
            if !normal.is_finite() {
                return Err(RezeError::geom("surface_cards produced an invalid normal"));
            }
            mesh.normals.push(normal.to_array());
        }
    }
    mesh.validate()?;
    Ok(mesh)
}

/// A reusable rooted centerline guide for card export now and a strand consumer
/// later. Source triangle and barycentrics are retained for future binding; no
/// skinning, physics or strand rendering is performed here.
#[derive(Debug, Clone, PartialEq)]
pub struct GroomGuide {
    pub source_triangle: [u32; 3],
    pub barycentric: [f64; 3],
    pub root: DVec3,
    pub tip: DVec3,
    pub geometric_normal: DVec3,
    pub tangent: DVec3,
    pub side: DVec3,
    pub width: f64,
    pub atlas_cell: u32,
}

use reze_ops::geom_op::{GroomTopology, SurfaceGroom};

pub fn validate_groom(g: SurfaceGroom) -> RezeResult<()> {
    let f = DVec3::from_array(g.flow);
    if !f.is_finite() || f.abs().max_element() < 1e-12 {
        return Err(RezeError::invalid("surface_cards groom flow must be a finite nonzero direction"));
    }
    if !g.lay.is_finite() || !(0.0..=0.98).contains(&g.lay) {
        return Err(RezeError::invalid("surface_cards groom lay must be in 0..=0.98"));
    }
    Ok(())
}

fn projected_flow(flow: DVec3, normal: DVec3) -> DVec3 {
    let p = flow - normal * flow.dot(normal);
    if p.length_squared() > 1e-12 {
        p.normalize()
    } else {
        // Flow parallel to surface normal (e.g. pole of a sphere). Stable
        // fallback from the least aligned basis, no random singularities.
        let a = normal.abs();
        let axis = if a.x <= a.y && a.x <= a.z { DVec3::X }
                   else if a.y <= a.z { DVec3::Y } else { DVec3::Z };
        normal.cross(axis).normalize()
    }
}

fn yaw_tangent(flow: DVec3, n: DVec3, angle: f64) -> DVec3 {
    let f = projected_flow(flow, n);
    let (sin, cos) = angle.sin_cos();
    (f * cos + n.cross(f) * sin).normalize()
}

/// Same area-weighted, deterministic root rule as the original cards, with a
/// separate opt-in random stream for directional guides. Both topology choices
/// consume the *identical* guide stream; switching topology changes triangles,
/// never seed distribution. Physical guide length and card width are at most
/// the user-specified dimensions. Tangent flow is evaluated in the already
/// evaluated source recipe coordinate system, not later scene-node space.
pub fn scatter_groom_guides(source: &MeshData, o: CardOptions, g: SurfaceGroom) -> RezeResult<Vec<GroomGuide>> {
    validate_options(o)?;
    validate_groom(g)?;
    let flow = DVec3::from_array(g.flow);
    let flow = (flow / flow.abs().max_element()).normalize();
    let mut area = 0.0;
    let mut cumulative = Vec::<(f64, [u32;3])>::new();
    for &tri in &source.indices {
        let mut p = [DVec3::ZERO;3];
        for i in 0..3 {
            p[i] = point(*source.positions.get(tri[i] as usize)
                .ok_or_else(||RezeError::geom("surface_cards groom source index out of bounds"))?);
            if !p[i].is_finite() { return Err(RezeError::geom("surface_cards groom non-finite source position")); }
        }
        let a = (p[1]-p[0]).cross(p[2]-p[0]).length()*0.5;
        if a > 0.0 { area += a; cumulative.push((area,tri)); }
    }
    if !area.is_finite() || area<=0.0 {
        return Err(RezeError::geom("surface_cards groom requires positive source triangle area"));
    }
    let count=(area*o.density).round().max(1.0);
    if !count.is_finite() || count>MAX_CARDS as f64 {
        return Err(RezeError::invalid("surface_cards exceeds the 200000-card cap; lower density or split the surface"));
    }
    let mut guides=Vec::with_capacity(count as usize);
    let mut seed=o.seed;
    let rise=(1.0-g.lay*g.lay).sqrt();
    for _ in 0..count as usize {
        let sample=unit(&mut seed)*area;
        let i=cumulative.partition_point(|(a,_)|*a<=sample).min(cumulative.len()-1);
        let tri=cumulative[i].1;
        let [a,b,c]=tri.map(|j|point(source.positions[j as usize]));
        let t=unit(&mut seed).sqrt();
        let k=unit(&mut seed);
        let weights=[1.-t,t*(1.-k),t*k];
        let root=a*weights[0]+b*weights[1]+c*weights[2];
        let face=(b-a).cross(c-a).normalize();
        // Smooth normal is only a directional hint; actual attachment is the
        // geometric triangle. Bad/contradictory vertex normals fall back to it.
        let mut n=face;
        if source.normals.len()==source.positions.len() {
            let [na,nb,nc]=tri.map(|j|point(source.normals[j as usize]));
            let cand=na*weights[0]+nb*weights[1]+nc*weights[2];
            if cand.is_finite() && cand.length_squared()>1e-12 {
                let cand=cand.normalize();
                if cand.dot(face)>0.8 { n=cand; }
            }
        }
        let angle=(2.*unit(&mut seed)-1.)*o.spread*std::f64::consts::FRAC_PI_4;
        let mut tangent=yaw_tangent(flow,n,angle);
        let mut delta=tangent*g.lay+n*rise;
        // At a faceted edge smooth normals can tilt a shallow guide inward.
        // Recompute on the actual triangle if outward lift is insufficient.
        if delta.dot(face)<rise*0.25 {
            n=face;
            tangent=yaw_tangent(flow,n,angle);
            delta=tangent*g.lay+n*rise;
        }
        let side=face.cross(tangent).normalize();
        let length=o.length*(0.8+0.2*unit(&mut seed));
        let width=o.width*(0.8+0.2*unit(&mut seed));
        let tip=root+delta*length;
        let cell=(next(&mut seed)%u64::from(o.tiles*o.tiles)) as u32;
        if !root.is_finite() || !tip.is_finite() || !side.is_finite() || !tangent.is_finite() || delta.dot(face)<=0.0 {
            return Err(RezeError::geom("surface_cards groom invalid guide basis"));
        }
        guides.push(GroomGuide {source_triangle:tri,barycentric:weights,root,tip,geometric_normal:face,tangent,side,width,atlas_cell:cell});
    }
    Ok(guides)
}

/// Convert the shared groom centerlines into open 2-triangle quads (default)
/// or 5-triangle tapered ribbons. No tetrahedral flakes or closed surfaces.
pub fn scatter_groom_cards(source: &MeshData, o: CardOptions, g: SurfaceGroom) -> RezeResult<MeshData> {
    source.refuse_uv1("surface_cards replacement geometry")?;
    let guides=scatter_groom_guides(source,o,g)?;
    let (verts,tris) = match g.topology { GroomTopology::Quad=>(4,2),GroomTopology::Ribbon=>(7,5) };
    let mut mesh=MeshData {positions:Vec::with_capacity(verts*guides.len()),uvs:Vec::with_capacity(verts*guides.len()),
        normals:Vec::with_capacity(verts*guides.len()),indices:Vec::with_capacity(tris*guides.len()),
        mat_slots:vec![0;tris*guides.len()],..Default::default()};
    let tiles=f64::from(o.tiles);
    for guide in guides {
        let base=mesh.positions.len() as u32;
        let col=f64::from(guide.atlas_cell%o.tiles);
        let row=f64::from(guide.atlas_cell/o.tiles);
        let uv=|u:f64,v:f64| [((col+u)/tiles)as f32,((row+v)/tiles)as f32];
        let mut push=|center:DVec3,h:f64,w:f64| {
            for (sign,u) in [(-1.,0.),(1.,1.)] {
                mesh.positions.push((center+guide.side*(sign*guide.width*w*0.5)).as_vec3().to_array());
                mesh.uvs.push(uv(u,0.88-0.76*h));
            }
        };
        let faces: &[[u32;3]]=match g.topology {
            GroomTopology::Quad=>{
                push(guide.root,0.,1.);
                push(guide.tip,1.,0.72);
                // Winding faces out of the source surface for laid cards.
                &[[0,2,1],[1,2,3]]
            }
            GroomTopology::Ribbon=>{
                // Root point, three progressively narrower pairs along the
                // very same guide centerline used by the quad/strand path.
                // Barycentric attachment is retained exactly at this root.
                mesh.positions.push(guide.root.as_vec3().to_array());
                mesh.uvs.push(uv(0.5,0.88));
                for (h,w) in [(1./3.,1.),(2./3.,0.8),(1.,0.18)] {
                    for (sign,u) in [(-1.,0.),(1.,1.)] {
                        mesh.positions.push((guide.root.lerp(guide.tip,h)+guide.side*(sign*guide.width*w*0.5)).as_vec3().to_array());
                        mesh.uvs.push(uv(u,0.88-0.76*h));
                    }
                }
                &[[0,1,2],[1,3,2],[2,3,4],[3,5,4],[4,5,6]]
            }
        };
        let mut sum=vec![DVec3::ZERO;verts];
        for &tri in faces {
            let [a,b,c]=tri.map(|i|point(mesh.positions[base as usize+i as usize]));
            let n=(b-a).cross(c-a);
            if !n.is_finite() || n.length_squared()<=0.0 {
                return Err(RezeError::geom("surface_cards groom triangle collapsed or overflowed"));
            }
            mesh.indices.push(tri.map(|i|base+i));
            for i in tri {sum[i as usize]+=n;}
        }
        for n in sum {
            let n=n.normalize().as_vec3();
            if !n.is_finite() {return Err(RezeError::geom("surface_cards groom invalid normal"));}
            mesh.normals.push(n.to_array());
        }
    }
    mesh.validate()?;
    Ok(mesh)
}
