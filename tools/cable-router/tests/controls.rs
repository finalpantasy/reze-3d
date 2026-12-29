use cable_router::{geometry::*,route::*,search::*};
use glam::DVec3 as V;

fn block(lo:[f64;3],hi:[f64;3])->Part {
    let v=|i:usize|V::from([0,1,2].map(|j|if i&(1<<j)==0 {lo[j]} else {hi[j]}));
    let mut faces=vec![];
    for [a,b,c,d] in [[0,4,6,2],[1,3,7,5],[0,1,5,4],[2,6,7,3],[0,2,3,1],[4,5,7,6]] {
        faces.push([v(a),v(b),v(c)]);
        faces.push([v(a),v(c),v(d)]);
    }
    Part{name:"block".into(),faces}
}
fn cable()->Cable {
    serde_json::from_str(r##"{"name":"test","color":"#ef8422","radius":2,"bend":10,"clearance":1,
      "start":{"at":[-90,0,0],"out":[1,0,0],"lead":8},
      "end":{"at":[90,0,0],"out":[-1,0,0],"lead":8}}"##).unwrap()
}

fn run(mut c:Cable,parts:&[Part])->anyhow::Result<Route>{
    c.validate(parts)?;
    World{parts,placed:vec![]}.solve(&c,None)
}
#[test]
fn distances(){
    let t=[V::ZERO,V::X*10.,V::Y*10.];
    assert_eq!(gap(V::ONE,V::ONE-2.*V::Z,t),0.);
    assert_eq!(gap(V::ONE,V::ONE+V::Z,t),1.);
    assert_eq!(triangles(t,t.map(|p|p+V::Z*3.)),3.);
    assert_eq!(triangles(t,[V::ONE,V::ONE-2.*V::Z,V::ONE+V::X]),0.);
    assert_eq!(segments(V::X,-V::X,V::Y,-V::Y),0.);
    let cube=block([-5.;3],[5.;3]);
    assert!(inside(V::ZERO,&cube.faces));
    assert!(!inside(V::X*6.,&cube.faces));
}

#[test]
fn measured_gap_series(){
    // Analytic slot: diameter 4 plus two clearances of 1 requires >6 mm.
    for width in [4.,5.,5.99,6.02,6.1,7.,8.,9.,10.] {
        let h=width/2.;
        let parts=[block([-30.,h,-20.],[30.,50.,20.]),block([-30.,-50.,-20.],[30.,-h,20.])];
        let mut c=cable(); c.max_bends=Some(0);
        let r=run(c,&parts);
        assert_eq!(r.is_ok(),width>6.,"slot {width}: {r:?}");
        if let Ok(r)=r {assert_eq!(r.length,180.)}
    }
}
#[test]
fn baffle_and_alternatives(){
    let parts=[block([-44.,-60.,-30.],[-34.,10.,30.]),block([34.,-10.,-30.],[44.,60.,30.])];
    let mut c=cable();
    c.limits=Some([V::new(-100.,-37.,-5.),V::new(100.,37.,5.)]);
    let r=run(c.clone(),&parts).unwrap();
    assert!(r.bends>=6);
    assert_eq!(r.controls,run(c.clone(),&parts).unwrap().controls);
    c.max_bends=Some(4);
    assert!(run(c,&parts).is_err());
    let cube=block([-15.;3],[15.;3]);
    for s in [-1.,1.] {
        let mut c=cable();
        c.limits=Some([V::new(-100.,if s>0. {-3.}else{-40.},-3.),V::new(100.,if s>0. {40.}else{3.},3.)]);
        let r=run(c,std::slice::from_ref(&cube)).unwrap();
        assert!(r.spine.iter().any(|v|v.y*s>18.));
    }
}
#[test]
fn connector_and_blocked_exit(){
    let mut c=cable();
    let mut socket=block([-98.,-8.,-8.],[-90.,8.,8.]);socket.name="plug".into();
    assert!(run(c.clone(),std::slice::from_ref(&socket)).is_err());
    c.start.seat=Some("plug".into());
    assert!(run(c.clone(),std::slice::from_ref(&socket)).is_ok());
    let err=run(c.clone(),&[socket,block([-85.,-10.,-10.],[-84.,10.,10.])]).unwrap_err();
    assert!(err.to_string().contains("margin"));
    c.start.seat=None;
    assert!(run(c,&[block([-200.;3],[200.;3])]).is_err());
}
#[test]
fn service_return(){
    for separation in [21.,30.,60.,80.] {
        let mut c=cable();
        c.end.at=c.start.at+V::Y*separation;
        c.end.out=V::X;
        let r=run(c,&[]).unwrap();
        assert_eq!(r.bends,2);
        assert_eq!(r.min_radius,Some(10.));
        assert!((r.length-(41.+separation-40.+10.*std::f64::consts::PI)).abs()<1e-6);
    }
}
#[test]
fn bend_must_fit_and_must_clear(){
    let mut c=cable();
    c.start.at=V::ZERO;c.end.at=V::new(19.,30.,0.);c.end.out=-V::Y;
    assert!(c.smooth(&[V::ZERO,V::X*19.,c.end.at]).is_none());
    c.end.at.x=30.;
    let r=c.smooth(&[V::ZERO,V::X*30.,c.end.at]).unwrap();
    let parts=[block([25.,4.,-1.],[26.,5.,1.])];
    let world=World{parts:&parts,placed:vec![]};
    assert!(world.worst(&c,&r.controls).margin>0.);
    assert!(world.worst(&c,&r.spine).margin<0.);
}
#[test]
fn seeded_moves(){
    let parts=[block([-12.;3],[12.;3])];
    let mut seed=182_u32;
    for _ in 0..24 {
        seed=seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let mut c=cable();
        c.end.at.x+=f64::from(seed%50);
        let r=run(c.clone(),&parts).unwrap();
        assert_eq!(r.spine.last(),Some(&c.end.at));
        // Independent dense point to analytic box check.
        for w in r.spine.windows(2){
            for i in 0..=80 {
                let v=w[0].lerp(w[1],i as f64/80.);
                assert!((v.abs()-12.).max(V::ZERO).length()>=3.);
            }
        }
    }
}
