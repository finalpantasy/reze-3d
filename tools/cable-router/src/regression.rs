use super::{geometry::*,route::*,search::*,V};
fn sample(name:&str,z:f64)->Cable {
    let port=|s:f64|Port{at:V::new(100.*s,0.,z),out:-s*V::X,lead:8.,seat:None};
    Cable{name:name.into(),color:"#fe6713".into(),radius:2.,bend:9.,clearance:1.,
        start:port(-1.),end:port(1.),guides:vec![],limits:None,max_bends:None,max_length:None}
}
#[test]
fn previous_is_a_hint_not_authority(){
    let c=sample("a",0.);
    let free=World{parts:&[],placed:vec![]};
    let old=free.solve(&c,None).unwrap();
    let plate=Part{name:"new".into(),faces:vec![
        [V::new(0.,-12.,-12.),V::new(0.,12.,-12.),V::new(0.,0.,12.)]
    ]};
    let world=World{parts:&[plate],placed:vec![]};
    let mut forged=old;
    forged.spine.clear();
    forged.min_clearance=Some(9999.);
    let changed=world.solve(&c,Some(&forged)).unwrap();
    assert!(!changed.retained);
    assert!(changed.bends>=2);
}
#[test]
fn stronger_clearance_governs_both(){
    let mut c=sample("a",0.);
    c.clearance=6.;
    let mut world=World{parts:&[],placed:vec![]};
    world.placed.push((&c,world.solve(&c,None).unwrap()));
    assert!(world.solve(&sample("b",9.),None).is_err());
    assert!(world.solve(&sample("b",10.1),None).is_ok());
}
#[test]
fn ordered_clips_and_straight_leads(){
    let mut c=sample("a",0.);
    c.guides=[-30.,30.].map(|x|Guide{at:x*V::X,tangent:V::X,half:10.,clip:None}).to_vec();
    let straight=[c.start.at,c.end.at];
    assert!(c.smooth(&straight).is_some());
    c.guides.reverse();
    assert!(c.smooth(&straight).is_none());
    c.guides.clear();
    c.start.lead=201.;
    assert!(c.smooth(&straight).is_none());
}
#[test]
fn return_crossing_is_not_a_neighbour(){
    let c=sample("a",0.);
    let world=World{parts:&[],placed:vec![]};
    let spine=[-50.*V::X,50.*V::X,50.*V::X+40.*V::Y,40.*V::Y,-40.*V::Y];
    let w=world.worst(&c,&spine);
    assert_eq!(w.obstacle,"self");
    assert!(w.margin<0.);
}
#[test]
fn invalid_port_and_clip(){
    let mut c=sample("a",0.);
    c.start.out=V::ZERO;
    assert!(c.validate(&[]).is_err());
    let mut c=sample("a",0.);
    c.guides.push(Guide{at:V::ZERO,tangent:V::X,half:1.,clip:Some("absent".into())});
    assert!(c.validate(&[]).is_err());
}

#[test]
fn long_leads_round_inside_an_obstacle(){
    // Rotate the entire port plane and obstruction together. No axis-aligned
    // dogleg fits in the thin plane when the turn is obstructed.
    for orientation in [0.,0.37,1.13] {
        let rot=glam::DQuat::from_rotation_z(orientation);
        let mut c=sample("relief",0.);
        c.start.at=V::ZERO;
        c.start.out=rot*V::X;
        c.end.at=rot*V::new(80.,80.,0.);
        c.end.out=rot*(-V::Y);
        c.start.lead=58.;c.end.lead=58.;
        c.bend=16.;c.radius=3.;c.clearance=1.5;
        c.limits=Some([V::new(-180.,-180.,-3.1),V::new(180.,180.,3.1)]);
        let center=rot*V::new(74.,6.,0.);
        let t=[center-9.*V::Z,center+9.*V::Z,center+rot*V::X];
        let parts=[Part{name:"tab".into(),faces:vec![t]}];
        let world=World{parts:&parts,placed:vec![]};
        let sharp=[c.start.at,rot*V::X*80.,c.end.at];
        assert!(world.worst(&c,&sharp).margin>0.);
        assert!(world.worst(&c,&c.smooth(&sharp).unwrap().spine).margin<0.);
        let r=world.solve(&c,None).unwrap();
        assert!(r.bends>1);
        assert!(world.worst(&c,&r.spine).margin>0.);
    }
}
