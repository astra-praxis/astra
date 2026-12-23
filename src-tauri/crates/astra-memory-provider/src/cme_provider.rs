//! CME-backed adapter implementing astra-core's frozen `MemoryProvider`.
//!
//! Shape-translation only, backed by the Conversation Memory Engine
//! (`astra_memory::cme`).
//!
//! Mapping notes:
//! - Scope → project: `User` → global (`project_id = None`); `Project` →
//!   `metadata.subject_id` or `"default"`; `Session` → an isolated pseudo-
//!   project bucket `session:{subject_id|local}`. Session memories must NOT
//!   leak into other scopes: cme scope rules make `Some(..)` memories visible
//!   only to requests carrying the same id, which reproduces subject
//!   isolation without a schema change. (The `"session:"` prefix is a namespace convention; a real project with that
//!   name would collide — acceptable, documented.)
//! - `store` semantics = explicit external write → confidence pins at 1.0,
//!   routed through the CME consolidator, so identical content never
//!   duplicates.
//! - `metadata.kind` is parsed as a **CME** kind (`fact`, `preference`,
//!   `decision`, `experience`, `task`). Unknown values fail fast — mapping
//!   them is a host-migration decision, not an adapter guess.
//! - `search` maps `Project` scope to the same subject fallback as `store`;
//!   results carry `confidence` and `kind` metadata.
//! - Timestamps: CME persists UTC millis; `MemoryEntry.created_at` is Unix
//!   seconds, so the adapter divides once at the boundary.
//! - Error mapping: Storage→Storage, Invalid→Config, Crypto→Storage,
//!   CursorConflict→Storage (unreachable on the store/search path).

use std::sync::Arc;

use astra_core::memory::{MemoryEntry, MemoryProvider, MemoryScope};
use astra_error::Result as CoreResult;
use astra_memory::cme::engine::{MemoryEngine, RememberRequest};
use astra_memory::cme::model::MemoryKind;
use astra_memory::cme::recall::RecalledMemory;
use astra_memory::cme::store::{MemoryError, MemoryStore};
use async_trait::async_trait;

pub struct CmeMemoryProvider<S: MemoryStore> {
    engine: Arc<MemoryEngine<S>>,
}

/// cme 召回的注入上限（`cme::recall` 内部同样 clamp 到 20）。strict 隔离
/// 模式用它超量拉取，再按作用域精确过滤。
const MAX_RECALL_LIMIT: usize = 20;

impl<S: MemoryStore> CmeMemoryProvider<S> {
    pub fn new(engine: Arc<MemoryEngine<S>>) -> Self {
        Self { engine }
    }

    /// Engine access for host-side management (ingest, process_pending,
    /// summaries, aliases) — host capabilities, not agent capabilities.
    pub fn engine(&self) -> &Arc<MemoryEngine<S>> {
        &self.engine
    }
}

/// Scope + caller metadata → CME project scope. `User` is global; `Project`
/// uses `metadata.subject_id` and `Session` an isolated `session:{id}` bucket
/// (stable fallback: `"default"` and `"local"`).
fn scope_to_project(
    scope: MemoryScope,
    metadata: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    let subject = || {
        metadata
            .get("subject_id")
            .and_then(|v| v.as_str())
            .unwrap_or("default")
            .to_string()
    };
    match scope {
        MemoryScope::User => None,
        MemoryScope::Project => Some(subject()),
        // Isolated per-session bucket: only requests explicitly targeting the
        // same bucket ever see it (cme: `Some(id)` never matches `None`).
        MemoryScope::Session => Some(format!(
            "session:{}",
            metadata
                .get("subject_id")
                .and_then(|v| v.as_str())
                .unwrap_or("local")
        )),
    }
}

fn map_err(err: MemoryError) -> astra_error::Error {
    match err {
        MemoryError::Storage(msg) => astra_error::Error::Storage(msg),
        MemoryError::Invalid(msg) => astra_error::Error::Config(msg),
        MemoryError::Crypto(msg) => {
            astra_error::Error::Storage(format!("memory crypto failure: {msg}"))
        }
        MemoryError::CursorConflict {
            thread_id,
            expected,
        } => astra_error::Error::Storage(format!(
            "memory cursor conflict on {thread_id}: expected {expected:?}"
        )),
    }
}

fn millis_to_secs(ms: i64) -> u64 {
    if ms <= 0 {
        0
    } else {
        (ms / 1000) as u64
    }
}

#[async_trait]
impl<S: MemoryStore> MemoryProvider for CmeMemoryProvider<S> {
    async fn store(&self, entry: MemoryEntry) -> CoreResult<MemoryEntry> {
        let kind = match entry.metadata.get("kind") {
            Some(v) => serde_json::from_value::<MemoryKind>(v.clone())
                .map_err(|e| astra_error::Error::Config(format!("unknown memory kind: {e}")))?,
            None => MemoryKind::Preference,
        };
        let req = RememberRequest {
            content: entry.content.clone(),
            kind,
            project_id: scope_to_project(entry.scope, &entry.metadata),
            thread_id: entry
                .metadata
                .get("thread_id")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        };
        let memory = self.engine.remember(req).await.map_err(map_err)?;
        Ok(MemoryEntry {
            id: memory.id,
            scope: entry.scope,
            content: entry.content,
            created_at: millis_to_secs(memory.created_at),
            metadata: entry.metadata,
        })
    }

    async fn search(
        &self,
        query: &str,
        scope: Option<MemoryScope>,
        limit: usize,
    ) -> CoreResult<Vec<MemoryEntry>> {
        // No caller metadata on the search path; the scope tag alone directs.
        let project_id = scope
            .map(|s| scope_to_project(s, &serde_json::Map::new()))
            .unwrap_or(None);
        let hits = self
            .engine
            .recall_in_scope(project_id.as_deref(), query, limit)
            .await
            .map_err(map_err)?;
        Ok(hits_to_entries(hits))
    }
}

/// Shared hit → frozen-DTO mapping (confidence + kind metadata, scope
/// inferred from the memory's project tag).
fn hits_to_entries(hits: Vec<RecalledMemory>) -> Vec<MemoryEntry> {
    hits.into_iter()
        .map(|hit| {
            let mut metadata = serde_json::Map::new();
            metadata.insert(
                "confidence".into(),
                serde_json::json!(hit.memory.confidence),
            );
            metadata.insert(
                "kind".into(),
                serde_json::to_value(hit.memory.kind).unwrap_or(serde_json::json!("preference")),
            );
            MemoryEntry {
                id: hit.memory.id,
                scope: if hit.memory.project_id.is_some() {
                    MemoryScope::Project
                } else {
                    MemoryScope::User
                },
                content: hit.memory.content,
                created_at: millis_to_secs(hit.memory.created_at),
                metadata,
            }
        })
        .collect()
}

/// Host-side wrapper binding a fixed project scope for one run.
///
/// astra-core's frozen `MemoryProvider::search` always passes `scope: None`
/// (global-only), which would hide project memories entirely. The host wraps
/// the provider per run with the active project root so that an unscoped
/// search becomes "global + this project" — user preferences stay visible
/// while project-private memories never leak into other projects. Explicit
/// scopes (`Some(..)`) pass through unchanged.
///
/// `strict()` (Serve 页服务隔离): the bound scope becomes the *only* visible
/// bucket — global memories are filtered out of the recall result. Used by
/// hosts whose conversations must be fully isolated per session (each Serve
/// service is an independent "contact": a freshly created one must recall
/// nothing, not even global). Because cme's store filter is "global + scope",
/// strict mode over-fetches and post-filters by exact `project_id` match.
pub struct ProjectBoundProvider<S: MemoryStore> {
    inner: Arc<CmeMemoryProvider<S>>,
    project_id: Option<String>,
    strict: bool,
}

impl<S: MemoryStore> ProjectBoundProvider<S> {
    pub fn new(inner: Arc<CmeMemoryProvider<S>>, project_id: Option<String>) -> Self {
        Self {
            inner,
            project_id,
            strict: false,
        }
    }

    /// Strict isolation: recall returns only memories whose `project_id`
    /// equals the bound scope. No-op when unbound (`None` keeps the plain
    /// global-only search — there is nothing to isolate onto).
    pub fn strict(mut self) -> Self {
        self.strict = true;
        self
    }
}

#[async_trait]
impl<S: MemoryStore> MemoryProvider for ProjectBoundProvider<S> {
    async fn store(&self, entry: MemoryEntry) -> CoreResult<MemoryEntry> {
        self.inner.store(entry).await
    }

    async fn search(
        &self,
        query: &str,
        scope: Option<MemoryScope>,
        limit: usize,
    ) -> CoreResult<Vec<MemoryEntry>> {
        match scope {
            // Explicit caller intent wins — delegate unchanged.
            Some(_) => self.inner.search(query, scope, limit).await,
            // Core never sends a scope: substitute the bound project. With
            // no bound project this is the plain global-only search.
            None => {
                // Strict isolation over-fetches (cme caps recall at 20) and
                // post-filters: the store-level filter is "global + scope",
                // and global rows could otherwise crowd out scope hits.
                let fetch = if self.strict && self.project_id.is_some() {
                    MAX_RECALL_LIMIT
                } else {
                    limit
                };
                let mut hits = self
                    .inner
                    .engine()
                    .recall_in_scope(self.project_id.as_deref(), query, fetch)
                    .await
                    .map_err(map_err)?;
                if self.strict {
                    if let Some(scope) = &self.project_id {
                        hits.retain(|h| h.memory.project_id.as_deref() == Some(scope.as_str()));
                    }
                }
                hits.truncate(limit);
                Ok(hits_to_entries(hits))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use astra_memory::cme::store::InMemoryStore;

    fn provider() -> CmeMemoryProvider<InMemoryStore> {
        CmeMemoryProvider::new(Arc::new(MemoryEngine::new(InMemoryStore::new())))
    }

    fn entry(
        content: &str,
        scope: MemoryScope,
        metadata: serde_json::Map<String, serde_json::Value>,
    ) -> MemoryEntry {
        MemoryEntry {
            id: String::new(),
            scope,
            content: content.into(),
            created_at: 0,
            metadata,
        }
    }

    async fn store_preference(p: &CmeMemoryProvider<InMemoryStore>, content: &str) -> MemoryEntry {
        p.store(entry(content, MemoryScope::User, serde_json::Map::new()))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn store_pins_explicit_write_and_returns_stable_id() {
        let p = provider();
        let stored = store_preference(&p, "user prefers concise answers").await;
        assert!(stored.id.starts_with("mem_"));
        assert!(stored.created_at > 0);
        assert_eq!(stored.content, "user prefers concise answers");
    }

    #[tokio::test]
    async fn repeated_identical_store_never_duplicates() {
        let p = provider();
        let first = store_preference(&p, "user prefers concise answers").await;
        let second = store_preference(&p, "user prefers concise answers").await;
        assert_eq!(first.id, second.id);

        let hits = p.search("concise", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn unknown_kind_fails_fast_as_config_error() {
        let p = provider();
        let mut metadata = serde_json::Map::new();
        metadata.insert("kind".into(), serde_json::json!("project_context"));
        let err = p
            .store(entry("unsupported kind", MemoryScope::User, metadata))
            .await
            .unwrap_err();
        assert!(matches!(err, astra_error::Error::Config(_)));
    }

    #[tokio::test]
    async fn missing_kind_defaults_to_preference() {
        let p = provider();
        let stored = store_preference(&p, "user likes dark UI").await;
        assert!(!stored.id.is_empty());

        let hits = p.search("dark", None, 10).await.unwrap();
        assert_eq!(hits[0].metadata["kind"], serde_json::json!("preference"));
    }

    #[tokio::test]
    async fn search_returns_relevant_and_respects_limit() {
        let p = provider();
        store_preference(&p, "user prefers concise answers").await;
        store_preference(&p, "astra packs with casp-pack skill").await;

        let hits = p.search("concise", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].metadata["confidence"].as_f64().unwrap() > 0.0);

        let hits = p.search("astra", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn project_scope_does_not_leak_into_unscoped_search() {
        let p = provider();
        // No subject_id → stable "default" project, reachable via scope search.
        p.store(entry(
            "this project uses tauri v2",
            MemoryScope::Project,
            serde_json::Map::new(),
        ))
        .await
        .unwrap();

        // Project memories never leak into an unscoped (global-only) query.
        let hits = p.search("tauri", None, 10).await.unwrap();
        assert!(hits.is_empty());

        // They are visible inside their own project (fallback subject).
        let hits = p
            .search("tauri", Some(MemoryScope::Project), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].scope, MemoryScope::Project);
    }

    #[tokio::test]
    async fn custom_subject_id_not_reachable_via_scope_search() {
        let p = provider();
        let mut metadata = serde_json::Map::new();
        metadata.insert("subject_id".into(), serde_json::json!("p1"));
        p.store(entry(
            "campus ai uses rust gateway",
            MemoryScope::Project,
            metadata,
        ))
        .await
        .unwrap();

        // Search carries no caller metadata; the "default" fallback subject
        // never reaches a memory stored under a custom subject_id.
        let hits = p
            .search("gateway", Some(MemoryScope::Project), 10)
            .await
            .unwrap();
        assert!(hits.is_empty());
    }

    #[tokio::test]
    async fn session_scope_isolated_from_other_scopes() {
        let p = provider();
        p.store(entry(
            "本次会话生成的报告提纲",
            MemoryScope::Session,
            serde_json::Map::new(),
        ))
        .await
        .unwrap();

        // Session memories never leak into unscoped / user / project queries.
        assert!(p.search("提纲", None, 10).await.unwrap().is_empty());
        assert!(p
            .search("提纲", Some(MemoryScope::User), 10)
            .await
            .unwrap()
            .is_empty());
        assert!(p
            .search("提纲", Some(MemoryScope::Project), 10)
            .await
            .unwrap()
            .is_empty());

        // ...and are only visible when explicitly searching that session.
        let hits = p
            .search("提纲", Some(MemoryScope::Session), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].content, "本次会话生成的报告提纲");
    }

    #[tokio::test]
    async fn global_memory_visible_in_project_search() {
        let p = provider();
        store_preference(&p, "user prefers rust tooling").await;

        let hits = p
            .search("rust", Some(MemoryScope::Project), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].scope, MemoryScope::User);
    }

    /// Seed a project memory directly in the engine under a given project id
    /// (mirrors what the host writes via `set_thread_scope` + extraction).
    async fn seed_project_memory(
        p: &CmeMemoryProvider<InMemoryStore>,
        project: &str,
        content: &str,
    ) {
        p.engine()
            .remember(RememberRequest {
                content: content.into(),
                kind: MemoryKind::Fact,
                project_id: Some(project.into()),
                thread_id: None,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn bound_provider_surfaces_project_memory_to_unscoped_search() {
        let p = Arc::new(provider());
        store_preference(&p, "user prefers rust tooling").await;
        seed_project_memory(&p, "astra", "astra uses tauri v2 on desktop").await;
        seed_project_memory(&p, "campus", "campus ai uses a rust gateway").await;

        // Without a binding, core's scope=None search is global-only: the
        // project fact is invisible (existing isolation rule).
        assert!(p.search("tauri", None, 10).await.unwrap().is_empty());

        // Bound to "astra": preference (global) + this project's fact.
        let bound = ProjectBoundProvider::new(p.clone(), Some("astra".into()));
        let hits = bound.search("tauri", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].scope, MemoryScope::Project);

        // Other project's memories stay hidden even when bound.
        let hits = bound.search("gateway", None, 10).await.unwrap();
        assert!(hits.is_empty());

        // Preferences remain reachable through the binding.
        let hits = bound.search("rust tooling", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].scope, MemoryScope::User);
    }

    #[tokio::test]
    async fn bound_provider_without_project_delegates_global_only() {
        let p = Arc::new(provider());
        seed_project_memory(&p, "astra", "astra uses tauri v2 on desktop").await;

        let bound = ProjectBoundProvider::new(p.clone(), None);
        assert!(bound.search("tauri", None, 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn bound_provider_passes_explicit_scope_through() {
        let p = Arc::new(provider());
        p.store(entry(
            "this session generated an outline",
            MemoryScope::Session,
            serde_json::Map::new(),
        ))
        .await
        .unwrap();

        // Even bound to a project, an explicit Session scope must still reach
        // the session bucket — the binding only substitutes None.
        let bound = ProjectBoundProvider::new(p.clone(), Some("astra".into()));
        let hits = bound
            .search("outline", Some(MemoryScope::Session), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
    }

    /// Serve 页服务隔离（strict）：召回只见绑定作用域自己的记忆，
    /// 全局记忆也不注入 —— 新建服务必须零历史。
    #[tokio::test]
    async fn strict_provider_excludes_global_and_other_scopes() {
        let p = Arc::new(provider());
        store_preference(&p, "user prefers rust tooling").await;
        seed_project_memory(&p, "astra", "astra uses tauri v2 on desktop").await;
        seed_project_memory(&p, "serve-contact-1", "service one decided on sqlite").await;

        // 非严格绑定：全局 + 本项目（既有语义）。
        let bound = ProjectBoundProvider::new(p.clone(), Some("serve-contact-1".into()));
        let hits = bound.search("rust tooling", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1, "global preference visible without strict");

        // 严格绑定：全局与他人作用域都不可见，只有本服务自己的记忆。
        let strict = ProjectBoundProvider::new(p.clone(), Some("serve-contact-1".into())).strict();
        let hits = strict.search("rust tooling", None, 10).await.unwrap();
        assert!(hits.is_empty(), "global must be excluded in strict mode");
        let hits = strict.search("tauri", None, 10).await.unwrap();
        assert!(
            hits.is_empty(),
            "other scope must be excluded in strict mode"
        );
        let hits = strict.search("sqlite", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].scope, MemoryScope::Project);

        // 未绑定的 strict 仍是普通全局检索（没有可隔离的目标作用域）。
        let strict_global = ProjectBoundProvider::new(p.clone(), None).strict();
        let hits = strict_global
            .search("rust tooling", None, 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        let hits = strict_global.search("sqlite", None, 10).await.unwrap();
        assert!(hits.is_empty());
    }
}
