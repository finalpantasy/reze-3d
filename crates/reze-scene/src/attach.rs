//! `attach_light` and `attach_camera`.

use crate::SceneStore;
use reze_types::{Attachment, RezeError, RezeResult};

impl SceneStore {
    pub(crate) fn attach(
        &mut self,
        node: &str,
        what: Attachment,
        changed: &mut Vec<String>,
    ) -> RezeResult<()> {
        if !self.state.nodes.contains_key(node) {
            return Err(RezeError::not_found(format!("node '{node}' not found; create it first")));
        }
        if let Some(problem) = what.problem() {
            return Err(RezeError::invalid(problem));
        }
        self.state.attached.insert(node.into(), what);
        self.state.dirty_nodes.insert(node.into());
        changed.push(node.into());
        Ok(())
    }
}
