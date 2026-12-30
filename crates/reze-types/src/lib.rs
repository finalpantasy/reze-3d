pub mod attach;
pub mod intent;
pub mod finish;
pub mod mask;
pub mod material;
pub mod imported;
pub use imported::{ImportedMaterial, ImportedTextureRole, ImportedTextureBinding, ImportedImage, ImportedSampler, ImportedTextureTransform, ImportedExtensions, ImportedSpecular, ImportedSheen, ImportedAnisotropy};
pub mod mesh;
pub mod morph;
pub mod scene;
pub mod spent;

pub use reze_id::{error, ids, units};
pub use reze_id::error::*;
pub use reze_id::ids::*;
pub use reze_id::units::*;
pub use attach::{Attachment, CameraDef, LightDef};
pub use intent::{AxialBoreSpec, AxialJointScope, RequiredAxialJoint, ClearancePair, ContactPair, ExpectedPivot, FloatingIslandAllowance, IntentSpec};
pub use material::{
    AlphaMode, CardKind, ClearcoatDef, DecalSpec, GeneratedTextureMaps, MaterialDef, MaterialPatch,
    SurfacePattern, TextureDef, TextureFormat, TextureRecipe, TextureStats, WeatheringSpec,
};
pub use mesh::{Course, Courses, ExportMeshEntry, ExportSceneView, MeshData};
pub use scene::{
    ClipDef, ClipInterpolation, ClipKeyframe, ClipPath, ClipTrack, JointDef, NodeDef, SkeletonDef,
    SCENE_SCHEMA_V1,
};

/// Coordinate system convention constants (glTF 2.0 / REZE canonical).
pub const COORD_HANDEDNESS: &str = "right_handed";
pub const COORD_UP_AXIS: [f64; 3] = [0.0, 1.0, 0.0];
pub const COORD_FORWARD_AXIS: [f64; 3] = [0.0, 0.0, 1.0];
pub const COORD_RIGHT_AXIS: [f64; 3] = [1.0, 0.0, 0.0];
pub const BASE_LENGTH_UNIT: &str = "m";
pub const BASE_ANGLE_UNIT: &str = "rad";
