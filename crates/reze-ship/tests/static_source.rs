use reze_ship::glb::{list, Doc};
use reze_ship::{profile, ship, Options};
use serde_json::json;

/// The chosen scene has one tetrahedron. A second placement sits in an
/// unselected scene and may also be a pre-existing detail alternative.
fn source(lod: bool) -> Vec<u8> {
    let mut d = Doc {
        json: json!({
            "asset":{"version":"2.0"}, "scene":1, "scenes":[{"nodes":[0]}, {"nodes":[3]}],
            "nodes":[
                {"name":"spare","translation":[-100,-5,10],"children":[1,2]},
                {"name":"remote","mesh":0},
                {"name":"SOCKET_spare"},
                {"name":"base","translation":[4,0,0],"children":[4,5]},
                {"name":"visible","mesh":0},
                {"name":"SOCKET_top","translation":[0,1,0]}
            ]
        }),
        bin: Vec::new(),
    };
    if lod {
        d.json["extensionsUsed"] = json!(["MSFT_lod"]);
        d.json["nodes"][4]["extensions"] = json!({"MSFT_lod":{"ids":[0]}});
    }
    let p = d.add_floats(&[0.,0.,0., 1.,0.,0., 0.,1.,0., 0.,0.,1.], "VEC3");
    let idx = d.add_indices(&[0,2,1, 0,1,3, 0,3,2, 1,2,3]);
    d.push("meshes", json!({"primitives":[{"attributes":{"POSITION":p},"indices":idx}]}));
    d.write().unwrap()
}

#[test]
fn only_the_selected_static_placements_reach_levels_previews_and_sockets() {
    let options = Options { name: "part".into(), kind: "prop".into(), preview: true };
    for engine in ["engine-a", "engine-b"] {
        let profile = profile::load(engine).unwrap();
        let plain = ship(&source(false), &profile, &options).unwrap();
        let done = ship(&source(true), &profile, &options).unwrap();
        assert_eq!(done.manifest["size_m"], json!([1.0,1.0,1.0]));
        assert_eq!(done.manifest["lods"][0]["triangles"], 4);
        assert_eq!(list(&done.manifest, "sockets").len(), 1);
        assert_eq!(done.manifest["sockets"][0]["name"], "SOCKET_top");
        for (name, bytes) in done.files.iter().filter(|(name, _)| name.ends_with(".glb")) {
            let prior = plain.files.iter().find(|f| &f.0 == name).unwrap();
            let reference = Doc::read(&prior.1).unwrap();
            let d = Doc::read(bytes).unwrap();
            assert_eq!(d.json, reference.json, "{name}");
            assert_eq!(d.bin, reference.bin, "{name}");
            assert!(!list(&d.json, "nodes").iter().any(|n| n["name"] == "remote" || n["name"] == "SOCKET_spare"));
        }
    }
}

#[test]
fn selected_rig_clips_and_sockets_survive_graph_compaction() {
    let mut d = Doc::read(&source(true)).unwrap();
    let joint = d.push("nodes", json!({"name":"elbow"}));
    d.json["nodes"][3]["children"] = json!([4, 5, joint]);
    d.json["nodes"][1]["skin"] = json!(0);
    d.json["nodes"][4]["skin"] = json!(1);
    d.json["skins"] = json!([
        {"name":"unused","joints":[2]},
        {"name":"arm","joints":[joint],"skeleton":joint}
    ]);
    let joints = d.add_accessor(&[0; 16], 5121, "VEC4", 4);
    let weights = d.add_floats(&[1., 0., 0., 0.].repeat(4), "VEC4");
    let attrs = &mut d.json["meshes"][0]["primitives"][0]["attributes"];
    attrs["JOINTS_0"] = json!(joints);
    attrs["WEIGHTS_0"] = json!(weights);
    let slow = d.add_floats(&[0., 10.], "SCALAR");
    let fast = d.add_floats(&[0., 1.], "SCALAR");
    let moves = d.add_floats(&[0., 0., 0., 0., 2., 0.], "VEC3");
    let hidden = json!({"sampler":0,"target":{"node":2,"path":"translation"}});
    let visible = json!({"sampler":1,"target":{"node":joint,"path":"translation"}});
    let first = json!({"input":slow,"output":moves});
    let second = json!({"input":fast,"output":moves});
    d.json["animations"] = json!([
        {"name":"hidden","samplers":[first],"channels":[hidden]},
        {"name":"lift","samplers":[first,second],"channels":[hidden,visible]}
    ]);

    let mut profile = profile::load("engine-a").unwrap();
    profile.origin = "keep".into();
    profile.kind.get_mut("prop").unwrap().lods = vec![1.];
    let options = Options { name: "part".into(), kind: "prop".into(), preview: true };
    let done = ship(&d.write().unwrap(), &profile, &options).unwrap();
    assert_eq!(done.manifest["size_m"], json!([1.0, 1.0, 1.0]));
    assert_eq!(done.manifest["lods"][0]["triangles"], 4);
    assert_eq!(list(&done.manifest, "sockets").len(), 1);
    assert_eq!(done.manifest["clips"], json!([{"name":"lift","nodes":["elbow"],"seconds":1.0}]));

    let glb = &done.files.iter().find(|(name, _)| name == "part_lod0.glb").unwrap().1;
    let part = Doc::read(glb).unwrap();
    let j = &part.json;
    let nodes = list(j, "nodes");
    assert_eq!(list(j, "skins").len(), 1);
    assert!(nodes.iter().any(|n| n["name"] == "visible" && n["skin"] == 0));
    let joint = nodes.iter().position(|n| n["name"] == "elbow").unwrap();
    assert_eq!(j["skins"][0], json!({"name":"arm","skeleton":joint,"joints":[joint]}));
    let clip = &j["animations"][0];
    assert_eq!(clip["channels"], json!([{"sampler":0,"target":{"node":joint,"path":"translation"}}]));
    assert_eq!(list(clip, "samplers").len(), 1);
    let output = clip["samplers"][0]["output"].as_u64().unwrap() as usize;
    assert_eq!(part.floats(output).unwrap().0, [0., 0., 0., 0., 2., 0.]);
}
