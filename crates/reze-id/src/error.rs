use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    InvalidParameter,
    DuplicateId,
    NotFound,
    CycleDetected,
    MultiParent,
    BatchNesting,
    NoActiveBatch,
    GeometryError,
    IoError,
    ParseError,
    NothingToUndo,
    NothingToRedo,
    AbiMismatch,
    StaleRevision,
    TextureError,
    ExprError,
    InternalError,
}

#[derive(Debug, Clone, Error, Serialize, Deserialize)]
#[error("{code:?}: {message}")]
pub struct RezeError {
    pub code: ErrorCode,
    pub message: String,
}

impl RezeError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParameter, msg)
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, msg)
    }

    pub fn duplicate(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::DuplicateId, msg)
    }

    pub fn geom(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::GeometryError, msg)
    }

    pub fn parse(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ParseError, msg)
    }

    pub fn io(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::IoError, msg)
    }

    pub fn stale(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::StaleRevision, msg)
    }

    pub fn texture(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::TextureError, msg)
    }

    pub fn expr(msg: impl Into<String>) -> Self {
        Self::new(ErrorCode::ExprError, msg)
    }
}

pub type RezeResult<T> = Result<T, RezeError>;
