use crate::error::{RezeError, RezeResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

macro_rules! define_id {
    ($name:ident) => {
        #[derive(
            Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
        )]
        #[serde(transparent)]
        pub struct $name(pub u64);

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }
    };
}

define_id!(PartId);
define_id!(MeshId);
define_id!(MatId);
define_id!(ClipId);
define_id!(TexId);
define_id!(SkelId);

/// Bidirectional mapping between user-assigned string IDs and monotonic numeric handles.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IdMap<H: Ord + Copy> {
    pub next_raw: u64,
    pub by_name: BTreeMap<String, H>,
    pub by_handle: BTreeMap<H, String>,
}

impl<H: Ord + Copy> Default for IdMap<H> {
    fn default() -> Self {
        Self {
            next_raw: 1,
            by_name: BTreeMap::new(),
            by_handle: BTreeMap::new(),
        }
    }
}

impl<H: Ord + Copy> IdMap<H> {
    pub fn insert_with(
        &mut self,
        name: String,
        make_handle: impl FnOnce(u64) -> H,
    ) -> RezeResult<H> {
        if name.trim().is_empty() {
            return Err(RezeError::invalid("identifier cannot be empty"));
        }
        if self.by_name.contains_key(&name) {
            return Err(RezeError::duplicate(format!("duplicate id '{name}'")));
        }
        let handle = make_handle(self.next_raw);
        self.next_raw += 1;
        self.by_name.insert(name.clone(), handle);
        self.by_handle.insert(handle, name);
        Ok(handle)
    }

    pub fn insert_existing(&mut self, name: String, handle: H, raw: u64) -> RezeResult<()> {
        if self.by_name.contains_key(&name) || self.by_handle.contains_key(&handle) {
            return Err(RezeError::duplicate(format!("duplicate id '{name}'")));
        }
        if raw >= self.next_raw {
            self.next_raw = raw + 1;
        }
        self.by_name.insert(name.clone(), handle);
        self.by_handle.insert(handle, name);
        Ok(())
    }

    pub fn remove_by_name(&mut self, name: &str) -> Option<H> {
        if let Some(h) = self.by_name.remove(name) {
            self.by_handle.remove(&h);
            Some(h)
        } else {
            None
        }
    }

    pub fn get_handle(&self, name: &str) -> Option<H> {
        self.by_name.get(name).copied()
    }

    pub fn get_name(&self, handle: H) -> Option<&str> {
        self.by_handle.get(&handle).map(String::as_str)
    }
}
