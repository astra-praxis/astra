//! Persistence boundary of the Conversation Memory Engine.
//!
//! The engine never runs SQL directly: everything goes through
//! [`MemoryStore`], so the SQLite/FTS5 implementation (and any encrypted
//! variant) is swappable and the processing pipeline stays testable with
//! [`InMemoryStore`].
//!
//! Transactional note: `commit_summary` is the only way to persist a
//! summary, and it takes the expected previous cursor for compare-and-swap.
//! Writing the summary and advancing the cursor MUST be one atomic step in
//! real store implementations — otherwise a crash between the two loses or
//! double-processes messages.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;

use super::model::{Memory, MemoryId, MemoryRelation, SessionSummary};
use crate::crypto::normalize_content;

#[derive(Debug, thiserror::Error)]
pub enum MemoryError {
    #[error("storage error: {0}")]
    Storage(String),

    #[error("invalid input: {0}")]
    Invalid(String),

    /// Key/decryption failure surfaced from the payload cipher (fail-loud,
    /// never silent plaintext degradation).
    #[error("crypto error: {0}")]
    Crypto(String),

    /// Compare-and-swap failure on the compression cursor: another writer
    /// advanced the summary past `expected` before us. Retry from a fresh
    /// read; never force-overwrite.
    #[error("cursor conflict on thread {thread_id}: expected {expected:?}")]
    CursorConflict {
        thread_id: String,
        expected: Option<String>,
    },
}

pub type Result<T> = std::result::Result<T, MemoryError>;

#[async_trait]
pub trait MemoryStore: Send + Sync {
    async fn load_summary(&self, thread_id: &str) -> Result<Option<SessionSummary>>;

    /// Atomically save `summary` and advance its `covered_until` cursor,
    /// but only if the persisted cursor still equals `expected_cursor`.
    /// Passing `None` for `expected_cursor` asserts the thread has no
    /// summary yet.
    async fn commit_summary(
        &self,
        summary: &SessionSummary,
        expected_cursor: &Option<String>,
    ) -> Result<()>;

    async fn upsert_memory(&self, memory: &Memory) -> Result<MemoryId>;

    /// Exact-duplicate lookup for the consolidation fast path: returns memories whose stored hash matches `content` (or its
    /// normalized form) within the scope — `Some(p)` means global + project
    /// `p`, `None` global only, same semantics as `search_text`. Unlike
    /// `search_text` this is a keyed-hash index lookup, never a full decrypt
    /// scan; callers still apply their own equality/kind/supersession
    /// filters on the returned rows.
    async fn find_by_content(&self, content: &str, project_id: Option<&str>)
        -> Result<Vec<Memory>>;

    async fn add_relation(&self, relation: &MemoryRelation) -> Result<()>;

    /// Scope semantics: `Some(p)` returns global memories
    /// (`project_id IS NULL`) plus memories of project `p`; `None` returns
    /// global memories only — project-scoped memories never leak into an
    /// unscoped query.
    async fn search_text(
        &self,
        query: &str,
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Memory>>;

    /// Load memories directly connected to `ids` (one hop), filtered to the
    /// same scope as `search_text`. Relation traversal stays bounded and
    /// scope-safe: relations may not leak memories across projects.
    async fn load_related(
        &self,
        ids: &[MemoryId],
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Memory>>;

    async fn load_memories(&self, ids: &[MemoryId]) -> Result<Vec<Memory>>;

    /// Hard-delete a memory and everything attached to it: relations (both
    /// directions) and `superseded_by` references (cleared to `NULL` so a
    /// version chain loses its tail without breaking). Returns `false` when
    /// the id does not exist. This is the host's explicit "forget" verb —
    /// never called by the extraction pipeline.
    async fn forget_memory(&self, id: &MemoryId) -> Result<bool>;

    /// Register a bidirectional alias (e.g. `星野 ↔ astra`). Query
    /// expansion is deterministic string matching, no model.
    async fn set_alias(&self, alias: &str, canonical: &str) -> Result<()>;

    /// All aliases (small table; fine to materialize for query expansion).
    async fn list_aliases(&self) -> Result<Vec<(String, String)>>;
}

// ---------------------------------------------------------------------------
// In-memory implementation (tests + degraded mode)
// ---------------------------------------------------------------------------

/// Scope visibility: global memories (`project_id: None`) are
/// visible everywhere; project-scoped memories are visible only when the
/// request carries the same project, and never under an unscoped request.
pub(crate) fn in_scope(memory_project: &Option<String>, request_project: Option<&str>) -> bool {
    match (memory_project, request_project) {
        (None, _) => true,
        (Some(mp), Some(req)) => mp == req,
        (Some(_), None) => false,
    }
}

#[derive(Default)]
struct Inner {
    summaries: HashMap<String, SessionSummary>,
    memories: HashMap<MemoryId, Memory>,
    relations: Vec<MemoryRelation>,
    aliases: Vec<(String, String)>,
}

/// Non-persistent [`MemoryStore`]: unit tests, doc examples and the
/// "memory subsystem unavailable" degradation path.
#[derive(Default)]
pub struct InMemoryStore {
    inner: Mutex<Inner>,
}

impl InMemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Case-insensitive whitespace token overlap; the in-memory stand-in for the
/// FTS5 path. Substring-free matching so non-substring queries still hit.
/// Shared by the SQLite store's decrypt-and-match search.
pub(crate) fn token_overlap(query: &str, content: &str) -> bool {
    let q: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).collect();
    if q.is_empty() {
        return false;
    }
    let c: Vec<String> = content
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect();
    q.iter().any(|tok| c.iter().any(|w| w.contains(tok)))
}

#[async_trait]
impl MemoryStore for InMemoryStore {
    async fn load_summary(&self, thread_id: &str) -> Result<Option<SessionSummary>> {
        Ok(self.lock().summaries.get(thread_id).cloned())
    }

    async fn commit_summary(
        &self,
        summary: &SessionSummary,
        expected_cursor: &Option<String>,
    ) -> Result<()> {
        let mut inner = self.lock();
        let current = inner.summaries.get(&summary.thread_id);
        let current_cursor = current.and_then(|s| s.covered_until.clone());
        if &current_cursor != expected_cursor {
            return Err(MemoryError::CursorConflict {
                thread_id: summary.thread_id.clone(),
                expected: expected_cursor.clone(),
            });
        }
        inner
            .summaries
            .insert(summary.thread_id.clone(), summary.clone());
        Ok(())
    }

    async fn upsert_memory(&self, memory: &Memory) -> Result<MemoryId> {
        if memory.id.is_empty() {
            return Err(MemoryError::Invalid("memory id is empty".into()));
        }
        if memory.content.trim().is_empty() {
            return Err(MemoryError::Invalid("memory content is empty".into()));
        }
        self.lock()
            .memories
            .insert(memory.id.clone(), memory.clone());
        Ok(memory.id.clone())
    }

    async fn find_by_content(
        &self,
        content: &str,
        project_id: Option<&str>,
    ) -> Result<Vec<Memory>> {
        let inner = self.lock();
        let norm = normalize_content(content);
        Ok(inner
            .memories
            .values()
            .filter(|m| m.content == content || normalize_content(&m.content) == norm)
            .filter(|m| in_scope(&m.project_id, project_id))
            .cloned()
            .collect())
    }

    async fn add_relation(&self, relation: &MemoryRelation) -> Result<()> {
        let inner = self.lock();
        let known = |id: &str| inner.memories.contains_key(id);
        if !known(&relation.source_id) || !known(&relation.target_id) {
            return Err(MemoryError::Invalid(format!(
                "relation references unknown memory: {} -> {}",
                relation.source_id, relation.target_id
            )));
        }
        drop(inner);
        let mut inner = self.lock();
        if !inner.relations.iter().any(|r| {
            r.source_id == relation.source_id
                && r.target_id == relation.target_id
                && r.kind == relation.kind
        }) {
            inner.relations.push(relation.clone());
        }
        Ok(())
    }

    async fn search_text(
        &self,
        query: &str,
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Memory>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let inner = self.lock();
        let mut hits: Vec<Memory> = inner
            .memories
            .values()
            .filter(|m| {
                m.superseded_by.is_none()
                    && in_scope(&m.project_id, project_id)
                    && token_overlap(query, &m.content)
            })
            .cloned()
            .collect();
        hits.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        hits.truncate(limit);
        Ok(hits)
    }

    async fn load_related(
        &self,
        ids: &[MemoryId],
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Memory>> {
        let inner = self.lock();
        let mut related: Vec<Memory> = Vec::new();
        for r in &inner.relations {
            if !ids.contains(&r.source_id) && !ids.contains(&r.target_id) {
                continue;
            }
            let other = if ids.contains(&r.source_id) {
                &r.target_id
            } else {
                &r.source_id
            };
            if ids.contains(other) {
                continue;
            }
            if let Some(m) = inner.memories.get(other) {
                if m.superseded_by.is_none() && in_scope(&m.project_id, project_id) {
                    related.push(m.clone());
                }
            }
        }
        related.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        related.truncate(limit);
        Ok(related)
    }

    async fn load_memories(&self, ids: &[MemoryId]) -> Result<Vec<Memory>> {
        let inner = self.lock();
        Ok(ids
            .iter()
            .filter_map(|id| inner.memories.get(id).cloned())
            .collect())
    }

    async fn forget_memory(&self, id: &MemoryId) -> Result<bool> {
        let mut inner = self.lock();
        if inner.memories.remove(id).is_none() {
            return Ok(false);
        }
        inner
            .relations
            .retain(|r| r.source_id != *id && r.target_id != *id);
        for m in inner.memories.values_mut() {
            if m.superseded_by.as_deref() == Some(id) {
                m.superseded_by = None;
            }
        }
        Ok(true)
    }

    async fn set_alias(&self, alias: &str, canonical: &str) -> Result<()> {
        if alias.trim().is_empty() || canonical.trim().is_empty() {
            return Err(MemoryError::Invalid("alias must be non-empty".into()));
        }
        let mut inner = self.lock();
        let pair = (alias.to_string(), canonical.to_string());
        if !inner.aliases.contains(&pair) {
            inner.aliases.push(pair);
        }
        Ok(())
    }

    async fn list_aliases(&self) -> Result<Vec<(String, String)>> {
        Ok(self.lock().aliases.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{MemoryKind, RelationKind};
    use super::*;

    fn memory(id: &str, content: &str, kind: MemoryKind) -> Memory {
        Memory {
            id: id.into(),
            content: content.into(),
            kind,
            source_thread_id: "t1".into(),
            source_message_ids: vec!["m1".into()],
            project_id: None,
            confidence: 0.8,
            created_at: 1,
            updated_at: 1,
            valid_from: None,
            valid_until: None,
            superseded_by: None,
        }
    }

    #[tokio::test]
    async fn forget_memory_hard_deletes_with_cascade_and_reference_cleanup() {
        let store = InMemoryStore::new();
        let a = memory("a", "pandoc 路径是 /opt/a", MemoryKind::Experience);
        let b = memory("b", "pandoc 路径改为 /opt/b", MemoryKind::Experience);
        store.upsert_memory(&a).await.unwrap();
        store.upsert_memory(&b).await.unwrap();
        store
            .add_relation(&MemoryRelation {
                source_id: "a".into(),
                target_id: "b".into(),
                kind: RelationKind::Supersedes,
                confidence: 0.9,
            })
            .await
            .unwrap();
        // b supersedes a: a.superseded_by points at b.
        let mut a_loaded = store.load_memories(&["a".into()]).await.unwrap().remove(0);
        a_loaded.superseded_by = Some("b".into());
        store.upsert_memory(&a_loaded).await.unwrap();

        // Deleting the chain tail (b) clears a's superseded_by and the
        // relation, so a returns to the current fact set.
        assert!(store.forget_memory(&"b".into()).await.unwrap());
        assert!(store.load_memories(&["b".into()]).await.unwrap().is_empty());
        let a_back = store.load_memories(&["a".into()]).await.unwrap();
        assert_eq!(a_back.len(), 1);
        assert!(a_back[0].superseded_by.is_none());
        assert!(store
            .load_related(&["a".into()], None, 10)
            .await
            .unwrap()
            .is_empty());

        // Unknown id: false, not an error.
        assert!(!store.forget_memory(&"missing".into()).await.unwrap());
    }

    #[tokio::test]
    async fn commit_summary_is_cas_on_cursor() {
        let store = InMemoryStore::new();
        let s1 = SessionSummary {
            thread_id: "t1".into(),
            project_id: None,
            summary: "first".into(),
            open_items: vec![],
            decisions: vec![],
            covered_until: Some("m10".into()),
            updated_at: 1,
        };
        store.commit_summary(&s1, &None).await.unwrap();

        // Stale writer: expects no cursor, but one exists now.
        let stale = SessionSummary {
            covered_until: Some("m05".into()),
            ..s1.clone()
        };
        let err = store.commit_summary(&stale, &None).await.unwrap_err();
        assert!(matches!(err, MemoryError::CursorConflict { .. }));

        // Fresh writer with correct expected cursor succeeds.
        let fresh = SessionSummary {
            summary: "second".into(),
            covered_until: Some("m20".into()),
            ..s1
        };
        store
            .commit_summary(&fresh, &Some("m10".into()))
            .await
            .unwrap();
        assert_eq!(
            store.load_summary("t1").await.unwrap().unwrap().summary,
            "second"
        );
    }

    #[tokio::test]
    async fn search_skips_superseded_and_requires_overlap() {
        let store = InMemoryStore::new();
        store
            .upsert_memory(&memory(
                "a",
                "GUI process PATH differs from terminal",
                MemoryKind::Experience,
            ))
            .await
            .unwrap();
        let mut stale = memory("b", "GUI PATH old location", MemoryKind::Fact);
        stale.superseded_by = Some("a".into());
        store.upsert_memory(&stale).await.unwrap();

        let hits = store.search_text("gui path", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "a");

        assert!(store.search_text("", None, 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn project_scope_isolation() {
        let store = InMemoryStore::new();
        let mut global = memory("g", "shared design note", MemoryKind::Fact);
        global.project_id = None;
        let mut p1 = memory("p1", "campus schedule bug", MemoryKind::Fact);
        p1.project_id = Some("campus".into());
        let mut p2 = memory("p2", "campus portal bug", MemoryKind::Fact);
        p2.project_id = Some("portal".into());
        for m in [global, p1, p2] {
            store.upsert_memory(&m).await.unwrap();
        }

        // Scoped query sees global + own project, never the other project.
        let campus = store
            .search_text("campus bug", Some("campus"), 10)
            .await
            .unwrap();
        assert_eq!(
            campus.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            vec!["p1"]
        );

        // Unscoped query sees only global memories.
        let unscoped = store.search_text("bug", None, 10).await.unwrap();
        assert!(unscoped.is_empty());

        // Exact same content in different scopes stays separate.
        let mut a = memory("a", "deploy at midnight", MemoryKind::Fact);
        a.project_id = Some("campus".into());
        let mut b = memory("b", "deploy at midnight", MemoryKind::Fact);
        b.project_id = Some("portal".into());
        store.upsert_memory(&a).await.unwrap();
        store.upsert_memory(&b).await.unwrap();
        assert_eq!(
            store
                .search_text("deploy midnight", Some("campus"), 10)
                .await
                .unwrap()
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn alias_registration_and_listing() {
        let store = InMemoryStore::new();
        store.set_alias("星野", "astra").await.unwrap();
        store.set_alias("星野", "astra").await.unwrap(); // idempotent
        assert_eq!(
            store.list_aliases().await.unwrap(),
            vec![("星野".to_string(), "astra".to_string())]
        );
        assert!(store.set_alias("", "x").await.is_err());
    }

    #[tokio::test]
    async fn load_related_expands_one_hop_without_self_loops() {
        let store = InMemoryStore::new();
        for (id, content) in [
            ("a", "PATH problem"),
            ("b", "PATH fix: launchctl config"),
            ("c", "unrelated"),
        ] {
            store
                .upsert_memory(&memory(id, content, MemoryKind::Experience))
                .await
                .unwrap();
        }
        store
            .add_relation(&MemoryRelation {
                source_id: "a".into(),
                target_id: "b".into(),
                kind: RelationKind::SolvedBy,
                confidence: 0.9,
            })
            .await
            .unwrap();

        let related = store.load_related(&["a".into()], None, 10).await.unwrap();
        assert_eq!(related.len(), 1);
        assert_eq!(related[0].id, "b");
    }

    #[tokio::test]
    async fn relation_to_unknown_memory_is_rejected() {
        let store = InMemoryStore::new();
        store
            .upsert_memory(&memory("a", "x", MemoryKind::Fact))
            .await
            .unwrap();
        let err = store
            .add_relation(&MemoryRelation {
                source_id: "a".into(),
                target_id: "ghost".into(),
                kind: RelationKind::RelatedTo,
                confidence: 0.5,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, MemoryError::Invalid(_)));
    }
}
