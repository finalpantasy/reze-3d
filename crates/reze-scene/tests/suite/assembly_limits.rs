use reze_scene::SceneStore;

#[test]
fn impossible_dimensions_are_errors_and_leave_no_parts() {
    let mut s = SceneStore::new();
    for raw in [
        r#"{"op":"hinge_assembly","id_prefix":"p","axis":"x","pivot":[0,0,0],"width":0.01,"ear_radius":0.0035,"pin_radius":0.001}"#,
        r#"{"op":"trunnion_mount","id_prefix":"p","axis":"x","center":[0,0,0],"shaft_radius":0.002,"collar_radius":0.004,"span":0.01,"bearing_width":0.01}"#,
        r#"{"op":"trunnion_mount","id_prefix":"p","axis":"x","center":[0,0,0],"shaft_radius":0.002,"collar_radius":0.004,"span":0.06,"bearing_width":0.005}"#,
        r#"{"op":"bolted_flange","id_prefix":"p","axis":"x","center":[0,0,0],"outer_radius":0.02,"thickness":0.01,"bolt_circle_radius":0.015,"bolt_radius":0.002,"bolt_height":0.0015,"bolt_count":1}"#,
        r#"{"op":"recessed_bezel","id_prefix":"p","translation":[0,0,0],"outer_radius":0.02,"inner_radius":0.01,"depth":0.0022}"#,
        r#"{"op":"recessed_bezel","id_prefix":"p","translation":[0,0,0],"outer_radius":0.02,"inner_radius":0.01,"depth":0.0025}"#,
        r#"{"op":"coiled_hose","id_prefix":"p","start":[0,0,0],"end":[0.02,0,0],"coil_radius":0.005,"wire_radius":0.002,"turns":1}"#,
        r#"{"op":"clevis_linkage","id_prefix":"p","axis":"x","anchor_a":[0,0,0],"anchor_b":[0,0.05,0],"rod_radius":0.001,"clevis_width":0.01,"ear_radius":0.003,"pin_radius":0.0006}"#,
    ] {
        let r = s.apply_wire(reze_protocol::parse_wire_request(raw).unwrap());
        assert_eq!(r.code, Some(reze_types::ErrorCode::InvalidParameter), "{raw}");
        assert_eq!(s.state.rev, 0);
        assert!(s.state.meshes.is_empty() && s.state.nodes.is_empty());
    }
}
