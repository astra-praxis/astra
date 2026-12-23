//! Bounded, staged recall.
//!
//! Pipeline: full-text match → one-hop relation expansion → dedup +
//! validity filter + ranking → hard limit. No model in the loop by default;
//! `MatchMethod::Semantic` is a placeholder for the optional embedding
//! stage (Phase 3). Ranking is a pure function so it can be unit-tested
//! independently of any store.

use serde::{Deserialize, Serialize};

use super::model::Memory;
use super::store::{MemoryStore, Result};

#[derive(Debug, Clone, Default)]
pub struct RecallRequest {
    pub query: String,
    pub thread_id: Option<String>,
    pub project_id: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchMethod {
    Exact,
    FullText,
    Relation,
    Semantic,
}

#[derive(Debug, Clone)]
pub struct RecalledMemory {
    pub memory: Memory,
    pub score: f32,
    pub matched_by: MatchMethod,
    /// Traversal depth: 0 = direct hit, 1/2 = relation hops.
    pub depth: u8,
}

/// Relative scoring weights. Kept simple and configurable; re-tune after
/// measuring real recall quality, not upfront.
#[derive(Debug, Clone, Copy)]
pub struct RecallWeights {
    pub direct_hit: f32,
    pub relation_hop: f32,
    pub confidence: f32,
    pub recency: f32,
}

impl Default for RecallWeights {
    fn default() -> Self {
        Self {
            direct_hit: 1.0,
            relation_hop: 0.5,
            confidence: 0.3,
            recency: 0.2,
        }
    }
}

/// Recall is bounded: this is the hard ceiling for injection size.
const MAX_LIMIT: usize = 20;

/// Is `memory` currently valid at `now_ms`? Superseded memories and
/// expired validity windows are never injected as current facts.
fn is_currently_valid(memory: &Memory, now_ms: i64) -> bool {
    if memory.superseded_by.is_some() {
        return false;
    }
    if let Some(until) = memory.valid_until {
        if until <= now_ms {
            return false;
        }
    }
    if let Some(from) = memory.valid_from {
        if from > now_ms {
            return false;
        }
    }
    true
}

/// Recency score in [0, 1]: full score for memories touched in the last
/// day, decaying to zero after ~90 days.
fn recency_score(updated_at: i64, now_ms: i64) -> f32 {
    if updated_at <= 0 || now_ms <= updated_at {
        return 1.0;
    }
    let age_days = ((now_ms - updated_at) as f64 / 86_400_000.0) as f32;
    (1.0 - age_days / 90.0).clamp(0.0, 1.0)
}

/// Pure ranking: dedup by id (closer hits win over farther ones), drop
/// non-current memories, sort by score, truncate to `limit`.
/// `hop1`/`hop2` are relation-expanded memories with per-hop decay applied
/// to the base score.
pub fn rank_and_deduplicate(
    direct: Vec<Memory>,
    hop1: Vec<Memory>,
    hop2: Vec<Memory>,
    weights: &RecallWeights,
    now_ms: i64,
    limit: usize,
) -> Vec<RecalledMemory> {
    let mut by_id: std::collections::HashMap<String, RecalledMemory> =
        std::collections::HashMap::new();

    for m in direct {
        if !is_currently_valid(&m, now_ms) {
            continue;
        }
        let score = weights.direct_hit
            + weights.confidence * m.confidence
            + weights.recency * recency_score(m.updated_at, now_ms);
        by_id.insert(
            m.id.clone(),
            RecalledMemory {
                memory: m,
                score,
                matched_by: MatchMethod::FullText,
                depth: 0,
            },
        );
    }

    for (candidates, base, depth) in [
        (&hop1, weights.relation_hop, 1u8),
        (&hop2, weights.relation_hop * 0.5, 2u8),
    ] {
        for m in candidates {
            if !is_currently_valid(m, now_ms) || by_id.contains_key(&m.id) {
                continue;
            }
            let score = base
                + weights.confidence * m.confidence
                + weights.recency * recency_score(m.updated_at, now_ms);
            by_id.insert(
                m.id.clone(),
                RecalledMemory {
                    memory: m.clone(),
                    score,
                    matched_by: MatchMethod::Relation,
                    depth,
                },
            );
        }
    }

    let mut ranked: Vec<RecalledMemory> = by_id.into_values().collect();
    ranked.sort_by(|a, b| b.score.total_cmp(&a.score));
    ranked.truncate(limit);
    ranked
}

/// Deterministic query expansion via aliases: for every alias
/// pair whose either side appears in the query, append the other side.
/// Pure string matching — no model, no embeddings.
pub fn expand_query(query: &str, aliases: &[(String, String)]) -> String {
    if aliases.is_empty() {
        return query.to_string();
    }
    let mut parts = vec![query.to_string()];
    for (alias, canonical) in aliases {
        if alias.is_empty() || canonical.is_empty() {
            continue;
        }
        if query.contains(alias.as_str()) && !query.contains(canonical.as_str()) {
            parts.push(canonical.clone());
        } else if query.contains(canonical.as_str()) && !query.contains(alias.as_str()) {
            parts.push(alias.clone());
        }
    }
    parts.join(" ")
}

/// Run the staged recall flow against a store. Relation expansion is two
/// hops, each bounded by `limit` and scope-filtered — no unbounded graph
/// traversal. `request.project_id` drives scope isolation: `None` sees only
/// global memories.
pub async fn recall(
    store: &dyn MemoryStore,
    request: &RecallRequest,
    weights: &RecallWeights,
    now_ms: i64,
) -> Result<Vec<RecalledMemory>> {
    let limit = request.limit.clamp(1, MAX_LIMIT);
    if request.query.trim().is_empty() {
        return Ok(Vec::new());
    }

    let expanded_query = expand_query(&request.query, &store.list_aliases().await?);
    let direct = store
        .search_text(&expanded_query, request.project_id.as_deref(), limit)
        .await?;

    // Two-hop relation expansion with per-hop score decay. Every hop is
    // scope-filtered, so relations never leak memories across projects.
    let mut hop1: Vec<Memory> = Vec::new();
    let mut hop2: Vec<Memory> = Vec::new();
    let ids: Vec<String> = direct.iter().map(|m| m.id.clone()).collect();
    if !ids.is_empty() {
        hop1 = store
            .load_related(&ids, request.project_id.as_deref(), limit)
            .await?;
        let hop1_ids: Vec<String> = hop1.iter().map(|m| m.id.clone()).collect();
        if !hop1_ids.is_empty() {
            hop2 = store
                .load_related(&hop1_ids, request.project_id.as_deref(), limit)
                .await?;
        }
    }

    Ok(rank_and_deduplicate(
        direct, hop1, hop2, weights, now_ms, limit,
    ))
}

/// Convenience wrapper with default weights and wall-clock time.
pub async fn recall_now(
    store: &dyn MemoryStore,
    request: &RecallRequest,
) -> Result<Vec<RecalledMemory>> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    recall(store, request, &RecallWeights::default(), now_ms).await
}

#[cfg(test)]
mod tests {
    use super::super::model::{MemoryKind, RelationKind};
    use super::*;

    fn memory(id: &str, content: &str, updated_at: i64) -> Memory {
        Memory {
            id: id.into(),
            content: content.into(),
            kind: MemoryKind::Experience,
            source_thread_id: "t1".into(),
            source_message_ids: vec![],
            project_id: None,
            confidence: 0.8,
            created_at: updated_at,
            updated_at,
            valid_from: None,
            valid_until: None,
            superseded_by: None,
        }
    }

    const NOW: i64 = 1_760_000_000_000;

    #[test]
    fn direct_hits_beat_relation_hits_and_dedup() {
        let direct = vec![memory("a", "PATH problem", NOW)];
        let mut dup = memory("a", "PATH problem", NOW);
        dup.confidence = 0.99;
        let related = vec![dup, memory("b", "PATH fix", NOW)];

        let ranked =
            rank_and_deduplicate(direct, related, vec![], &RecallWeights::default(), NOW, 10);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0].memory.id, "a");
        assert_eq!(ranked[0].matched_by, MatchMethod::FullText);
        assert_eq!(ranked[0].depth, 0);
        assert_eq!(ranked[1].memory.id, "b");
        assert_eq!(ranked[1].matched_by, MatchMethod::Relation);
        assert_eq!(ranked[1].depth, 1);
    }

    #[test]
    fn hop2_scores_below_hop1_but_survives() {
        let hop1 = vec![memory("h1", "alpha one", NOW)];
        let hop2 = vec![memory("h2", "beta two", NOW)];
        let ranked = rank_and_deduplicate(vec![], hop1, hop2, &RecallWeights::default(), NOW, 10);
        assert_eq!(ranked[0].memory.id, "h1");
        assert_eq!(ranked[0].depth, 1);
        assert_eq!(ranked[1].memory.id, "h2");
        assert_eq!(ranked[1].depth, 2);
        assert!(ranked[1].score < ranked[0].score);
    }

    #[test]
    fn expired_and_superseded_memories_are_never_injected() {
        let mut expired = memory("e", "old fact", NOW);
        expired.valid_until = Some(NOW - 1);
        let mut superseded = memory("s", "old tool path", NOW);
        superseded.superseded_by = Some("new".into());

        let ranked = rank_and_deduplicate(
            vec![expired, superseded],
            vec![],
            vec![],
            &RecallWeights::default(),
            NOW,
            10,
        );
        assert!(ranked.is_empty());
    }

    #[test]
    fn recency_decays_but_confidence_still_ranks() {
        let recent = memory("recent", "a", NOW - 86_400_000); // 1 day old
        let old = memory("old", "b", NOW - 90 * 86_400_000); // ~90 days old
        let ranked = rank_and_deduplicate(
            vec![old.clone(), recent.clone()],
            vec![],
            vec![],
            &RecallWeights::default(),
            NOW,
            10,
        );
        assert_eq!(ranked[0].memory.id, "recent");
        // Old memory survives but scores lower.
        assert_eq!(ranked.len(), 2);
        assert!(ranked[1].score < ranked[0].score);
        assert_eq!(ranked[1].memory.id, "old");
    }

    #[tokio::test]
    async fn recall_expands_relations_and_respects_limit() {
        let store = super::super::store::InMemoryStore::new();
        for (id, content) in [
            ("a", "GUI PATH differs from terminal"),
            ("b", "fix: launchctl setenv"),
            ("c", "unrelated note"),
        ] {
            store
                .upsert_memory(&memory(id, content, NOW))
                .await
                .unwrap();
        }
        store
            .add_relation(&super::super::model::MemoryRelation {
                source_id: "a".into(),
                target_id: "b".into(),
                kind: RelationKind::SolvedBy,
                confidence: 0.9,
            })
            .await
            .unwrap();

        let request = RecallRequest {
            query: "GUI PATH".into(),
            thread_id: None,
            project_id: None,
            limit: 10,
        };
        let hits = recall(&store, &request, &RecallWeights::default(), NOW)
            .await
            .unwrap();
        let ids: Vec<&str> = hits.iter().map(|h| h.memory.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b"]);
        assert!(hits[0].score > hits[1].score);
    }

    #[tokio::test]
    async fn empty_query_returns_nothing() {
        let store = super::super::store::InMemoryStore::new();
        let request = RecallRequest::default();
        assert!(recall_now(&store, &request).await.unwrap().is_empty());
    }

    #[test]
    fn alias_expansion_appends_missing_side() {
        let aliases = vec![
            ("星野".to_string(), "astra".to_string()),
            ("nau".to_string(), "南京审计".to_string()),
        ];
        assert_eq!(expand_query("星野 架构", &aliases), "星野 架构 astra");
        assert_eq!(expand_query("nau portal", &aliases), "nau portal 南京审计");
        // Both sides present → no duplication.
        assert_eq!(expand_query("星野 astra", &aliases), "星野 astra");
        assert_eq!(expand_query("unrelated", &aliases), "unrelated");
    }

    #[tokio::test]
    async fn alias_expansion_finds_memory_under_alias() {
        let store = super::super::store::InMemoryStore::new();
        store
            .upsert_memory(&memory("a", "astra 架构指南", NOW))
            .await
            .unwrap();
        store.set_alias("星野", "astra").await.unwrap();

        let request = RecallRequest {
            query: "星野 架构".into(),
            thread_id: None,
            project_id: None,
            limit: 10,
        };
        let hits = recall(&store, &request, &RecallWeights::default(), NOW)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].memory.id, "a");
    }

    #[tokio::test]
    async fn two_hop_expansion_reaches_distant_memory() {
        let store = super::super::store::InMemoryStore::new();
        for (id, content) in [
            ("a", "GUI PATH problem"),
            ("b", "launchctl fix"),
            ("c", "system env reload note"),
        ] {
            store
                .upsert_memory(&memory(id, content, NOW))
                .await
                .unwrap();
        }
        for (from, to) in [("a", "b"), ("b", "c")] {
            store
                .add_relation(&super::super::model::MemoryRelation {
                    source_id: from.into(),
                    target_id: to.into(),
                    kind: RelationKind::RelatedTo,
                    confidence: 0.8,
                })
                .await
                .unwrap();
        }
        let request = RecallRequest {
            query: "GUI PATH".into(),
            thread_id: None,
            project_id: None,
            limit: 10,
        };
        let hits = recall(&store, &request, &RecallWeights::default(), NOW)
            .await
            .unwrap();
        let ids: Vec<&str> = hits.iter().map(|h| h.memory.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "c"]);
        assert_eq!(hits[1].depth, 1);
        assert_eq!(hits[2].depth, 2);
    }

    #[tokio::test]
    async fn relations_do_not_leak_across_projects() {
        let store = super::super::store::InMemoryStore::new();
        let mut a = memory("a", "campus bug", NOW);
        a.project_id = Some("campus".into());
        let mut b = memory("b", "portal secret", NOW);
        b.project_id = Some("portal".into());
        store.upsert_memory(&a).await.unwrap();
        store.upsert_memory(&b).await.unwrap();
        store
            .add_relation(&super::super::model::MemoryRelation {
                source_id: "a".into(),
                target_id: "b".into(),
                kind: RelationKind::RelatedTo,
                confidence: 1.0,
            })
            .await
            .unwrap();

        // Campus scope: the relation to the portal memory is filtered out.
        let request = RecallRequest {
            query: "campus bug".into(),
            thread_id: None,
            project_id: Some("campus".into()),
            limit: 10,
        };
        let hits = recall(&store, &request, &RecallWeights::default(), NOW)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].memory.id, "a");
    }
}
