//! Incremental session compression.
//!
//! The compactor only ever sees (previous summary, new messages since the
//! cursor) — never the whole thread again. `SummaryGenerator` is the
//! replaceable semantic boundary: the deterministic rule merge
//! ([`RuleSummaryGenerator`]) or a host-agent client
//! ([`AgentSummaryGenerator`], switch via
//! `MemoryEngineConfig.summary_mode`), a stub in tests. Persisting the
//! result and advancing the cursor is the store's atomic `commit_summary`,
//! not the compactor's job.

use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;

use super::model::{MessageId, SessionSummary, ThreadId};
use super::store::{MemoryError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageRole {
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConversationMessage {
    pub id: MessageId,
    pub thread_id: ThreadId,
    pub role: MessageRole,
    pub content: String,
    /// UTC Unix milliseconds.
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct CompressionBatch {
    pub thread_id: ThreadId,
    pub messages: Vec<ConversationMessage>,
    pub previous: Option<SessionSummary>,
    /// Cursor the batch was built against; checked again at commit time.
    pub expected_cursor: Option<MessageId>,
}

/// Produces an updated summary from the previous one plus new messages.
/// Implementations must be idempotent for the same inputs.
#[async_trait]
pub trait SummaryGenerator: Send + Sync {
    async fn update_summary(
        &self,
        previous: Option<&SessionSummary>,
        new_messages: &[ConversationMessage],
    ) -> Result<SessionSummary>;
}

/// Deterministic rule merge: appends new content lines to the summary text,
/// unions decision-like messages, preserves `open_items` untouched. This is
/// the default and the fallback path for the agent generator.
pub struct RuleSummaryGenerator;

#[async_trait]
impl SummaryGenerator for RuleSummaryGenerator {
    async fn update_summary(
        &self,
        previous: Option<&SessionSummary>,
        new_messages: &[ConversationMessage],
    ) -> Result<SessionSummary> {
        let mut summary = previous.cloned().unwrap_or(SessionSummary {
            thread_id: String::new(),
            project_id: None,
            summary: String::new(),
            open_items: Vec::new(),
            decisions: Vec::new(),
            covered_until: None,
            updated_at: 0,
        });
        for msg in new_messages {
            if !summary.summary.contains(&msg.content) {
                if !summary.summary.is_empty() {
                    summary.summary.push('\n');
                }
                summary.summary.push_str(&msg.content);
            }
        }
        // Decision-like new content lands in `decisions`; open_items are
        // carried forward untouched (retention is an acceptance criterion).
        for msg in new_messages {
            if msg.content.starts_with("决定：") && !summary.decisions.contains(&msg.content) {
                summary.decisions.push(msg.content.clone());
            }
        }
        Ok(summary)
    }
}

/// What a host agent must return for one summary update. The host owns the
/// prompt and the LLM call; the engine validates the result but never lets
/// model problems break the pipeline (D21).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AgentSummary {
    /// Merged summary text: previous context folded together with the new
    /// messages. Empty (or whitespace-only) output is treated as unusable
    /// and falls back to the rule merge.
    pub summary: String,
    /// Full current unresolved-item list (not a delta) — the model is
    /// responsible for carrying forward still-open items.
    pub open_items: Vec<String>,
    /// Full current decision list (not a delta).
    pub decisions: Vec<String>,
}

/// Host-side bridge to the agent's LLM. Implemented by the host (wiring
/// comes later); astra-memory only sees this boundary — no HTTP, no model
/// details, no API keys live here.
#[async_trait]
pub trait AgentSummaryClient: Send + Sync {
    async fn summarize(
        &self,
        previous: Option<&SessionSummary>,
        new_messages: &[ConversationMessage],
    ) -> Result<AgentSummary>;
}

/// Calls the host agent for the semantic merge and degrades to the
/// deterministic rule merge whenever the client fails or returns unusable
/// output (empty summary text). Fallbacks are counted for observability.
pub struct AgentSummaryGenerator<C: AgentSummaryClient> {
    client: C,
    fallback: RuleSummaryGenerator,
    fallback_count: AtomicU64,
}

impl<C: AgentSummaryClient> AgentSummaryGenerator<C> {
    pub fn new(client: C) -> Self {
        Self {
            client,
            fallback: RuleSummaryGenerator,
            fallback_count: AtomicU64::new(0),
        }
    }

    /// How many updates degraded to the rule merge — hosts surface this to
    /// notice a misconfigured or failing summary model.
    pub fn fallback_count(&self) -> u64 {
        self.fallback_count.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl<C: AgentSummaryClient> SummaryGenerator for AgentSummaryGenerator<C> {
    async fn update_summary(
        &self,
        previous: Option<&SessionSummary>,
        new_messages: &[ConversationMessage],
    ) -> Result<SessionSummary> {
        match self.client.summarize(previous, new_messages).await {
            Ok(out) if !out.summary.trim().is_empty() => {
                let mut summary = previous.cloned().unwrap_or(SessionSummary {
                    thread_id: String::new(),
                    project_id: None,
                    summary: String::new(),
                    open_items: Vec::new(),
                    decisions: Vec::new(),
                    covered_until: None,
                    updated_at: 0,
                });
                summary.summary = out.summary;
                summary.open_items = out.open_items;
                summary.decisions = out.decisions;
                Ok(summary)
            }
            // Client error, or empty/unusable summary text → rule merge.
            _ => {
                self.fallback_count.fetch_add(1, Ordering::Relaxed);
                self.fallback.update_summary(previous, new_messages).await
            }
        }
    }
}

#[async_trait]
impl SummaryGenerator for Box<dyn SummaryGenerator> {
    async fn update_summary(
        &self,
        previous: Option<&SessionSummary>,
        new_messages: &[ConversationMessage],
    ) -> Result<SessionSummary> {
        (**self).update_summary(previous, new_messages).await
    }
}

/// Lets boxed clients plug into [`AgentSummaryGenerator`] (the engine takes
/// `Box<dyn AgentSummaryClient>` so hosts don't need to name a concrete type).
#[async_trait]
impl AgentSummaryClient for Box<dyn AgentSummaryClient> {
    async fn summarize(
        &self,
        previous: Option<&SessionSummary>,
        new_messages: &[ConversationMessage],
    ) -> Result<AgentSummary> {
        (**self).summarize(previous, new_messages).await
    }
}

pub struct ConversationCompactor<G> {
    generator: G,
}

impl<G: SummaryGenerator> ConversationCompactor<G> {
    pub fn new(generator: G) -> Self {
        Self { generator }
    }

    /// Compress `batch` into a new [`SessionSummary`]. Does not persist:
    /// the caller commits via `MemoryStore::commit_summary` with the batch's
    /// `expected_cursor`, so failures can be retried without losing or
    /// double-processing messages.
    pub async fn compact(&self, batch: &CompressionBatch) -> Result<SessionSummary> {
        if batch.messages.is_empty() {
            return Err(MemoryError::Invalid(
                "cannot compress an empty batch; nothing new since the cursor".into(),
            ));
        }
        let mut summary = self
            .generator
            .update_summary(batch.previous.as_ref(), &batch.messages)
            .await?;
        summary.thread_id = batch.thread_id.clone();
        summary.covered_until = batch.messages.last().map(|m| m.id.clone());
        summary.updated_at = now_millis();
        Ok(summary)
    }
}

/// Injected clock point for the compactor; keep deterministic in tests via
/// the generator or by freezing at the call site.
fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Rule-based stub: concatenates new content into the summary text and
    /// collects messages that look like decisions into `decisions`.
    struct ConcatGenerator;

    #[async_trait]
    impl SummaryGenerator for ConcatGenerator {
        async fn update_summary(
            &self,
            previous: Option<&SessionSummary>,
            new_messages: &[ConversationMessage],
        ) -> Result<SessionSummary> {
            let mut summary = previous.cloned().unwrap_or(SessionSummary {
                thread_id: String::new(),
                project_id: None,
                summary: String::new(),
                open_items: Vec::new(),
                decisions: Vec::new(),
                covered_until: None,
                updated_at: 0,
            });
            for m in new_messages {
                summary.summary.push_str(&m.content);
                if m.content.starts_with("决定：") && !summary.decisions.contains(&m.content) {
                    summary.decisions.push(m.content.clone());
                }
            }
            Ok(summary)
        }
    }

    fn msg(id: &str, content: &str) -> ConversationMessage {
        ConversationMessage {
            id: id.into(),
            thread_id: "t1".into(),
            role: MessageRole::User,
            content: content.into(),
            created_at: 1,
        }
    }

    #[tokio::test]
    async fn compact_sets_cursor_to_last_message() {
        let compactor = ConversationCompactor::new(ConcatGenerator);
        let batch = CompressionBatch {
            thread_id: "t1".into(),
            messages: vec![msg("m1", "讨论记忆架构"), msg("m2", "决定：先做增量压缩")],
            previous: None,
            expected_cursor: None,
        };
        let summary = compactor.compact(&batch).await.unwrap();
        assert_eq!(summary.thread_id, "t1");
        assert_eq!(summary.covered_until.as_deref(), Some("m2"));
        assert_eq!(summary.decisions, vec!["决定：先做增量压缩"]);
        assert!(summary.updated_at > 0);
    }

    #[tokio::test]
    async fn compact_merges_with_previous_summary() {
        let compactor = ConversationCompactor::new(ConcatGenerator);
        let previous = SessionSummary {
            thread_id: "t1".into(),
            project_id: None,
            summary: "old".into(),
            open_items: vec!["db schema".into()],
            decisions: vec!["决定：用 SQLite".into()],
            covered_until: Some("m5".into()),
            updated_at: 1,
        };
        let batch = CompressionBatch {
            thread_id: "t1".into(),
            messages: vec![msg("m6", "新增内容")],
            previous: Some(previous),
            expected_cursor: Some("m5".into()),
        };
        let summary = compactor.compact(&batch).await.unwrap();
        assert!(summary.summary.contains("old"));
        assert!(summary.summary.contains("新增内容"));
        assert_eq!(summary.decisions.len(), 1);
        assert_eq!(summary.covered_until.as_deref(), Some("m6"));
    }

    #[tokio::test]
    async fn empty_batch_is_rejected_not_treated_as_progress() {
        let compactor = ConversationCompactor::new(ConcatGenerator);
        let batch = CompressionBatch {
            thread_id: "t1".into(),
            messages: vec![],
            previous: None,
            expected_cursor: None,
        };
        let err = compactor.compact(&batch).await.unwrap_err();
        assert!(matches!(err, MemoryError::Invalid(_)));
    }

    // --- AgentSummaryGenerator: switch + fallback semantics ---

    struct StubClient;

    #[async_trait]
    impl AgentSummaryClient for StubClient {
        async fn summarize(
            &self,
            previous: Option<&SessionSummary>,
            _new: &[ConversationMessage],
        ) -> Result<AgentSummary> {
            match previous {
                Some(p) if p.summary == "fail" => Err(MemoryError::Storage("model down".into())),
                _ => Ok(AgentSummary {
                    summary: "merged by agent".into(),
                    open_items: vec!["kept".into()],
                    decisions: Vec::new(),
                }),
            }
        }
    }

    fn agent_msg(content: &str) -> ConversationMessage {
        ConversationMessage {
            id: "m1".into(),
            thread_id: "t1".into(),
            role: MessageRole::User,
            content: content.into(),
            created_at: 1,
        }
    }

    #[tokio::test]
    async fn agent_generator_uses_client_output() {
        let gen = AgentSummaryGenerator::new(StubClient);
        let out = gen.update_summary(None, &[agent_msg("new")]).await.unwrap();
        assert_eq!(out.summary, "merged by agent");
        assert_eq!(out.open_items, vec!["kept"]);
        assert_eq!(gen.fallback_count(), 0);
    }

    #[tokio::test]
    async fn agent_generator_error_degrades_to_rule_merge_and_counts() {
        let gen = AgentSummaryGenerator::new(StubClient);
        let previous = SessionSummary {
            thread_id: "t1".into(),
            project_id: None,
            summary: "fail".into(),
            open_items: vec!["open".into()],
            decisions: Vec::new(),
            covered_until: None,
            updated_at: 0,
        };
        let out = gen
            .update_summary(Some(&previous), &[agent_msg("决定：用 SQLite")])
            .await
            .unwrap();
        // Rule merge: previous content kept, new content appended, decision
        // cue picked up, open_items carried forward.
        assert!(out.summary.contains("fail"));
        assert!(out.summary.contains("决定：用 SQLite"));
        assert_eq!(out.decisions, vec!["决定：用 SQLite"]);
        assert_eq!(out.open_items, vec!["open"]);
        assert_eq!(gen.fallback_count(), 1);
    }

    #[tokio::test]
    async fn agent_generator_empty_output_degrades_to_rule_merge() {
        struct EmptyClient;

        #[async_trait]
        impl AgentSummaryClient for EmptyClient {
            async fn summarize(
                &self,
                _: Option<&SessionSummary>,
                _: &[ConversationMessage],
            ) -> Result<AgentSummary> {
                Ok(AgentSummary::default())
            }
        }

        let gen = AgentSummaryGenerator::new(EmptyClient);
        let out = gen
            .update_summary(None, &[agent_msg("内容")])
            .await
            .unwrap();
        assert_eq!(out.summary, "内容");
        assert_eq!(gen.fallback_count(), 1);
    }
}
