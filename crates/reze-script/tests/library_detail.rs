//! Explicit LODs for the three original building/lighting parts.
//! Measure finished meshes with Share::Off so instancing cannot hide cost.
use glam::{DMat4 as M, DQuat as Q, DVec3 as V};
use reze_geom::eval_geom_op;
use reze_scene::spatial::touch::Solid;
use reze_script::compile;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};

fn commands(call: &str) -> Vec<Value> {
    let source = format!("use \"parts\"\nshow {call}");
    compile(&source, &[]).unwrap_or_else(|error| panic!("{call}: {error}"))
}

fn vec3(v: &Value) -> V {
    V::from_array([0, 1, 2].map(|i| v[i].as_f64().unwrap_or(0.0)))
}

fn node_world(cmds: &[Value], id: &str) -> M {
    let mut name = Some(id);
    let mut world = M::IDENTITY;
    for _ in 0..cmds.len() {
        let Some(id) = name else { return world; };
        let node = cmds.iter().find(|n| n["op"] == "create_node" && n["id"] == id)
            .unwrap_or_else(|| panic!("missing node {id}"));
        let q = node["rotation"].as_array().map_or(Q::IDENTITY, |r|
            Q::from_array([0,1,2,3].map(|i| r[i].as_f64().unwrap())).normalize());
        let scale = node["scale"].as_array().map_or(V::ONE, |_| vec3(&node["scale"]));
        let local = M::from_scale_rotation_translation(scale,q,vec3(&node["translation"]));
        world = local * world;
        name = node["parent"].as_str();
    }
    panic!("cycle in node ancestors");
}

// The same micrometer-weld oriented edge check used by scene.rs; unlike
// trusting `closed`, it reads the geometry actually emitted by eval_geom_op.
fn open_edges(m: &reze_types::MeshData) -> usize {
    let key = |i: u32| m.positions[i as usize].map(|x| (f64::from(x) * 1e6).round() as i64);
    let mut edges = HashMap::new();
    for t in &m.indices {
        for k in 0..3 {
            let (a,b) = (key(t[k]), key(t[(k+1)%3]));
            if a != b {
                *edges.entry((a.min(b),a.max(b))).or_insert(0i32) += if a<b { 1 } else {-1};
            }
        }
    }
    edges.values().filter(|&&n| n != 0).count()
}

struct Made {
    all: Solid,
    by_material: BTreeMap<String, Solid>,
    materials: BTreeMap<String, Value>,
    triangles: usize,
    material_triangles: BTreeMap<String, usize>,
    pivot: V,
    lights: Vec<(Value, V, [f64;4])>,
}

fn make(cmds: &[Value], label: &str) -> Made {
    let mut all = Vec::new();
    let mut mats = BTreeMap::<String, Vec<[V;3]>>::new();
    for mesh in cmds.iter().filter(|c| c["op"] == "create_mesh") {
        let id = mesh["id"].as_str().unwrap();
        let node = cmds.iter().find(|c| c["op"] == "create_node" && c["mesh_id"] == id)
            .unwrap_or_else(|| panic!("{label}: missing mesh node {id}"));
        let world = node_world(cmds, node["id"].as_str().unwrap());
        let (m, _) = eval_geom_op(&serde_json::from_value(mesh["recipe"].clone()).unwrap(), true)
            .unwrap_or_else(|error| panic!("{label}: {} {}", id, error.message));
        m.validate().unwrap_or_else(|error| panic!("{label}: {id}: {error:?}"));
        assert!(m.signed_volume() > 0.0, "{label}: {id} has nonpositive signed volume");
        assert_eq!(open_edges(&m),0,"{label}: {id} has unbalanced welded edges");
        let tris: Vec<_> = m.indices.iter().map(|t| t.map(|i|
            world.transform_point3(V::from_array(m.positions[i as usize].map(f64::from))))).collect();
        all.extend(tris.iter().copied());
        let material = mesh["material_id"].as_str().unwrap_or("").to_owned();
        mats.entry(material).or_default().extend(tris);
    }
    assert!(!all.is_empty(), "{label}: empty actual mesh");
    let triangles = all.len();
    let material_triangles = mats.iter().map(|(id,t)| (id.clone(),t.len())).collect();
    let by_material = mats.into_iter().map(|(id,t)| (id,Solid::new(t))).collect();
    let lights = cmds.iter().filter(|c| c["op"] == "attach_light").map(|c| {
        let id = c["node"].as_str().unwrap();
        let world = node_world(cmds,id);
        let (_,q,p)=world.to_scale_rotation_translation();
        (c["light"].clone(), p, q.to_array())
    }).collect();
    let materials = cmds.iter().filter(|c| c["op"] == "create_material").map(|c|
        (c["id"].as_str().unwrap().to_owned(), c.clone())).collect();
    Made { all:Solid::new(all), by_material, materials, triangles, material_triangles, pivot:node_world(cmds,"body").transform_point3(V::ZERO), lights }
}

fn near(a: V, b: V, tol: f64, what: &str) {
    assert!((a-b).abs().max_element() <= tol, "{what}: {a:?} versus {b:?} (tol {tol})");
}

const BOUNDS_TOL: f64 = 0.001;

fn same_box(actual: &Solid, full: &Solid, tol: f64, label: &str) {
    near(actual.min, full.min, tol, &format!("{label} minimum"));
    near(actual.max, full.max, tol, &format!("{label} maximum"));
    // Matching each end alone could hide a two millimeter dimension change.
    near(actual.max - actual.min, full.max - full.min, tol, &format!("{label} dimensions"));
}

fn retained_materials(actual: &Made, full: &Made, allowed_missing: Option<&str>, label: &str) {
    for id in actual.by_material.keys() {
        assert!(full.by_material.contains_key(id), "{label}: unexpected material {id}");
        assert_eq!(actual.materials[id], full.materials[id], "{label}: changed retained material {id}");
    }
    for id in full.by_material.keys() {
        assert!(actual.by_material.contains_key(id) || allowed_missing.is_some_and(|prefix| id.starts_with(prefix)),
            "{label}: removed required material {id}");
    }
}

fn modes(base: &str, far_cap: Option<usize>) -> [Made;3] {
    let name = base.strip_suffix(')').unwrap();
    let join = if name.ends_with('(') { "" } else { ", " };
    let result = ["full","game","far"].map(|detail| {
        let call = format!("{name}{join}detail: \"{detail}\")");
        let c = commands(&call);
        if detail == "full" { assert_eq!(commands(base),c,"{base}: default changed versus explicit full"); }
        make(&c,&call)
    });
    for m in &result[1..] {
        same_box(&m.all, &result[0].all, BOUNDS_TOL, base);
        near(m.pivot,result[0].pivot,1e-6,base);
    }
    let counts = result.each_ref().map(|m| m.triangles);
    eprintln!("{base}: full/game/far actual triangles {counts:?}");
    assert!(counts[0]>counts[1] && counts[1]>counts[2], "{base}: actual triangle counts {counts:?}");
    // Game aims at half Full; allow 60% rather than requiring a particular tessellation.
    assert!(counts[1]*100 <= counts[0]*60, "{base}: Game must be at most 60% of Full: {counts:?}");
    if let Some(cap) = far_cap {
        assert!(counts[2] < cap, "{base}: Far must be under {cap} actual triangles: {counts:?}");
    }
    result
}

#[test]
fn default_modes_meet_actual_triangle_budgets() {
    for (call, cap) in [("door()", 150), ("window()", 150), ("wall_lamp()", 250)] {
        let _ = modes(call,Some(cap));
    }
}

fn ray_hits(s: &Solid, x: f64,y: f64) -> bool {
    s.ray(V::new(x,y,5.0), -V::Z).is_some()
}

#[test]
fn door_modes_retain_opening_swing_and_hardware() {
    for (wide,high) in [(0.9,2.05),(1.03,2.22)] {
        let w = wide - 2.0*0.07 - 0.006;
        let hinge = V::new(-w/2.0,0.0,0.022);
        for angle in [0,30,40,90,110] {
            let made = modes(&format!("door({wide}m, {high}m, {angle}deg)"),Some(150));
            let full = &made[0];
            let role = |prefix: &str| full.by_material.keys().find(|id| id.starts_with(prefix)).unwrap().clone();
            let (frame_id,leaf_id,handle_id,pin_id) = (role("paint_e9e7e1_"), role("paint_5b7065_"),
                                                       role("paint_b9bdc2_"), role("paint_2b2d30_"));
            // Undo the leaf's actual hinge rotation, not the frame's world transform.
            let unswing = |p: V| hinge + Q::from_rotation_y((angle as f64).to_radians()) * (p-hinge);
            let full_handles = full.by_material[&handle_id].mapped(unswing);
            for (i,m) in made.iter().enumerate() {
                // With a shut leaf the latch-side opening is filled; swung >=30 degrees it clears.
                assert_eq!(ray_hits(&m.all,wide/2.0-0.11,0.8),angle==0,"door sweep/opening {wide} {high} {angle}");
                let leaf = &m.by_material[&leaf_id];
                if angle == 0 {
                    for y in [0.45,1.45] {
                        assert!(ray_hits(leaf,0.0,y),"missing closed central leaf at y={y}");
                    }
                }
                retained_materials(m, full, (i==2).then_some("paint_2b2d30_"), "door");
                same_box(&m.by_material[&frame_id],&full.by_material[&frame_id],BOUNDS_TOL,"stationary frame");
                let local_leaf = leaf.mapped(unswing);
                assert!((local_leaf.max.z-local_leaf.min.z-0.044).abs()<1e-6,"door leaf thickness changed");
                if i < 2 {
                    same_box(&m.by_material[&pin_id], &full.by_material[&pin_id], BOUNDS_TOL, "hinge pins");
                }
                // Far may omit the decorative rose and the pins, but cannot lose
                // either handle, detach it, or move its visible outer reach.
                let handles = m.by_material[&handle_id].mapped(unswing);
                let latch = w/2.0 - 0.055;
                for sign in [-1.0,1.0] {
                    let normal=V::Z*sign;
                    let mount=V::new(latch-0.012,1.01,0.0);
                    let inner=handles.ray(mount,normal).expect("missing handle mount").0;
                    let face=local_leaf.ray(mount+normal,-normal).expect("missing leaf face").0;
                    near(inner,face,BOUNDS_TOL,"handle contacts its leaf");
                    let origin=V::new(latch-0.06,1.01,sign);
                    let reach=handles.ray(origin,-normal).expect("missing handle reach").0;
                    let stock=full_handles.ray(origin,-normal).expect("missing stock handle reach").0;
                    near(reach,stock,BOUNDS_TOL,"handle reach");
                }
                assert!(ray_hits(&m.by_material[&frame_id],wide/2.0-0.035,1.4),"missing stationary jamb");
            }
        }
    }
}

#[test]
fn window_modes_keep_mullions_glass_and_mount() {
    // Dense custom grids must keep every opening, even if they exceed the
    // agreed default/three-column Far budget. Never remove a mullion to pass it.
    for (wide,high,across,up,thick,frame,cap) in [
        (1.2,1.4,3,2,0.07,0.06,Some(150)),
        (1.5,1.7,3,2,0.09,0.08,Some(150)),
        (1.8,2.1,4,4,0.09,0.08,None),
        (2.4,2.2,5,4,0.09,0.08,None),
    ] {
        let call = if (wide,high)==(1.2,1.4) { "window(1.2m, 1.4m, 3, 2)".to_owned() }
            else { format!("window({wide}m, {high}m, {across}, {up}, {}cm, {}cm)", (thick*100.0_f64).round(),(frame*100.0_f64).round()) };
        let made = modes(&call,cap);
        let glass_id = made[0].by_material.keys().find(|key| key.starts_with("glass_")).unwrap();
        let frame_id = made[0].by_material.keys().find(|key| key.starts_with("paint_")).unwrap();
        let (inner_w,inner_h)=(wide-2.0*frame,high-2.0*frame);
        let center_x = |i: i32| inner_w*((i as f64+0.5)/across as f64-0.5);
        let center_y = |i: i32| frame+inner_h*(i as f64+0.5)/up as f64;
        for m in &made {
            retained_materials(m,&made[0],None,"window");
            assert_eq!(m.material_triangles[glass_id],made[0].material_triangles[glass_id],"glazing simplification not authorized");
            let g=&m.by_material[glass_id];
            let f=&m.by_material[frame_id];
            same_box(g,&made[0].by_material[glass_id],1e-6,"glass");
            // Probe each aperture: actual glass, but no opaque geometry.
            for row in 0..up {
                for col in 0..across {
                    assert!(ray_hits(g,center_x(col),center_y(row)),"{call}: pane missing {col}/{row}");
                    assert!(!ray_hits(f,center_x(col),center_y(row)),"{call}: pane blocked {col}/{row}");
                }
                // Probe every vertical mullion between the horizontal rails.
                for i in 1..across {
                    let x=inner_w*(i as f64/across as f64-0.5);
                    assert!(ray_hits(f,x,center_y(row)),"{call}: missing mullion {i}/{row}");
                }
            }
            for col in 0..across {
                for i in 1..up {
                    let y=frame+inner_h*i as f64/up as f64;
                    assert!(ray_hits(f,center_x(col),y),"{call}: missing rail {col}/{i}");
                }
            }
            assert!((m.all.min.z).abs()<1e-5,"window back changed");
        }
    }
}

#[test]
fn explicit_invalid_details_are_rejected() {
    for name in ["door","window","wall_lamp"] {
        for invalid in ["\"bogus\"","0"] {
            let source=format!("use \"parts\"\nshow {name}(detail: {invalid})");
            let error=compile(&source,&[]).expect_err(&source);
            if invalid.starts_with('"') {
                assert!(error.contains("detail") && error.contains("full") && error.contains("game") && error.contains("far"),
                    "{name} invalid string must name allowed details: {error}");
            }
        }
    }
}

#[test]
fn lamp_modes_keep_real_light_and_mount() {
    for (high,power,warm) in [(0.38,800,"#ffd9a0"),(0.60,1350,"#fce5bd")] {
        let made = modes(&format!("wall_lamp({high}m, {power}, \"{warm}\")"),Some(250));
        for (i,m) in made.iter().enumerate() {
            retained_materials(m,&made[0],(i==2).then_some("glow_"),"lamp");
            assert_eq!(m.lights,made[0].lights,"LOD changed a real light");
            assert_eq!(m.lights.len(),1,"each lamp carries exactly one light");
            let (light,p,_)=&m.lights[0];
            assert_eq!(light["kind"],"point");
            let expected=f64::from(power)/(4.0*std::f64::consts::PI);
            assert!((light["intensity"].as_f64().unwrap()-expected).abs()<1e-5);
            near(*p,V::new(0.0,0.0,0.15*high/0.38),1e-5,"lamp light position");
            let pane=m.by_material.iter().find(|(k,_)|k.starts_with("glass_")).expect("missing pane").1;
            let body=m.by_material.iter().find(|(k,_)|k.starts_with("paint_")).expect("missing arm/body").1;
            assert!(ray_hits(pane,0.0,0.0),"lamp pane not physically present");
            let plate=body.ray(V::new(0.0,0.02*high/0.38,-1.0),V::Z).expect("missing real mounting plate").0;
            assert!((plate.z-m.all.min.z).abs()<BOUNDS_TOL,"lamp mounting plate drifted");
            assert_eq!(m.by_material.keys().any(|k| k.starts_with("glow_")),i<2,
                "only far is permitted to omit the little emissive flame mesh");
        }
    }
}

#[test]
fn window_and_lamp_mount_contact_is_independent_of_detail() {
    // Existing porch-style placement uses a real surface hit + mount marker.
    // Test a non-origin wall placement to expose a shifted mounting point.
    for shape in ["window(1.2m,1.4m,3,2","wall_lamp(38cm,800,\"#ffd9a0\""] {
        let results=["full","game","far"].map(|detail| {
            let call=format!("place({shape}, detail: \"{detail}\"), on: box(4m,3m,20cm), at: [70cm,80cm,0m], facing: \"front\")");
            make(&commands(&call),&call)
        });
        for m in &results {
            same_box(&m.all,&results[0].all,BOUNDS_TOL,"placed part");
            near(m.pivot,results[0].pivot,1e-6,"placed pivot");
            // Wall front is at z=.1; the back of both mounted parts
            // actually touches that plane.
            assert!((m.all.min.z-0.1).abs()<1e-4,"missed mounted plane: {:?}",m.all.min);
            assert_eq!(m.lights,results[0].lights,"placed light moved");
        }
    }
}

#[test]
fn bare_default_command_stream_matches_explicit_full() {
    for name in ["door","window","wall_lamp"] {
        assert_eq!(commands(&format!("{name}()")), commands(&format!("{name}(detail: \"full\")")),
            "{name}: bare default changed");
    }
}

// Optional exact stock command fixture, recorded independently on pinned
// 1b887ab. No binary blobs or git-shell dependencies in integration tests.
// The file is a JSON object mapping each call below to its complete command
// array from compile("use \"parts\"\nshow " + call, &[]).
#[test]
fn pinned_stock_command_streams_unchanged() {
    use sha2::{Digest, Sha256};
    // Independently captured twice from exact stock 1b887ab with Share::Off;
    // full serialized receipt SHA256 20ea71611fb38d7cc9a382fdaa07d573d918b33f2779fd02c5f506cfb2da18ed.
    // Keep this regression intentional: update goldens only after reviewing a
    // deliberate change in the default output, never from a failing candidate.
    // The two lamps were renewed when a bend got the whole of an end leg: the last bend of the arm
    // is 30 mm as asked, not 29.94 mm. Nothing else in their commands changed.
    let golden = [
        ("door()", "2141170f2be1e22558a427536d528bb0a5f115c9ca483b592bdd6fb9207584ec"),
        ("door(1.03m, 2.22m, 30deg)", "c3f3d40ab262ba15d1c1586b2ea98ba56e3ce33b1b6318e04b6b3acc7c3a6e6b"),
        ("door(90cm, 2.05m, 110deg)", "e845612fbb711054f70322426943728bce62c096b52c58c0fe94680fab5d4cf5"),
        ("window()", "67573e754496957ec91431e434205c8112c4b4b24bf808fe5ab7118ad592f744"),
        ("window(1.2m, 1.4m, 3, 2)", "cae6caf42385fe8d1ea926f28d4c4cb819bdb45672ece0956f70dbd4068cd204"),
        ("wall_lamp()", "9899d3ca6c142b5efe7bd141b0ec014f7a7a3246ceca977c046dd49f830014ba"),
        ("wall_lamp(60cm,1350,\"#fce5bd\")", "fe8176322d94f47012a15b904428964797588fe7654f5b67c080803c382135c9"),
    ];
    let baseline: Option<BTreeMap<String, Vec<Value>>> = std::env::var_os("REZE_LIBRARY_DETAIL_STOCK_JSON")
        .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap());
    for (call, expected) in golden {
        let actual = commands(call);
        let name=call.strip_suffix(')').unwrap();
        let join=if name.ends_with('(') { "" } else { ", " };
        assert_eq!(actual,commands(&format!("{name}{join}detail: \"full\")")),"explicit Full diverged: {call}");
        if let Some(baseline) = &baseline {
            assert_eq!(&actual, &baseline[call], "stock default changed: {call}");
        }
        let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&actual).unwrap()));
        assert_eq!(digest, expected, "stock default digest changed: {call}");
    }
}

#[test]
fn named_lod_does_not_replace_global_length_detail() {
    let global = |call: &str| {
        let source=format!("detail 1mm\nuse \"parts\"\nshow {call}");
        compile(&source,&[]).unwrap_or_else(|e|panic!("{source}: {e}"))
    };
    for name in ["door","window","wall_lamp"] {
        let omitted=global(&format!("{name}()"));
        let explicit=global(&format!("{name}(detail: \"full\")"));
        assert_eq!(omitted,explicit,"{name}: global length detail changed the default tier");
        let full=make(&explicit,name);
        let far=make(&global(&format!("{name}(detail: \"far\")")),name);
        assert!(full.triangles>far.triangles,"{name}: explicit LOD ignored under global detail");
        assert_eq!(far.triangles,make(&commands(&format!("{name}(detail: \"far\")")),name).triangles,
                   "{name}: global curve detail silently refined the explicit Far proxy");
        if name=="window" {
            // Window primitives all specify their bevel tessellation; stock
            // global length detail must not silently refine them.
            assert_eq!(full.triangles,make(&commands("window()"),name).triangles);
        }
        if name=="wall_lamp" { assert_eq!(full.lights,far.lights); }
    }
}
