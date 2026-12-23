//! # cme — Conversation Memory Engine
//!
//! Next-generation memory engine for Astra: incremental session compression,
//! long-term memory with provenance and validity windows, relation-based
//! recall. Design principles:
//!
//! - Raw conversation is not memory: threads keep the full history, memory
//!   only stores reusable information with provenance.
//! - Session compression and long-term memory formation are different tasks
//!   with different data objects ([`SessionSummary`] vs [`Memory`]).
//! - Deterministic mechanisms first: cursors, dedup, SQL and ranking run
//!   without a model; the model only enters through replaceable traits
//!   ([`SummaryGenerator`], extraction later).
//! - Memories are not static documents: facts expire, get superseded and
//!   keep their history instead of being overwritten.
//! - Recall is automatic and bounded: exact/FTS match → relation expansion
//!   (depth-limited) → dedup, validity filter and ranking.
//!
//! Layering (no cycles): `model` ← `store` ← (`compactor`, `recall`) ←
//! future `engine` facade. The astra-core integration keeps going through
//! the frozen `MemoryProvider` slot; summary/maintenance APIs live here.

pub mod compactor;
pub mod consolidate;
pub mod engine;
pub mod extract;
pub mod model;
pub mod recall;
pub mod store;
#[cfg(feature = "sqlite")]
pub mod store_sqlite;
