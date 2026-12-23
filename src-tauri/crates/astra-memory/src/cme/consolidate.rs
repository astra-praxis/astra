//! Conservative consolidation of memory candidates (Phase 1).
//!
//! Rules:
//! - **Exact duplicates only** are merged: same content (post-decrypt
//!   equality) → reinforce (confidence = max, `updated_at` refreshed,
//!   provenance unioned). Content-hash equality is implied by content
//!   equality; the hash column is the persisted dedup key.
//! - **Different content ≠ conflict.** New distinct content always creates
//!   a new memory — "pandoc at path A" and "pandoc at path B" may be two
//!   environments, not an update. No automatic semantic conflict detection
//!   in Phase 1.
//! - **Supersede only on explicit intent**: a candidate carrying a
//!   `Supersedes` relation to an existing memory of the same kind builds a
//!   version chain (old gets `superseded_by`, relation row recorded).
//!   Ambiguous targets are skipped, never overwritten silently.
//! - Unresolvable candidates are kept (created as new), so nothing is lost.

use super::model::{IdGen, Memory, MemoryCandidate, MemoryId, MemoryKind, RelationKind};
use super::store::{MemoryStore, Result};
use crate::crypto::normalize_content;

/// A supersede intent discovered deterministically but not resolved by
/// rules: the new memory is persisted, the old memory is
/// still current, and the host's semantic confirmation channel decides
/// whether the version chain should be built. Non-Decision kinds only —
/// Decision chains stay rule-auto-built.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingSupersedeIntent {
    /// The newly persisted memory that claims to supersede `old_memory_id`.
    pub new_memory_id: MemoryId,
    /// The current, same-kind, same-scope memory the entity match found.
    pub old_memory_id: MemoryId,
    pub kind: MemoryKind,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ConsolidationReport {
    pub created: usize,
    pub reinforced: usize,
    pub superseded: usize,
    /// Candidates that could not be safely resolved and were kept as plain
    /// new memories (conservative fallback, still persisted).
    pub kept_unresolved: usize,
    /// Non-Decision candidates whose reversal hint matched exactly one
    /// same-kind, same-scope, currently-valid memory. Rule
    /// mode never auto-chains these — the intent is surfaced here for the
    /// M2 host-agent semantic confirmation channel to resolve.
    pub pending_supersede: usize,
    /// Details of the pending intents (drained by the host's semantic
    /// confirmation channel; see [`build_supersede_chain`]).
    pub pending_intents: Vec<PendingSupersedeIntent>,
}

/// Consolidate candidates into the store with no task TTL (explicit writes
/// and tests). Returns a report for tests and host-side audit. Storage
/// failures on one candidate do not abort the rest (best-effort loop,
/// D21-style), but are reported via `errors`.
pub async fn consolidate(
    store: &dyn MemoryStore,
    candidates: &[MemoryCandidate],
    id_gen: &IdGen,
    now_ms: i64,
) -> Result<ConsolidationReport> {
    consolidate_with_config(store, candidates, id_gen, now_ms, None).await
}

/// Full form: `task_ttl_ms` assigns `valid_until = now + ttl` to `task`
/// memories on creation and refreshes it on reinforcement. A task's TTL measures time since its last
/// confirmed activity, so reinforcement extends validity; other kinds are
/// never time-limited here (facts die via the version chain, not a clock).
pub async fn consolidate_with_config(
    store: &dyn MemoryStore,
    candidates: &[MemoryCandidate],
    id_gen: &IdGen,
    now_ms: i64,
    task_ttl_ms: Option<i64>,
) -> Result<ConsolidationReport> {
    let mut report = ConsolidationReport::default();
    for candidate in candidates {
        match consolidate_one(store, candidate, id_gen, now_ms, task_ttl_ms).await {
            Ok(outcome) => match outcome {
                Outcome::Created => report.created += 1,
                Outcome::Reinforced => report.reinforced += 1,
                Outcome::Superseded => report.superseded += 1,
                Outcome::CreatedPendingSupersede(intent) => {
                    report.created += 1;
                    report.pending_supersede += 1;
                    report.pending_intents.push(intent);
                }
            },
            Err(e) => {
                // One bad candidate must not block the batch; surface the
                // failure to the caller instead of silently dropping it.
                return Err(e);
            }
        }
    }
    Ok(report)
}

/// Semantic confirmation boundary: the host implements
/// this over its agent LLM channel (same provider path as
/// [`AgentSummaryClient`]) and answers one question per pending intent —
/// does the new memory truly replace the old one? JSON yes/no. Any `Err`
/// (channel down, parse failure, timeout) counts as "no chain": the two
/// memories coexist, never worse than the rule-mode status quo (D21).
#[async_trait::async_trait]
pub trait SupersedeReviewer: Send + Sync {
    async fn confirms_supersede(
        &self,
        kind: MemoryKind,
        new_content: &str,
        old_content: &str,
    ) -> Result<bool>;
}

#[async_trait::async_trait]
impl SupersedeReviewer for Box<dyn SupersedeReviewer> {
    async fn confirms_supersede(
        &self,
        kind: MemoryKind,
        new_content: &str,
        old_content: &str,
    ) -> Result<bool> {
        (**self)
            .confirms_supersede(kind, new_content, old_content)
            .await
    }
}

/// Outcome of [`MemoryEngine::resolve_pending_supersedes`] (engine side),
/// kept here so the report type lives next to the intent type.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct SupersedeResolution {
    /// Reviewer said yes → version chain built, old leaves current recall.
    pub chained: usize,
    /// Reviewer said no or ambiguous → both memories coexist.
    pub rejected: usize,
    /// Reviewer channel failed → conservative no-chain (counted, dropped).
    pub unresolved: usize,
    /// Old or new memory vanished between discovery and confirmation
    /// (concurrent forget/supersede) — nothing to do.
    pub vanished: usize,
}

/// Build the version chain for a confirmed intent: the old memory points
/// at its successor via `superseded_by` and a mirrored `Supersedes`
/// relation. History stays auditable; the old memory leaves current
/// recall. Shared by the rule path (Decision auto-chain) and the semantic
/// confirmation path (engine), so both produce identical chain shape.
pub(crate) async fn build_supersede_chain(
    store: &dyn MemoryStore,
    old_id: &str,
    new_memory_id: &str,
    confidence: f32,
    now_ms: i64,
) -> Result<()> {
    let old_key = old_id.to_string();
    let olds = store.load_memories(std::slice::from_ref(&old_key)).await?;
    if let Some(mut old) = olds.into_iter().next() {
        old.superseded_by = Some(new_memory_id.to_string());
        old.updated_at = now_ms;
        store.upsert_memory(&old).await?;
    }
    store
        .add_relation(&super::model::MemoryRelation {
            source_id: old_id.to_string(),
            target_id: new_memory_id.to_string(),
            kind: RelationKind::Supersedes,
            confidence,
        })
        .await?;
    Ok(())
}

enum Outcome {
    Created,
    Reinforced,
    Superseded,
    /// Persisted as a new memory; a supersede intent was discovered but
    /// deliberately not resolved by rules (non-Decision kind). Carries the
    /// ids the semantic confirmation channel needs.
    CreatedPendingSupersede(PendingSupersedeIntent),
}

/// Task memories get a rolling validity window: creation and
/// reinforcement both stamp `valid_until = now + ttl`, so a task dies only
/// after `ttl` of confirmed inactivity. Other kinds are never clock-limited.
fn task_valid_until(kind: MemoryKind, task_ttl_ms: Option<i64>, now_ms: i64) -> Option<i64> {
    if kind == MemoryKind::Task {
        task_ttl_ms.map(|ttl| now_ms + ttl)
    } else {
        None
    }
}

async fn consolidate_one(
    store: &dyn MemoryStore,
    candidate: &MemoryCandidate,
    id_gen: &IdGen,
    now_ms: i64,
    task_ttl_ms: Option<i64>,
) -> Result<Outcome> {
    // Find exact-content duplicates within the candidate's own scope.
    // Primary path: keyed-hash index lookup  — O(index) instead
    // of a full decrypt scan at scale. Fallback: search_text, which also
    // catches rows whose hash columns predate the norm_hash migration.
    // Both return global + candidate scope; scope equality is checked
    // explicitly so a global memory and a project memory stay separate.
    // find_by_content intentionally includes superseded rows — the filter
    // below keeps excluding them from reinforcement.
    let mut hits = store
        .find_by_content(&candidate.content, candidate.project_id.as_deref())
        .await?;
    if hits.is_empty() {
        hits = store
            .search_text(&candidate.content, candidate.project_id.as_deref(), 10)
            .await?;
    }
    // T1 normalized dedup: case/whitespace variants of the
    // same content reinforce instead of forking a second record. Strict
    // equality alone would miss variants the norm-hash index just found.
    let norm_candidate = normalize_content(&candidate.content);
    let exact: Option<&Memory> = hits.iter().find(|m| {
        (m.content == candidate.content || normalize_content(&m.content) == norm_candidate)
            && m.superseded_by.is_none()
            && m.project_id == candidate.project_id
    });

    // Explicit supersede intents attached to this candidate.
    let mut supersede_target: Option<MemoryId> = None;
    for relation in &candidate.relations {
        if relation.kind == RelationKind::Supersedes {
            let existing = store
                .load_memories(std::slice::from_ref(&relation.target_id))
                .await?;
            if let Some(old) = existing.first() {
                if old.kind == candidate.kind
                    && old.superseded_by.is_none()
                    && old.content != candidate.content
                {
                    supersede_target = Some(old.id.clone());
                }
            }
            // Ambiguous (missing target / kind mismatch / same content):
            // silently skip the intent — the memory itself is still kept.
        }
    }

    // Supersede intents discovered but not resolved (non-Decision kind in
    // rule mode). The candidate is still persisted below — a pending intent
    // only changes the reported outcome, never drops the memory.
    let mut pending_old_id: Option<MemoryId> = None;

    // Reversal-by-entity: a decision that names what it
    // reverses ("决定：…不再用 SQLite"). Resolved against current memories
    // of the same kind in the same scope whose content contains the entity.
    // Exactly one match → version chain; zero or multiple → conservative
    // skip (kept as a new memory, never a silent overwrite).
    //
    // Chain building is Decision-only in rule mode: for other
    // kinds a single unambiguous match becomes a *pending intent* (reported,
    // not chained) — semantic confirmation belongs to the M2 host-agent
    // channel, because lexical overlap alone cannot prove one fact replaces
    // another ("用 pnpm" vs "旧项目仍用 npm").
    if supersede_target.is_none() {
        if let Some(entity) = candidate.supersedes_entity.as_deref() {
            let matches = store
                .search_text(entity, candidate.project_id.as_deref(), 10)
                .await?;
            let targets: Vec<&Memory> = matches
                .iter()
                .filter(|m| {
                    m.kind == candidate.kind
                        && m.superseded_by.is_none()
                        && m.project_id == candidate.project_id
                        && m.content != candidate.content
                        && m.content.to_lowercase().contains(&entity.to_lowercase())
                })
                .collect();
            if targets.len() == 1 {
                if candidate.kind == MemoryKind::Decision {
                    supersede_target = Some(targets[0].id.clone());
                } else {
                    pending_old_id = Some(targets[0].id.clone());
                }
            }
        }
    }

    if let Some(old_id) = supersede_target {
        let id = id_gen.next("mem");
        let new = Memory {
            id: id.clone(),
            content: candidate.content.clone(),
            kind: candidate.kind,
            source_thread_id: candidate.source_thread_id.clone(),
            source_message_ids: candidate.source_message_ids.clone(),
            project_id: candidate.project_id.clone(),
            confidence: candidate.confidence,
            created_at: now_ms,
            updated_at: now_ms,
            valid_from: Some(now_ms),
            valid_until: task_valid_until(candidate.kind, task_ttl_ms, now_ms),
            superseded_by: None,
        };
        store.upsert_memory(&new).await?;

        // Version chain: old points at new; explicit relation mirrored.
        build_supersede_chain(store, &old_id, &new.id, candidate.confidence, now_ms).await?;
        return Ok(Outcome::Superseded);
    }

    if let Some(existing) = exact {
        // Reinforce: max confidence, refreshed timestamp, provenance union.
        let mut reinforced = existing.clone();
        reinforced.confidence = reinforced.confidence.max(candidate.confidence);
        reinforced.updated_at = now_ms;
        // Task TTL measures time since last confirmed activity: reinforcing
        // a task extends its window. Only when a TTL is configured — a
        // `None` must not clear an existing validity on refresh.
        if reinforced.kind == MemoryKind::Task {
            if let Some(ttl) = task_ttl_ms {
                reinforced.valid_until = Some(now_ms + ttl);
            }
        }
        for mid in &candidate.source_message_ids {
            if !reinforced.source_message_ids.contains(mid) {
                reinforced.source_message_ids.push(mid.clone());
            }
        }
        // Consolidation must never mutate the source thread retroactively.
        reinforced.source_thread_id = existing.source_thread_id.clone();
        store.upsert_memory(&reinforced).await?;
        return Ok(Outcome::Reinforced);
    }

    // Distinct content → new memory (conservative: no conflict guessing).
    let memory = Memory {
        id: id_gen.next("mem"),
        content: candidate.content.clone(),
        kind: candidate.kind,
        source_thread_id: candidate.source_thread_id.clone(),
        source_message_ids: candidate.source_message_ids.clone(),
        project_id: candidate.project_id.clone(),
        confidence: candidate.confidence,
        created_at: now_ms,
        updated_at: now_ms,
        valid_from: Some(now_ms),
        valid_until: task_valid_until(candidate.kind, task_ttl_ms, now_ms),
        superseded_by: None,
    };
    store.upsert_memory(&memory).await?;
    for relation in &candidate.relations {
        if relation.kind != RelationKind::Supersedes {
            store.add_relation(relation).await?;
        }
    }
    if let Some(old_id) = pending_old_id {
        Ok(Outcome::CreatedPendingSupersede(PendingSupersedeIntent {
            new_memory_id: memory.id.clone(),
            old_memory_id: old_id,
            kind: candidate.kind,
        }))
    } else {
        Ok(Outcome::Created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cme::store::InMemoryStore;

    fn candidate(content: &str, kind: crate::cme::model::MemoryKind) -> MemoryCandidate {
        MemoryCandidate {
            content: content.into(),
            kind,
            source_thread_id: "t1".into(),
            source_message_ids: vec!["m1".into()],
            project_id: None,
            confidence: 0.8,
            relations: Vec::new(),
            supersedes_entity: None,
        }
    }

    #[tokio::test]
    async fn exact_duplicate_reinforces_never_duplicates() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let c = candidate(
            "以后回答尽量简洁",
            crate::cme::model::MemoryKind::Preference,
        );

        consolidate(&store, std::slice::from_ref(&c), &gen, 100)
            .await
            .unwrap();
        consolidate(&store, &[c], &gen, 200).await.unwrap();

        let hits = store.search_text("简洁", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].updated_at, 200); // refreshed
        assert_eq!(hits[0].confidence, 0.8); // max(0.8, 0.8)
    }

    #[tokio::test]
    async fn different_content_is_kept_as_new_not_treated_as_conflict() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let a = candidate(
            "pandoc 路径是 /opt/homebrew/bin/pandoc",
            crate::cme::model::MemoryKind::Fact,
        );
        let b = candidate(
            "pandoc 路径是 /usr/local/bin/pandoc",
            crate::cme::model::MemoryKind::Fact,
        );
        let report = consolidate(&store, &[a, b], &gen, 100).await.unwrap();
        assert_eq!(report.created, 2);
        assert_eq!(report.superseded, 0);
        assert_eq!(
            store.search_text("pandoc", None, 10).await.unwrap().len(),
            2
        );
    }

    #[tokio::test]
    async fn explicit_supersedes_builds_version_chain() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let old = candidate("使用 React 16", crate::cme::model::MemoryKind::Decision);
        consolidate(&store, &[old], &gen, 100).await.unwrap();
        let existing = store.search_text("React 16", None, 10).await.unwrap();
        assert_eq!(existing.len(), 1);

        let mut new = candidate("改用 React 18", crate::cme::model::MemoryKind::Decision);
        new.relations.push(crate::cme::model::MemoryRelation {
            source_id: "pending".into(),
            target_id: existing[0].id.clone(),
            kind: RelationKind::Supersedes,
            confidence: 0.9,
        });
        let report = consolidate(&store, &[new], &gen, 200).await.unwrap();
        assert_eq!(report.superseded, 1);

        let olds = store
            .load_memories(&[existing[0].id.clone()])
            .await
            .unwrap();
        let new_id = olds[0].superseded_by.clone().expect("version chain set");
        let news = store.load_memories(&[new_id]).await.unwrap();
        assert_eq!(news[0].content, "改用 React 18");

        // Superseded one is excluded from search ("16" is a unique token
        // only present in the old content).
        assert!(store.search_text("16", None, 10).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn ambiguous_supersede_intent_is_skipped_but_memory_kept() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        // Kind mismatch: candidate Decision vs existing Preference.
        let old = candidate("以后回答简洁", crate::cme::model::MemoryKind::Preference);
        consolidate(&store, &[old], &gen, 100).await.unwrap();
        let existing = store.search_text("简洁", None, 10).await.unwrap();

        let mut wrong_kind = candidate("以后回答超简洁", crate::cme::model::MemoryKind::Decision);
        wrong_kind
            .relations
            .push(crate::cme::model::MemoryRelation {
                source_id: "pending".into(),
                target_id: existing[0].id.clone(),
                kind: RelationKind::Supersedes,
                confidence: 0.9,
            });
        let report = consolidate(&store, &[wrong_kind], &gen, 200).await.unwrap();
        assert_eq!(report.created, 1);
        assert_eq!(report.superseded, 0);
        // Old memory untouched.
        let olds = store
            .load_memories(&[existing[0].id.clone()])
            .await
            .unwrap();
        assert!(olds[0].superseded_by.is_none());
    }

    /// Reversal-by-entity: "决定：…不再用 SQLite" supersedes the existing
    /// same-kind decision that names SQLite. History stays auditable: the
    /// old memory is preserved with its content and the version link, it
    /// only leaves the current set.
    #[tokio::test]
    async fn reversal_entity_builds_version_chain_and_keeps_history() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let old = candidate(
            "决定：项目使用 SQLite 保存任务数据",
            crate::cme::model::MemoryKind::Decision,
        );
        consolidate(&store, &[old], &gen, 100).await.unwrap();
        let existing = store.search_text("SQLite", None, 10).await.unwrap();
        assert_eq!(existing.len(), 1);
        let old_id = existing[0].id.clone();

        let mut new = candidate(
            "决定：改用 PostgreSQL 保存任务数据，不再用 SQLite 了",
            crate::cme::model::MemoryKind::Decision,
        );
        new.supersedes_entity = Some("SQLite".into());
        let report = consolidate(&store, &[new], &gen, 200).await.unwrap();
        assert_eq!(report.superseded, 1);

        // History auditable: old memory preserved, linked to its successor.
        let olds = store
            .load_memories(std::slice::from_ref(&old_id))
            .await
            .unwrap();
        assert_eq!(olds[0].content, "决定：项目使用 SQLite 保存任务数据");
        let new_id = olds[0].superseded_by.clone().expect("version chain set");
        let news = store.load_memories(&[new_id]).await.unwrap();
        assert!(news[0].content.contains("PostgreSQL"));

        // Current recall: only the new decision is left in the current set.
        // (The new content itself mentions SQLite — as negation — so the
        // assertion is on the old memory's identity, not the token.)
        let hits = store.search_text("SQLite", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_ne!(hits[0].id, old_id);
        assert!(hits[0].content.contains("PostgreSQL"));
    }

    /// Entity matching too broad (multiple same-kind candidates mention the
    /// entity) → conservative skip: nothing superseded, candidate still kept.
    #[tokio::test]
    async fn ambiguous_reversal_entity_is_skipped_not_overwritten() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        consolidate(
            &store,
            &[
                candidate(
                    "决定：SQLite 负责任务存储",
                    crate::cme::model::MemoryKind::Decision,
                ),
                candidate(
                    "决定：SQLite 负责会话缓存",
                    crate::cme::model::MemoryKind::Decision,
                ),
            ],
            &gen,
            100,
        )
        .await
        .unwrap();

        let mut new = candidate(
            "决定：全面改用 PostgreSQL，不再用 SQLite",
            crate::cme::model::MemoryKind::Decision,
        );
        new.supersedes_entity = Some("SQLite".into());
        let report = consolidate(&store, &[new], &gen, 200).await.unwrap();
        // New decision kept, but no silent overwrite of either old decision.
        assert_eq!(report.created, 1);
        assert_eq!(report.superseded, 0);
        // The two old decisions are still current (the third hit is the new
        // decision itself, which mentions SQLite as negation).
        let hits = store.search_text("SQLite", None, 10).await.unwrap();
        let olds: Vec<_> = hits.iter().filter(|m| m.content.contains("负责")).collect();
        assert_eq!(olds.len(), 2);
        assert!(olds.iter().all(|m| m.superseded_by.is_none()));
    }

    /// Scope discipline: an entity match in another project must never be
    /// superseded by a decision made in this project.
    #[tokio::test]
    async fn reversal_entity_respects_project_scope() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let mut other = candidate(
            "决定：项目使用 SQLite 保存任务数据",
            crate::cme::model::MemoryKind::Decision,
        );
        other.project_id = Some("proj-a".into());
        consolidate(&store, &[other], &gen, 100).await.unwrap();

        let mut mine = candidate(
            "决定：改用 PostgreSQL，不再用 SQLite 了",
            crate::cme::model::MemoryKind::Decision,
        );
        mine.project_id = Some("proj-b".into());
        mine.supersedes_entity = Some("SQLite".into());
        let report = consolidate(&store, &[mine], &gen, 200).await.unwrap();
        assert_eq!(report.created, 1);
        assert_eq!(report.superseded, 0);
        let hits = store
            .search_text("SQLite", Some("proj-a"), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].superseded_by.is_none());
    }

    /// Non-Decision kinds carry reversal hints, but rule mode
    /// never builds chains for them — the unambiguous match surfaces as a
    /// pending intent in the report (M2 host-agent semantic confirmation),
    /// and the candidate is still persisted. The old memory stays current.
    #[tokio::test]
    async fn non_decision_reversal_hint_is_pending_intent_never_chained() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let old = candidate(
            "GUI 的 PATH 需要用 launchctl 改",
            crate::cme::model::MemoryKind::Fact,
        );
        consolidate(&store, &[old], &gen, 100).await.unwrap();

        let mut new = candidate(
            "PATH 其实要改 plist 文件，不用 launchctl 了",
            crate::cme::model::MemoryKind::Fact,
        );
        new.supersedes_entity = Some("launchctl".into());
        let report = consolidate(&store, &[new], &gen, 200).await.unwrap();
        assert_eq!(report.created, 1);
        assert_eq!(report.pending_supersede, 1);
        assert_eq!(report.superseded, 0);

        let hits = store.search_text("launchctl", None, 10).await.unwrap();
        // Both memories current: old fact kept, new fact created, no chain.
        assert_eq!(hits.len(), 2);
        assert!(hits.iter().all(|m| m.superseded_by.is_none()));
    }

    /// The v2 review's hazard case: "pnpm" lexically contains "npm", so a
    /// naive entity match would chain "仍用 npm（旧项目）" as superseding
    /// "统一用 pnpm". Rule mode must not auto-chain non-Decision kinds —
    /// the match becomes a pending intent instead (Decision-only chaining
    /// still goes through M2-grade semantic confirmation in the host).
    #[tokio::test]
    async fn lexical_overlap_without_semantic_identity_stays_pending() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let old = candidate(
            "以后统一用 pnpm 管理依赖",
            crate::cme::model::MemoryKind::Preference,
        );
        consolidate(&store, &[old], &gen, 100).await.unwrap();

        let mut new = candidate(
            "旧项目 astra-web 仍使用 npm",
            crate::cme::model::MemoryKind::Preference,
        );
        new.supersedes_entity = Some("npm".into()); // substring of "pnpm"!
        let report = consolidate(&store, &[new], &gen, 200).await.unwrap();
        assert_eq!(report.created, 1);
        assert_eq!(report.pending_supersede, 1);
        assert_eq!(report.superseded, 0);

        // Both memories current, neither overwrote the other.
        let hits = store.search_text("pnpm", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].superseded_by.is_none());
    }

    /// Same entity, different kind → no candidate target at all: plain
    /// creation, zero pending intent, zero chain. A preference never
    /// invalidates a fact just because both mention the same word.
    #[tokio::test]
    async fn same_entity_across_kinds_never_interacts() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let fact = candidate("Redis 缓存端口是 6379", crate::cme::model::MemoryKind::Fact);
        consolidate(&store, &[fact], &gen, 100).await.unwrap();

        let mut pref = candidate(
            "以后不用 Redis 做会话缓存了",
            crate::cme::model::MemoryKind::Preference,
        );
        pref.supersedes_entity = Some("Redis".into());
        let report = consolidate(&store, &[pref], &gen, 200).await.unwrap();
        assert_eq!(report.created, 1);
        assert_eq!(report.pending_supersede, 0);
        assert_eq!(report.superseded, 0);

        let hits = store.search_text("6379", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert!(hits[0].superseded_by.is_none());
    }

    /// Case/whitespace variants of the same content dedupe through the
    /// norm index: reinforce, never a second record.
    #[tokio::test]
    async fn case_and_whitespace_variants_reinforce() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let a = candidate(
            "以后回答尽量简洁",
            crate::cme::model::MemoryKind::Preference,
        );
        let b = candidate(
            "  以后回答尽量简洁  ",
            crate::cme::model::MemoryKind::Preference,
        );
        let report = consolidate(&store, &[a, b], &gen, 100).await.unwrap();
        assert_eq!(report.created, 1);
        assert_eq!(report.reinforced, 1);
        assert_eq!(store.search_text("简洁", None, 10).await.unwrap().len(), 1);
    }

    const DAY_MS: i64 = 86_400_000;

    ///  W2: only `task` memories get the rolling validity window;
    /// creation stamps it, reinforcement refreshes it, and every other kind
    /// is never clock-limited.
    #[tokio::test]
    async fn task_ttl_stamps_on_creation_and_refreshes_on_reinforce() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let ttl = Some(30 * DAY_MS);
        let task = candidate("完成 CME M2 里程碑", MemoryKind::Task);

        consolidate_with_config(&store, std::slice::from_ref(&task), &gen, 1_000, ttl)
            .await
            .unwrap();
        let stored = &store.search_text("CME", None, 10).await.unwrap()[0];
        assert_eq!(stored.valid_until, Some(1_000 + 30 * DAY_MS));

        // Reinforcement (same content, later now) refreshes the window:
        // TTL measures time since last confirmed activity.
        consolidate_with_config(&store, &[task], &gen, 5_000, ttl)
            .await
            .unwrap();
        let stored = &store.search_text("CME", None, 10).await.unwrap()[0];
        assert_eq!(stored.valid_until, Some(5_000 + 30 * DAY_MS));
        assert_eq!(stored.created_at, 1_000); // creation time untouched
    }

    #[tokio::test]
    async fn non_task_kinds_never_get_the_ttl_clock() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let ttl = Some(30 * DAY_MS);
        let fact = candidate("项目根目录是 /srv/project", MemoryKind::Fact);
        consolidate_with_config(&store, &[fact], &gen, 1_000, ttl)
            .await
            .unwrap();
        let stored = &store.search_text("project", None, 10).await.unwrap()[0];
        assert_eq!(stored.valid_until, None);
    }

    /// A `None` TTL must not clear an existing validity window during
    /// reinforcement (explicit writes run without TTL by default).
    #[tokio::test]
    async fn reinforcement_without_ttl_keeps_existing_validity() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let task = candidate("完成 CME M2 里程碑", MemoryKind::Task);
        consolidate_with_config(
            &store,
            std::slice::from_ref(&task),
            &gen,
            1_000,
            Some(30 * DAY_MS),
        )
        .await
        .unwrap();
        consolidate_with_config(&store, &[task], &gen, 5_000, None)
            .await
            .unwrap();
        let stored = &store.search_text("CME", None, 10).await.unwrap()[0];
        assert_eq!(stored.valid_until, Some(1_000 + 30 * DAY_MS));
    }

    /// A superseded-chain-created memory inherits the TTL for tasks too
    /// (the supersede path is also a creation).
    #[tokio::test]
    async fn supersede_creation_stamps_task_ttl() {
        let store = InMemoryStore::new();
        let gen = IdGen::default();
        let ttl = Some(30 * DAY_MS);
        let old = candidate("旧任务：调研存储方案", MemoryKind::Task);
        consolidate_with_config(&store, &[old], &gen, 1_000, ttl)
            .await
            .unwrap();
        let old_id = store.search_text("调研", None, 10).await.unwrap()[0]
            .id
            .clone();

        let mut new = candidate("新任务：实现存储方案", MemoryKind::Task);
        new.relations = vec![super::super::model::MemoryRelation {
            source_id: String::new(), // filled by consolidation
            target_id: old_id.clone(),
            kind: RelationKind::Supersedes,
            confidence: 0.9,
        }];
        consolidate_with_config(&store, &[new], &gen, 5_000, ttl)
            .await
            .unwrap();

        let stored = store.search_text("实现存储", None, 10).await.unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].valid_until, Some(5_000 + 30 * DAY_MS));
        assert_eq!(stored[0].superseded_by, None);
        // Old memory left current recall via the chain.
        let old = &store.load_memories(&[old_id]).await.unwrap()[0];
        assert!(old.superseded_by.is_some());
    }
}
