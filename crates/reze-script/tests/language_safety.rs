use reze_script::compile;
use serde_json::Value;

fn node<'a>(out: &'a [Value], id: &str) -> &'a Value {
    out.iter().find(|v|v["op"]=="create_node" && v["id"]==id).unwrap()
}
fn xyz(value:&Value)->[f64;3] {
    let a=value.as_array().unwrap();
    [a[0].as_f64().unwrap(),a[1].as_f64().unwrap(),a[2].as_f64().unwrap()]
}
fn add(a:[f64;3],b:[f64;3])->[f64;3] { [a[0]+b[0],a[1]+b[1],a[2]+b[2]] }
#[test]
fn parented_pivots_remain_world_space_as_documented() {
    let out=compile("part root at (2m,3m,4m)=box(1m,1m,1m) |> move(2m,3m,4m)\npart child at (5m,8m,13m) on root=box(1m,1m,1m) |> move(5m,8m,13m)\npart grand at (9m,12m,15m) on child=box(1m,1m,1m) |> move(9m,12m,15m)",&[]).unwrap();
    let p=xyz(&node(&out,"root")["translation"]);
    let q=add(p,xyz(&node(&out,"child")["translation"]));
    let r=add(q,xyz(&node(&out,"grand")["translation"]));
    // The real geometry kernel must produce child-centered bounds for
    // the emitted local recipe, so adding the world node position is
    // the actual rest-pose geometry center.
    let centers=[("root",p,[2.,3.,4.]),("child",q,[5.,8.,13.]),("grand",r,[9.,12.,15.])];
    for (name, world, wanted) in centers {
        let mesh_id=format!("{name}_unpainted");
        let cmd=out.iter().find(|c|c["op"]=="create_mesh"&&c["id"]==mesh_id).unwrap();
        let op:reze_ops::GeomOp=serde_json::from_value(cmd["recipe"].clone()).unwrap();
        let m=reze_geom::eval_geom_op(&op,true).unwrap().0;
        let (lo,hi)=m.bounds();
        let center=[0,1,2].map(|i|f64::from((lo[i]+hi[i])*0.5)+world[i]);
        for axis in 0..3 {
            assert!((center[axis]-wanted[axis]).abs()<1e-5,"{name}: {center:?} != {wanted:?}");
        }
    }
    assert_eq!(p,[2.,3.,4.]);
    assert_eq!(q,[5.,8.,13.]);
    assert_eq!(r,[9.,12.,15.]);
    assert_eq!(node(&out,"child")["parent"],"root");
    assert_eq!(node(&out,"grand")["parent"],"child");
}
#[test]
fn fractional_or_unrepresentable_for_range_does_not_truncate() {
    for source in [
        "show for i in 0..2.9: box(1m,1m,1m)",
        "show for i in -1.2..1: box(1m,1m,1m)",
        "show for i in 9007199254740992..9007199254740994: nothing()",
    ] {
        let e=compile(source,&[]).expect_err("range must reject invalid endpoints");
        assert!(e.contains("line 1") && e.contains("integer"),"{e}");
    }
}
#[test]
fn empty_shape_loop_cannot_bypass_iteration_budget() {
    let e=compile("show for i in 0..200001: nothing()",&[]).expect_err("unbounded empty loop");
    assert!(e.contains("line 1") && e.contains("iterations"),"{e}");
}
#[test]
fn integer_loop_controls_include_negative_and_empty() {
    let src="show for i in -1..2: box(1m,1m,1m) |> move(i*1m,0m,0m)";
    let out=compile(src,&[]).unwrap();
    let recipe=&out.iter().find(|v|v["op"]=="create_mesh").unwrap()["recipe"];
    assert_eq!(recipe["ops"].as_array().unwrap().len(),3);
    let empty=compile("show for i in 3..3: nothing()",&[]).unwrap();
    assert!(!empty.iter().any(|v|v["op"]=="create_mesh"));
}
