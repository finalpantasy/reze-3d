//! A model in, a finished game asset out: detail levels, collision shapes,
//! texture sizes, sockets, clips, and a pass/fail report against a profile.
pub mod collide;
pub mod glb;
pub mod lod;
mod output;
pub mod profile;
pub mod report;
pub mod scene;
pub mod texture;
pub mod trunk;
pub mod unseen;

pub use output::{ship, Options, Shipped};
