//! Unified error type for the memory crate (mirrors `astra-error` style:
//! every fallible operation propagates via this enum — no silent drops).

use thiserror::Error;

/// Result alias used across the crate.
pub type Result<T> = std::result::Result<T, MemoryError>;

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("memory store failure: {0}")]
    Storage(String),

    #[error("memory not found: {0}")]
    NotFound(String),

    #[error("invalid memory input: {0}")]
    Invalid(String),

    #[error("memory crypto failure: {0}")]
    Crypto(String),

    #[error("memory store is locked ({0}); unlock via the host key provider first")]
    Locked(String),

    #[error("decision model failure: {0}")]
    /// Judgment-boundary failures (model unreachable, malformed result).
    /// Callers degrade gracefully (D21) — never fatal to the agent.
    Decision(String),
}

#[cfg(feature = "sqlite")]
impl From<rusqlite::Error> for MemoryError {
    fn from(e: rusqlite::Error) -> Self {
        MemoryError::Storage(format!("sqlite: {e}"))
    }
}
