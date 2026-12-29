//! Skinned, animated creatures: a skeleton from points, skin weights, motion, shape keys and checks.
//!
//! Everything here works on plain numbers, so the script compiler can use the skeleton and motion
//! parts and the scene can use the skin part. Meters, y up, +z forward; +x is the creature's left.

pub mod check;
pub mod ease;
pub mod face_shapes;
pub mod glb;
pub mod hold;
pub mod ik;
pub mod motion;
pub mod moves;
pub mod rig;
pub mod skin;
pub mod weights;

pub use hold::Contact;
pub use motion::{bake, bake_clip, Baked, Layer, Motion};
pub use moves::Extra;
pub use rig::{Decl, DeclKind, Rig};
