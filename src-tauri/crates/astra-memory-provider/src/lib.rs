//! # astra-memory-provider
//!
//! Thin adapter implementing astra-core's frozen `MemoryProvider` on top of
//! the astra-memory engine. Shape translation ONLY — ranking, filtering and
//! formation semantics live in the engine; memory I/O never
//! touches the permission chain (D7).
//!
//! Mapping notes:
//! - `MemoryEntry.scope → scope id`: User→global, Project→project id,
//!   Session→thread id. astra-core's scope is a tag without a project id, so
//!   the adapter reads an optional `metadata.subject_id` extension (core
//!   never interprets metadata) and falls back to stable defaults.
//! - `store` semantics = explicit external write → confidence pins at 1.0.
//! - `metadata.kind` ("preference"…) picks the memory kind; unknown values
//!   fail fast — core callers never get a silently miscategorized memory.
//! - Error mapping: Storage→Storage, Invalid→Config, Crypto→Storage.

mod cme_provider;

pub use cme_provider::{CmeMemoryProvider, ProjectBoundProvider};
