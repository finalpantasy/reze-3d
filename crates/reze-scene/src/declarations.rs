//! One-shot assembly for an initially empty, disposable scene. Interactive
//! stores still use the normal transaction and history path.

use crate::{nothing::Done, SceneStore};
use reze_protocol::Request;
use serde::Deserialize;
use serde_json::Value;

impl SceneStore {
    /// Try a whole script of plain insertions with one checkpoint. On success
    /// there is no undo or operation log. On failure the caller can replay the
    /// original commands to handle expressions, empty cuts and diagnostic lines.
    /// Like normal rollback, this leaves computed geometry caches warm.
    pub fn try_build_declarations<'a, C>(&mut self, commands: C) -> Option<Done>
    where
        C: IntoIterator<Item = &'a Value>,
        C::IntoIter: Clone,
    {
        let commands = commands.into_iter();
        if self.max_rev != 0
            || self.state.rev != 0
            || self.in_batch()
            || !self.op_log.is_empty()
            || self.reading_old_log
            || self.wal_pending.is_some()
            || self.wal_import_refusal
            || !self.wal_captured_glbs.is_empty()
            || self.last_committed_wal_frame.is_some()
            || !self.state.nodes.is_empty()
            || !self.state.meshes.is_empty()
            || !self.state.materials.is_empty()
            || !self.state.params.is_empty()
            || !self.state.param_sources.is_empty()
            || !commands.clone().any(|v| v["op"] == "create_mesh")
            || !commands.clone().all(|v| {
                matches!(
                    v["op"].as_str(),
                    Some("create_mesh" | "create_node" | "create_material" | "create_imported_material")
                ) && v.get("expected_rev").is_none()
                    && v.get("base_rev").is_none()
                    && v["validate_only"] != true
                    && v["upsert"] != true
                    && !reze_expr::contains_param_expr(v)
            })
        {
            return None;
        }

        let checkpoint = self.state.clone();
        let counts = (self.cache_hits, self.cache_misses);
        let shapes = self.shape_counts();
        let mut done = Done::default();
        let mut warnings = Vec::new();
        for (i, value) in commands.enumerate() {
            if self.insert_declaration(value, &mut warnings).is_none() {
                self.state = checkpoint;
                self.max_rev = 0;
                (self.cache_hits, self.cache_misses) = counts;
                self.ahead.rewind(shapes);
                return None;
            }
            done.said.extend(warnings.drain(..).map(|warning| (i, warning)));
        }
        Some(done)
    }

    fn insert_declaration(&mut self, raw: &Value, warnings: &mut Vec<String>) -> Option<()> {
        let request = Request::deserialize(raw).ok()?;
        // Only requests which insert exactly one new entity are eligible.
        // In particular, upserts and validate-only wire variants must fall back.
        let (id, revisions) = match &request {
            Request::CreateMesh { id, .. } => (id, &mut self.state.mesh_revs),
            Request::CreateMaterial { id, .. } => (id, &mut self.state.mat_revs),
            Request::CreateImportedMaterial { material } => (&material.id, &mut self.state.mat_revs),
            Request::CreateNode { id, .. } => (id, &mut self.state.part_revs),
            _ => return None,
        };
        revisions.insert(id.clone(), self.max_rev + 1);
        self.exec_mutating_or_query(&request, &mut Vec::new(), &mut Vec::new(), warnings, &mut None)
            .ok()?;
        self.bump_rev();
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reze_protocol::parse_wire_request;
    use serde_json::json;

    fn declarations() -> Vec<Value> {
        vec![
            json!({"op":"create_material","id":"red","base_color":[0.9,0.2,0.1,1.0],"roughness":0.7,"metallic":0.0}),
            json!({"op":"create_mesh","id":"block","material_id":"red","recipe":{"op":"box_pro","w":1.0,"h":0.2,"d":0.3}}),
            json!({"op":"create_node","id":"root"}),
            json!({"op":"create_node","id":"part","parent":"root","mesh_id":"block","translation":[0.4,0.0,0.0]}),
        ]
    }

    #[test]
    fn disposable_assembly_preserves_state_and_revisions_without_history() {
        let commands = declarations();
        let mut regular = SceneStore::new();
        for value in &commands {
            let result = regular.apply_wire(parse_wire_request(&value.to_string()).unwrap());
            assert!(result.ok, "{result:?}");
        }
        let mut scene = SceneStore::new();
        let done = scene.try_build_declarations(&commands).unwrap();
        assert!(done.said.is_empty() && done.instead.is_none());
        assert_eq!(scene.stats(), regular.stats());
        assert_eq!(scene.state.part_revs, regular.state.part_revs);
        assert_eq!(scene.state.mesh_revs, regular.state.mesh_revs);
        assert_eq!(scene.state.mat_revs, regular.state.mat_revs);
        assert_eq!(
            serde_json::to_value(scene.state.to_snapshot()).unwrap(),
            serde_json::to_value(regular.state.to_snapshot()).unwrap()
        );
        assert!(scene.op_log.is_empty() && scene.undo_ring.entries.is_empty());
        assert!(regular.try_build_declarations(&commands).is_none());
        assert!(regular.apply(Request::Undo).ok);
        assert!(!regular.state.nodes.contains_key("part"));
        assert!(regular.apply(Request::Redo).ok);
        assert_eq!(regular.state.nodes["part"], scene.state.nodes["part"]);
    }

    #[test]
    fn a_failed_attempt_counts_no_shapes() {
        let mut commands = declarations();
        commands.push(json!({"op":"create_node","id":"bad","mesh_id":"missing"}));
        let mut scene = SceneStore::new();
        scene.keep_warm(None);
        assert!(scene.try_build_declarations(&commands).is_none());
        assert_eq!(scene.shape_counts(), (0, 0));
        for value in &declarations() {
            assert!(scene.apply_wire(parse_wire_request(&value.to_string()).unwrap()).ok);
        }
        assert_eq!(scene.shape_counts(), (1, 0));
    }

    #[test]
    fn failed_declarations_revert_before_wire_replay() {
        let mut scene = SceneStore::new();
        scene.state.triangle_limit = Some(500);
        let initial = scene.stats();
        for extra in [
            json!({"op":"create_node","id":"part"}),
            json!({"op":"create_node","id":"bad","mesh_id":"missing"}),
            json!({"op":"create_mesh","id":"new","recipe":{"op":"bad"}}),
            json!({"op":"create_mesh","id":"new","validate_only":true,"recipe":{"op":"sphere","r":0.2}}),
            json!({"op":"create_material","id":"red","upsert":true,"base_color":[1,1,1,1]}),
            json!({"op":"create_node","id":"later","expected_rev":3}),
            json!({"op":"create_node","id":"later","base_rev":1}),
            json!({"op":"create_node","id":"expr","translation":["$x",0,0]}),
            json!({"op":"undo"}),
        ] {
            let mut commands = declarations();
            commands.push(extra);
            assert!(scene.try_build_declarations(&commands).is_none(), "{commands:?}");
            assert_eq!(scene.stats(), initial);
            assert_eq!((scene.max_rev, scene.state.triangle_limit), (0, Some(500)));
            assert!(scene.op_log.is_empty() && scene.undo_ring.entries.is_empty());
        }
        scene.set_wal_import_refusal(true);
        assert!(scene.try_build_declarations(&declarations()).is_none());
        scene.set_wal_import_refusal(false);
        assert!(scene.apply(Request::BeginBatch).ok);
        assert!(scene.try_build_declarations(&declarations()).is_none());
        assert!(scene.in_batch());
        assert!(scene.apply(Request::Rollback).ok);
        assert!(scene.try_build_declarations(&declarations()).is_some());
    }
}
