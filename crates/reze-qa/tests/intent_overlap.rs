use reze_qa::{verify_glb, GateStatus, IntentSpec};
use reze_types::{ClearancePair,ContactPair};

const GROUP: &[u8] = include_bytes!("fixtures/overlap/group-child.glb");
const TRASH: &[u8] = include_bytes!("fixtures/overlap/trash_can.glb");
const NESTED: &[u8] = include_bytes!("fixtures/overlap/nested-groups.glb");

fn clearance(a:&str,b:&str) -> ClearancePair {
    ClearancePair{a:a.into(),b:b.into(),min_clearance_m:0.001}
}
fn contact(a:&str,b:&str,max:Option<f64>) -> ContactPair {
    ContactPair{a:a.into(),b:b.into(),max_gap_m:max}
}
fn assert_overlap(glb:&[u8],intent:IntentSpec) {
    let receipt=verify_glb(glb,Some(&intent),None);
    assert_eq!(receipt.gate,GateStatus::Fail,"{:?}",receipt.findings);
    assert!(receipt.has_finding_code("INTENT_PAIR_NODE_OVERLAP"),"{:?}",receipt.findings);
    assert!(!receipt.has_finding_code("CLEARANCE_INTERPENETRATION"));
    assert!(!receipt.has_finding_code("CONTACT_GAP_EXCEEDED"));
    assert_eq!(receipt.metrics.interpenetrations,0);
}
#[test]
fn parent_child_clearance_is_invalid_not_self_collision() {
    assert_overlap(GROUP,IntentSpec{clearance_pairs:vec![clearance("parent_fixture","child_fixture")],..Default::default()});
}
#[test]
fn detached_lid_parent_child_contact_is_invalid_not_pass() {
    assert_overlap(TRASH,IntentSpec{contact_pairs:vec![contact("can_shell","lid",Some(0.001))],..Default::default()});
}
#[test]
fn identical_mesh_leaf_and_unbounded_contact_are_invalid() {
    let n="child_fixture_unpainted_node";
    assert_overlap(GROUP,IntentSpec{clearance_pairs:vec![clearance(n,n)],..Default::default()});
    assert_overlap(GROUP,IntentSpec{contact_pairs:vec![contact(n,n,None)],..Default::default()});
}
#[test]
fn disjoint_nested_groups_and_leaf_pairs_still_work() {
    let r=verify_glb(NESTED,Some(&IntentSpec{clearance_pairs:vec![clearance("alpha","beta")],..Default::default()}),None);
    assert_eq!(r.gate,GateStatus::PassScope,"{:?}",r.findings);
    assert!(r.metrics.min_clearance_m.unwrap()>0.9);
    let r=verify_glb(GROUP,Some(&IntentSpec{clearance_pairs:vec![clearance("parent_fixture_unpainted_node","child_fixture_unpainted_node")],..Default::default()}),None);
    assert_eq!(r.gate,GateStatus::PassScope,"{:?}",r.findings);
    assert!(r.metrics.min_clearance_m.unwrap()>0.9);
    let r=verify_glb(NESTED,Some(&IntentSpec{contact_pairs:vec![contact("alpha","beta",Some(1.0))],..Default::default()}),None);
    assert_eq!(r.gate,GateStatus::PassScope,"{:?}",r.findings);
}
#[test]
fn valid_pair_still_checked_in_presence_of_invalid_pair() {
    let r=verify_glb(GROUP,Some(&IntentSpec{
        clearance_pairs:vec![clearance("parent_fixture","child_fixture"),clearance("parent_fixture_unpainted_node","child_fixture_unpainted_node")],
        contact_pairs:vec![contact("parent_fixture_unpainted_node","child_fixture_unpainted_node",Some(0.001))],
        ..Default::default()
    }),None);
    assert!(r.has_finding_code("INTENT_PAIR_NODE_OVERLAP"));
    assert!(r.has_finding_code("CONTACT_GAP_EXCEEDED"));
    assert!(r.metrics.min_clearance_m.unwrap()>0.9);
    assert_eq!(r.metrics.interpenetrations,0);
}

#[test]
fn animated_overlap_reported_once_and_valid_pairs_still_sweep() {
    let bytes=include_bytes!("fixtures/overlap/animated-clear.glb");
    let r=verify_glb(bytes,Some(&IntentSpec{
        required_clips:vec!["retract".into()],
        clearance_pairs:vec![clearance("leg","bay_brace")],
        contact_pairs:vec![contact("mount","leg",Some(0.001)),contact("mount_paint_6c8597_40_70_node","leg",Some(0.001))],
        ..Default::default()
    }),None);
    assert_eq!(r.gate,GateStatus::Fail);
    assert_eq!(r.findings.iter().filter(|f|f.code=="INTENT_PAIR_NODE_OVERLAP").count(),1);
    assert!(!r.has_finding_code("CONTACT_LOST_IN_MOTION"),"{:?}",r.findings);
    assert!(!r.has_finding_code("CONTACT_GAP_EXCEEDED"),"{:?}",r.findings);
    assert!(r.metrics.min_clearance_m.unwrap()>0.2);
    assert!(r.metrics.sweep_samples>1);
}

#[test]
fn distinct_instances_of_same_mesh_are_not_overlapping_node_sets() {
    let bytes=include_bytes!("fixtures/overlap/shared-mesh-instances.glb");
    let r=verify_glb(bytes,Some(&IntentSpec{
        clearance_pairs:vec![clearance("parent_fixture_unpainted_node","child_fixture_unpainted_node")],
        ..Default::default()
    }),None);
    assert_eq!(r.gate,GateStatus::PassScope,"{:?}",r.findings);
    assert_eq!(r.metrics.unique_meshes,1);
    assert_eq!(r.metrics.mesh_instances,2);
    assert!(!r.has_finding_code("INTENT_PAIR_NODE_OVERLAP"));
    assert!(r.metrics.min_clearance_m.unwrap()>0.89);
}
