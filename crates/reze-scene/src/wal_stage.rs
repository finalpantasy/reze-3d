//! Private scene staging for durable WAL publication. A failed WAL append never
//! publishes the candidate's revision, history, pending batch, caches or scene.
use crate::{SceneStore,SendKernelHost};
use reze_types::{RezeError,RezeResult};
use serde::Serialize;
use serde_json::Value;

#[derive(Debug,Clone,Default)]
pub(crate) struct PendingWal {
    commands: Vec<Value>,
    wrapped: bool,
}
#[derive(Serialize)]
struct BatchFrame<'a> {
    op: &'static str,
    ops: Vec<&'a Value>,
}
#[derive(Serialize)]
struct WrappedFrame<'a> {
    reze_wal_version: u32,
    command: BatchFrame<'a>,
}

fn normalize(mut command: Value) -> Value {
    if let Some(o)=command.as_object_mut(){o.remove("expected_rev");o.remove("base_rev");}
    command
}

impl SceneStore {
    /// A complete isolated transaction candidate. No dynamic kernel host is
    /// copied; WAL admission refuses operations whose effects cannot be staged.
    pub fn fork_for_wal(&self)->Self {
        Self {
            state:self.state.clone(),
            undo_ring:self.undo_ring.clone(),
            redo_ring:self.redo_ring.clone(),
            active_batch:self.active_batch.clone(),
            op_log:self.op_log.clone(),
            record_op_log:self.record_op_log,
            reading_old_log:self.reading_old_log,
            max_undo:self.max_undo,
            last_committed_wal_frame:self.last_committed_wal_frame.clone(),
            wal_import_refusal:self.wal_import_refusal,
            wal_pending:self.wal_pending.clone(),
            wal_captured_glbs:self.wal_captured_glbs.clone(),
            texture_cache:self.texture_cache.clone(),
            texture_inputs: self.texture_inputs,
            ahead:self.ahead.clone(),
            param_graph:self.param_graph.clone(),
            kernel_host:SendKernelHost(None),
            cache_hits:self.cache_hits,
            cache_misses:self.cache_misses,
            kernel_abi_version:self.kernel_abi_version,
            build_tool_invocations:self.build_tool_invocations,
            max_rev:self.max_rev,
        }
    }

    /// Once append+sync succeeds, publish once, without re-running commands.
    /// Preserve the original non-cloneable host and session admission policy.
    pub fn publish_wal_stage(&mut self, mut staged:Self) {
        std::mem::swap(&mut self.kernel_host,&mut staged.kernel_host);
        staged.wal_import_refusal=self.wal_import_refusal;
        staged.clear_wal_captured_imports();
        *self=staged;
    }

    pub fn wal_begin_pending(&mut self) { self.wal_pending=Some(PendingWal::default()); }

    /// Appended only to a successfully staged uncommitted transaction.
    pub fn wal_push_pending(&mut self, command:Value, wrapped:bool)->RezeResult<()> {
        let pending=self.wal_pending.as_mut().ok_or_else(||RezeError::invalid("WAL batch pending state is missing"))?;
        pending.commands.push(normalize(command));
        pending.wrapped |= wrapped;
        Ok(())
    }

    /// Pre-encode the exact projected stored frame before staged application.
    /// Pending stored commands are distinct from the public expression/raw op log.
    pub fn wal_pending_frame(&self,next:Option<(&Value,bool)>,max_bytes:usize)->RezeResult<Option<String>> {
        let pending=self.wal_pending.as_ref().ok_or_else(||RezeError::invalid("WAL batch pending state is missing"))?;
        let normalized=next.map(|(v,_)|normalize(v.clone()));
        let mut ops:Vec<&Value>=pending.commands.iter().collect();
        if let Some(v)=&normalized {ops.push(v);}
        if ops.is_empty(){return Ok(None);}
        let batch=BatchFrame{op:"batch",ops};
        let frame=if pending.wrapped||next.is_some_and(|(_,w)|w) {
            crate::wal::encode_frame_bounded(&WrappedFrame{reze_wal_version:1,command:batch},max_bytes)?
        } else {crate::wal::encode_frame_bounded(&batch,max_bytes)?};
        Ok(Some(frame))
    }
}
