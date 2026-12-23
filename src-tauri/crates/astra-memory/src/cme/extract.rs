//! Rule-based memory extraction (Phase 1, deterministic) plus the M2
//! model-backed extractor.
//!
//! Produces [`MemoryCandidate`]s from new messages — decisions, preferences,
//! user corrections and verified tool results — with provenance. Chit-chat
//! yields nothing. Assistant messages never become high-confidence facts:
//! in v1 they produce no candidates at all (unverified source), per the
//! "assistant said it ≠ verified" rule.
//!
//! [`AgentExtractor`] routes extraction through the host agent LLM and
//! validates every candidate before it reaches consolidation — a model
//! never writes to the store directly. Validation failures of individual
//! candidates drop only those candidates; a client-level failure (channel
//! down, unparseable output) degrades to the deterministic rules (D21),
//! while an empty candidate list is a legal result: chit-chat extracts
//! nothing.

use async_trait::async_trait;

use super::compactor::{ConversationMessage, MessageRole};
use super::model::{MemoryCandidate, MemoryKind};
use super::store::Result;
use std::sync::atomic::{AtomicU64, Ordering};

/// Deterministic cues. CJK-first (Astra is a Chinese-first product) with
/// English equivalents; matching is plain substring, no model.
const DECISION_CUES: &[&str] = &["决定：", "决定:", "决策：", "decided:", "敲定："];
const CORRECTION_CUES: &[&str] = &[
    "不对",
    "不是这样的",
    "改用",
    "其实",
    "换成",
    "不再",
    "不用了",
];
const PREFERENCE_CUES: &[&str] = &[
    "以后",
    "记住",
    "偏好",
    "我喜欢",
    "我不喜欢",
    "请总是",
    "请别",
    "prefer",
    "always",
    "never",
];
const TOOL_SUCCESS_CUES: &[&str] = &[
    "成功",
    "已验证",
    "安装完成",
    "success",
    "installed",
    "verified",
];

/// Explicit reversal patterns: a decision that names what it
/// reverses. Longest-first so "不再使用" wins over "不再用" over "不用".
const REVERSAL_CUES: &[&str] = &["不再使用", "不再用", "不用", "废弃", "弃用", "去掉"];

/// Minimum content length for a user message to be considered at all —
/// filters "嗯", "好的", "ok" style noise.
const MIN_MEANINGFUL_LEN: usize = 6;

#[async_trait]
pub trait MemoryExtractor: Send + Sync {
    async fn extract(
        &self,
        thread_id: &str,
        messages: &[ConversationMessage],
    ) -> Result<Vec<MemoryCandidate>>;
}

/// v1 rule extractor. Priority per message: decision > correction >
/// preference > tool-success; first match wins, one candidate per message.
#[derive(Default)]
pub struct RuleExtractor;

impl RuleExtractor {
    /// Cue-based classification. Shared by extraction and the engine's
    /// priority gating (`has_priority_pending`) so both always agree.
    pub(crate) fn classify(role: MessageRole, content: &str) -> Option<(MemoryKind, f32)> {
        if content.chars().count() < MIN_MEANINGFUL_LEN {
            return None;
        }
        match role {
            // Assistant text is unverified — never a candidate in v1.
            MessageRole::Assistant => None,
            MessageRole::User => {
                if DECISION_CUES.iter().any(|c| content.contains(c)) {
                    Some((MemoryKind::Decision, 0.9))
                } else if CORRECTION_CUES.iter().any(|c| content.contains(c)) {
                    Some((MemoryKind::Fact, 0.7))
                } else if PREFERENCE_CUES.iter().any(|c| content.contains(c)) {
                    Some((MemoryKind::Preference, 0.85))
                } else {
                    None
                }
            }
            MessageRole::Tool => {
                // Host collection semantics: only successful tool results
                // (ToolCallCompleted) arrive as Tool-role messages — failures
                // carry the literal `[tool failed]` prefix and must stay out
                // of long-term memory. A successful result is verified by
                // definition, so the cue list only boosts confidence; real
                // tool output (raw JSON, file listings) rarely contains the
                // literal cues (proven by the real-run replay in the host).
                if content.starts_with("[tool failed]") {
                    None
                } else if TOOL_SUCCESS_CUES.iter().any(|c| content.contains(c)) {
                    Some((MemoryKind::Experience, 0.7))
                } else {
                    Some((MemoryKind::Experience, 0.6))
                }
            }
        }
    }

    /// Entity explicitly reversed by a decision message: the object named
    /// right after a negation cue ("不再用 SQLite 了" → `SQLite`). Only
    /// alphanumeric/CJK runs count — a bare "不用了" or a proposal ("考虑
    /// 换成 X") yields `None`, so mere discussion never invalidates a
    /// confirmed decision. Pure string scanning, no model.
    pub(crate) fn reversal_entity(content: &str) -> Option<String> {
        for cue in REVERSAL_CUES {
            let mut search_from = 0;
            while let Some(idx) = content[search_from..].find(cue) {
                let start = search_from + idx + cue.len();
                let mut entity = String::new();
                for ch in content[start..].chars() {
                    let is_obj = ch.is_alphanumeric() || ('\u{4e00}'..='\u{9fff}').contains(&ch);
                    if is_obj {
                        entity.push(ch);
                    } else if entity.is_empty() && (ch == ' ' || ch == ':') {
                        continue; // skip separator between cue and object
                    } else {
                        break;
                    }
                }
                // "不用了" captures the aspect particle alone; a single char
                // is never a meaningful entity.
                if entity.chars().count() >= 2 && entity != "了" {
                    return Some(entity);
                }
                search_from = start;
            }
        }
        None
    }
}

#[async_trait]
impl MemoryExtractor for RuleExtractor {
    async fn extract(
        &self,
        thread_id: &str,
        messages: &[ConversationMessage],
    ) -> Result<Vec<MemoryCandidate>> {
        let mut candidates: Vec<MemoryCandidate> = Vec::new();
        for msg in messages {
            let Some((kind, confidence)) = Self::classify(msg.role, &msg.content) else {
                continue;
            };
            let candidate = MemoryCandidate {
                content: msg.content.clone(),
                kind,
                source_thread_id: thread_id.to_string(),
                source_message_ids: vec![msg.id.clone()],
                project_id: None,
                confidence,
                // v1: no auto relations. Supersede intents must come from an
                // explicit future channel, not from substring heuristics.
                relations: Vec::new(),
                // Supersede hints: a candidate that explicitly
                // names what it reverses carries a deterministic hint for ALL
                // kinds now — discovery is cheap and conservative. Chain
                // building stays Decision-only in consolidate (rule mode
                // never auto-chains non-Decision kinds); other kinds' hints
                // surface in the report as pending intents for the M2
                // host-agent semantic confirmation channel.
                supersedes_entity: Self::reversal_entity(&msg.content),
            };
            // In-batch dedup: identical content keeps the first occurrence.
            if !candidates
                .iter()
                .any(|c| c.content == candidate.content && c.kind == candidate.kind)
            {
                candidates.push(candidate);
            }
        }
        Ok(candidates)
    }
}

/// One candidate as the host agent LLM reports it: unvalidated JSON-ish
/// shapes. `cites` are indices into the message slice the client was
/// given — the model must reference which messages support the candidate
/// so provenance stays traceable.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentMemoryCandidate {
    pub content: String,
    /// Kind label as the model writes it (`fact`, `preference`, …);
    /// parsed and rejected here, not by the client.
    pub kind: String,
    /// Missing from the model's output → neutral 0.5 (clamped to [0.1,
    /// 0.9] during validation anyway).
    #[serde(default = "default_candidate_confidence")]
    pub confidence: f32,
    #[serde(default)]
    pub cites: Vec<usize>,
    #[serde(default)]
    pub supersedes_entity: Option<String>,
}

fn default_candidate_confidence() -> f32 {
    0.5
}

/// Semantic boundary for the model-backed extractor: the host implements
/// this over its agent LLM channel (same provider path as
/// [`AgentSummaryClient`]) and returns raw candidates. Any `Err` (channel
/// down, unparseable JSON) is a client-level failure and degrades the
/// whole batch to rules — individual garbage candidates are handled by
/// [`AgentExtractor`] validation instead.
#[async_trait]
pub trait AgentExtractionClient: Send + Sync {
    async fn extract_candidates(
        &self,
        messages: &[ConversationMessage],
    ) -> Result<Vec<AgentMemoryCandidate>>;
}

#[async_trait]
impl AgentExtractionClient for Box<dyn AgentExtractionClient> {
    async fn extract_candidates(
        &self,
        messages: &[ConversationMessage],
    ) -> Result<Vec<AgentMemoryCandidate>> {
        (**self).extract_candidates(messages).await
    }
}

/// Longest content kept from one model candidate — extraction output is a
/// distilled memory, not a transcript; anything longer is junk.
const MAX_CANDIDATE_CHARS: usize = 2000;

/// Upper bound per batch: a chatty model must not flood the store through
/// one extraction round.
const MAX_CANDIDATES_PER_BATCH: usize = 20;

/// Model-backed extractor: the host agent produces
/// structured candidates, this wrapper validates and maps them to
/// [`MemoryCandidate`]s with real provenance. Model never touches the
/// store. Degradation: client `Err` → the deterministic
/// [`RuleExtractor`] (counted); an empty candidate list is a legal result
/// (chit-chat), not a failure.
pub struct AgentExtractor<C: AgentExtractionClient> {
    client: C,
    fallback: RuleExtractor,
    fallback_count: AtomicU64,
}

impl<C: AgentExtractionClient> AgentExtractor<C> {
    pub fn new(client: C) -> Self {
        Self {
            client,
            fallback: RuleExtractor,
            fallback_count: AtomicU64::new(0),
        }
    }

    /// How many batches degraded to rules — hosts surface this to notice
    /// a misconfigured or failing extraction model.
    pub fn fallback_count(&self) -> u64 {
        self.fallback_count.load(Ordering::Relaxed)
    }

    fn parse_kind(label: &str) -> Option<MemoryKind> {
        match label.trim().to_ascii_lowercase().as_str() {
            "fact" => Some(MemoryKind::Fact),
            "preference" => Some(MemoryKind::Preference),
            "decision" => Some(MemoryKind::Decision),
            "experience" => Some(MemoryKind::Experience),
            "task" => Some(MemoryKind::Task),
            _ => None,
        }
    }

    /// Validate one raw candidate; `None` = drop silently (the batch
    /// continues). Cites must reference real message indices — provenance
    /// is a hard requirement, so a candidate with zero valid citations is
    /// dropped, not guessed into existence.
    fn validate(
        raw: AgentMemoryCandidate,
        messages: &[ConversationMessage],
    ) -> Option<MemoryCandidate> {
        let content = raw.content.trim();
        if content.is_empty() {
            return None;
        }
        let kind = Self::parse_kind(&raw.kind)?;
        let confidence = if raw.confidence.is_finite() {
            // The model never pins 1.0: its output is always an estimate.
            raw.confidence.clamp(0.1, 0.9)
        } else {
            0.5
        };
        let mut source_message_ids: Vec<String> = Vec::new();
        for cite in raw.cites {
            if let Some(msg) = messages.get(cite) {
                let id = msg.id.clone();
                if !source_message_ids.contains(&id) {
                    source_message_ids.push(id);
                }
            }
        }
        if source_message_ids.is_empty() {
            return None;
        }
        Some(MemoryCandidate {
            content: content.chars().take(MAX_CANDIDATE_CHARS).collect(),
            kind,
            source_thread_id: String::new(), // filled by the caller
            source_message_ids,
            project_id: None, // engine stamps the thread's scope
            confidence,
            relations: Vec::new(),
            supersedes_entity: raw
                .supersedes_entity
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty()),
        })
    }
}

#[async_trait]
impl<C: AgentExtractionClient> MemoryExtractor for AgentExtractor<C> {
    async fn extract(
        &self,
        thread_id: &str,
        messages: &[ConversationMessage],
    ) -> Result<Vec<MemoryCandidate>> {
        let raw = match self.client.extract_candidates(messages).await {
            Ok(raw) => raw,
            // Client-level failure: whole batch degrades to the
            // deterministic rules, nothing from the model is used (D21).
            Err(_) => {
                self.fallback_count.fetch_add(1, Ordering::Relaxed);
                return self.fallback.extract(thread_id, messages).await;
            }
        };
        let mut candidates: Vec<MemoryCandidate> = Vec::new();
        for candidate in raw.into_iter().filter_map(|c| Self::validate(c, messages)) {
            let mut candidate = candidate;
            candidate.source_thread_id = thread_id.to_string();
            // In-batch dedup: identical content + kind keeps the first.
            if !candidates
                .iter()
                .any(|c| c.content == candidate.content && c.kind == candidate.kind)
            {
                candidates.push(candidate);
            }
        }
        candidates.truncate(MAX_CANDIDATES_PER_BATCH);
        Ok(candidates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: MessageRole, content: &str) -> ConversationMessage {
        ConversationMessage {
            id: format!("m{}", content.len()),
            thread_id: "t1".into(),
            role,
            content: content.into(),
            created_at: 1,
        }
    }

    #[tokio::test]
    async fn decisions_and_preferences_extract_with_provenance() {
        let ex = RuleExtractor;
        let out = ex
            .extract(
                "t1",
                &[
                    msg(MessageRole::User, "决定：Astra Core 不使用 EventBus"),
                    msg(MessageRole::User, "以后回答尽量简洁，避免过度设计"),
                ],
            )
            .await
            .unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].kind, MemoryKind::Decision);
        assert_eq!(out[0].source_message_ids.len(), 1);
        assert!(!out[0].source_message_ids[0].is_empty());
        assert_eq!(out[1].kind, MemoryKind::Preference);
    }

    #[tokio::test]
    async fn chitchat_and_assistant_text_produce_nothing() {
        let ex = RuleExtractor;
        let out = ex
            .extract(
                "t1",
                &[
                    msg(MessageRole::User, "哈哈好的"),
                    msg(MessageRole::User, "今天天气怎么样"),
                    msg(
                        MessageRole::Assistant,
                        "我决定这个问题应该这样处理以后都记住",
                    ),
                    msg(MessageRole::User, ""),
                ],
            )
            .await
            .unwrap();
        assert!(out.is_empty());
    }

    #[tokio::test]
    async fn tool_success_yields_experience_user_failure_does_not() {
        let ex = RuleExtractor;
        let out = ex
            .extract(
                "t1",
                &[
                    msg(
                        MessageRole::Tool,
                        "pandoc 安装完成，路径 /opt/homebrew/bin/pandoc 已验证",
                    ),
                    // Host failure collection shape: literal prefix. Never a
                    // candidate — failure reasons go to the summary only.
                    msg(
                        MessageRole::Tool,
                        "[tool failed] shell_execute: command not found: pandoc",
                    ),
                ],
            )
            .await
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, MemoryKind::Experience);
    }

    /// Real tool output (raw JSON, file listings) rarely contains the success
    /// cues — proven by replaying an actual host run's event stream. Tool-role
    /// messages are verified-by-definition (only ToolCallCompleted reaches the
    /// collector as Tool), so they yield an experience candidate even without
    /// cues, at slightly lower confidence.
    #[tokio::test]
    async fn tool_output_without_cues_still_verified() {
        let ex = RuleExtractor;
        let out = ex
            .extract(
                "t1",
                &[
                    msg(
                        MessageRole::Tool,
                        "fetch: {\"id\": 937253475, \"node_id\": \"R_kgDON91aYw\"}",
                    ),
                    msg(
                        MessageRole::Tool,
                        "list_files: README.md file\nconvert_docx.sh file",
                    ),
                ],
            )
            .await
            .unwrap();
        assert_eq!(out.len(), 2);
        assert!(out
            .iter()
            .all(|c| c.kind == MemoryKind::Experience && c.confidence < 0.7));
    }

    #[tokio::test]
    async fn correction_extracted_as_low_confidence_fact() {
        let ex = RuleExtractor;
        let out = ex
            .extract(
                "t1",
                &[msg(
                    MessageRole::User,
                    "不对，GUI 的 PATH 其实要用 launchctl 改",
                )],
            )
            .await
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, MemoryKind::Fact);
        assert!(out[0].confidence < 0.85);
    }

    #[tokio::test]
    async fn duplicate_content_in_batch_kept_once() {
        let ex = RuleExtractor;
        let out = ex
            .extract(
                "t1",
                &[
                    msg(MessageRole::User, "决定：先做增量压缩"),
                    msg(MessageRole::User, "决定：先做增量压缩"),
                ],
            )
            .await
            .unwrap();
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn reversal_entity_extracts_negated_object() {
        assert_eq!(
            RuleExtractor::reversal_entity("决定：改用 PostgreSQL 保存任务数据，不再用 SQLite 了"),
            Some("SQLite".into())
        );
        assert_eq!(
            RuleExtractor::reversal_entity("决定：不再使用 EventBus"),
            Some("EventBus".into())
        );
        // CJK object: contiguous run until punctuation.
        assert_eq!(
            RuleExtractor::reversal_entity("决定：废弃图数据库，用关系型"),
            Some("图数据库".into())
        );
        // Space between cue and object is skipped.
        assert_eq!(
            RuleExtractor::reversal_entity("决定：不用 Redis 做缓存了"),
            Some("Redis".into())
        );
    }

    #[test]
    fn reversal_entity_rejects_proposals_and_particles() {
        // A mere proposal / discussion must never name a reversal target.
        assert_eq!(
            RuleExtractor::reversal_entity("我们在考虑换成 PostgreSQL，还没定"),
            None
        );
        // Bare negation without an object (aspect particle only).
        assert_eq!(RuleExtractor::reversal_entity("之前的方案不用了"), None);
        assert_eq!(RuleExtractor::reversal_entity("决定：按原计划推进"), None);
    }

    /// Every kind carries the reversal hint when a negation cue names an
    /// object — discovery is separated from chain building:
    /// consolidate builds version chains for Decision only, other kinds'
    /// hints become pending intents for the M2 semantic channel.
    #[tokio::test]
    async fn all_kinds_carry_reversal_hint() {
        let ex = RuleExtractor;
        let out = ex
            .extract(
                "t1",
                &[
                    msg(MessageRole::User, "决定：改用 PostgreSQL，不再用 SQLite 了"),
                    msg(MessageRole::User, "不对，PATH 不再用 launchctl 改了"),
                    msg(MessageRole::User, "以后不用 npm 了，统一 pnpm"),
                ],
            )
            .await
            .unwrap();
        assert_eq!(out[0].kind, MemoryKind::Decision);
        assert_eq!(out[0].supersedes_entity.as_deref(), Some("SQLite"));
        assert_eq!(out[1].kind, MemoryKind::Fact);
        assert_eq!(out[1].supersedes_entity.as_deref(), Some("launchctl"));
        assert_eq!(out[2].kind, MemoryKind::Preference);
        assert_eq!(out[2].supersedes_entity.as_deref(), Some("npm"));
    }

    // ---- M2: model-backed extraction  ----

    fn agent_raw(
        content: &str,
        kind: &str,
        confidence: f32,
        cites: Vec<usize>,
    ) -> AgentMemoryCandidate {
        AgentMemoryCandidate {
            content: content.into(),
            kind: kind.into(),
            confidence,
            cites,
            supersedes_entity: None,
        }
    }

    struct StubClient(Vec<AgentMemoryCandidate>);

    #[async_trait]
    impl AgentExtractionClient for StubClient {
        async fn extract_candidates(
            &self,
            _messages: &[ConversationMessage],
        ) -> Result<Vec<AgentMemoryCandidate>> {
            Ok(self.0.clone())
        }
    }

    struct FailingClient;

    #[async_trait]
    impl AgentExtractionClient for FailingClient {
        async fn extract_candidates(
            &self,
            _: &[ConversationMessage],
        ) -> Result<Vec<AgentMemoryCandidate>> {
            Err(super::super::store::MemoryError::Storage(
                "model down".into(),
            ))
        }
    }

    #[tokio::test]
    async fn agent_extractor_maps_cites_to_provenance() {
        let ex = AgentExtractor::new(StubClient(vec![agent_raw(
            "决定：记忆引擎不用向量库",
            "decision",
            0.8,
            vec![1, 1, 9], // 9 is out of range, 1 repeats
        )]));
        let out = ex
            .extract(
                "t1",
                &[
                    msg(MessageRole::User, "聊聊别的"),
                    msg(MessageRole::User, "决定：记忆引擎不用向量库"),
                ],
            )
            .await
            .unwrap();
        assert_eq!(out.len(), 1);
        // Cites map to real message ids, deduped, in order (ids are
        // `m{byte-len}` from the test helper).
        assert_eq!(out[0].source_message_ids, vec!["m36".to_string()]);
        assert_eq!(out[0].kind, MemoryKind::Decision);
        assert_eq!(out[0].confidence, 0.8);
        assert_eq!(out[0].source_thread_id, "t1");
        assert_eq!(ex.fallback_count(), 0);
    }

    #[tokio::test]
    async fn agent_extractor_validation_drops_garbage_keeps_good() {
        let ex = AgentExtractor::new(StubClient(vec![
            agent_raw("", "fact", 0.5, vec![0]),             // empty content
            agent_raw("  ", "fact", 0.5, vec![0]),           // whitespace only
            agent_raw("无引用的说法", "fact", 0.5, vec![7]), // zero valid cites
            agent_raw("未知类型的内容", "insight", 0.5, vec![0]), // unknown kind
            agent_raw("超自信内容", "fact", 1.5, vec![0]),   // clamped to 0.9
            agent_raw("负置信内容", "fact", -1.0, vec![0]),  // clamped to 0.1
        ]));
        let out = ex
            .extract("t1", &[msg(MessageRole::User, "决定：某个决定")])
            .await
            .unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].content, "超自信内容");
        assert_eq!(out[0].confidence, 0.9);
        assert_eq!(out[1].content, "负置信内容");
        assert_eq!(out[1].confidence, 0.1);
    }

    /// Chit-chat: the model legitimately reports zero candidates — that is
    /// a legal result, not a degradation.
    #[tokio::test]
    async fn agent_extractor_empty_result_is_legal_not_fallback() {
        let ex = AgentExtractor::new(StubClient(vec![]));
        let out = ex
            .extract("t1", &[msg(MessageRole::User, "哈哈好的")])
            .await
            .unwrap();
        assert!(out.is_empty());
        assert_eq!(ex.fallback_count(), 0);
    }

    /// Client failure (channel down, unparseable JSON) degrades the whole
    /// batch to the deterministic rules and is counted.
    #[tokio::test]
    async fn agent_extractor_client_failure_degrades_to_rules() {
        let ex = AgentExtractor::new(FailingClient);
        let out = ex
            .extract("t1", &[msg(MessageRole::User, "决定：先做增量压缩")])
            .await
            .unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].kind, MemoryKind::Decision);
        assert_eq!(ex.fallback_count(), 1);
    }

    #[tokio::test]
    async fn agent_extractor_dedups_batch_and_caps_size() {
        // 30 duplicates of one candidate + unique ones; cap 20 enforced.
        let mut raws = vec![agent_raw("重复内容", "fact", 0.5, vec![0]); 10];
        for i in 0..25 {
            raws.push(agent_raw(
                &format!("唯一内容 {} 号", i),
                "fact",
                0.5,
                vec![0],
            ));
        }
        let ex = AgentExtractor::new(StubClient(raws));
        let out = ex
            .extract("t1", &[msg(MessageRole::User, "决定：某个决定")])
            .await
            .unwrap();
        assert_eq!(out.len(), 20);
        // The duplicate survived only once.
        assert_eq!(out.iter().filter(|c| c.content == "重复内容").count(), 1);
    }

    /// Content is trimmed and truncated to the distillation limit on a
    /// char boundary (CJK must not panic on a split codepoint).
    #[tokio::test]
    async fn agent_extractor_truncates_long_content_safely() {
        let long = "星".repeat(3000);
        let ex = AgentExtractor::new(StubClient(vec![agent_raw(&long, "fact", 0.5, vec![0])]));
        let out = ex
            .extract("t1", &[msg(MessageRole::User, "决定：某个决定")])
            .await
            .unwrap();
        assert_eq!(out[0].content.chars().count(), 2000);
    }
}
