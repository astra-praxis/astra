//! Core data types of the Conversation Memory Engine.
//!
//! Three distinct persisted objects: [`SessionSummary`] (one per thread,
//! restored-continuation context), [`Memory`] (cross-session reusable
//! information with provenance and validity) and [`MemoryRelation`]
//! (typed edges between memories). IDs are strings; timestamps are UTC
//! Unix milliseconds everywhere — never mix seconds and millis.

use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering};

pub type MemoryId = String;
pub type ThreadId = String;
pub type MessageId = String;

/// Incrementally maintained compression of one thread. The summary is the
/// context-restoration object, not a memory: it exists so the next session
/// does not have to re-read the whole history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSummary {
    pub thread_id: ThreadId,
    pub summary: String,
    /// Unresolved questions / tasks from this thread.
    pub open_items: Vec<String>,
    /// Decisions confirmed during this thread.
    pub decisions: Vec<String>,
    /// Cursor: compression has processed up to this message id (inclusive).
    pub covered_until: Option<MessageId>,
    /// Scope reservation (Phase 2 wires filtering; Phase 1 only stores it).
    #[serde(default)]
    pub project_id: Option<String>,
    pub updated_at: i64,
}

/// Content type of a long-term memory. It aids retrieval and update only —
/// it does not imply different storage or retrieval pipelines per kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Fact,
    Preference,
    Decision,
    Experience,
    Task,
}

/// A cross-session memory atom. `valid_from` / `valid_until` and
/// `superseded_by` let stale facts leave the "currently valid" set without
/// being deleted — history stays inspectable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub id: MemoryId,
    pub content: String,
    pub kind: MemoryKind,

    pub source_thread_id: ThreadId,
    pub source_message_ids: Vec<MessageId>,
    /// Scope reservation (Phase 2 wires filtering; Phase 1 only stores it).
    #[serde(default)]
    pub project_id: Option<String>,

    /// 0.0–1.0. Unverified assistant claims must not enter at high
    /// confidence; tool-verified results and user confirmations rank higher.
    pub confidence: f32,

    pub created_at: i64,
    pub updated_at: i64,

    pub valid_from: Option<i64>,
    pub valid_until: Option<i64>,
    /// Set when a newer memory supersedes this one (relation mirrored in
    /// the relations table for graph traversal).
    pub superseded_by: Option<MemoryId>,
}

/// Relation kind between memories. Keep the first-version set small;
/// relations are an auxiliary index, not a knowledge graph mandate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    RelatedTo,
    CausedBy,
    SolvedBy,
    Supersedes,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryRelation {
    pub source_id: MemoryId,
    pub target_id: MemoryId,
    pub kind: RelationKind,
    pub confidence: f32,
}

/// Process-unique id generator: `{prefix}_{millis}_{seq}`. Monotonic,
/// readable, collision-free within one process.
#[derive(Default)]
pub struct IdGen {
    seq: AtomicU64,
}

impl IdGen {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn next(&self, prefix: &str) -> String {
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        format!("{prefix}_{millis}_{seq}")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryCandidate {
    pub content: String,
    pub kind: MemoryKind,
    pub source_thread_id: ThreadId,
    pub source_message_ids: Vec<MessageId>,
    #[serde(default)]
    pub project_id: Option<String>,
    pub confidence: f32,
    pub relations: Vec<MemoryRelation>,
    /// Explicit reversal intent: when a decision message names
    /// the thing it reverses ("决定：…不再用 SQLite"), the extractor fills
    /// this with the negated entity. Consolidation resolves it against
    /// existing same-kind memories in the same scope; zero or multiple
    /// matches are conservatively skipped (kept as a new memory, never a
    /// silent overwrite). `None` — e.g. a mere proposal ("考虑换成 X") —
    /// never invalidates anything.
    #[serde(default)]
    pub supersedes_entity: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_summary_serde_roundtrip() {
        let s = SessionSummary {
            thread_id: "t1".into(),
            project_id: None,
            summary: "decided auto-associative memory".into(),
            open_items: vec!["design db schema".into()],
            decisions: vec!["compression separated from memory".into()],
            covered_until: Some("m42".into()),
            updated_at: 1_760_000_000_000,
        };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<SessionSummary>(&json).unwrap(), s);
    }

    #[test]
    fn memory_kind_uses_snake_case_tags() {
        assert_eq!(
            serde_json::to_string(&MemoryKind::Fact).unwrap(),
            "\"fact\""
        );
        assert_eq!(
            serde_json::to_string(&RelationKind::SolvedBy).unwrap(),
            "\"solved_by\""
        );
        let m = Memory {
            id: "mem_1".into(),
            content: "pandoc at /opt/homebrew/bin/pandoc".into(),
            kind: MemoryKind::Experience,
            source_thread_id: "t1".into(),
            source_message_ids: vec!["m7".into()],
            project_id: None,
            confidence: 0.9,
            created_at: 1,
            updated_at: 1,
            valid_from: None,
            valid_until: None,
            superseded_by: None,
        };
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<Memory>(&json).unwrap(), m);
    }

    #[test]
    fn memory_candidate_roundtrip() {
        let c = MemoryCandidate {
            content: "user prefers concise answers".into(),
            kind: MemoryKind::Preference,
            source_thread_id: "t2".into(),
            source_message_ids: vec!["m1".into(), "m2".into()],
            project_id: None,
            confidence: 0.8,
            relations: vec![MemoryRelation {
                source_id: "mem_1".into(),
                target_id: "mem_2".into(),
                kind: RelationKind::RelatedTo,
                confidence: 0.7,
            }],
            supersedes_entity: None,
        };
        let json = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<MemoryCandidate>(&json).unwrap(), c);
    }
}
