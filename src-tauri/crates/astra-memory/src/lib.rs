//! # astra-memory
//!
//! User-owned, locally encrypted long-term memory for the Astra ecosystem.
//!
//! The crate implements a **Conversation Memory Engine (CME)**: incremental
//! session compression, long-term memory with provenance and validity
//! windows, relation-based recall. Raw conversation is not memory — threads
//! already keep the full history, memory only stores reusable information.
//!
//! Module map:
//!
//! ```text
//! astra-memory
//!   ├─ cme     Conversation Memory Engine (model → store → pipeline)
//!   ├─ crypto  AEAD envelope: master key → HKDF subkeys → XChaCha20-Poly1305
//!   └─ error   crate-wide error type
//! ```
//!
//! Boundary invariants:
//! - Core crate is pure: no tauri / gpui / axum / DB drivers / model runtimes
//!   / UI frameworks behind the public core surface. Storage, keys and
//!   decision models are trait-injected.
//! - A degraded memory subsystem never breaks the agent loop (D21).
//! - Memory I/O never passes through the permission decision chain: it is
//!   not a tool call.

pub mod cme;
pub mod crypto;
pub mod error;

pub use crypto::{KeyProvider, PayloadCipher, PlainKeyProvider};
pub use error::{MemoryError, Result};
