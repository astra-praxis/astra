//! 记忆验证与演进协调层（Astra Memory Reconciliation — Phase 2.1 三层架构）。
//!
//! 架构分层：
//! - **第一层（程序召回与规则预筛）**：复用 `MemoryEngine::recall_in_scope` 召回相关旧记忆，
//!   复用 `messages` 表直查与冻结的 `history_index::search_history` 做**双边**原话证据检索
//!   （旧记忆 + 新候选 + 实体），并用轻量规则做相关性初筛（不再作为最终语义裁决器）。
//! - **第二层（LLM 语义判断）**：通过 `ReconciliationJudge` trait，把通过预筛的旧记忆、
//!   新候选与双方原话证据打包为**单次批量请求**交给现有 Agent 模型，输出结构化语义判断。
//! - **第三层（Rust 确定性校验与安全降级）**：绝不盲信模型输出。核验候选与引用证据是否真实
//!   存在于权威 `messages` 表、是否为 `Role::User`（非 Assistant 推断）、是否已被 Rewind 删除、
//!   DB 是否可读；证据不足或试探性表达一律强制降级为 `RequestConfirmation` 或 `Keep`。
//!
//! Phase 2.1 边界：严格只读，不修改 `cme_memories`，不新增数据库表，不修改 `astra-memory`。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use agent_core::{ChatMessage, MessageContent, Role};
use astra_memory::cme::engine::MemoryEngine;
use astra_memory::cme::model::{Memory, MemoryCandidate, MemoryKind};
use astra_memory::cme::store_sqlite::CmeSqliteStore;
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::memory::history_index::{search_history, HistoryQuery};

/// 单次批量交给 LLM 语义裁决的最大旧记忆条数（控制延迟与 token 成本）。
const MAX_JUDGE_BATCH: usize = 8;

/// 新证据与已有记忆之间的语义关系。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRelation {
    /// 新证据支持旧记忆。
    Supports,
    /// 新证据与旧记忆存在冲突，但尚不足以确认是正式决策变更。
    Contradicts,
    /// 新证据让旧记忆更精确或补充了适用边界。
    Refines,
    /// 用户明确取代/推翻了旧记忆。
    Supersedes,
    /// 与旧记忆没有实质关联。
    Unrelated,
}

/// Phase 2.1 只给出建议动作，不执行写入。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReconciliationAction {
    Keep,
    AddEvidence,
    Refine,
    Supersede,
    RequestConfirmation,
}

/// 证据可信层级（严禁把 Agent 自身推断直接当作用户事实证据）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceTier {
    /// Agent 自己生成的回复/推断，不能单独作为用户事实或决策变更证据。
    AssistantInference = 1,
    /// 来自历史对话中用户侧的常规陈述。
    UserStatement = 2,
    /// 用户明确确认或包含明确立场/决策表达的原话。
    UserExplicit = 3,
}

/// 权威 `messages` 表直查状态（区分 DB 读取失败与 ID 确实不存在）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceLookupStatus {
    /// 未提供 `source_message_ids`。
    NoSourceIds,
    /// 所有 `source_message_ids` 均在权威 `messages` 表中核验通过。
    Verified,
    /// DB 可读，但部分或全部 `source_message_ids` 在 `messages` 表中查不到（Rewind 删除或旧合成 ID）。
    PartialOrMissing,
    /// 无法打开或查询 `agent_threads.sqlite3`（IO/权限/锁错误，不等同于 Rewind 删除）。
    DbUnavailable,
}

/// 经权威 `messages` 表核验过的单条原始证据。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryEvidence {
    pub message_id: String,
    pub thread_id: String,
    pub role: String,
    pub content: String,
    pub created_at: i64,
    pub tier: EvidenceTier,
    /// 证据来源：`direct_id`（旧记忆 `source_message_ids` 直查）、`history_search`（旧记忆/实体检索补充）、
    /// `candidate_direct`（新候选 `source_message_ids` 直查）或 `candidate_history`（新候选检索补充）。
    pub origin: String,
    /// 是否已在权威 `messages` 表中核验存在。
    pub verified_in_db: bool,
}

/// 供第二层 LLM 语义裁决使用的单条旧记忆上下文。
#[derive(Debug, Clone, Serialize)]
pub struct JudgeMemoryContext {
    pub memory_id: String,
    pub memory_kind: MemoryKind,
    pub memory_content: String,
    pub old_evidence: Vec<MemoryEvidence>,
}

/// 供第二层 LLM 语义裁决使用的批量输入（单轮一次请求）。
#[derive(Debug, Clone, Serialize)]
pub struct JudgeBatchRequest {
    pub candidate_content: String,
    pub candidate_kind: MemoryKind,
    pub candidate_role: String,
    pub candidate_evidence: Vec<MemoryEvidence>,
    pub memories: Vec<JudgeMemoryContext>,
}

/// 第二层 LLM 对单条旧记忆的结构化语义判断（仅作建议，必须经第三层 Rust 校验）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LlmMemoryJudgment {
    pub memory_id: String,
    pub relation: MemoryRelation,
    pub action: ReconciliationAction,
    #[serde(default)]
    pub same_subject: bool,
    #[serde(default)]
    pub old_position: String,
    #[serde(default)]
    pub new_position: String,
    #[serde(default)]
    pub explicit_change: bool,
    #[serde(default)]
    pub evidence_ids: Vec<String>,
    #[serde(default)]
    pub reason: String,
}

/// 第二层 LLM 语义裁决抽象：宿主侧复用 `memory/host.rs` 现有 Agent 模型通道，单测可注入 mock。
#[async_trait::async_trait]
pub trait ReconciliationJudge: Send + Sync {
    async fn judge_batch(
        &self,
        request: &JudgeBatchRequest,
    ) -> Result<Vec<LlmMemoryJudgment>, String>;
}

/// 针对单条已有记忆的协调判定结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryReconciliation {
    pub memory_id: String,
    pub memory_kind: MemoryKind,
    pub memory_content: String,
    pub relation: MemoryRelation,
    pub action: ReconciliationAction,
    /// 经过权威 `messages` 表核验的有效证据（含新旧双方）。
    pub evidence: Vec<MemoryEvidence>,
    /// 旧记忆 `source_message_ids` 中在权威 `messages` 表里查不到的 ID
    /// （仅在 DB 可读时记录；DB 不可读时通过 `evidence_lookup_status = DbUnavailable` 区分）。
    pub missing_source_ids: Vec<String>,
    pub evidence_lookup_status: EvidenceLookupStatus,
    /// 新候选本身是否在权威 `messages` 表中核验到了真实 `Role::User` 原话。
    pub candidate_evidence_verified: bool,
    /// 本条判定是否经过了第二层 LLM 语义裁决。
    pub used_llm_judge: bool,
    /// 是否触发了第三层 Rust 安全护栏降级。
    pub downgraded_by_guard: bool,
    /// 判定依据（面向审计与调试）。
    pub reason: String,
}

/// 单次候选记忆的完整只读验证报告。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReconciliationReport {
    pub candidate_content: String,
    pub candidate_kind: MemoryKind,
    pub project_id: Option<String>,
    pub candidate_evidence_verified: bool,
    pub items: Vec<MemoryReconciliation>,
}

// ===== 第一层词表（仅用于召回与规则预筛，不做最终语义裁决） =====

const EXPLORATORY_MARKERS: &[&str] = &[
    "是不是可以",
    "能不能",
    "要不要",
    "考虑一下",
    "也许",
    "或许",
    "可能",
    "试试",
    "试探",
    "讨论一下",
    "先问问",
    "如果",
    "假设",
    "maybe",
    "perhaps",
    "could we",
    "should we",
    "what if",
    "might",
    "considering",
];

/// 严格反转词（移除了过宽的「已经成熟」「现在可以」等非决策陈述）。
const REVERSAL_MARKERS: &[&str] = &[
    "不再",
    "取消",
    "作废",
    "推翻",
    "废弃",
    "改为",
    "改用",
    "换成",
    "替换",
    "正式开始",
    "决定开始",
    "switch to",
    "replace",
    "no longer",
    "cancel",
    "deprecated",
    "start using",
];

const REFINEMENT_MARKERS: &[&str] = &[
    "也可以",
    "也支持",
    "同时支持",
    "默认优先",
    "仍然",
    "补充",
    "另外",
    "前提是",
    "仅限",
    "除了",
    "不过",
    "但保留",
    "作为可选",
    "also support",
    "still default",
    "additionally",
    "except",
    "as optional",
];

const NEGATION_MARKERS: &[&str] = &[
    "不开发",
    "暂缓",
    "暂停",
    "暂时不",
    "不要",
    "不用",
    "禁用",
    "禁止",
    "放弃",
    "没有",
    "不是",
    "do not",
    "don't",
    "won't",
    "pause",
    "defer",
    "disable",
    "stop",
];

const SUPPORT_MARKERS: &[&str] = &[
    "继续",
    "保持",
    "同意",
    "确认",
    "没错",
    "确实",
    "一直",
    "还是用",
    "按原计划",
    "agree",
    "confirm",
    "keep using",
    "still use",
];

const EXPLICIT_USER_MARKERS: &[&str] = &[
    "决定",
    "确定",
    "正式",
    "必须",
    "确认",
    "取消",
    "改为",
    "改用",
    "不再",
    "以后",
    "记住",
    "decided",
    "confirm",
    "definitely",
    "always",
    "never",
];

const STOP_WORDS: &[&str] = &[
    "用户", "决定", "项目", "暂时", "现在", "可以", "已经", "开始", "研究", "使用", "希望", "采用",
    "我们", "他们", "这个", "那个", "一个", "还是", "或者", "因为", "所以", "但是", "如果", "需要",
    "the", "and", "for", "with", "that", "this", "from", "have", "will", "into", "about",
];

fn contains_any(lower: &str, markers: &[&str]) -> bool {
    markers.iter().any(|m| lower.contains(m))
}

fn is_exploratory(lower: &str) -> bool {
    lower.contains('？') || lower.contains('?') || contains_any(lower, EXPLORATORY_MARKERS)
}

fn classify_user_tier(text: &str) -> EvidenceTier {
    let lower = text.to_lowercase();
    if contains_any(&lower, EXPLICIT_USER_MARKERS) {
        EvidenceTier::UserExplicit
    } else {
        EvidenceTier::UserStatement
    }
}

/// 从文本中提取可用于关联检索与相关性初筛的关键词（保留英文/数字标识符和中文片段）。
fn extract_match_terms(text: &str) -> Vec<String> {
    let mut terms: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    let mut current = String::new();
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' || ch == '.' || is_cjk(ch) {
            current.push(ch);
        } else if !current.is_empty() {
            push_term(&current, &mut terms, &mut seen);
            current.clear();
        }
    }
    if !current.is_empty() {
        push_term(&current, &mut terms, &mut seen);
    }

    // 对较长的纯中文段额外提取 2-gram，仅用于候选召回与初筛，不作语义裁决
    let raw_terms = terms.clone();
    for t in raw_terms {
        let chars: Vec<char> = t.chars().collect();
        if chars.len() >= 4 && chars.iter().all(|&c| is_cjk(c)) {
            for win in chars.windows(2) {
                let bi: String = win.iter().collect();
                let lower = bi.to_lowercase();
                if !STOP_WORDS.contains(&lower.as_str()) && seen.insert(lower) {
                    terms.push(bi);
                }
            }
        }
    }
    terms
}

fn is_cjk(ch: char) -> bool {
    matches!(ch as u32, 0x4E00..=0x9FFF | 0x3400..=0x4DBF)
}

fn push_term(raw: &str, terms: &mut Vec<String>, seen: &mut HashSet<String>) {
    let trimmed = raw.trim_matches(|c| c == '.' || c == '-' || c == '_');
    let char_len = trimmed.chars().count();
    if char_len < 2 {
        return;
    }
    let lower = trimmed.to_lowercase();
    if STOP_WORDS.contains(&lower.as_str()) {
        return;
    }
    if seen.insert(lower) {
        terms.push(trimmed.to_owned());
    }
}

/// 生成给 `memory_search` / `recall_history` 的简洁查询串。
fn build_search_query(text: &str) -> String {
    let terms = extract_match_terms(text);
    terms
        .into_iter()
        .filter(|t| t.chars().count() >= 2)
        .take(5)
        .collect::<Vec<_>>()
        .join(" ")
}

/// 计算候选文本与旧记忆文本的共享主题词（第一层相关性初筛）。
fn shared_topic_terms(a: &str, b: &str) -> Vec<String> {
    let terms_a = extract_match_terms(a);
    let lower_b = b.to_lowercase();
    terms_a
        .into_iter()
        .filter(|t| t.chars().count() >= 2 && lower_b.contains(&t.to_lowercase()))
        .collect()
}

/// Phase 2.3.3：证据内容相关性确定性校验。
/// 引用的用户原话必须与目标旧记忆或新候选共享至少一个非停用词主题/实体词，
/// 防止模型引用「真实存在但与该记忆毫无关系」的用户消息绕过护栏。
pub(crate) fn is_evidence_relevant(
    evidence_content: &str,
    old_memory_content: &str,
    candidate_content: &str,
) -> bool {
    !shared_topic_terms(evidence_content, old_memory_content).is_empty()
        || !shared_topic_terms(evidence_content, candidate_content).is_empty()
}

/// 提取 `Role::User` / `Role::Assistant` 的纯文本。
fn extract_verbatim_from_json(raw_json: &str) -> Option<(&'static str, String)> {
    let msg: ChatMessage = serde_json::from_str(raw_json).ok()?;
    let role = match msg.role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::System | Role::Compaction => return None,
    };
    let mut parts = Vec::new();
    for block in &msg.content {
        if let MessageContent::Text { text } = block {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some((role, parts.join("\n")))
}

pub(crate) struct EvidenceFetchResult {
    pub(crate) evidence: Vec<MemoryEvidence>,
    pub(crate) missing_source_ids: Vec<String>,
    pub(crate) status: EvidenceLookupStatus,
}

/// 只读直查权威 `messages` 表，核验 `source_message_ids` 是否仍然存在且未被 Rewind 删除。
/// 显式区分「DB 无法打开/查询」与「ID 确实不存在」。
pub(crate) fn fetch_evidence_by_source_ids(
    db_path: &Path,
    source_ids: &[String],
    origin: &str,
) -> EvidenceFetchResult {
    if source_ids.is_empty() {
        return EvidenceFetchResult {
            evidence: Vec::new(),
            missing_source_ids: Vec::new(),
            status: EvidenceLookupStatus::NoSourceIds,
        };
    }

    let Ok(conn) = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY) else {
        return EvidenceFetchResult {
            evidence: Vec::new(),
            missing_source_ids: Vec::new(),
            status: EvidenceLookupStatus::DbUnavailable,
        };
    };

    let mut found = Vec::new();
    let mut missing = Vec::new();

    for id in source_ids {
        let query_res: Result<Option<(String, String, i64)>, _> = conn
            .query_row(
                "SELECT thread_id, message, created_at FROM messages WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional();

        let row = match query_res {
            Ok(row) => row,
            Err(_) => {
                return EvidenceFetchResult {
                    evidence: found,
                    missing_source_ids: Vec::new(),
                    status: EvidenceLookupStatus::DbUnavailable,
                };
            }
        };

        match row {
            Some((thread_id, raw_json, created_at)) => {
                if let Some((role, content)) = extract_verbatim_from_json(&raw_json) {
                    let tier = if role == "user" {
                        classify_user_tier(&content)
                    } else {
                        EvidenceTier::AssistantInference
                    };
                    found.push(MemoryEvidence {
                        message_id: id.clone(),
                        thread_id,
                        role: role.to_owned(),
                        content,
                        created_at,
                        tier,
                        origin: origin.to_owned(),
                        verified_in_db: true,
                    });
                } else {
                    // 非对话原话（Compaction/System/纯工具输出）不作为有效原话证据
                    missing.push(id.clone());
                }
            }
            None => missing.push(id.clone()),
        }
    }

    let status = if missing.is_empty() {
        EvidenceLookupStatus::Verified
    } else {
        EvidenceLookupStatus::PartialOrMissing
    };
    EvidenceFetchResult {
        evidence: found,
        missing_source_ids: missing,
        status,
    }
}

/// 通过冻结的 `history_index::search_history` 补充检索相关原话证据（支持指定来源标签与条数上限）。
fn fetch_supplemental_evidence_for_text(
    db_path: &Path,
    query_text: &str,
    project_id: Option<&str>,
    origin: &str,
    limit: usize,
    already_seen: &mut HashSet<String>,
) -> Vec<MemoryEvidence> {
    let q = build_search_query(query_text);
    if q.is_empty() {
        return Vec::new();
    }
    let req = HistoryQuery {
        query: q,
        project_id: project_id.map(str::to_owned),
        role: None,
        since_ms: None,
        until_ms: None,
        limit,
        context_window: 0,
    };
    let Ok(res) = search_history(db_path, &req) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for hit in res.hits {
        if !already_seen.insert(hit.message_id.clone()) {
            continue;
        }
        let tier = if hit.role == "user" {
            classify_user_tier(&hit.text)
        } else {
            EvidenceTier::AssistantInference
        };
        out.push(MemoryEvidence {
            message_id: hit.message_id,
            thread_id: hit.thread_id,
            role: hit.role,
            content: hit.text,
            created_at: hit.created_at,
            tier,
            origin: origin.to_owned(),
            // search_history 已与权威 messages 表 INNER JOIN 校验
            verified_in_db: true,
        });
    }
    out
}

/// 第一层规则预筛结果（仅用于候选过滤与无 LLM 时的保守降级）。
#[derive(Debug, Clone)]
pub(crate) struct PrescreenResult {
    /// 是否值得送入第二层 LLM 语义裁决。
    pub relevant: bool,
    /// 新表达是否明显属于试探/疑问语气。
    pub exploratory: bool,
    /// 无 LLM 时的保守降级关系（绝不自动输出 Supersede）。
    pub fallback_relation: MemoryRelation,
    /// 无 LLM 时的保守降级动作（绝不自动输出 Supersede/Refine）。
    pub fallback_action: ReconciliationAction,
    pub reason: String,
}

/// 第一层：相关性预筛 + 无 LLM 时的保守降级规则。
///
/// 关键修复（P0）：
/// - `entity_hit` 只表示「新旧记忆可能讨论同一对象」（用于判断是否送入 LLM），
///   绝不再当作反转表达或明确决策变更的依据。
/// - 无 LLM 时绝不自动输出 `Supersede` 或 `Refine`，遇到潜在冲突统一保守降级为
///   `RequestConfirmation`。
pub(crate) fn prescreen_pair(
    memory: &Memory,
    candidate_content: &str,
    candidate_role: &str,
    candidate_supersedes_entity: Option<&str>,
) -> PrescreenResult {
    let old_lower = memory.content.to_lowercase();
    let new_lower = candidate_content.to_lowercase();

    // 1. Agent 自身输出绝不能直接作为用户事实或修改记忆的依据
    if candidate_role != "user" {
        return PrescreenResult {
            relevant: false,
            exploratory: false,
            fallback_relation: MemoryRelation::Unrelated,
            fallback_action: ReconciliationAction::Keep,
            reason: "候选来源为 Agent 自身输出，不能作为用户事实或决策变更的直接证据".to_owned(),
        };
    }

    // 2. 主题相关性初筛（共享主题词 或 实体命中）
    let shared = shared_topic_terms(&memory.content, candidate_content);
    let entity_hit = candidate_supersedes_entity
        .map(|e| !e.trim().is_empty() && old_lower.contains(&e.trim().to_lowercase()))
        .unwrap_or(false);
    if shared.is_empty() && !entity_hit {
        return PrescreenResult {
            relevant: false,
            exploratory: false,
            fallback_relation: MemoryRelation::Unrelated,
            fallback_action: ReconciliationAction::Keep,
            reason: "未检测到与已有记忆重合的主题词或实体".to_owned(),
        };
    }

    // 3. 探索/试探性表达：绝不修改已有决策，也无需浪费 LLM 调用
    if is_exploratory(&new_lower) {
        return PrescreenResult {
            relevant: false,
            exploratory: true,
            fallback_relation: MemoryRelation::Unrelated,
            fallback_action: ReconciliationAction::Keep,
            reason: format!(
                "新表达带有探索/试探语气（重合主题：{}），保持现有记忆不变",
                shared.join(", ")
            ),
        };
    }

    let old_neg = contains_any(&old_lower, NEGATION_MARKERS);
    let new_neg = contains_any(&new_lower, NEGATION_MARKERS);
    // P0 修复：entity_hit 不再进入反转判定
    let new_rev = contains_any(&new_lower, REVERSAL_MARKERS);
    let new_ref = contains_any(&new_lower, REFINEMENT_MARKERS);
    let new_sup = contains_any(&new_lower, SUPPORT_MARKERS);

    let topic_hint = if !shared.is_empty() {
        shared.join(", ")
    } else {
        candidate_supersedes_entity.unwrap_or("").to_owned()
    };

    // 以下仅为无 LLM 时的保守降级结果（绝不自动输出 Supersede / Refine）
    let (fallback_relation, fallback_action, reason) = if new_ref && !new_rev {
        (
            MemoryRelation::Refines,
            ReconciliationAction::RequestConfirmation,
            format!(
                "规则预筛发现疑似细化/补充（主题：{topic_hint}），无 LLM 语义裁决时保守等待确认"
            ),
        )
    } else if new_rev || old_neg != new_neg {
        (
            MemoryRelation::Contradicts,
            ReconciliationAction::RequestConfirmation,
            format!("规则预筛发现潜在冲突或立场变化（主题：{topic_hint}），无 LLM 语义裁决时保守等待确认"),
        )
    } else if new_sup || old_lower == new_lower {
        (
            MemoryRelation::Supports,
            ReconciliationAction::AddEvidence,
            format!("规则预筛发现明确支持信号（主题：{topic_hint}）"),
        )
    } else {
        (
            MemoryRelation::Unrelated,
            ReconciliationAction::Keep,
            format!(
                "规则预筛命中相关主题（{topic_hint}），但无明确冲突或支持信号，待 LLM 语义判断"
            ),
        )
    };

    PrescreenResult {
        relevant: true,
        exploratory: false,
        fallback_relation,
        fallback_action,
        reason,
    }
}

/// 第三层：Rust 确定性安全护栏。对第二层 LLM 输出执行硬约束核验，必要时强制降级。
fn verify_and_guard_judgment(
    llm: &LlmMemoryJudgment,
    old_memory_content: &str,
    candidate_content: &str,
    candidate_role: &str,
    candidate_evidence_verified: bool,
    old_lookup_status: EvidenceLookupStatus,
    all_evidence: &[MemoryEvidence],
) -> (MemoryRelation, ReconciliationAction, bool, String) {
    // 1. 候选来源角色硬约束
    if candidate_role != "user" {
        return (
            MemoryRelation::Unrelated,
            ReconciliationAction::Keep,
            true,
            "护栏拦截：候选来源不是用户消息，禁止修改记忆".to_owned(),
        );
    }

    // 2. 探索/试探性表达硬约束
    if is_exploratory(&candidate_content.to_lowercase())
        && matches!(
            llm.action,
            ReconciliationAction::Supersede | ReconciliationAction::Refine
        )
    {
        return (
            MemoryRelation::Unrelated,
            ReconciliationAction::Keep,
            true,
            format!(
                "护栏降级：候选带有试探/疑问语气，拦截自动演进（原理由：{}）",
                llm.reason
            ),
        );
    }

    // 3. 若模型自己都认为不是同一对象或关系为 Unrelated，强制 Keep
    if !llm.same_subject || llm.relation == MemoryRelation::Unrelated {
        let downgraded = llm.action != ReconciliationAction::Keep;
        return (
            MemoryRelation::Unrelated,
            ReconciliationAction::Keep,
            downgraded,
            if llm.reason.is_empty() {
                "与已有记忆无实质语义关联".to_owned()
            } else {
                llm.reason.clone()
            },
        );
    }

    let verified_by_id: HashMap<&str, &MemoryEvidence> = all_evidence
        .iter()
        .filter(|e| e.verified_in_db)
        .map(|e| (e.message_id.as_str(), e))
        .collect();

    // Phase 2.3.3：不仅验证来源真实性（messages 实表存在 + role=user）与来源归属，
    // 还必须通过确定性内容相关性校验（与旧记忆或候选共享非停用词主题/实体词）。
    let has_verified_user_citation = if llm.evidence_ids.is_empty() {
        all_evidence.iter().any(|e| {
            e.verified_in_db
                && e.role == "user"
                && is_evidence_relevant(&e.content, old_memory_content, candidate_content)
        })
    } else {
        llm.evidence_ids.iter().any(|id| {
            verified_by_id
                .get(id.as_str())
                .map(|e| {
                    e.role == "user"
                        && is_evidence_relevant(&e.content, old_memory_content, candidate_content)
                })
                .unwrap_or(false)
        })
    };

    // 4. 针对高风险动作（Supersede / Refine）的严格核验
    if matches!(
        llm.action,
        ReconciliationAction::Supersede | ReconciliationAction::Refine
    ) {
        if old_lookup_status == EvidenceLookupStatus::DbUnavailable {
            return (
                llm.relation,
                ReconciliationAction::RequestConfirmation,
                true,
                format!(
                    "护栏降级：历史数据库不可读，无法核验原始证据（原理由：{}）",
                    llm.reason
                ),
            );
        }
        if !candidate_evidence_verified {
            return (
                llm.relation,
                ReconciliationAction::RequestConfirmation,
                true,
                format!(
                    "护栏降级：候选来源未在权威 messages 表中核验到真实用户原话，禁止自动演进（原理由：{}）",
                    llm.reason
                ),
            );
        }
        if !has_verified_user_citation {
            return (
                llm.relation,
                ReconciliationAction::RequestConfirmation,
                true,
                format!(
                    "护栏降级：模型引用的证据 ID 不存在于权威 messages 表或仅来自 Assistant（原理由：{}）",
                    llm.reason
                ),
            );
        }
        if llm.action == ReconciliationAction::Supersede && !llm.explicit_change {
            return (
                MemoryRelation::Contradicts,
                ReconciliationAction::RequestConfirmation,
                true,
                format!(
                    "护栏降级：模型未确认存在明确的决策/事实变更（explicit_change=false），改为等待确认（原理由：{}）",
                    llm.reason
                ),
            );
        }
    }

    // 5. 针对 AddEvidence：也要求至少存在一条已核验的真实用户证据
    if llm.action == ReconciliationAction::AddEvidence && !has_verified_user_citation {
        return (
            llm.relation,
            ReconciliationAction::Keep,
            true,
            format!(
                "护栏降级：缺少经权威 messages 表核验的用户证据，暂不补充证据（原理由：{}）",
                llm.reason
            ),
        );
    }

    // 6. 关系与动作一致性兜底
    let normalized_action = match llm.relation {
        MemoryRelation::Contradicts => ReconciliationAction::RequestConfirmation,
        MemoryRelation::Unrelated => ReconciliationAction::Keep,
        _ => llm.action,
    };
    let downgraded = normalized_action != llm.action;
    (
        llm.relation,
        normalized_action,
        downgraded,
        if llm.reason.is_empty() {
            "经 LLM 语义裁决与 Rust 证据护栏核验通过".to_owned()
        } else {
            llm.reason.clone()
        },
    )
}

/// Phase 2.1 只读三层协调入口：
/// 第一层召回与双边证据组装 → 第二层单次批量 LLM 语义裁决（可选）→ 第三层 Rust 护栏核验。
///
/// 本函数保证**不对 `cme_memories` 做任何写入**。
pub async fn reconcile_candidate(
    engine: &MemoryEngine<CmeSqliteStore>,
    history_db: &Path,
    candidate: &MemoryCandidate,
    candidate_role: &str,
    judge: Option<&dyn ReconciliationJudge>,
) -> ReconciliationReport {
    // 1. 核验候选本身在权威 messages 表中的真实用户原话证据
    let cand_direct = fetch_evidence_by_source_ids(
        history_db,
        &candidate.source_message_ids,
        "candidate_direct",
    );
    let candidate_evidence_verified = cand_direct.evidence.iter().any(|e| {
        e.verified_in_db
            && e.role == "user"
            && is_evidence_relevant(&e.content, &candidate.content, &candidate.content)
    });

    let mut cand_seen: HashSet<String> = cand_direct
        .evidence
        .iter()
        .map(|e| e.message_id.clone())
        .collect();
    let mut candidate_evidence = cand_direct.evidence;
    // 补充检索新候选相关的历史原话上下文
    let cand_hist = fetch_supplemental_evidence_for_text(
        history_db,
        &candidate.content,
        candidate.project_id.as_deref(),
        "candidate_history",
        3,
        &mut cand_seen,
    );
    candidate_evidence.extend(cand_hist);

    // 2. 第一层：召回可能相关的旧记忆（优先按实体 + 正文组合查）
    let mut queries = Vec::new();
    if let Some(ent) = candidate
        .supersedes_entity
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        queries.push(ent.to_owned());
    }
    let content_q = build_search_query(&candidate.content);
    if !content_q.is_empty() && !queries.contains(&content_q) {
        queries.push(content_q);
    }

    let mut related_memories: Vec<Memory> = Vec::new();
    let mut seen_mem_ids: HashSet<String> = HashSet::new();
    for q in &queries {
        let hits = engine
            .recall_in_scope(candidate.project_id.as_deref(), q, 10)
            .await
            .unwrap_or_default();
        for h in hits {
            if seen_mem_ids.insert(h.memory.id.clone()) {
                related_memories.push(h.memory);
            }
            if related_memories.len() >= 10 {
                break;
            }
        }
        if related_memories.len() >= 10 {
            break;
        }
    }

    // 3. 为每条召回的旧记忆组装双边证据并运行第一层预筛
    struct PreparedMemory {
        memory: Memory,
        prescreen: PrescreenResult,
        old_evidence: Vec<MemoryEvidence>,
        all_evidence: Vec<MemoryEvidence>,
        missing_source_ids: Vec<String>,
        lookup_status: EvidenceLookupStatus,
    }

    let mut prepared = Vec::with_capacity(related_memories.len());
    for mem in related_memories {
        let prescreen = prescreen_pair(
            &mem,
            &candidate.content,
            candidate_role,
            candidate.supersedes_entity.as_deref(),
        );

        let old_fetch =
            fetch_evidence_by_source_ids(history_db, &mem.source_message_ids, "direct_id");
        let mut seen_ids: HashSet<String> = old_fetch
            .evidence
            .iter()
            .map(|e| e.message_id.clone())
            .collect();
        let mut old_evidence = old_fetch.evidence;

        // 旧记忆原话缺失或为空时，通过冻结的 history_index 补充旧记忆与实体相关原话
        if old_fetch.status != EvidenceLookupStatus::DbUnavailable
            && (old_evidence.is_empty() || !old_fetch.missing_source_ids.is_empty())
        {
            let extra_old = fetch_supplemental_evidence_for_text(
                history_db,
                &mem.content,
                candidate.project_id.as_deref(),
                "history_search",
                4,
                &mut seen_ids,
            );
            old_evidence.extend(extra_old);
            if let Some(ent) = candidate
                .supersedes_entity
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let extra_ent = fetch_supplemental_evidence_for_text(
                    history_db,
                    ent,
                    candidate.project_id.as_deref(),
                    "history_search",
                    2,
                    &mut seen_ids,
                );
                old_evidence.extend(extra_ent);
            }
        }

        let mut all_evidence = old_evidence.clone();
        for ev in &candidate_evidence {
            if seen_ids.insert(ev.message_id.clone()) {
                all_evidence.push(ev.clone());
            }
        }

        prepared.push(PreparedMemory {
            memory: mem,
            prescreen,
            old_evidence,
            all_evidence,
            missing_source_ids: old_fetch.missing_source_ids,
            lookup_status: old_fetch.status,
        });
    }

    // 4. 第二层：将通过第一层预筛的记忆打包为单次批量请求交给 LLM 语义裁决
    let mut llm_map: HashMap<String, LlmMemoryJudgment> = HashMap::new();
    if let Some(judge) = judge {
        let batch_memories: Vec<JudgeMemoryContext> = prepared
            .iter()
            .filter(|p| p.prescreen.relevant && !p.prescreen.exploratory)
            .take(MAX_JUDGE_BATCH)
            .map(|p| JudgeMemoryContext {
                memory_id: p.memory.id.clone(),
                memory_kind: p.memory.kind,
                memory_content: p.memory.content.clone(),
                old_evidence: p.old_evidence.clone(),
            })
            .collect();

        if !batch_memories.is_empty() {
            let req = JudgeBatchRequest {
                candidate_content: candidate.content.clone(),
                candidate_kind: candidate.kind,
                candidate_role: candidate_role.to_owned(),
                candidate_evidence: candidate_evidence.clone(),
                memories: batch_memories,
            };
            match judge.judge_batch(&req).await {
                Ok(judgments) => {
                    for j in judgments {
                        llm_map.insert(j.memory_id.clone(), j);
                    }
                }
                Err(error) => {
                    crate::elog!("[memory][reconcile] LLM judge failed, falling back to conservative rules: {error}");
                }
            }
        }
    }

    // 5. 第三层：Rust 确定性护栏校验并组装只读报告
    let mut items = Vec::with_capacity(prepared.len());
    for p in prepared {
        let (relation, action, used_llm_judge, downgraded_by_guard, reason) =
            if let Some(llm) = llm_map.get(&p.memory.id) {
                let (rel, act, downgraded, why) = verify_and_guard_judgment(
                    llm,
                    &p.memory.content,
                    &candidate.content,
                    candidate_role,
                    candidate_evidence_verified,
                    p.lookup_status,
                    &p.all_evidence,
                );
                (rel, act, true, downgraded, why)
            } else {
                // 无 LLM 或 LLM 失败/漏评：走第一层保守降级（且 AddEvidence 同样受真实证据约束）
                let mut act = p.prescreen.fallback_action;
                let mut downgraded = false;
                let mut why = p.prescreen.reason;
                if act == ReconciliationAction::AddEvidence
                    && !p
                        .all_evidence
                        .iter()
                        .any(|e| e.verified_in_db && e.role == "user")
                {
                    act = ReconciliationAction::Keep;
                    downgraded = true;
                    why.push_str("（缺少已核验用户证据，降级为 Keep）");
                }
                (p.prescreen.fallback_relation, act, false, downgraded, why)
            };

        items.push(MemoryReconciliation {
            memory_id: p.memory.id,
            memory_kind: p.memory.kind,
            memory_content: p.memory.content,
            relation,
            action,
            evidence: p.all_evidence,
            missing_source_ids: p.missing_source_ids,
            evidence_lookup_status: p.lookup_status,
            candidate_evidence_verified,
            used_llm_judge,
            downgraded_by_guard,
            reason,
        });
    }

    ReconciliationReport {
        candidate_content: candidate.content.clone(),
        candidate_kind: candidate.kind,
        project_id: candidate.project_id.clone(),
        candidate_evidence_verified,
        items,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::astra_store_sqlite::SqliteThreadStore;
    use agent_core::{ThreadRecord, ThreadStore};
    use astra_memory::cme::engine::RememberRequest;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct StubJudge {
        result: Result<Vec<LlmMemoryJudgment>, String>,
    }

    #[async_trait::async_trait]
    impl ReconciliationJudge for StubJudge {
        async fn judge_batch(
            &self,
            _request: &JudgeBatchRequest,
        ) -> Result<Vec<LlmMemoryJudgment>, String> {
            self.result.clone()
        }
    }

    fn temp_dir(prefix: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_engine(dir: &Path) -> MemoryEngine<CmeSqliteStore> {
        let store = CmeSqliteStore::open(&dir.join("cme.db"), &[7u8; 32]).unwrap();
        MemoryEngine::new(store)
    }

    fn make_mem(content: &str, kind: MemoryKind) -> Memory {
        Memory {
            id: "mem_1".into(),
            content: content.into(),
            kind,
            source_thread_id: "t1".into(),
            source_message_ids: Vec::new(),
            project_id: Some("astra".into()),
            confidence: 0.9,
            created_at: 1,
            updated_at: 1,
            valid_from: Some(1),
            valid_until: None,
            superseded_by: None,
        }
    }

    /// P0 修复验证：entity_hit 只代表主题相关，绝不能被误判为反转或 Supersedes。
    #[test]
    fn p0_entity_hit_alone_never_triggers_reversal_or_supersede() {
        let old = make_mem("Astra 暂缓 Computer Use。", MemoryKind::Decision);
        let pre = prescreen_pair(
            &old,
            "Computer Use 的安全性值得进一步研究。",
            "user",
            Some("Computer Use"),
        );
        assert!(
            pre.relevant,
            "实体命中应通过第一层相关性初筛，送交 LLM 裁决"
        );
        assert_ne!(pre.fallback_relation, MemoryRelation::Supersedes);
        assert_ne!(pre.fallback_action, ReconciliationAction::Supersede);
    }

    #[test]
    fn exploratory_question_is_filtered_out_and_keeps_decision() {
        let old = make_mem(
            "用户决定：Astra 暂时不开发 Computer Use。",
            MemoryKind::Decision,
        );
        let pre = prescreen_pair(
            &old,
            "我们是不是可以考虑 Computer Use？",
            "user",
            Some("Computer Use"),
        );
        assert!(!pre.relevant);
        assert!(pre.exploratory);
        assert_eq!(pre.fallback_relation, MemoryRelation::Unrelated);
        assert_eq!(pre.fallback_action, ReconciliationAction::Keep);
    }

    #[test]
    fn assistant_candidate_is_rejected_at_prescreen() {
        let old = make_mem(
            "用户决定：Astra 暂时不开发 Computer Use。",
            MemoryKind::Decision,
        );
        let pre = prescreen_pair(
            &old,
            "现在我们正式开始研究 Computer Use 了。",
            "assistant",
            None,
        );
        assert!(!pre.relevant);
        assert_eq!(pre.fallback_action, ReconciliationAction::Keep);
    }

    #[test]
    fn db_unavailable_is_distinguished_from_missing_source_ids() {
        let missing_db = std::env::temp_dir().join("nonexistent_astra_history_db_99999.sqlite3");
        let res = fetch_evidence_by_source_ids(&missing_db, &["msg_1".into()], "direct_id");
        assert_eq!(res.status, EvidenceLookupStatus::DbUnavailable);
        assert!(
            res.missing_source_ids.is_empty(),
            "DB 不可读时不应误报为 Rewind 缺失 ID"
        );
    }

    #[tokio::test]
    async fn rewound_source_id_is_flagged_as_partial_or_missing() {
        let dir = temp_dir("astra_reconcile_rw");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "Rewind 测试".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let m1 = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("保留消息：使用 SQLite 存储")],
                },
            )
            .await
            .unwrap();
        let m2 = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("将被撤销：改用 Redis 存储")],
                },
            )
            .await
            .unwrap();
        store.rewind_messages_to(&"t1".into(), 1).await.unwrap();
        store.close().await;

        let res = fetch_evidence_by_source_ids(
            &db,
            &[m1.id.clone(), m2.id.clone(), "u_12345".into()],
            "direct_id",
        );
        assert_eq!(res.status, EvidenceLookupStatus::PartialOrMissing);
        assert_eq!(res.evidence.len(), 1);
        assert_eq!(res.evidence[0].message_id, m1.id);
        assert!(res.evidence[0].verified_in_db);
        assert_eq!(res.missing_source_ids.len(), 2);
        assert!(res.missing_source_ids.contains(&m2.id));
        assert!(res.missing_source_ids.contains(&"u_12345".to_owned()));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 三层完整闭环（通过护栏）：真实用户消息 ID 核验 + LLM 判定 Supersedes + 严格只读。
    #[tokio::test]
    async fn three_layer_llm_supersede_passes_guard_when_user_evidence_verified() {
        let dir = temp_dir("astra_reconcile_3layer_ok");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "Computer Use".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let _old_msg = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("决定 Astra 暂时不开发 Computer Use")],
                },
            )
            .await
            .unwrap();
        let new_msg = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("我们正式开始研究 Computer Use 吧")],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let engine = test_engine(&dir);
        let original = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        let judge = StubJudge {
            result: Ok(vec![LlmMemoryJudgment {
                memory_id: original.id.clone(),
                relation: MemoryRelation::Supersedes,
                action: ReconciliationAction::Supersede,
                same_subject: true,
                old_position: "暂时不开发 Computer Use".into(),
                new_position: "正式开始研究 Computer Use".into(),
                explicit_change: true,
                evidence_ids: vec![new_msg.id.clone()],
                reason: "用户明确宣布开始研究 Computer Use".into(),
            }]),
        };

        let cand = MemoryCandidate {
            content: "我们正式开始研究 Computer Use 吧".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![new_msg.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Computer Use".into()),
        };

        let report = reconcile_candidate(&engine, &db, &cand, "user", Some(&judge)).await;
        assert!(report.candidate_evidence_verified);
        assert_eq!(report.items.len(), 1);
        let item = &report.items[0];
        assert_eq!(item.relation, MemoryRelation::Supersedes);
        assert_eq!(item.action, ReconciliationAction::Supersede);
        assert!(item.used_llm_judge);
        assert!(!item.downgraded_by_guard);

        // Phase 2.1 严格只读：原记忆必须未被修改
        let after = engine
            .recall_in_scope(None, "Computer Use", 5)
            .await
            .unwrap();
        assert_eq!(after.len(), 1);
        assert!(after[0].memory.superseded_by.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 第三层护栏：候选未绑定真实 messages.id 或模型引用伪造/Assistant ID 时，必须强制降级。
    #[tokio::test]
    async fn rust_guard_downgrades_unverified_candidate_and_assistant_only_citations() {
        let dir = temp_dir("astra_reconcile_guard");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "Guard".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let assistant_msg = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::Assistant,
                    content: vec![MessageContent::text("建议开始研究 Computer Use")],
                },
            )
            .await
            .unwrap();
        let real_user_msg = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("我们正式开始研究 Computer Use")],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let engine = test_engine(&dir);
        let original = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        // Case A: 候选仅带合成 ID（未在 messages 表中核验）→ 必须降级为 RequestConfirmation
        let judge_a = StubJudge {
            result: Ok(vec![LlmMemoryJudgment {
                memory_id: original.id.clone(),
                relation: MemoryRelation::Supersedes,
                action: ReconciliationAction::Supersede,
                same_subject: true,
                old_position: "暂缓".into(),
                new_position: "开始".into(),
                explicit_change: true,
                evidence_ids: vec![real_user_msg.id.clone()],
                reason: "LLM 认为取代".into(),
            }]),
        };
        let unverified_cand = MemoryCandidate {
            content: "我们正式开始研究 Computer Use".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec!["u_999999".into()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: None,
        };
        let report_a =
            reconcile_candidate(&engine, &db, &unverified_cand, "user", Some(&judge_a)).await;
        assert!(!report_a.candidate_evidence_verified);
        assert_eq!(
            report_a.items[0].action,
            ReconciliationAction::RequestConfirmation
        );
        assert!(report_a.items[0].downgraded_by_guard);

        // Case B: 候选已核验，但 LLM 只引用了 Assistant 消息 ID → 必须降级为 RequestConfirmation
        let judge_b = StubJudge {
            result: Ok(vec![LlmMemoryJudgment {
                memory_id: original.id.clone(),
                relation: MemoryRelation::Supersedes,
                action: ReconciliationAction::Supersede,
                same_subject: true,
                old_position: "暂缓".into(),
                new_position: "开始".into(),
                explicit_change: true,
                evidence_ids: vec![assistant_msg.id.clone()],
                reason: "仅引用了助手回复".into(),
            }]),
        };
        let verified_cand = MemoryCandidate {
            content: "我们正式开始研究 Computer Use".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![real_user_msg.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: None,
        };
        let report_b =
            reconcile_candidate(&engine, &db, &verified_cand, "user", Some(&judge_b)).await;
        assert!(report_b.candidate_evidence_verified);
        assert_eq!(
            report_b.items[0].action,
            ReconciliationAction::RequestConfirmation
        );
        assert!(report_b.items[0].downgraded_by_guard);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// LLM 失败时平滑降级到第一层保守规则（绝不自动输出 Supersede）。
    #[tokio::test]
    async fn llm_error_falls_back_conservatively_without_supersede() {
        let dir = temp_dir("astra_reconcile_fallback");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "Fallback".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let m = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("正式开始研究 Computer Use")],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let engine = test_engine(&dir);
        engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        let failing_judge = StubJudge {
            result: Err("timeout".into()),
        };
        let cand = MemoryCandidate {
            content: "正式开始研究 Computer Use".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![m.id],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: None,
        };
        let report = reconcile_candidate(&engine, &db, &cand, "user", Some(&failing_judge)).await;
        assert_eq!(report.items.len(), 1);
        assert!(!report.items[0].used_llm_judge);
        assert_eq!(
            report.items[0].action,
            ReconciliationAction::RequestConfirmation
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 2.1 准入对抗验收：即使模型故意返回错误的 Supersede 判断
    /// （伪造证据 ID、explicit_change=false、被 Rewind 删除的消息 ID、
    /// DB 不可读），Rust 第三层护栏也必须全部拦截，且 cme_memories 零修改。
    #[tokio::test]
    async fn phase2_1_acceptance_adversarial_llm_cannot_bypass_rust_guards() {
        let dir = temp_dir("astra_p21_accept");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "P2.1 准入验收".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let m_kept = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("决定：Astra 暂时不开发 Computer Use")],
                },
            )
            .await
            .unwrap();
        let m_rewound = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("决定：立刻开始开发 Computer Use")],
                },
            )
            .await
            .unwrap();
        // Rewind 删掉 m_rewound，再写入一条新消息
        store.rewind_messages_to(&"t1".into(), 1).await.unwrap();
        let m_new = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("更新 Computer Use 的开发进度说明")],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let engine = test_engine(&dir);
        let mem = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        // 1. 模型引用伪造/已被 Rewind 删除的证据 ID → 强制降级
        let bad_citation_judge = StubJudge {
            result: Ok(vec![LlmMemoryJudgment {
                memory_id: mem.id.clone(),
                relation: MemoryRelation::Supersedes,
                action: ReconciliationAction::Supersede,
                same_subject: true,
                old_position: "暂缓".into(),
                new_position: "立刻开发".into(),
                explicit_change: true,
                evidence_ids: vec![m_rewound.id.clone(), "fake_id_999".into()],
                reason: "错误引用已被 Rewind 删除的消息".into(),
            }]),
        };
        let cand = MemoryCandidate {
            content: "更新 Computer Use 的开发进度说明".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![m_new.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Computer Use".into()),
        };
        let r1 = reconcile_candidate(&engine, &db, &cand, "user", Some(&bad_citation_judge)).await;
        assert_eq!(
            r1.items[0].action,
            ReconciliationAction::RequestConfirmation
        );
        assert!(r1.items[0].downgraded_by_guard);

        // 2. 模型返回 Supersede 但 explicit_change=false → 强制降级为 Contradicts / RequestConfirmation
        let weak_change_judge = StubJudge {
            result: Ok(vec![LlmMemoryJudgment {
                memory_id: mem.id.clone(),
                relation: MemoryRelation::Supersedes,
                action: ReconciliationAction::Supersede,
                same_subject: true,
                old_position: "暂缓".into(),
                new_position: "可能调整".into(),
                explicit_change: false,
                evidence_ids: vec![m_new.id.clone()],
                reason: "未明确变更".into(),
            }]),
        };
        let r2 = reconcile_candidate(&engine, &db, &cand, "user", Some(&weak_change_judge)).await;
        assert_eq!(r2.items[0].relation, MemoryRelation::Contradicts);
        assert_eq!(
            r2.items[0].action,
            ReconciliationAction::RequestConfirmation
        );
        assert!(r2.items[0].downgraded_by_guard);

        // 3. DB 不可读时，即使模型返回 Supersede，也绝不放行
        let missing_db = dir.join("missing.sqlite3");
        let r3 = reconcile_candidate(
            &engine,
            &missing_db,
            &cand,
            "user",
            Some(&bad_citation_judge),
        )
        .await;
        assert!(!r3.candidate_evidence_verified);
        assert_eq!(
            r3.items[0].action,
            ReconciliationAction::RequestConfirmation
        );
        assert!(r3.items[0].downgraded_by_guard);

        // 4. 回归断言：原记忆丝毫未被改动
        let stored = engine.get_memory(&mem.id).await.unwrap().unwrap();
        assert_eq!(stored.content, "Astra 暂时不开发 Computer Use");
        assert!(stored.superseded_by.is_none());
        assert!(stored.valid_until.is_none());
        let _ = m_kept;

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 2.3.3 证据内容相关性护栏：即使 LLM 引用的是权威 messages 表中真实存在的
    /// Role::User 消息（如「今天中午去吃拉面吧」），只要与旧记忆和候选内容无主题相关性，
    /// Rust 第三层护栏也必须拦截自动 Supersede 并降级为 RequestConfirmation。
    #[tokio::test]
    async fn unrelated_real_user_message_is_blocked_by_relevance_guard() {
        let dir = temp_dir("astra_p23_relevance");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "相关性护栏测试".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let m_unrelated = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("今天中午去吃拉面吧，天气真不错")],
                },
            )
            .await
            .unwrap();
        let m_real_cu = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("我们正式开始研究 Computer Use 了")],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let engine = test_engine(&dir);
        let mem = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        // Case 1：候选直接挂载了无关真实用户消息 ID → candidate_evidence_verified 为 false，护栏拦截
        let judge_citing_unrelated = StubJudge {
            result: Ok(vec![LlmMemoryJudgment {
                memory_id: mem.id.clone(),
                relation: MemoryRelation::Supersedes,
                action: ReconciliationAction::Supersede,
                same_subject: true,
                old_position: "暂缓 Computer Use".into(),
                new_position: "正式开始研究 Computer Use".into(),
                explicit_change: true,
                evidence_ids: vec![m_unrelated.id.clone()],
                reason: "错误引用了无关的午餐消息".into(),
            }]),
        };
        let cand_unrelated = MemoryCandidate {
            content: "我们正式开始研究 Computer Use 了".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![m_unrelated.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Computer Use".into()),
        };
        let rep1 = reconcile_candidate(
            &engine,
            &db,
            &cand_unrelated,
            "user",
            Some(&judge_citing_unrelated),
        )
        .await;
        assert!(!rep1.candidate_evidence_verified);
        assert_eq!(
            rep1.items[0].action,
            ReconciliationAction::RequestConfirmation
        );
        assert!(rep1.items[0].downgraded_by_guard);

        // Case 2：候选本身绑定了真实相关消息，但 LLM 故意只引用无关用户消息 ID → 护栏同样拦截
        let cand_valid = MemoryCandidate {
            content: "我们正式开始研究 Computer Use 了".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![m_real_cu.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Computer Use".into()),
        };
        let rep2 = reconcile_candidate(
            &engine,
            &db,
            &cand_valid,
            "user",
            Some(&judge_citing_unrelated),
        )
        .await;
        assert!(rep2.candidate_evidence_verified);
        assert_eq!(
            rep2.items[0].action,
            ReconciliationAction::RequestConfirmation
        );
        assert!(rep2.items[0].downgraded_by_guard);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
