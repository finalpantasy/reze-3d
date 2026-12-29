//! Regression tests for the bounded axial thread phase contract.
use reze_thread::{build_helical_barrel, parse_thread_spec, BarrelConfig, HelixBarrel, ThreadError, ThreadFit, ThreadSpec};
use std::collections::{BTreeMap, BTreeSet};
fn fixtures() -> Vec<(ThreadSpec, BarrelConfig)> {
    let mut out = Vec::new();
    for (name, starts, left, internal) in [
        ("M8",1,false,false), ("M8",4,true,false), ("M8",2,false,true),
        ("M8",3,true,true), ("1/4-20",1,true,true), ("ACME-1/2-10",4,false,true),
    ] {
        let spec = parse_thread_spec(name, starts, left).unwrap();
        let cfg = BarrelConfig {
            y_start_mm: -1.75, y_end_mm: -1.75 + 9.375 * spec.pitch_mm, sides:32,
            fit: if internal { ThreadFit::Internal6H } else { ThreadFit::External6g },
            internal, runout_pitches: 1.25, phase_offset_pitches: 0.0,
        };
        out.push((spec,cfg));
    }
    out
}
fn with_phase(s:&ThreadSpec,cfg:BarrelConfig,phase:f64)->HelixBarrel {
    build_helical_barrel(s,BarrelConfig {phase_offset_pitches:phase,..cfg})
       .unwrap_or_else(|e| panic!("phase {phase:?} returned {e}"))
}
// Count-prefixed, endian-stable F64/u32 words, no struct padding or float equality shortcuts.
fn bits(b:&HelixBarrel)->Vec<u8> {
    let mut o=Vec::new();
    fn count(o:&mut Vec<u8>,n:usize){o.extend_from_slice(&(n as u64).to_le_bytes());}
    count(&mut o,b.positions.len());
    for p in &b.positions {for v in p{o.extend_from_slice(&v.to_bits().to_le_bytes());}}
    count(&mut o,b.uvs.len());
    for p in &b.uvs {for v in p{o.extend_from_slice(&v.to_bits().to_le_bytes());}}
    count(&mut o,b.indices.len());
    for p in &b.indices {for v in p{o.extend_from_slice(&v.to_le_bytes());}}
    for p in [&b.bottom_ring,&b.top_ring] {
        count(&mut o,p.len());
        for v in p{o.extend_from_slice(&v.to_le_bytes());}
    }
    o.extend_from_slice(&b.end_radius_m.to_bits().to_le_bytes());o
}
fn valid_barrel(b:&HelixBarrel,c:BarrelConfig) {
    assert!(b.positions.len()>2*c.sides,"end-ring-only cylinder is not a thread");
    assert_eq!(b.positions.len(),b.uvs.len());
    assert_eq!(b.bottom_ring.len(),c.sides);assert_eq!(b.top_ring.len(),c.sides);
    assert!(b.positions.iter().flatten().chain(b.uvs.iter().flatten()).all(|v|v.is_finite()));
    assert!(b.end_radius_m.is_finite()&&b.end_radius_m>0.);
    for (ring,y) in [(&b.bottom_ring,c.y_start_mm),(&b.top_ring,c.y_end_mm)]{
        for &i in ring{
            let p=b.positions[i as usize];
            assert_eq!(p[1].to_bits(),(y*1e-3).to_bits());
            assert!((p[0].hypot(p[2])-b.end_radius_m).abs()<1e-14);
        }
    }
    // Barrel is intentionally open at its two supplied rings, not watertight as a standalone solid.
    let mut e=BTreeMap::<(u32,u32),(usize,i32)>::new();
    let mut boundary=BTreeSet::new();
    for r in [&b.bottom_ring,&b.top_ring] {for k in 0..r.len(){
        let (a,b)=(r[k],r[(k+1)%r.len()]);boundary.insert((a.min(b),a.max(b)));
    }}
    for tri in &b.indices {
        assert!(tri.iter().all(|&i|(i as usize)<b.positions.len()));
        assert!(tri[0]!=tri[1]&&tri[1]!=tri[2]&&tri[2]!=tri[0]);
        for k in 0..3{
            let (a,b)=(tri[k],tri[(k+1)%3]);
            let v=e.entry((a.min(b),a.max(b))).or_default();
            v.0+=1;v.1+=if a<b{1}else{-1};
        }
    }
    let mut seen=BTreeSet::new();
    for (k,(n,w)) in e {
        if n==1 {assert!(boundary.contains(&k),"unexpected boundary {k:?}");seen.insert(k);}
        else {assert_eq!(n,2,"non-manifold edge {k:?}");assert_eq!(w,0,"inconsistent winding {k:?}");}
    }
    assert_eq!(seen,boundary);
}
#[test]
fn phase_nonfinite_is_named_refusal() {
    for (s,c) in fixtures() {for phase in [f64::NAN,f64::INFINITY,f64::NEG_INFINITY]{
        let e=build_helical_barrel(&s,BarrelConfig{phase_offset_pitches:phase,..c}).err();
        assert!(matches!(e,Some(ThreadError::InvalidParam(ref v)) if v.contains("phase") && v.contains("finite")),
          "expected named InvalidParam for phase {phase:?}, got {e:?}");
    }}
}
#[test]
fn phase_wrap_preserves_exact_barrel_and_rings() {
    let h=2f64.powi(40);
    let up=f64::from_bits(1.0f64.to_bits()+1);
    let prev=f64::from_bits(1.0f64.to_bits()-1);
    let below_neg_one=f64::from_bits((-1.0f64).to_bits()+1);
    let above_neg_one=f64::from_bits((-1.0f64).to_bits()-1);
    let pairs=[
        (0.,-0.),(0.,1.),(0.,-1.),(0.,1e100),(0.,-1e100),(0.,f64::MAX),(0.,-f64::MAX),
        (0.25,1.25),(0.25,-0.75),(0.25,h+0.25),(0.25,-h+0.25),
        (0.875,-0.125),(0.875,h+0.875),(0.875,-h+0.875),
        (up-1.,up),(1.-f64::EPSILON,below_neg_one),
        (1.-prev,above_neg_one),
        // Negative subnormal wraps to a floating 1.0; zero is the equivalent seam.
        (0.,-f64::from_bits(1)),
    ];
    for (s,c) in fixtures(){for (canonical,raw) in pairs {
        let a=with_phase(&s,c,canonical);let b=with_phase(&s,c,raw);
        valid_barrel(&a,c);valid_barrel(&b,c);
        assert!(bits(&a)==bits(&b),"phase equiv mismatch: {} starts={} LH={} internal={} {canonical:?}/{raw:?}",s.designation,s.starts,s.left_hand,c.internal);
    }}
}
#[test]
#[ignore = "run once with baseline write env on exact pre-fix source, then compare env under identical toolchain"]
fn canonical_snapshot() {
    let mut out=Vec::new();
    // Canonical phases besides 0 are included to catch unintended rounding or arithmetic reordering.
    for (s,c) in fixtures() {
        for phase in [0.,-0.,0.25,0.875,f64::from_bits(1),f64::from_bits(1.0f64.to_bits()-1)] {
            let b=with_phase(&s,c,phase);
            let bytes=bits(&b);
            out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
            out.extend_from_slice(&bytes);
        }
    }
    let write=std::env::var_os("REZE_PHASE_CAPTURE_BASELINE");
    let compare=std::env::var_os("REZE_PHASE_COMPARE_BASELINE");
    match (write,compare) {
        (Some(p),None)=> {
            assert!(!std::path::Path::new(&p).exists(),"never overwrite known RED artifact");
            std::fs::write(p,out).unwrap();
        }
        (None,Some(p))=>assert!(std::fs::read(p).unwrap()==out,"canonical phase mesh bitstream changed"),
        _=>panic!("specify exactly one capture/compare path"),
    }
}
