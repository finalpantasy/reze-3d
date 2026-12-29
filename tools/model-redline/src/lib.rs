use anyhow::{bail,ensure,Context,Result};
use glam::{DMat4 as M,DVec3 as V};
use serde_json::{json,Value};
pub mod scene;

#[test]
fn invalid_container_is_rejected(){
    assert!(scene::read(b"glTF").is_err());
}
