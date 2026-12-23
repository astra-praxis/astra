//! CME facade: the only entry point hosts interact with.
//!
//! Contract:
//! - `ingest` is a light in-memory registration of new messages.
//! - `process_pending` is **explicitly host-driven** — the engine never
//!   spawns background tasks or timers. Inside one call it runs the full
//!   pipeline: compact → extract → consolidate → atomic cursor commit.
//! - `recall` is read-only; any internal failure degrades to an empty
//!   result rather than breaking the agent loop.
//!
//! Failure handling: if processing fails after messages were drained, the
//! messages are pushed back to the front of the pending queue — nothing is
//! lost, and the durable cursor (CAS-checked in the store) guarantees a
//! retry never double-processes.

use std::sync::Mutex;

pub use crate::cme::compactor::RuleSummaryGenerator;
use crate::cme::compactor::{
    AgentSummaryClient, AgentSummaryGenerator, CompressionBatch, ConversationCompactor,
    ConversationMessage, SummaryGenerator,
};
use crate::cme::consolidate::{
    build_supersede_chain, consolidate_with_config, ConsolidationReport, PendingSupersedeIntent,
    SupersedeResolution, SupersedeReviewer,
};
use crate::cme::extract::{MemoryExtractor, RuleExtractor};
use crate::cme::model::{
    IdGen, Memory, MemoryCandidate, MemoryId, MemoryKind, SessionSummary, ThreadId,
};
use crate::cme::recall::{recall, RecallRequest, RecallWeights, RecalledMemory};
use crate::cme::store::{MemoryError, MemoryStore, Result};

#[derive(Debug, Clone)]
pub struct MemoryEngineConfig {
    /// Compress when at least this many messages are pending. Engineering
    /// threshold, not a best value — hosts should tune after measurement.
    pub compress_threshold_msgs: usize,
    /// Max memories injected into one context build.
    pub recall_limit: usize,
    /// Summary path switch: deterministic rules (default) or the host
    /// agent. `Agent` only takes effect together with
    /// `MemoryEngine::with_agent_summary` — a mode without a client
    /// degrades to rules.
    pub summary_mode: SummaryMode,
    /// Rolling validity window for `task` memories in days.
    /// `Some(n)` → task memories get `valid_until = created + n days`,
    /// refreshed on every reinforcement, so a task dies only after `n`
    /// days without confirmed activity. `None` → tasks live forever,
    /// like every other kind (facts die via the version chain, not a
    /// clock). Default: 30 days.
    pub task_ttl_days: Option<i64>,
}

/// Switch for who produces session summaries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SummaryMode {
    /// Deterministic rule merge, no model (default).
    #[default]
    Rules,
    /// Host agent LLM merge via `AgentSummaryClient`; falls back to rules
    /// on failure or unusable output.
    Agent,
}

impl Default for MemoryEngineConfig {
    fn default() -> Self {
        Self {
            compress_threshold_msgs: 8,
            recall_limit: 5,
            summary_mode: SummaryMode::Rules,
            task_ttl_days: Some(30),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct ProcessReport {
    pub compressed: bool,
    pub consolidation: ConsolidationReport,
    pub pending_after: usize,
}

pub struct MemoryEngine<S: MemoryStore> {
    store: S,
    compactor: ConversationCompactor<Box<dyn SummaryGenerator>>,
    extractor: Box<dyn MemoryExtractor>,
    config: MemoryEngineConfig,
    id_gen: IdGen,
    pending: Mutex<Vec<ConversationMessage>>,
    /// Supersede intents discovered by rules but deliberately not chained
    /// (non-Decision kinds); resolved only through the host's semantic
    /// confirmation channel ([`MemoryEngine::resolve_pending_supersedes`]).
    pending_supersedes: Mutex<Vec<PendingSupersedeIntent>>,
}

impl<S: MemoryStore> MemoryEngine<S> {
    pub fn new(store: S) -> Self {
        Self::with_config(store, MemoryEngineConfig::default())
    }

    pub fn with_config(store: S, config: MemoryEngineConfig) -> Self {
        Self {
            store,
            compactor: ConversationCompactor::new(Box::new(RuleSummaryGenerator)),
            extractor: Box::new(RuleExtractor),
            config,
            id_gen: IdGen::new(),
            pending: Mutex::new(Vec::new()),
            pending_supersedes: Mutex::new(Vec::new()),
        }
    }

    /// Switch the summary path to the host agent (`SummaryMode::Agent`).
    /// The client — the host-side LLM call — is provided by the host; the
    /// engine only sees the [`AgentSummaryClient`] boundary. On client
    /// failure or unusable output the generator degrades to the
    /// deterministic rule merge, so a broken summary model never blocks the
    /// pipeline (D21).
    pub fn with_agent_summary(mut self, client: Box<dyn AgentSummaryClient>) -> Self {
        self.config.summary_mode = SummaryMode::Agent;
        self.compactor = ConversationCompactor::new(Box::new(AgentSummaryGenerator::new(client)));
        self
    }

    /// Swap in a custom extractor (e.g. a future model-backed one).
    pub fn with_extractor(mut self, extractor: Box<dyn MemoryExtractor>) -> Self {
        self.extractor = extractor;
        self
    }

    /// Register new messages. Light: no store access, no model, no I/O.
    pub fn ingest(&self, thread_id: &str, messages: Vec<ConversationMessage>) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.extend(messages.into_iter().map(|mut m| {
            m.thread_id = thread_id.to_string();
            m
        }));
    }

    /// Run the compression + extraction pipeline. With `force = false` it
    /// only acts when the pending count reaches the configured threshold;
    /// hosts call with `force = true` on session end.
    pub async fn process_pending(&self, force: bool) -> Result<ProcessReport> {
        let batch = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !force && pending.len() < self.config.compress_threshold_msgs {
                return Ok(ProcessReport {
                    pending_after: pending.len(),
                    ..Default::default()
                });
            }
            std::mem::take(&mut *pending)
        };
        if batch.is_empty() {
            return Ok(ProcessReport::default());
        }

        match self.process_batch(&batch).await {
            Ok(report) => Ok(ProcessReport {
                pending_after: 0,
                compressed: true,
                consolidation: report,
            }),
            Err(e) => {
                // Nothing lost: messages go back to the front for retry.
                let mut pending = self
                    .pending
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let mut restored = batch;
                restored.extend(pending.drain(..));
                *pending = restored;
                Err(e)
            }
        }
    }

    async fn process_batch(&self, batch: &[ConversationMessage]) -> Result<ConsolidationReport> {
        let thread_id: ThreadId = batch
            .first()
            .map(|m| m.thread_id.clone())
            .ok_or_else(|| MemoryError::Invalid("empty batch".into()))?;

        let previous = self.store.load_summary(&thread_id).await?;
        let expected_cursor = previous.as_ref().and_then(|s| s.covered_until.clone());

        // Idempotency: skip messages already covered by the persisted
        // cursor (host may re-ingest after a crash between commit and
        // queue clear).
        let new_messages: Vec<ConversationMessage> = match &expected_cursor {
            Some(cursor) => {
                let pos = batch.iter().position(|m| &m.id == cursor);
                match pos {
                    Some(i) => batch[i + 1..].to_vec(),
                    None => batch.to_vec(),
                }
            }
            None => batch.to_vec(),
        };
        if new_messages.is_empty() {
            return Ok(ConsolidationReport::default());
        }

        let compaction_batch = CompressionBatch {
            thread_id: thread_id.clone(),
            messages: new_messages.clone(),
            previous: previous.clone(),
            expected_cursor: expected_cursor.clone(),
        };
        let mut summary = self.compactor.compact(&compaction_batch).await?;
        summary.project_id = previous.as_ref().and_then(|p| p.project_id.clone());

        // Extract + consolidate long-term memories. Candidates inherit the
        // thread's project scope so extraction never leaks across projects.
        let mut candidates = self.extractor.extract(&thread_id, &new_messages).await?;
        if let Some(project) = summary.project_id.clone() {
            for c in &mut candidates {
                if c.project_id.is_none() {
                    c.project_id = Some(project.clone());
                }
            }
        }
        let now_ms = now_millis();
        let mut report = consolidate_with_config(
            &self.store,
            &candidates,
            &self.id_gen,
            now_ms,
            self.task_ttl_ms(),
        )
        .await?;
        // Non-Decision reversal intents found by rules are never chained
        // automatically: they queue up here for the host's
        // semantic confirmation channel to resolve explicitly.
        self.pending_supersedes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend(report.pending_intents.drain(..));

        // Atomic commit: summary + cursor advance (CAS in the store).
        self.store
            .commit_summary(&summary, &expected_cursor)
            .await?;
        Ok(report)
    }

    /// Read-only recall. The thread's project scope (from its summary)
    /// filters results: project memories are only visible inside their own
    /// project, global memories everywhere. Empty query or store failure
    /// degrade to an empty result set (D21: memory must never break the
    /// agent loop).
    pub async fn recall(&self, thread_id: Option<&str>, query: &str) -> Vec<RecalledMemory> {
        if query.trim().is_empty() {
            return Vec::new();
        }
        let project_id = match thread_id {
            Some(t) => self
                .store
                .load_summary(t)
                .await
                .ok()
                .flatten()
                .and_then(|s| s.project_id),
            None => None,
        };
        let request = RecallRequest {
            query: query.to_string(),
            thread_id: thread_id.map(str::to_string),
            project_id,
            limit: self.config.recall_limit,
        };
        match recall(
            &self.store,
            &request,
            &RecallWeights::default(),
            now_millis(),
        )
        .await
        {
            Ok(hits) => hits,
            Err(e) => {
                tracing::warn!(error = %e, "cme recall degraded to empty result");
                Vec::new()
            }
        }
    }

    /// Current summary of a thread, if any (context restoration entry).
    pub async fn summary(&self, thread_id: &str) -> Result<Option<SessionSummary>> {
        self.store.load_summary(thread_id).await
    }

    /// Associate a thread with a project scope (or clear it with `None`).
    /// Creates an empty summary row when the thread has none yet, so the
    /// scope persists before the first compression. CAS-checked.
    pub async fn set_thread_scope(&self, thread_id: &str, project_id: Option<&str>) -> Result<()> {
        let existing = self.store.load_summary(thread_id).await?;
        match existing {
            Some(mut summary) => {
                let cursor = summary.covered_until.clone();
                summary.project_id = project_id.map(str::to_string);
                summary.updated_at = now_millis();
                self.store.commit_summary(&summary, &cursor).await
            }
            None => {
                let summary = SessionSummary {
                    thread_id: thread_id.to_string(),
                    project_id: project_id.map(str::to_string),
                    summary: String::new(),
                    open_items: Vec::new(),
                    decisions: Vec::new(),
                    covered_until: None,
                    updated_at: now_millis(),
                };
                self.store.commit_summary(&summary, &None).await
            }
        }
    }

    /// Register a bidirectional alias for query expansion (e.g.
    /// `星野 ↔ astra`). Deterministic; no model.
    pub async fn set_alias(&self, alias: &str, canonical: &str) -> Result<()> {
        self.store.set_alias(alias, canonical).await
    }

    /// Explicit external write (host / provider path, not conversation
    /// ingestion). Confidence pins at 1.0: an explicit write is treated as a
    /// verified statement by definition (same semantics as an explicit
    /// provider `store`). Routing through [`consolidate`] keeps the exact
    /// duplicate / reinforce behavior: storing the same content twice never
    /// creates two memories.
    ///
    /// Returns the stored (or reinforced) memory so callers get the stable id.
    pub async fn remember(&self, req: RememberRequest) -> Result<Memory> {
        if req.content.trim().is_empty() {
            return Err(MemoryError::Invalid("empty memory content".into()));
        }
        let now_ms = now_millis();
        let candidate = MemoryCandidate {
            content: req.content.clone(),
            kind: req.kind,
            source_thread_id: req.thread_id.clone().unwrap_or_else(|| "external".into()),
            source_message_ids: Vec::new(),
            project_id: req.project_id.clone(),
            confidence: 1.0,
            relations: Vec::new(),
            supersedes_entity: None,
        };
        consolidate_with_config(
            &self.store,
            std::slice::from_ref(&candidate),
            &self.id_gen,
            now_ms,
            self.task_ttl_ms(),
        )
        .await?;

        // Read back the persisted memory (created or reinforced) so the
        // caller receives the stable id instead of guessing the outcome.
        let hits = self
            .store
            .search_text(&req.content, req.project_id.as_deref(), 10)
            .await?;
        hits.into_iter()
            .find(|m| {
                m.content == req.content
                    && m.superseded_by.is_none()
                    && m.project_id == req.project_id
            })
            .ok_or_else(|| MemoryError::Storage("remembered memory not found after upsert".into()))
    }

    /// Scoped recall for the provider path: explicit project scope, errors
    /// surfaced instead of silently degraded — the adapter maps them to core
    /// errors so the core-side degrade contract (D21) stays in charge.
    /// Complement of [`MemoryEngine::recall`], which degrades internally for
    /// the agent loop but derives scope from the thread summary.
    pub async fn recall_in_scope(
        &self,
        project_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<RecalledMemory>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let request = RecallRequest {
            query: query.to_string(),
            thread_id: None,
            project_id: project_id.map(str::to_string),
            limit,
        };
        recall(
            &self.store,
            &request,
            &RecallWeights::default(),
            now_millis(),
        )
        .await
    }

    /// Hard-delete a memory by id (host "forget" verb, e.g. the UI delete
    /// button). Cascades relations and clears `superseded_by` references;
    /// returns `false` when the id is unknown.
    pub async fn forget(&self, id: &str) -> Result<bool> {
        self.store.forget_memory(&id.to_string()).await
    }

    /// Read one memory by id (host-side ownership checks before
    /// forget/update; agent loop never sees raw rows). None = unknown id.
    pub async fn get_memory(&self, id: &str) -> Result<Option<Memory>> {
        Ok(self
            .store
            .load_memories(std::slice::from_ref(&id.to_string()))
            .await?
            .into_iter()
            .next())
    }

    /// Logical forgetting: the memory leaves current recall
    /// immediately (`valid_until = now`), but the row is preserved for
    /// audit. Default forget verb — physical deletion stays explicit.
    /// Returns `false` when the id is unknown.
    pub async fn logically_forget(&self, id: &str) -> Result<bool> {
        let mut m = match self
            .store
            .load_memories(std::slice::from_ref(&id.to_string()))
            .await?
        {
            // MemoryStore::load_memories returns only found rows.
            found if found.is_empty() => return Ok(false),
            found => found,
        };
        let memory = &mut m[0];
        // Already forgotten (or temporally bounded): keep the earlier
        // bound — forgetting never extends validity.
        let now = now_millis();
        memory.valid_until = Some(match memory.valid_until {
            Some(t) if t < now => t,
            _ => now,
        });
        memory.updated_at = now;
        self.store.upsert_memory(memory).await?;
        Ok(true)
    }

    /// Number of messages waiting to be processed (host observability).
    pub fn pending_count(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Whether any pending message carries a priority cue (decision,
    /// correction, explicit preference, verified tool result). Hosts use this
    /// to run `process_pending(true)` immediately instead of waiting for the
    /// batch threshold, so important information is not stranded in the
    /// pending queue.
    pub fn has_priority_pending(&self) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .any(|m| RuleExtractor::classify(m.role, &m.content).is_some())
    }

    /// Task TTL in milliseconds from the configured day count.
    fn task_ttl_ms(&self) -> Option<i64> {
        self.config.task_ttl_days.map(|d| d * 86_400_000)
    }

    /// Pending supersede intents waiting for semantic confirmation (host
    /// observability / trigger for [`MemoryEngine::resolve_pending_supersedes`]).
    pub fn pending_supersede_count(&self) -> usize {
        self.pending_supersedes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }

    /// Resolve pending supersede intents through the host's semantic
    /// confirmation channel. Per intent the reviewer
    /// answers one question: does the new memory truly replace the old
    /// one? Only `Ok(true)` builds the version chain (old leaves current
    /// recall, history stays auditable). `Ok(false)` keeps both; any `Err`
    /// (channel down, parse failure, timeout) is the conservative "no
    /// chain" — identical to the rule-mode status quo, never worse than
    /// not asking (D21). Intents whose rows vanished between discovery
    /// and confirmation (concurrent forget/supersede) are counted and
    /// dropped.
    pub async fn resolve_pending_supersedes(
        &self,
        reviewer: &dyn SupersedeReviewer,
    ) -> Result<SupersedeResolution> {
        let intents: Vec<PendingSupersedeIntent> = self
            .pending_supersedes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .drain(..)
            .collect();
        let mut resolution = SupersedeResolution::default();
        for intent in intents {
            let ids: Vec<MemoryId> =
                vec![intent.old_memory_id.clone(), intent.new_memory_id.clone()];
            let found = self.store.load_memories(&ids).await?;
            let old = found.iter().find(|m| m.id == intent.old_memory_id);
            let new = found.iter().find(|m| m.id == intent.new_memory_id);
            // Re-check preconditions: the old memory must still be current
            // (rules matched it as such; a concurrent chain would make the
            // intent stale), and both rows must still exist.
            let (old, new) = match (old, new) {
                (Some(o), Some(n)) if o.superseded_by.is_none() => (o, n),
                _ => {
                    resolution.vanished += 1;
                    continue;
                }
            };
            match reviewer
                .confirms_supersede(intent.kind, &new.content, &old.content)
                .await
            {
                Ok(true) => {
                    build_supersede_chain(
                        &self.store,
                        &old.id,
                        &new.id,
                        new.confidence,
                        now_millis(),
                    )
                    .await?;
                    resolution.chained += 1;
                }
                Ok(false) => resolution.rejected += 1,
                Err(_) => resolution.unresolved += 1,
            }
        }
        Ok(resolution)
    }
}

/// Explicit external write request for [`MemoryEngine::remember`].
#[derive(Debug, Clone, PartialEq)]
pub struct RememberRequest {
    pub content: String,
    pub kind: MemoryKind,
    /// Project scope; `None` = global (visible in every scope).
    pub project_id: Option<String>,
    /// Optional provenance thread; defaults to a synthetic `external` source.
    pub thread_id: Option<String>,
}

#[cfg(feature = "sqlite")]
impl MemoryEngine<crate::cme::store_sqlite::CmeSqliteStore> {
    /// Atomically append verified `source_message_ids` to an active memory on
    /// the single built-in encrypted SQLite connection.
    pub fn append_evidence_atomic(
        &self,
        memory_id: &str,
        message_ids: &[String],
        confidence_floor: Option<f32>,
    ) -> Result<crate::cme::store_sqlite::EvidenceAppendResult> {
        self.store.append_evidence_atomic(
            memory_id,
            message_ids,
            confidence_floor,
            now_millis(),
            self.task_ttl_ms(),
        )
    }

    /// Atomically evolve `old_memory_id` into a new encrypted version and link
    /// the `supersedes` relation edge in one `BEGIN IMMEDIATE` transaction.
    pub fn evolve_memory_atomic(
        &self,
        old_memory_id: &str,
        candidate: MemoryCandidate,
    ) -> Result<crate::cme::store_sqlite::EvolutionCommitResult> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static EVOLVE_SEQ: AtomicU64 = AtomicU64::new(0);
        let now_ms = now_millis();
        let seq = EVOLVE_SEQ.fetch_add(1, Ordering::Relaxed);
        let new_id = format!("mem_ev_{now_ms}_{seq}");
        self.store.evolve_memory_atomic(
            old_memory_id,
            new_id,
            candidate,
            now_ms,
            self.task_ttl_ms(),
        )
    }
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cme::store::InMemoryStore;

    fn msg(
        id: &str,
        role: crate::cme::compactor::MessageRole,
        content: &str,
    ) -> ConversationMessage {
        ConversationMessage {
            id: id.into(),
            thread_id: "t1".into(),
            role,
            content: content.into(),
            created_at: 1,
        }
    }

    use crate::cme::compactor::{AgentSummary, MessageRole};

    /// Agent client double: `None` simulates a model failure.
    struct MockClient {
        output: Option<AgentSummary>,
    }
    #[async_trait::async_trait]
    impl AgentSummaryClient for MockClient {
        async fn summarize(
            &self,
            _previous: Option<&SessionSummary>,
            _new_messages: &[ConversationMessage],
        ) -> Result<AgentSummary> {
            match &self.output {
                Some(out) => Ok(out.clone()),
                None => Err(MemoryError::Storage("model unavailable".into())),
            }
        }
    }

    #[tokio::test]
    async fn default_mode_is_rules_without_agent() {
        let e = MemoryEngine::new(InMemoryStore::new());
        assert_eq!(e.config.summary_mode, SummaryMode::Rules);
    }

    #[tokio::test]
    async fn agent_summary_switch_uses_client_output() {
        let e = MemoryEngine::with_config(
            InMemoryStore::new(),
            MemoryEngineConfig {
                compress_threshold_msgs: 1,
                recall_limit: 5,
                summary_mode: SummaryMode::Rules,
                task_ttl_days: Some(30),
            },
        )
        .with_agent_summary(Box::new(MockClient {
            output: Some(AgentSummary {
                summary: "已决定采用 CME；数据库设计待完成".into(),
                open_items: vec!["store schema".into()],
                decisions: vec!["决定：采用增量压缩".into()],
            }),
        }));
        assert_eq!(e.config.summary_mode, SummaryMode::Agent);

        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "决定：先做增量压缩")],
        );
        e.process_pending(true).await.unwrap();
        let summary = e.summary("t1").await.unwrap().unwrap();
        assert_eq!(summary.summary, "已决定采用 CME；数据库设计待完成");
        assert_eq!(summary.decisions, vec!["决定：采用增量压缩"]);
        assert_eq!(summary.open_items, vec!["store schema"]);
        // Cursor still advanced by the compactor, not the client.
        assert_eq!(summary.covered_until.as_deref(), Some("m1"));
    }

    #[tokio::test]
    async fn agent_summary_failure_falls_back_to_rules() {
        let e = MemoryEngine::with_config(InMemoryStore::new(), MemoryEngineConfig::default())
            .with_agent_summary(Box::new(MockClient { output: None }));

        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "决定：先做增量压缩")],
        );
        e.process_pending(true).await.unwrap();
        let summary = e.summary("t1").await.unwrap().unwrap();
        // Rule merge: content appended, decision cue picked up.
        assert!(summary.summary.contains("决定：先做增量压缩"));
        assert_eq!(summary.decisions, vec!["决定：先做增量压缩"]);
    }

    #[tokio::test]
    async fn agent_summary_empty_output_falls_back_to_rules() {
        let client = MockClient {
            output: Some(AgentSummary::default()),
        };
        let e = MemoryEngine::with_config(InMemoryStore::new(), MemoryEngineConfig::default())
            .with_agent_summary(Box::new(client));

        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "决定：先做增量压缩")],
        );
        e.process_pending(true).await.unwrap();
        let summary = e.summary("t1").await.unwrap().unwrap();
        assert!(summary.summary.contains("决定：先做增量压缩"));
    }

    fn engine() -> MemoryEngine<InMemoryStore> {
        MemoryEngine::with_config(
            InMemoryStore::new(),
            MemoryEngineConfig {
                compress_threshold_msgs: 2,
                recall_limit: 5,
                summary_mode: SummaryMode::Rules,
                task_ttl_days: Some(30),
            },
        )
    }

    #[tokio::test]
    async fn threshold_gate_blocks_then_processes() {
        let e = engine();
        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "决定：先做增量压缩")],
        );
        let report = e.process_pending(false).await.unwrap();
        assert!(!report.compressed);
        assert_eq!(report.pending_after, 1);

        e.ingest("t1", vec![msg("m2", MessageRole::User, "今天的天气不错")]);
        let report = e.process_pending(false).await.unwrap();
        assert!(report.compressed);

        let summary = e.summary("t1").await.unwrap().unwrap();
        assert_eq!(summary.covered_until.as_deref(), Some("m2"));
        assert!(summary
            .decisions
            .contains(&"决定：先做增量压缩".to_string()));
        assert_eq!(e.pending_count(), 0);
    }

    #[tokio::test]
    async fn has_priority_pending_detects_cues() {
        let e = engine();
        assert!(!e.has_priority_pending());

        // Chit-chat: pending but no priority cue.
        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "今天的天气真不错啊")],
        );
        assert!(e.pending_count() > 0);
        assert!(!e.has_priority_pending());

        // Decision cue from the user: must be flagged as priority.
        e.ingest(
            "t1",
            vec![msg("m2", MessageRole::User, "决定：直接切换到 CME")],
        );
        assert!(e.has_priority_pending());

        // Verified tool result is also priority.
        let e2 = engine();
        e2.ingest(
            "t2",
            vec![msg(
                "m1",
                MessageRole::Tool,
                "pandoc 安装完成，路径 /opt/homebrew/bin/pandoc 已验证",
            )],
        );
        assert!(e2.has_priority_pending());

        // Assistant text is never a priority candidate (unverified source).
        let e3 = engine();
        e3.ingest(
            "t3",
            vec![msg("m1", MessageRole::Assistant, "决定：这应该可以了吧")],
        );
        assert!(!e3.has_priority_pending());
    }

    #[tokio::test]
    async fn open_items_and_decisions_survive_next_round() {
        let e = engine();
        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "决定：先做增量压缩")],
        );
        // Simulate an open item carried in the previous summary.
        let s = SessionSummary {
            thread_id: "t1".into(),
            project_id: None,
            summary: "讨论记忆引擎".into(),
            open_items: vec!["db schema 设计".into()],
            decisions: vec![],
            covered_until: Some("m0".into()),
            updated_at: 1,
        };
        e.store.commit_summary(&s, &None).await.unwrap();

        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "决定：先做增量压缩")],
        );
        e.process_pending(true).await.unwrap();
        let summary = e.summary("t1").await.unwrap().unwrap();
        assert_eq!(summary.open_items, vec!["db schema 设计".to_string()]);
    }

    #[tokio::test]
    async fn extraction_creates_memories_once_not_duplicates() {
        let e = engine();
        let m = msg("m1", MessageRole::User, "以后回答尽量简洁");
        e.ingest("t1", vec![m.clone()]);
        e.process_pending(true).await.unwrap();

        // Same content re-ingested (host retry / repeat): must reinforce,
        // not duplicate.
        e.ingest("t1", vec![m]);
        e.process_pending(true).await.unwrap();

        let hits = e.recall(None, "简洁").await;
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn chitchat_compresses_but_creates_no_memories() {
        let e = engine();
        e.ingest(
            "t1",
            vec![
                msg("m1", MessageRole::User, "哈哈今天天气不错啊"),
                msg("m2", MessageRole::User, "确实，出去走走挺好"),
            ],
        );
        let report = e.process_pending(true).await.unwrap();
        assert!(report.compressed);
        assert_eq!(report.consolidation.created, 0);
        assert!(e.recall(None, "天气").await.is_empty());
    }

    #[tokio::test]
    async fn processing_failure_restores_pending_messages() {
        // Empty-content messages hit the store's validation on upsert —
        // but extraction won't produce candidates for them, so instead
        // force a store failure via a closed... InMemoryStore can't fail;
        // use a wrapper store that errors on commit_summary.
        struct FailingCommitStore(InMemoryStore);
        #[async_trait::async_trait]
        impl MemoryStore for FailingCommitStore {
            async fn load_summary(&self, thread_id: &str) -> Result<Option<SessionSummary>> {
                self.0.load_summary(thread_id).await
            }
            async fn commit_summary(
                &self,
                _summary: &SessionSummary,
                _expected_cursor: &Option<String>,
            ) -> Result<()> {
                Err(MemoryError::Storage("commit boom".into()))
            }
            async fn upsert_memory(&self, memory: &crate::cme::model::Memory) -> Result<String> {
                self.0.upsert_memory(memory).await
            }
            async fn add_relation(
                &self,
                relation: &crate::cme::model::MemoryRelation,
            ) -> Result<()> {
                self.0.add_relation(relation).await
            }
            async fn search_text(
                &self,
                query: &str,
                project_id: Option<&str>,
                limit: usize,
            ) -> Result<Vec<crate::cme::model::Memory>> {
                self.0.search_text(query, project_id, limit).await
            }
            async fn find_by_content(
                &self,
                content: &str,
                project_id: Option<&str>,
            ) -> Result<Vec<crate::cme::model::Memory>> {
                self.0.find_by_content(content, project_id).await
            }
            async fn load_related(
                &self,
                ids: &[String],
                project_id: Option<&str>,
                limit: usize,
            ) -> Result<Vec<crate::cme::model::Memory>> {
                self.0.load_related(ids, project_id, limit).await
            }
            async fn load_memories(
                &self,
                ids: &[String],
            ) -> Result<Vec<crate::cme::model::Memory>> {
                self.0.load_memories(ids).await
            }
            async fn forget_memory(&self, _: &String) -> Result<bool> {
                Ok(false)
            }
            async fn set_alias(&self, alias: &str, canonical: &str) -> Result<()> {
                self.0.set_alias(alias, canonical).await
            }
            async fn list_aliases(&self) -> Result<Vec<(String, String)>> {
                self.0.list_aliases().await
            }
        }

        let e = MemoryEngine::with_config(
            FailingCommitStore(InMemoryStore::new()),
            MemoryEngineConfig {
                compress_threshold_msgs: 1,
                recall_limit: 5,
                summary_mode: SummaryMode::Rules,
                task_ttl_days: Some(30),
            },
        );
        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "决定：测试失败恢复")],
        );
        let err = e.process_pending(true).await.unwrap_err();
        assert!(matches!(err, MemoryError::Storage(_)));
        // Messages restored for retry.
        assert_eq!(e.pending_count(), 1);
    }

    #[tokio::test]
    async fn project_scope_isolated_across_threads() {
        let e = engine();
        e.set_thread_scope("t_campus", Some("campus"))
            .await
            .unwrap();
        e.set_thread_scope("t_portal", Some("portal"))
            .await
            .unwrap();

        e.ingest(
            "t_campus",
            vec![msg("m1", MessageRole::User, "决定：campus 用 Rust Gateway")],
        );
        e.process_pending(true).await.unwrap();

        // Inside campus: decision recalled.
        let campus_hits = e.recall(Some("t_campus"), "campus gateway").await;
        assert_eq!(campus_hits.len(), 1);

        // Portal thread: campus memory invisible.
        let portal_hits = e.recall(Some("t_portal"), "campus gateway").await;
        assert!(portal_hits.is_empty());

        // Unscoped thread: also invisible.
        let plain_hits = e.recall(Some("t_plain"), "campus gateway").await;
        assert!(plain_hits.is_empty());
    }

    #[tokio::test]
    async fn remember_stores_once_then_reinforces() {
        let e = engine();
        let req = RememberRequest {
            content: "pandoc lives at /opt/homebrew/bin/pandoc".into(),
            kind: MemoryKind::Experience,
            project_id: None,
            thread_id: None,
        };
        let first = e.remember(req.clone()).await.unwrap();
        assert_eq!(first.confidence, 1.0);
        assert_eq!(first.kind, MemoryKind::Experience);

        // Identical explicit write must reinforce, never duplicate.
        let second = e.remember(req).await.unwrap();
        assert_eq!(second.id, first.id);

        let hits = e.recall_in_scope(None, "pandoc", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn forget_removes_memory_from_recall() {
        let e = engine();
        let memory = e
            .remember(RememberRequest {
                content: "temp token is abc123".into(),
                kind: MemoryKind::Fact,
                project_id: None,
                thread_id: None,
            })
            .await
            .unwrap();
        assert!(e.recall_in_scope(None, "abc123", 10).await.unwrap().len() == 1);

        assert!(e.forget(&memory.id).await.unwrap());
        assert!(e
            .recall_in_scope(None, "abc123", 10)
            .await
            .unwrap()
            .is_empty());
        // Unknown id: false, not an error.
        assert!(!e.forget(&memory.id).await.unwrap());
    }

    /// Logical forgetting: leaves recall immediately but the
    /// row survives for audit; re-forgetting never extends validity.
    #[tokio::test]
    async fn logically_forget_hides_from_recall_but_keeps_row() {
        let e = engine();
        let memory = e
            .remember(RememberRequest {
                content: "stale endpoint is http://old.internal".into(),
                kind: MemoryKind::Fact,
                project_id: None,
                thread_id: None,
            })
            .await
            .unwrap();
        assert_eq!(
            e.recall_in_scope(None, "old.internal", 10)
                .await
                .unwrap()
                .len(),
            1
        );

        assert!(e.logically_forget(&memory.id).await.unwrap());
        // Gone from current recall...
        assert!(e
            .recall_in_scope(None, "old.internal", 10)
            .await
            .unwrap()
            .is_empty());
        // ...but the row survives for audit (content readable by id).
        let kept = e
            .store
            .load_memories(std::slice::from_ref(&memory.id))
            .await
            .unwrap();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].valid_until.is_some());

        // Unknown id: false, not an error.
        assert!(!e.logically_forget("mem-nope").await.unwrap());
    }

    #[tokio::test]
    async fn remember_rejects_empty_content() {
        let e = engine();
        let err = e
            .remember(RememberRequest {
                content: "   ".into(),
                kind: MemoryKind::Fact,
                project_id: None,
                thread_id: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, MemoryError::Invalid(_)));
    }

    #[tokio::test]
    async fn alias_recall_through_engine() {
        let e = engine();
        e.ingest(
            "t1",
            vec![msg(
                "m1",
                MessageRole::User,
                "决定：astra 用 XChaCha20 加密",
            )],
        );
        e.process_pending(true).await.unwrap();
        e.set_alias("星野", "astra").await.unwrap();

        // Query uses the alias; memory was written with the canonical name.
        let hits = e.recall(Some("t1"), "星野 加密").await;
        assert_eq!(hits.len(), 1);
        assert!(hits[0].memory.content.contains("astra"));
    }

    #[tokio::test]
    async fn recall_degrades_on_store_failure() {
        struct BrokenStore;
        #[async_trait::async_trait]
        impl MemoryStore for BrokenStore {
            async fn load_summary(&self, _: &str) -> Result<Option<SessionSummary>> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn commit_summary(&self, _: &SessionSummary, _: &Option<String>) -> Result<()> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn upsert_memory(&self, _: &crate::cme::model::Memory) -> Result<String> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn add_relation(&self, _: &crate::cme::model::MemoryRelation) -> Result<()> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn search_text(
                &self,
                _: &str,
                _: Option<&str>,
                _: usize,
            ) -> Result<Vec<crate::cme::model::Memory>> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn find_by_content(
                &self,
                _: &str,
                _: Option<&str>,
            ) -> Result<Vec<crate::cme::model::Memory>> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn load_related(
                &self,
                _: &[String],
                _: Option<&str>,
                _: usize,
            ) -> Result<Vec<crate::cme::model::Memory>> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn load_memories(&self, _: &[String]) -> Result<Vec<crate::cme::model::Memory>> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn forget_memory(&self, _: &String) -> Result<bool> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn set_alias(&self, _: &str, _: &str) -> Result<()> {
                Err(MemoryError::Storage("broken".into()))
            }
            async fn list_aliases(&self) -> Result<Vec<(String, String)>> {
                Err(MemoryError::Storage("broken".into()))
            }
        }

        let e = MemoryEngine::new(BrokenStore);
        assert!(e.recall(None, "anything").await.is_empty());
    }

    // ---- M2: semantic confirmation of pending supersedes  ----

    /// Extractor double that emits one fixed candidate with a reversal
    /// entity hint, so engine tests can drive the pending-intent path
    /// without depending on rule cues.
    struct FixedExtractor(MemoryCandidate);

    #[async_trait::async_trait]
    impl MemoryExtractor for FixedExtractor {
        async fn extract(
            &self,
            thread_id: &str,
            _messages: &[ConversationMessage],
        ) -> Result<Vec<MemoryCandidate>> {
            let mut c = self.0.clone();
            c.source_thread_id = thread_id.to_string();
            Ok(vec![c])
        }
    }

    struct YesReviewer;
    struct NoReviewer;
    struct ErrReviewer;

    #[async_trait::async_trait]
    impl SupersedeReviewer for YesReviewer {
        async fn confirms_supersede(&self, _: MemoryKind, _: &str, _: &str) -> Result<bool> {
            Ok(true)
        }
    }

    #[async_trait::async_trait]
    impl SupersedeReviewer for NoReviewer {
        async fn confirms_supersede(&self, _: MemoryKind, _: &str, _: &str) -> Result<bool> {
            Ok(false)
        }
    }

    #[async_trait::async_trait]
    impl SupersedeReviewer for ErrReviewer {
        async fn confirms_supersede(&self, _: MemoryKind, _: &str, _: &str) -> Result<bool> {
            Err(MemoryError::Storage("reviewer channel down".into()))
        }
    }

    async fn pending_intent_engine() -> MemoryEngine<InMemoryStore> {
        let e = engine();
        // The old, currently-valid memory the candidate claims to replace.
        e.remember(RememberRequest {
            content: "pandoc 路径是 /usr/bin/pandoc".into(),
            kind: MemoryKind::Experience,
            project_id: None,
            thread_id: None,
        })
        .await
        .unwrap();
        let e = e.with_extractor(Box::new(FixedExtractor(MemoryCandidate {
            content: "pandoc 路径是 /opt/homebrew/bin/pandoc".into(),
            kind: MemoryKind::Experience,
            source_thread_id: "t1".into(),
            source_message_ids: vec!["m1".into()],
            project_id: None,
            confidence: 0.7,
            relations: Vec::new(),
            supersedes_entity: Some("/usr/bin/pandoc".into()),
        })));
        e.ingest(
            "t1",
            vec![msg("m1", MessageRole::User, "触发处理的消息内容足够长")],
        );
        let report = e.process_pending(true).await.unwrap();
        assert_eq!(report.consolidation.pending_supersede, 1);
        assert_eq!(e.pending_supersede_count(), 1);
        e
    }

    /// Reviewer confirms → version chain built: old leaves current recall
    /// but stays auditable via `superseded_by`; the new memory is current.
    #[tokio::test]
    async fn resolve_supersede_confirms_builds_chain() {
        let e = pending_intent_engine().await;
        let r = e.resolve_pending_supersedes(&YesReviewer).await.unwrap();
        assert_eq!(r.chained, 1);
        assert_eq!((r.rejected, r.unresolved, r.vanished), (0, 0, 0));
        assert_eq!(e.pending_supersede_count(), 0);

        let hits = e.recall(None, "pandoc").await;
        assert_eq!(hits.len(), 1);
        assert!(hits[0].memory.content.contains("/opt/homebrew"));
    }

    /// Reviewer says no → conservative coexistence: no chain, both
    /// memories stay current, the intent is consumed.
    #[tokio::test]
    async fn resolve_supersede_rejection_keeps_both() {
        let e = pending_intent_engine().await;
        let r = e.resolve_pending_supersedes(&NoReviewer).await.unwrap();
        assert_eq!(r.rejected, 1);
        assert_eq!(e.pending_supersede_count(), 0);

        let hits = e.recall(None, "pandoc").await;
        assert_eq!(hits.len(), 2);
    }

    /// Reviewer channel failure → same conservative coexistence, counted
    /// as unresolved. Never worse than not asking (D21).
    #[tokio::test]
    async fn resolve_supersede_error_is_conservative_no_chain() {
        let e = pending_intent_engine().await;
        let r = e.resolve_pending_supersedes(&ErrReviewer).await.unwrap();
        assert_eq!(r.unresolved, 1);
        assert_eq!(e.pending_supersede_count(), 0);

        let hits = e.recall(None, "pandoc").await;
        assert_eq!(hits.len(), 2);
    }

    /// Config TTL reaches the explicit `remember` path for tasks.
    #[tokio::test]
    async fn remember_task_gets_configured_ttl() {
        let e = engine();
        let task = e
            .remember(RememberRequest {
                content: "完成 M2 语义确认接入".into(),
                kind: MemoryKind::Task,
                project_id: None,
                thread_id: None,
            })
            .await
            .unwrap();
        assert!(task.valid_until.is_some());

        let fact = e
            .remember(RememberRequest {
                content: "Astra 的后端用 Rust 编写".into(),
                kind: MemoryKind::Fact,
                project_id: None,
                thread_id: None,
            })
            .await
            .unwrap();
        assert_eq!(fact.valid_until, None);
    }

    // ---- 场景 14：DOCX 复合经验全链路----

    use crate::cme::extract::{AgentExtractionClient, AgentExtractor, AgentMemoryCandidate};

    struct FailingExtractionClient;

    #[async_trait::async_trait]
    impl AgentExtractionClient for FailingExtractionClient {
        async fn extract_candidates(
            &self,
            _: &[ConversationMessage],
        ) -> Result<Vec<AgentMemoryCandidate>> {
            Err(MemoryError::Storage("extraction channel down".into()))
        }
    }

    /// The canonical DOCX conversation: three verified tool results plus
    /// two user turns. Rules mode — every cue is deterministic.
    fn docx_conversation() -> Vec<ConversationMessage> {
        vec![
            msg(
                "d1",
                MessageRole::Tool,
                "pandoc 转换成功：/opt/homebrew/bin/pandoc doc.docx -t markdown --extract-media=. -o converted.md，图片提取至 media/",
            ),
            msg(
                "d2",
                MessageRole::Tool,
                "OCR 完成：Swift + macOS Vision VNRecognizeTextRequest 批量识别 12 张图片，语言 zh-Hans、en-US",
            ),
            msg(
                "d3",
                MessageRole::Tool,
                "大图预处理成功：sips -Z 1568 缩小后 OCR 通过，规避 e5rtError GPU 错误",
            ),
            msg(
                "d4",
                MessageRole::User,
                "以后 DOCX 都按这个流程处理，详细步骤记到 notes/docx-to-md-with-image-ocr.md",
            ),
            msg(
                "d5",
                MessageRole::User,
                "决定：图片宽度超过 1900px 先用 sips -Z 1568 缩小再 OCR",
            ),
        ]
    }

    /// Rules mode end-to-end: tool outputs become experiences, the user
    /// turn becomes a preference, the explicit decision becomes a
    /// decision; all recallable in a fresh thread; commands and limits
    /// survive verbatim; scoped threads stay isolated; the notes pointer
    /// is preserved.
    #[tokio::test]
    async fn scenario14_docx_composite_experience_rules_mode() {
        let e = engine();
        e.set_thread_scope("t_docx", Some("docx-proj"))
            .await
            .unwrap();
        e.ingest("t_docx", docx_conversation());
        let report = e.process_pending(true).await.unwrap();

        // Storage shape: 3 tool experiences + preference + decision.
        assert_eq!(report.consolidation.created, 5);

        // Re-ingesting the same messages (host retry, same ids) is a no-op:
        // the durable cursor filters them, nothing is re-processed and no
        // duplicates appear.
        e.ingest("t_docx", docx_conversation());
        let report2 = e.process_pending(true).await.unwrap();
        assert_eq!(report2.consolidation.created, 0);
        assert_eq!(report2.consolidation.reinforced, 0);

        // Fresh thread, same project scope: task-relevant query recalls
        // the experience set without the original history.
        e.set_thread_scope("t_new", Some("docx-proj"))
            .await
            .unwrap();
        let hits = e.recall(Some("t_new"), "docx pandoc ocr 图片").await;
        assert!(!hits.is_empty());
        // No duplicates despite the replayed ingest.
        let contents: Vec<&String> = hits.iter().map(|h| &h.memory.content).collect();
        assert_eq!(
            contents.len(),
            contents
                .iter()
                .collect::<std::collections::HashSet<_>>()
                .len()
        );
        let all: String = hits
            .iter()
            .map(|h| h.memory.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");

        // Commands and limits survive verbatim — execution value, not just
        // a topic hint.
        assert!(all.contains("/opt/homebrew/bin/pandoc"));
        assert!(all.contains("VNRecognizeTextRequest"));
        assert!(all.contains("sips -Z 1568"));
        assert!(all.contains("1900px"));

        // The notes pointer stays complete and clickable.
        assert!(all.contains("notes/docx-to-md-with-image-ocr.md"));

        // Scope isolation: another project never sees this experience.
        e.set_thread_scope("t_other", Some("other-proj"))
            .await
            .unwrap();
        assert!(e
            .recall(Some("t_other"), "docx pandoc ocr")
            .await
            .is_empty());

        // The decision is its own record; recall by decision content hits it.
        let decision_hits = e.recall(Some("t_new"), "决定 sips 1568 OCR").await;
        assert!(decision_hits
            .iter()
            .any(|h| h.memory.kind == MemoryKind::Decision));
    }

    /// Agent mode: the host model returns a structured, layered composite
    /// (title / summary line / executable content). The stored content
    /// keeps that structure verbatim — the engine validates provenance
    /// but never rewrites the payload.
    #[tokio::test]
    async fn scenario14_agent_mode_stores_layered_composite() {
        struct DocxClient;

        #[async_trait::async_trait]
        impl AgentExtractionClient for DocxClient {
            async fn extract_candidates(
                &self,
                messages: &[ConversationMessage],
            ) -> Result<Vec<AgentMemoryCandidate>> {
                let idx = |id: &str| {
                    messages
                        .iter()
                        .position(|m| m.id == id)
                        .expect("message cited by id must exist")
                };
                Ok(vec![
                    // Layered composite: title, summary, executable body.
                    AgentMemoryCandidate {
                        content: "DOCX 图片 OCR 经验（macOS）\n摘要：Pandoc 提取图片后用 Vision 批量 OCR，大图先缩至 1568px。\n执行：pandoc doc.docx -t markdown --extract-media=. -o converted.md；OCR 用 VNRecognizeTextRequest（zh-Hans、en-US）；宽度 >1900px 先 sips -Z 1568。".into(),
                        kind: "experience".into(),
                        confidence: 0.8,
                        cites: vec![idx("d1"), idx("d2"), idx("d3")],
                        supersedes_entity: None,
                    },
                    AgentMemoryCandidate {
                        content: "以后 DOCX 处理以 notes/docx-to-md-with-image-ocr.md 为准".into(),
                        kind: "preference".into(),
                        confidence: 0.85,
                        cites: vec![idx("d4")],
                        supersedes_entity: None,
                    },
                ])
            }
        }

        let e = engine();
        e.set_thread_scope("t_docx", Some("docx-proj"))
            .await
            .unwrap();
        let e = e.with_extractor(Box::new(AgentExtractor::new(DocxClient)));
        e.ingest("t_docx", docx_conversation());
        let report = e.process_pending(true).await.unwrap();
        assert_eq!(report.consolidation.created, 2);

        e.set_thread_scope("t_new", Some("docx-proj"))
            .await
            .unwrap();
        let hits = e.recall(Some("t_new"), "docx pandoc ocr").await;
        assert_eq!(hits.len(), 2);

        // The composite keeps title / summary / executable layers intact.
        let composite = hits
            .iter()
            .find(|h| h.memory.content.contains("DOCX 图片 OCR 经验"))
            .unwrap();
        assert!(composite.memory.content.contains("摘要："));
        assert!(composite.memory.content.contains("执行："));
        assert!(composite.memory.content.contains("sips -Z 1568"));
        // Provenance: all three tool messages cited.
        assert_eq!(composite.memory.source_message_ids.len(), 3);

        // The notes pointer is its own preference record.
        let pref = hits
            .iter()
            .find(|h| h.memory.kind == MemoryKind::Preference)
            .unwrap();
        assert!(pref
            .memory
            .content
            .contains("notes/docx-to-md-with-image-ocr.md"));
    }

    /// Agent extraction failure must degrade to the deterministic rules,
    /// not lose the batch: the DOCX decision still lands via cues.
    #[tokio::test]
    async fn scenario14_agent_failure_falls_back_to_rules() {
        let e = engine();
        e.set_thread_scope("t_docx", Some("docx-proj"))
            .await
            .unwrap();
        let e = e.with_extractor(Box::new(AgentExtractor::new(FailingExtractionClient)));
        e.ingest("t_docx", docx_conversation());
        let report = e.process_pending(true).await.unwrap();
        // Rule extractor: tool msgs → experiences, user preference +
        // decision cues → candidates. Client failure counted.
        assert_eq!(report.consolidation.created, 5);

        e.set_thread_scope("t_new", Some("docx-proj"))
            .await
            .unwrap();
        let hits = e.recall(Some("t_new"), "pandoc sips ocr").await;
        assert!(!hits.is_empty());
        let all = hits
            .iter()
            .map(|h| h.memory.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("/opt/homebrew/bin/pandoc"));
        assert!(all.contains("sips -Z 1568"));
    }
}
