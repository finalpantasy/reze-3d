//! Clean-room pure-Rust parametric helical cut screw-thread geometry kernel (`reze-thread`).
//!
//! Supports ISO 68-1 / ISO 261/262 Metric coarse & fine (`M3`..`M24`), ASME B1.1 UNC
//! (`1/4-20`..`1-8`), and ASME B1.5 ACME trapezoidal (`29 deg` power screw) profiles with
//! real ISO `6g` / `6H` (and ACME `2G`) clearances, multi-start leads (`1..=4`), right/left
//! chirality, smooth lead-in/lead-out runout ramps, and watertight fasteners.

pub mod fasteners;
pub mod helix;
pub mod standards;

use thiserror::Error;

pub use fasteners::{
    build_cutaway_nut, build_thread_bolt, build_thread_nut, build_threaded_rod, BoltDrive,
    BoltHead, BoltParams, NutParams, RodParams,
};
pub use helix::{
    build_helical_barrel, verify_mesh_watertight, BarrelConfig, HelixBarrel, MeshTopologyReport,
};
pub use standards::{
    parse_thread_spec, ThreadFamily, ThreadFit, ThreadProfile, ThreadSpec,
};

#[derive(Debug, Error, Clone, PartialEq)]
pub enum ThreadError {
    #[error("unknown or invalid thread spec: {0}")]
    InvalidSpec(String),
    #[error("invalid thread parameter: {0}")]
    InvalidParam(String),
}

pub type ThreadResult<T> = Result<T, ThreadError>;
