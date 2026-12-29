use super::*;
fn field()->Spec {toml::from_str(include_str!("../specs/field.toml")).unwrap()}

#[test]
fn family(){
    for input in [include_str!("../specs/field.toml"),include_str!("../specs/wall.toml"),include_str!("../specs/bench.toml")] {
        let s:Spec=toml::from_str(input).unwrap();
        let cuts=s.layout().unwrap();
        assert_eq!(emit::source(&s,&cuts),emit::source(&s,&s.layout().unwrap()));
        assert!(emit::drawing(&s,&cuts).contains("origin"));
    }
}

#[test]
fn revisions(){
    let mut s=field();
    let old=s.layout().unwrap();
    s.body[0]*=1.2;
    s.devices[0].bore=18.;
    s.side="x".into();
    s.vents.push(layout::Vent{id:"row".into(),x:0.,z:14.,count:2,width:2.,length:8.,pitch:5.});
    let new=s.layout().unwrap();
    assert_eq!(new.len(),old.len()+4);
    for a in old {
        let b=new.iter().find(|b|b.id==a.id).unwrap();
        assert_eq!(a.z,b.z);
        if a.id.starts_with("fix_"){assert_eq!(a.x.abs()+10.,b.x.abs())}
        else {assert_eq!(a.x,b.x)}
        if a.id=="port_run"{assert_eq!(b.w,18.)}else{assert_eq!(a.w,b.w)}
    }
}

#[test]
fn variations(){
    let mut pass=0;
    for w in [60.,65.,68.,70.,100.,110.,120.,140.]{
        for bore in [10.,14.,16.,18.,44.] {
            let mut s=field();
            s.body[0]=w;
            s.devices[1].bore=bore;
            let result=s.layout();
            let expected=w>=100. && bore<=20.;
            assert_eq!(result.is_ok(),expected,"width {w}, bore {bore}: {result:?}");
            if let Ok(cuts)=result{
                pass+=1;
                assert!(emit::source(&s,&cuts).contains("cut_port_stop"));
                assert!(emit::drawing(&s,&cuts).contains("port_stop"));
                assert!(emit::bom(&s,&cuts).contains("stop"));
            }
        }
    }
    assert_eq!(pass,16);
}

#[test]
fn diagnostics(){
    for (edit,msg) in [
        (0,"keep"),(1,"penetration"),(2,"duplicate"),(3,"clearance"),(4,"gap"),
        (5,"mount"),(6,"legend"),(7,"lip"),(8,"nonfinite")
    ] {
        let mut s=field();
        match edit{
            0=>s.keep=vec![[-18.,3.,6.,6.,18.]],
            1=>s.devices[0].depth=30.,
            2=>s.devices[1].id="run".into(),
            3=>s.devices[0].x=16.,
            4=>s.gap=0.,
            5=>s.mounts.push([37.,22.,4.]),
            6=>s.devices[0].label="WWWWWWWWWWWW".into(),
            7=>s.lip=s.seal,
            _=>s.devices[0].x=f64::NAN,
        }
        let why=s.layout().unwrap_err();
        assert!(why.contains(msg),"{why}");
    }
}
