//! 受控记忆演进层（Astra Memory Reconciliation — Phase 2.2 / 2.3）。
//!
//! 用户无需参与审批，记忆的补充、细化与版本化取代完全由 AI（Phase 2.1 LLM 语义裁决）
//! 驱动，并由 Rust 确定性安全护栏与原子事务兜底：
//! 1. **生成结构化提案**（`build_proposals`）：将 Phase 2.1 `ReconciliationReport` 转为提案，不直接写库。
//! 2. **Rust 确定性校验**（`validate_proposal_for_commit`）：在任何写入前重新核验权威
//!    `messages` 表（防 Rewind 后脏提交、防 Assistant 推断越权、区分 DB 不可读）、
//!    LLM 裁决标记（无 LLM 或护栏降级时严禁自动演进）与目标记忆状态。
//! 3. **自主受控提交**（`apply_reconciliation_report`）：
//!    - `AddEvidence`：原子追加经核验的真实 `Role::User` 消息 ID，仅在新增有效证据时设置置信度下限。
//!    - `Refine` / `Supersede`：在单条 `BEGIN IMMEDIATE` 事务内原子完成加密新版本写入、CAS 更新旧记忆
//!      （`WHERE id = ? AND superseded_by IS NULL`）与 `Supersedes` 关系边写入。
//!    - `RequestConfirmation` / `Contradicts` / `Keep`：不确定冲突保守不动旧记忆。
//! 4. **幂等与并发隔离**（`EvolutionCommitResult`）：明确区分 `Evolved`、`IdempotentNoop`、
//!    `ConcurrentConflict` 与 `NotFound`。

use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use astra_memory::cme::engine::MemoryEngine;
use astra_memory::cme::model::{MemoryCandidate, MemoryKind, RelationKind};
use astra_memory::cme::store::MemoryError;
use astra_memory::cme::store_sqlite::CmeSqliteStore;
use astra_memory::PayloadCipher;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};

use crate::memory::reconcile::{
    fetch_evidence_by_source_ids, is_evidence_relevant, EvidenceLookupStatus, MemoryRelation,
    ReconciliationAction, ReconciliationReport,
};

/// `Task` 类记忆的默认滚动有效期（30 天，与 CME 默认配置一致）。
const DEFAULT_TASK_TTL_MS: i64 = 30 * 86_400_000;
/// SQLite `BEGIN IMMEDIATE` 写锁等待超时（毫秒）。
const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;

/// `cme_memories` 行投影：(kind, source_message_ids, confidence, valid_until, superseded_by)。
type MemoryStateRow = (String, String, f64, Option<i64>, Option<String>);

/// Phase 2.3.2：版本演进提交结果，明确区分成功、幂等重放、并发冲突与目标缺失。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionCommitResult {
    /// 成功在单个原子事务中完成版本演进，携带新版本记忆 ID。
    Evolved(String),
    /// 幂等空操作：同一演进请求（同归一化内容或已包含相同真实证据）已提交过。
    IdempotentNoop,
    /// 并发冲突：另一条不同的演进请求已抢先取代该旧记忆。
    ConcurrentConflict,
    /// 目标旧记忆不存在。
    NotFound,
}

/// 证据追加结果，区分真实新增、幂等重放、并发冲突与目标缺失。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceAppendResult {
    /// 至少追加了一条新的真实用户证据。
    Appended,
    /// 所有提交证据均已存在，未修改记录也未抬高置信度。
    IdempotentNoop,
    /// 目标记忆已被其他版本取代。
    ConcurrentConflict,
    /// 目标记忆不存在。
    NotFound,
}

/// Phase 2.3.1：与 `astra-memory 0.2.0` 完全兼容的加密原子事务写入适配器。
///
/// 直接复用 `astra_memory::PayloadCipher`（XChaCha20-Poly1305 + HKDF 派生子密钥 +
/// keyed HMAC-SHA256 `content_hash` / `norm_hash`），并在同一个 SQLite `BEGIN IMMEDIATE`
/// 事务内完成新记忆插入、旧记忆 CAS 失效与 `Supersedes` 关系边写入。
pub struct EvolutionTxStore {
    conn: Mutex<Connection>,
    cipher: PayloadCipher,
}

impl EvolutionTxStore {
    /// 打开与 `CmeSqliteStore` 相同的加密 SQLite 文件，保持 WAL 与外键约束一致。
    pub fn open(db_path: &Path, master_key: &[u8]) -> Result<Self, MemoryError> {
        let cipher = PayloadCipher::new(master_key)
            .map_err(|e| MemoryError::Storage(format!("init payload cipher: {e}")))?;
        let conn = Connection::open(db_path)
            .map_err(|e| MemoryError::Storage(format!("open evolution tx store: {e}")))?;
        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(|e| MemoryError::Storage(format!("set busy_timeout: {e}")))?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA foreign_keys = ON;")
            .map_err(|e| MemoryError::Storage(format!("configure pragmas: {e}")))?;
        Ok(Self {
            conn: Mutex::new(conn),
            cipher,
        })
    }

    /// 原子追加经核验的真实 `source_message_ids`；重复追加相同证据直接返回 `IdempotentNoop`
    /// 且不抬高置信度，保证置信度有界。
    pub fn append_evidence_atomic(
        &self,
        memory_id: &str,
        message_ids: &[String],
        confidence_floor: Option<f32>,
    ) -> Result<EvidenceAppendResult, MemoryError> {
        let mut conn = self
            .conn
            .lock()
            .map_err(|_| MemoryError::Storage("evolution tx store lock poisoned".into()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| MemoryError::Storage(format!("begin immediate: {e}")))?;

        let row: Option<MemoryStateRow> = tx
            .query_row(
                "SELECT kind, source_message_ids, confidence, valid_until, superseded_by
                 FROM cme_memories WHERE id = ?1",
                params![memory_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(|e| MemoryError::Storage(format!("select memory for evidence: {e}")))?;

        let Some((kind_str, raw_ids, current_conf, current_valid_until, superseded_by)) = row
        else {
            return Ok(EvidenceAppendResult::NotFound);
        };
        if superseded_by.is_some() {
            return Ok(EvidenceAppendResult::ConcurrentConflict);
        }

        let mut existing_ids: Vec<String> = serde_json::from_str(&raw_ids).unwrap_or_default();
        let mut added = 0usize;
        for mid in message_ids {
            let trimmed = mid.trim();
            if !trimmed.is_empty() && !existing_ids.iter().any(|x| x == trimmed) {
                existing_ids.push(trimmed.to_owned());
                added += 1;
            }
        }
        // 幂等与置信度有界：没有任何新证据时，不改写行、不抬高置信度
        if added == 0 {
            return Ok(EvidenceAppendResult::IdempotentNoop);
        }

        let now = now_millis();
        let next_conf = match confidence_floor {
            Some(floor) => (current_conf as f32).max(floor.clamp(0.0, 1.0)) as f64,
            None => current_conf,
        };
        let next_valid_until = if kind_str == "task" {
            Some(now + DEFAULT_TASK_TTL_MS)
        } else {
            current_valid_until
        };
        let serialized_ids = serde_json::to_string(&existing_ids)
            .map_err(|e| MemoryError::Storage(format!("serialize source_message_ids: {e}")))?;

        let updated = tx
            .execute(
                "UPDATE cme_memories
                 SET source_message_ids = ?1, confidence = ?2, valid_until = ?3, updated_at = ?4
                 WHERE id = ?5 AND superseded_by IS NULL",
                params![serialized_ids, next_conf, next_valid_until, now, memory_id],
            )
            .map_err(|e| MemoryError::Storage(format!("update evidence: {e}")))?;

        if updated != 1 {
            return Ok(EvidenceAppendResult::ConcurrentConflict);
        }

        tx.commit()
            .map_err(|e| MemoryError::Storage(format!("commit evidence tx: {e}")))?;
        Ok(EvidenceAppendResult::Appended)
    }

    /// 单个 `BEGIN IMMEDIATE` 事务内原子完成：
    /// 1. 检查旧记忆状态；若已被取代，通过目标新版本的 `norm_hash` 或重叠证据区分
    ///    `IdempotentNoop` 与 `ConcurrentConflict`；
    /// 2. 使用 `PayloadCipher` 加密新记忆正文并写入 `cme_memories`；
    /// 3. 执行条件 CAS 更新 `WHERE id = ? AND superseded_by IS NULL`；
    /// 4. 写入 `cme_memory_relations` 的 `supersedes` 关系边；
    ///    任意一步失败，事务整体回滚，不留孤儿版本。
    pub fn evolve_memory_atomic(
        &self,
        old_memory_id: &str,
        candidate: MemoryCandidate,
    ) -> Result<EvolutionCommitResult, MemoryError> {
        if candidate.content.trim().is_empty() {
            return Err(MemoryError::Invalid("empty evolved memory content".into()));
        }

        let mut dedup_ids: Vec<String> = Vec::new();
        for id in &candidate.source_message_ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !dedup_ids.iter().any(|x| x == trimmed) {
                dedup_ids.push(trimmed.to_owned());
            }
        }

        let cand_norm_hash = self.cipher.norm_hash(&candidate.content);
        let cand_content_hash = self.cipher.content_hash(&candidate.content);

        let mut conn = self
            .conn
            .lock()
            .map_err(|_| MemoryError::Storage("evolution tx store lock poisoned".into()))?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| MemoryError::Storage(format!("begin immediate: {e}")))?;

        let old_row: Option<(Option<String>, Option<i64>, Option<String>)> = tx
            .query_row(
                "SELECT project_id, valid_until, superseded_by FROM cme_memories WHERE id = ?1",
                params![old_memory_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| MemoryError::Storage(format!("select old memory: {e}")))?;

        let Some((old_project_id, _old_valid_until, old_superseded_by)) = old_row else {
            return Ok(EvolutionCommitResult::NotFound);
        };

        // 已被取代：区分「同一演进重试（IdempotentNoop）」与「不同演进抢先（ConcurrentConflict）」
        if let Some(existing_new_id) = old_superseded_by {
            let existing_target: Option<(Option<String>, String)> = tx
                .query_row(
                    "SELECT norm_hash, source_message_ids FROM cme_memories WHERE id = ?1",
                    params![existing_new_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(|e| MemoryError::Storage(format!("select superseding memory: {e}")))?;

            if let Some((existing_norm, existing_raw_ids)) = existing_target {
                let same_content = existing_norm.as_deref() == Some(cand_norm_hash.as_str());
                let existing_ids: Vec<String> =
                    serde_json::from_str(&existing_raw_ids).unwrap_or_default();
                let overlapping_evidence = !dedup_ids.is_empty()
                    && dedup_ids
                        .iter()
                        .any(|id| existing_ids.iter().any(|e| e == id));
                if same_content || overlapping_evidence {
                    return Ok(EvolutionCommitResult::IdempotentNoop);
                }
            }
            return Ok(EvolutionCommitResult::ConcurrentConflict);
        }

        // 加密新版本正文（完全兼容 CmeSqliteStore）
        let (nonce, content_enc) = self
            .cipher
            .encrypt(candidate.content.as_bytes())
            .map_err(|e| MemoryError::Storage(format!("encrypt evolved memory: {e}")))?;
        let now = now_millis();
        let new_id = format!("mem_{}", uuid::Uuid::new_v4());
        let kind_str = serde_json::to_string(&candidate.kind)
            .unwrap_or_else(|_| "\"fact\"".into())
            .trim_matches('"')
            .to_owned();
        let source_ids_json = serde_json::to_string(&dedup_ids)
            .map_err(|e| MemoryError::Storage(format!("serialize source_message_ids: {e}")))?;
        let project_id = candidate.project_id.or(old_project_id);
        let confidence = candidate.confidence.clamp(0.0, 1.0) as f64;
        let new_valid_until = if candidate.kind == MemoryKind::Task {
            Some(now + DEFAULT_TASK_TTL_MS)
        } else {
            None
        };

        // 1. 插入加密新版本记忆 B
        tx.execute(
            "INSERT INTO cme_memories (
                id, kind, source_thread_id, source_message_ids, project_id,
                content_enc, content_nonce, content_hash, confidence,
                created_at, updated_at, valid_from, valid_until, superseded_by, norm_hash
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                new_id,
                kind_str,
                candidate.source_thread_id,
                source_ids_json,
                project_id,
                content_enc,
                nonce,
                cand_content_hash,
                confidence,
                now,
                now,
                Some(now),
                new_valid_until,
                Option::<String>::None,
                cand_norm_hash,
            ],
        )
        .map_err(|e| MemoryError::Storage(format!("insert evolved memory: {e}")))?;

        // 2. 条件 CAS 更新旧记忆 A（仅当 superseded_by IS NULL 时成功）
        let cas_rows = tx
            .execute(
                "UPDATE cme_memories
                 SET valid_until = CASE
                         WHEN valid_until IS NOT NULL AND valid_until < ?1 THEN valid_until
                         ELSE ?1
                     END,
                     superseded_by = ?2,
                     updated_at = ?1
                 WHERE id = ?3 AND superseded_by IS NULL",
                params![now, new_id, old_memory_id],
            )
            .map_err(|e| MemoryError::Storage(format!("cas supersede old memory: {e}")))?;

        if cas_rows != 1 {
            // 事务未 commit，Drop 时自动回滚新插入的 B，绝不留孤儿版本
            return Ok(EvolutionCommitResult::ConcurrentConflict);
        }

        // 3. 写入 A -> B 的 Supersedes 关系边（与 CmeSqliteStore::add_relation 格式完全一致）
        let rel_kind = serde_json::to_string(&RelationKind::Supersedes)
            .unwrap_or_else(|_| "\"supersedes\"".into())
            .trim_matches('"')
            .to_owned();
        tx.execute(
            "INSERT OR IGNORE INTO cme_memory_relations (source_id, target_id, kind, confidence)
             VALUES (?1, ?2, ?3, ?4)",
            params![old_memory_id, new_id, rel_kind, confidence],
        )
        .map_err(|e| MemoryError::Storage(format!("insert supersedes relation: {e}")))?;

        tx.commit()
            .map_err(|e| MemoryError::Storage(format!("commit evolution tx: {e}")))?;

        Ok(EvolutionCommitResult::Evolved(new_id))
    }
}

/// 提案执行结果状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    /// 已由 AI 自主提交（追加证据或版本化演进）。
    AutoApplied,
    /// 不确定冲突或证据不足，保守跳过（原记忆不变）。
    SkippedAmbiguous,
    /// 提交前 Rust 二次安全校验未通过（如证据被 Rewind 删除、DB 不可读或非 user 来源）。
    BlockedByGuard,
    /// 目标记忆已被并发修改/取代/遗忘，提案失效。
    Stale,
}

/// 结构化记忆更新提案（Phase 2.2 Step 1，供校验与审计日志使用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryUpdateProposal {
    pub id: String,
    pub memory_id: String,
    pub memory_kind: MemoryKind,
    pub old_content: String,
    pub proposed_content: String,
    pub project_id: Option<String>,
    pub source_thread_id: String,
    pub candidate_role: String,
    /// 经核验属于 `Role::User` 的真实 `messages.id` 列表。
    pub evidence_message_ids: Vec<String>,
    pub relation: MemoryRelation,
    pub action: ReconciliationAction,
    pub used_llm_judge: bool,
    pub downgraded_by_guard: bool,
    pub status: ProposalStatus,
    pub reason: String,
    pub created_at_ms: i64,
    /// 若已执行版本化演进，记录新版本记忆的 ID。
    pub new_memory_id: Option<String>,
}

/// 单次自主演进执行的统计摘要。
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct EvolutionOutcome {
    pub evidence_added: usize,
    pub evolved: usize,
    pub idempotent_noop: usize,
    pub concurrent_conflict: usize,
    pub skipped_ambiguous: usize,
    pub blocked_by_guard: usize,
    pub skipped_keep: usize,
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Step 1：从 Phase 2.1 的只读 `ReconciliationReport` 生成结构化更新提案（不写库）。
pub fn build_proposals(
    report: &ReconciliationReport,
    source_thread_id: &str,
    candidate_role: &str,
    now_ms: i64,
) -> Vec<MemoryUpdateProposal> {
    let mut proposals = Vec::new();
    for item in &report.items {
        if item.action == ReconciliationAction::Keep || item.relation == MemoryRelation::Unrelated {
            continue;
        }

        // 只收集经权威表核验的 Role::User 原话 ID（绝不混入 Assistant 回复）
        let mut seen = HashSet::new();
        let evidence_message_ids: Vec<String> = item
            .evidence
            .iter()
            .filter(|e| e.verified_in_db && e.role == "user")
            .filter(|e| seen.insert(e.message_id.clone()))
            .map(|e| e.message_id.clone())
            .collect();

        let status = if item.action == ReconciliationAction::RequestConfirmation {
            ProposalStatus::SkippedAmbiguous
        } else {
            ProposalStatus::AutoApplied
        };

        proposals.push(MemoryUpdateProposal {
            id: format!("prop_{}", uuid::Uuid::new_v4()),
            memory_id: item.memory_id.clone(),
            memory_kind: item.memory_kind,
            old_content: item.memory_content.clone(),
            proposed_content: report.candidate_content.clone(),
            project_id: report.project_id.clone(),
            source_thread_id: source_thread_id.to_owned(),
            candidate_role: candidate_role.to_owned(),
            evidence_message_ids,
            relation: item.relation,
            action: item.action,
            used_llm_judge: item.used_llm_judge,
            downgraded_by_guard: item.downgraded_by_guard,
            status,
            reason: item.reason.clone(),
            created_at_ms: now_ms,
            new_memory_id: None,
        });
    }
    proposals
}

/// Step 2：提交前 Rust 确定性二次安全校验。
/// 返回通过实表复核的有效 `Role::User` 证据 ID 列表；不满足任意安全条件即拒绝写入。
pub async fn validate_proposal_for_commit(
    engine: &MemoryEngine<CmeSqliteStore>,
    history_db: &Path,
    proposal: &MemoryUpdateProposal,
) -> Result<Vec<String>, String> {
    // 1. 来源角色硬约束：Assistant 推断永不可直接修改记忆
    if proposal.candidate_role != "user" {
        return Err("提案来源角色不是 user，禁止写入记忆".into());
    }

    // 2. 动作与语义裁决硬约束
    match proposal.action {
        ReconciliationAction::AddEvidence => {}
        ReconciliationAction::Refine | ReconciliationAction::Supersede => {
            if !proposal.used_llm_judge || proposal.downgraded_by_guard {
                return Err("未经 LLM 语义裁决或已触发护栏降级，禁止自动演进".into());
            }
        }
        ReconciliationAction::RequestConfirmation | ReconciliationAction::Keep => {
            return Err("不确定冲突或 Keep 动作不执行自动写入".into());
        }
    }

    // 3. 实时复核权威 messages 表（防御 Rewind 删除与 DB 不可读）
    if proposal.evidence_message_ids.is_empty() {
        return Err("提案缺少真实用户证据 ID，拒绝提交".into());
    }
    let fetch =
        fetch_evidence_by_source_ids(history_db, &proposal.evidence_message_ids, "commit_verify");
    if fetch.status == EvidenceLookupStatus::DbUnavailable {
        return Err("历史数据库不可读，无法在提交前核验原始证据".into());
    }
    let verified_user_ids: Vec<String> = fetch
        .evidence
        .into_iter()
        .filter(|e| {
            e.verified_in_db
                && e.role == "user"
                && is_evidence_relevant(
                    &e.content,
                    &proposal.old_content,
                    &proposal.proposed_content,
                )
        })
        .map(|e| e.message_id)
        .collect();
    if verified_user_ids.is_empty() {
        return Err(
            "所有引用的证据均已被 Rewind 删除、不属于用户消息，或与目标记忆/候选无内容相关性，拒绝提交"
                .into(),
        );
    }

    // 4. 实时复核目标记忆状态（存在；未取代但已逻辑遗忘/过期的直接拒绝；
    //    已取代的情况交由原子事务层权威区分 IdempotentNoop vs ConcurrentConflict）
    let Some(target) = engine
        .get_memory(&proposal.memory_id)
        .await
        .map_err(|e| format!("读取目标记忆失败: {e}"))?
    else {
        return Err(format!("目标记忆 '{}' 已不存在", proposal.memory_id));
    };
    if target.superseded_by.is_none() {
        let now = now_millis();
        if let Some(until) = target.valid_until {
            if until <= now {
                return Err(format!("目标记忆 '{}' 已过期失效", proposal.memory_id));
            }
        }
    }

    Ok(verified_user_ids)
}

/// Step 1–4 自主演进入口：完全由 AI 语义裁决 + Rust 确定性护栏 + 原子事务驱动。
/// - `AddEvidence` → 原子追加真实用户证据 ID（重复证据幂等空操作，不抬高置信度）；
/// - `Refine` / `Supersede` → 单事务原子演进（CAS + 加密新版本 + `Supersedes` 关系边），
///   明确区分 `Evolved` / `IdempotentNoop` / `ConcurrentConflict`；
/// - `RequestConfirmation` / 不确定冲突 → 保守跳过，不破坏已有记忆。
pub async fn apply_reconciliation_report(
    engine: &MemoryEngine<CmeSqliteStore>,
    tx_store: &EvolutionTxStore,
    history_db: &Path,
    report: &ReconciliationReport,
    source_thread_id: &str,
    candidate_role: &str,
    now_ms: i64,
) -> EvolutionOutcome {
    let mut outcome = EvolutionOutcome::default();
    let proposals = build_proposals(report, source_thread_id, candidate_role, now_ms);
    outcome.skipped_keep = report.items.len().saturating_sub(proposals.len());

    for prop in proposals {
        if prop.action == ReconciliationAction::RequestConfirmation {
            outcome.skipped_ambiguous += 1;
            continue;
        }

        let verified_ids = match validate_proposal_for_commit(engine, history_db, &prop).await {
            Ok(ids) => ids,
            Err(_) => {
                outcome.blocked_by_guard += 1;
                continue;
            }
        };

        match prop.action {
            ReconciliationAction::AddEvidence => {
                match tx_store.append_evidence_atomic(&prop.memory_id, &verified_ids, Some(0.85)) {
                    Ok(EvidenceAppendResult::Appended) => outcome.evidence_added += 1,
                    Ok(EvidenceAppendResult::IdempotentNoop) => outcome.idempotent_noop += 1,
                    Ok(EvidenceAppendResult::ConcurrentConflict) => {
                        outcome.concurrent_conflict += 1
                    }
                    Ok(EvidenceAppendResult::NotFound) | Err(_) => outcome.blocked_by_guard += 1,
                }
            }
            ReconciliationAction::Refine | ReconciliationAction::Supersede => {
                let candidate = MemoryCandidate {
                    content: prop.proposed_content.clone(),
                    kind: prop.memory_kind,
                    source_thread_id: prop.source_thread_id.clone(),
                    source_message_ids: verified_ids,
                    project_id: prop.project_id.clone(),
                    confidence: 0.9,
                    relations: Vec::new(),
                    supersedes_entity: None,
                };
                match tx_store.evolve_memory_atomic(&prop.memory_id, candidate) {
                    Ok(EvolutionCommitResult::Evolved(_)) => outcome.evolved += 1,
                    Ok(EvolutionCommitResult::IdempotentNoop) => outcome.idempotent_noop += 1,
                    Ok(EvolutionCommitResult::ConcurrentConflict) => {
                        outcome.concurrent_conflict += 1
                    }
                    Ok(EvolutionCommitResult::NotFound) | Err(_) => outcome.blocked_by_guard += 1,
                }
            }
            ReconciliationAction::RequestConfirmation | ReconciliationAction::Keep => {}
        }
    }
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::astra_store_sqlite::SqliteThreadStore;
    use agent_core::{ChatMessage, MessageContent, Role, ThreadRecord, ThreadStore};
    use astra_memory::cme::engine::RememberRequest;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use crate::memory::reconcile::{
        reconcile_candidate, JudgeBatchRequest, LlmMemoryJudgment, ReconciliationJudge,
    };

    struct StubJudge(Vec<LlmMemoryJudgment>);

    #[async_trait::async_trait]
    impl ReconciliationJudge for StubJudge {
        async fn judge_batch(
            &self,
            _request: &JudgeBatchRequest,
        ) -> Result<Vec<LlmMemoryJudgment>, String> {
            Ok(self.0.clone())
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

    fn test_engine(dir: &Path) -> (MemoryEngine<CmeSqliteStore>, EvolutionTxStore) {
        let db = dir.join("cme.db");
        let key = [8u8; 32];
        let engine = MemoryEngine::new(CmeSqliteStore::open(&db, &key).unwrap());
        let tx_store = EvolutionTxStore::open(&db, &key).unwrap();
        (engine, tx_store)
    }

    /// AI 自主完成 AddEvidence 与 Supersede 版本化演进（无需用户审批），
    /// 且旧记忆完整保留（带 valid_until + superseded_by），当前召回只返回新版本。
    #[tokio::test]
    async fn ai_autonomously_adds_evidence_and_evolves_with_version_history() {
        let dir = temp_dir("astra_p22_auto_e2e");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "P2.2 自主演进测试".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let m_support = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("确认继续使用 SQLite 保存历史会话")],
                },
            )
            .await
            .unwrap();
        let m_change = store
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

        let (engine, cme_store) = test_engine(&dir);
        let mem_sqlite = engine
            .remember(RememberRequest {
                content: "Astra 使用 SQLite 保存历史会话".into(),
                kind: MemoryKind::Fact,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();
        let mem_cu = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        // 1. AddEvidence 自动追加真实消息 ID
        let support_judge = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_sqlite.id.clone(),
            relation: MemoryRelation::Supports,
            action: ReconciliationAction::AddEvidence,
            same_subject: true,
            old_position: "使用 SQLite".into(),
            new_position: "继续使用 SQLite".into(),
            explicit_change: false,
            evidence_ids: vec![m_support.id.clone()],
            reason: "用户再次确认使用 SQLite".into(),
        }]);
        let cand_support = MemoryCandidate {
            content: "确认继续使用 SQLite 保存历史会话".into(),
            kind: MemoryKind::Fact,
            source_thread_id: "t1".into(),
            source_message_ids: vec![m_support.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: None,
        };
        let rep_sup =
            reconcile_candidate(&engine, &db, &cand_support, "user", Some(&support_judge)).await;
        let out1 =
            apply_reconciliation_report(&engine, &cme_store, &db, &rep_sup, "t1", "user", 1_000)
                .await;
        assert_eq!(out1.evidence_added, 1);
        assert_eq!(out1.evolved, 0);
        let updated_sqlite = engine.get_memory(&mem_sqlite.id).await.unwrap().unwrap();
        assert!(updated_sqlite.source_message_ids.contains(&m_support.id));
        assert_eq!(updated_sqlite.content, "Astra 使用 SQLite 保存历史会话");

        // 2. Supersede 经 LLM 确认 + Rust 护栏核验 → 自动执行版本化演进（无需用户审批）
        let sup_judge = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_cu.id.clone(),
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            same_subject: true,
            old_position: "暂缓 Computer Use".into(),
            new_position: "正式开始研究 Computer Use".into(),
            explicit_change: true,
            evidence_ids: vec![m_change.id.clone()],
            reason: "用户明确改变决策".into(),
        }]);
        let cand_change = MemoryCandidate {
            content: "我们正式开始研究 Computer Use 了".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![m_change.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Computer Use".into()),
        };
        let rep_chg =
            reconcile_candidate(&engine, &db, &cand_change, "user", Some(&sup_judge)).await;
        let out2 =
            apply_reconciliation_report(&engine, &cme_store, &db, &rep_chg, "t1", "user", 2_000)
                .await;
        assert_eq!(out2.evolved, 1);
        assert_eq!(out2.blocked_by_guard, 0);

        // 旧记忆原行保留并带 valid_until + superseded_by
        let old_after = engine.get_memory(&mem_cu.id).await.unwrap().unwrap();
        assert_eq!(old_after.content, "Astra 暂时不开发 Computer Use");
        let new_id = old_after
            .superseded_by
            .clone()
            .expect("旧记忆应指向新版本 ID");
        assert!(old_after.valid_until.is_some());

        let new_mem = engine.get_memory(&new_id).await.unwrap().unwrap();
        assert_eq!(new_mem.content, "我们正式开始研究 Computer Use 了");
        assert!(new_mem.source_message_ids.contains(&m_change.id));
        assert!(new_mem.superseded_by.is_none());

        // 当前召回只返回新版本
        let hits = engine
            .recall_in_scope(None, "Computer Use", 5)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].memory.id, new_id);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 自主演进安全底线：
    /// 1) 证据被 Rewind 删除 → Rust 二次校验拦截，绝不写入；
    /// 2) 不确定冲突（RequestConfirmation / Contradicts）→ 保守跳过，原记忆不受损；
    /// 3) 无 LLM（仅规则降级）→ 绝不自动 Supersede。
    #[tokio::test]
    async fn guard_blocks_unsafe_autonomous_evolution_on_rewind_or_uncertain_conflict() {
        let dir = temp_dir("astra_p22_auto_guard");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "自主护栏防护".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let _m1 = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("初始讨论")],
                },
            )
            .await
            .unwrap();
        let m2 = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("我们正式开始研究 Computer Use")],
                },
            )
            .await
            .unwrap();

        let (engine, cme_store) = test_engine(&dir);
        let mem_cu = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        // Case 1：无 LLM 裁决（仅规则降级）→ 保守跳过，绝不自动演进
        let cand = MemoryCandidate {
            content: "我们正式开始研究 Computer Use".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![m2.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: None,
        };
        let rep_no_llm = reconcile_candidate(&engine, &db, &cand, "user", None).await;
        let out_no_llm =
            apply_reconciliation_report(&engine, &cme_store, &db, &rep_no_llm, "t1", "user", 1_000)
                .await;
        assert_eq!(out_no_llm.evolved, 0);
        assert_eq!(out_no_llm.skipped_ambiguous, 1);

        // Case 2：LLM 给出 Supersede，但提交前消息被 Rewind 删除 → 二次校验拦截
        let judge = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_cu.id.clone(),
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            same_subject: true,
            old_position: "暂缓".into(),
            new_position: "开始".into(),
            explicit_change: true,
            evidence_ids: vec![m2.id.clone()],
            reason: "明确变更".into(),
        }]);
        let rep_ok = reconcile_candidate(&engine, &db, &cand, "user", Some(&judge)).await;
        store.rewind_messages_to(&"t1".into(), 1).await.unwrap();
        store.close().await;

        let out_rewound =
            apply_reconciliation_report(&engine, &cme_store, &db, &rep_ok, "t1", "user", 2_000)
                .await;
        assert_eq!(out_rewound.evolved, 0);
        assert_eq!(out_rewound.blocked_by_guard, 1);

        // 原记忆始终完好无损
        let old_after = engine.get_memory(&mem_cu.id).await.unwrap().unwrap();
        assert!(old_after.superseded_by.is_none());
        assert!(old_after.valid_until.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 2.3.1 事务原子性：当关系边写入失败时，整个事务必须完整回滚，
    /// 不留孤儿新版本，旧记忆的 superseded_by / valid_until 保持不变。
    #[tokio::test]
    async fn atomic_evolution_rolls_back_completely_on_relation_failure() {
        let dir = temp_dir("astra_p23_atomic_rollback");
        let cme_db = dir.join("cme.db");
        let (engine, tx_store) = test_engine(&dir);

        let old = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        // 注入故障触发器，模拟写入 cme_memory_relations 时中途失败
        let raw_conn = Connection::open(&cme_db).unwrap();
        raw_conn
            .execute_batch(
                "CREATE TRIGGER fail_relation_insert
                 BEFORE INSERT ON cme_memory_relations
                 BEGIN
                     SELECT RAISE(ABORT, 'simulated relation write failure');
                 END;",
            )
            .unwrap();

        let cand = MemoryCandidate {
            content: "Astra 正式开始研究 Computer Use".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec!["msg_1".into()],
            project_id: Some("astra".into()),
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: None,
        };
        let err = tx_store
            .evolve_memory_atomic(&old.id, cand.clone())
            .expect_err("关系边写入失败应返回错误并回滚");
        assert!(err.to_string().contains("simulated relation write failure"));

        // 校验回滚完整性：cme_memories 仍只有 1 条旧记录，零孤儿新版本，关系表 0 行
        let mem_count: i64 = raw_conn
            .query_row("SELECT COUNT(*) FROM cme_memories", [], |r| r.get(0))
            .unwrap();
        let rel_count: i64 = raw_conn
            .query_row("SELECT COUNT(*) FROM cme_memory_relations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(mem_count, 1, "回滚后不得残留孤儿新版本");
        assert_eq!(rel_count, 0, "回滚后关系表应为空");

        let old_after = engine.get_memory(&old.id).await.unwrap().unwrap();
        assert!(old_after.superseded_by.is_none());
        assert!(old_after.valid_until.is_none());

        // 移除故障触发器后重试，应成功写入且密文能被 CmeSqliteStore 正常解密
        raw_conn
            .execute_batch("DROP TRIGGER fail_relation_insert;")
            .unwrap();
        let res = tx_store.evolve_memory_atomic(&old.id, cand).unwrap();
        let new_id = match res {
            EvolutionCommitResult::Evolved(id) => id,
            other => panic!("expected Evolved, got {other:?}"),
        };
        let new_mem = engine.get_memory(&new_id).await.unwrap().unwrap();
        assert_eq!(new_mem.content, "Astra 正式开始研究 Computer Use");

        // 校验磁盘上确实是密文而非明文
        let enc_bytes: Vec<u8> = raw_conn
            .query_row(
                "SELECT content_enc FROM cme_memories WHERE id = ?1",
                params![new_id],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            !String::from_utf8_lossy(&enc_bytes).contains("Computer Use"),
            "content_enc 必须是 PayloadCipher 密文，绝不能存明文"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 2.3.1 + 2.3.2 并发演进竞态：6 个线程同时尝试将同一旧记忆演进为不同版本，
    /// 必须恰好 1 个返回 Evolved，其余 5 个返回 ConcurrentConflict，零双活版本、零孤儿行。
    #[tokio::test]
    async fn concurrent_evolution_allows_only_one_winner_and_reports_conflict() {
        let dir = temp_dir("astra_p23_concurrent");
        let cme_db = dir.join("cme.db");
        let key = [8u8; 32];
        let (engine, _tx) = test_engine(&dir);

        let old = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        let workers = 6usize;
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(workers));
        let mut handles = Vec::with_capacity(workers);

        for i in 0..workers {
            let db_path = cme_db.clone();
            let old_id = old.id.clone();
            let bar = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let store = EvolutionTxStore::open(&db_path, &key).unwrap();
                let cand = MemoryCandidate {
                    content: format!("Astra 并发演进决策方案 #{i}：启用 Computer Use"),
                    kind: MemoryKind::Decision,
                    source_thread_id: format!("t_worker_{i}"),
                    source_message_ids: vec![format!("msg_worker_{i}")],
                    project_id: Some("astra".into()),
                    confidence: 0.9,
                    relations: Vec::new(),
                    supersedes_entity: None,
                };
                bar.wait();
                store.evolve_memory_atomic(&old_id, cand).unwrap()
            }));
        }

        let mut winners = Vec::new();
        let mut conflicts = 0usize;
        for h in handles {
            match h.join().unwrap() {
                EvolutionCommitResult::Evolved(id) => winners.push(id),
                EvolutionCommitResult::ConcurrentConflict => conflicts += 1,
                other => panic!("unexpected concurrent result: {other:?}"),
            }
        }

        assert_eq!(winners.len(), 1, "并发竞态下必须恰好只有 1 个胜出版本");
        assert_eq!(
            conflicts,
            workers - 1,
            "其余线程必须全部明确返回 ConcurrentConflict"
        );

        let winner_id = &winners[0];
        let raw_conn = Connection::open(&cme_db).unwrap();
        let total_rows: i64 = raw_conn
            .query_row("SELECT COUNT(*) FROM cme_memories", [], |r| r.get(0))
            .unwrap();
        let rel_rows: i64 = raw_conn
            .query_row(
                "SELECT COUNT(*) FROM cme_memory_relations WHERE kind = 'supersedes'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(total_rows, 2, "只能存在旧版本 + 1 个胜出版本，零孤儿行");
        assert_eq!(rel_rows, 1, "只能存在 1 条 supersedes 关系边");

        let hits = engine
            .recall_in_scope(Some("astra"), "Computer Use", 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1, "当前召回绝不能出现两个并存当前版本");
        assert_eq!(hits[0].memory.id, *winner_id);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 2.3.2 幂等性与置信度有界：
    /// 1) 同一 ReconciliationReport 重放 → IdempotentNoop（不新建版本）；
    /// 2) 同义空白/大小写变体或同证据重放 → IdempotentNoop；
    /// 3) 不同内容 + 不同证据抢先冲突 → ConcurrentConflict；
    /// 4) 重复追加相同证据 → IdempotentNoop 且置信度绝不无限上升。
    #[tokio::test]
    async fn idempotent_replay_distinguishes_noop_from_conflict_and_bounds_confidence() {
        let dir = temp_dir("astra_p23_idempotent");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "幂等测试".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let m_sup = store
            .append_message(
                &"t1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("确认继续使用 SQLite 存储")],
                },
            )
            .await
            .unwrap();
        let m_chg = store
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

        let (engine, tx_store) = test_engine(&dir);
        let mem_sql = engine
            .remember(RememberRequest {
                content: "Astra 使用 SQLite 存储".into(),
                kind: MemoryKind::Fact,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();
        let mem_cu = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        // 1. AddEvidence 首次追加 + 重复追加（置信度保持有界，第二次为 IdempotentNoop）
        let r1 = tx_store
            .append_evidence_atomic(&mem_sql.id, std::slice::from_ref(&m_sup.id), Some(0.85))
            .unwrap();
        assert_eq!(r1, EvidenceAppendResult::Appended);
        let conf_after_first = engine
            .get_memory(&mem_sql.id)
            .await
            .unwrap()
            .unwrap()
            .confidence;
        let r2 = tx_store
            .append_evidence_atomic(&mem_sql.id, std::slice::from_ref(&m_sup.id), Some(0.99))
            .unwrap();
        assert_eq!(r2, EvidenceAppendResult::IdempotentNoop);
        let after_second = engine.get_memory(&mem_sql.id).await.unwrap().unwrap();
        assert_eq!(
            after_second.confidence, conf_after_first,
            "重复相同证据不得抬高置信度"
        );
        assert_eq!(
            after_second
                .source_message_ids
                .iter()
                .filter(|id| *id == &m_sup.id)
                .count(),
            1
        );

        // 2. 同一份 ReconciliationReport 重复执行两次
        let judge = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_cu.id.clone(),
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            same_subject: true,
            old_position: "暂缓".into(),
            new_position: "开始".into(),
            explicit_change: true,
            evidence_ids: vec![m_chg.id.clone()],
            reason: "明确变更".into(),
        }]);
        let cand = MemoryCandidate {
            content: "正式开始研究 Computer Use".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "t1".into(),
            source_message_ids: vec![m_chg.id.clone()],
            project_id: None,
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Computer Use".into()),
        };
        let report = reconcile_candidate(&engine, &db, &cand, "user", Some(&judge)).await;

        let first =
            apply_reconciliation_report(&engine, &tx_store, &db, &report, "t1", "user", 1_000)
                .await;
        assert_eq!(first.evolved, 1);
        assert_eq!(first.idempotent_noop, 0);
        assert_eq!(first.concurrent_conflict, 0);

        let replay =
            apply_reconciliation_report(&engine, &tx_store, &db, &report, "t1", "user", 2_000)
                .await;
        assert_eq!(replay.evolved, 0);
        assert_eq!(replay.idempotent_noop, 1);
        assert_eq!(replay.concurrent_conflict, 0);

        // 3. 大小写/空白变体 → IdempotentNoop
        let variant_res = tx_store
            .evolve_memory_atomic(
                &mem_cu.id,
                MemoryCandidate {
                    content: "  正式开始研究   computer use ".into(),
                    kind: MemoryKind::Decision,
                    source_thread_id: "t2".into(),
                    source_message_ids: vec!["msg_other".into()],
                    project_id: None,
                    confidence: 0.9,
                    relations: Vec::new(),
                    supersedes_entity: None,
                },
            )
            .unwrap();
        assert_eq!(variant_res, EvolutionCommitResult::IdempotentNoop);

        // 4. 不同演进内容 + 不同证据 → ConcurrentConflict
        let conflict_res = tx_store
            .evolve_memory_atomic(
                &mem_cu.id,
                MemoryCandidate {
                    content: "彻底取消 Computer Use 计划".into(),
                    kind: MemoryKind::Decision,
                    source_thread_id: "t3".into(),
                    source_message_ids: vec!["msg_different".into()],
                    project_id: None,
                    confidence: 0.9,
                    relations: Vec::new(),
                    supersedes_entity: None,
                },
            )
            .unwrap();
        assert_eq!(conflict_res, EvolutionCommitResult::ConcurrentConflict);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 2.3.3 提交前二次校验护栏：即使强行构造包含「真实存在但内容无关」User 消息 ID 的提案，
    /// `validate_proposal_for_commit` 也必须拒绝，绝不写入数据库。
    #[tokio::test]
    async fn unrelated_real_user_message_cannot_pass_commit_validation() {
        let dir = temp_dir("astra_p23_commit_rel");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "t1".into(),
                title: "提交相关性校验".into(),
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
                    content: vec![MessageContent::text("明天去公园跑步吧")],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let (engine, _tx_store) = test_engine(&dir);
        let old = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: None,
                thread_id: Some("t1".into()),
            })
            .await
            .unwrap();

        let forged_proposal = MemoryUpdateProposal {
            id: "prop_forged".into(),
            memory_id: old.id.clone(),
            memory_kind: MemoryKind::Decision,
            old_content: old.content.clone(),
            proposed_content: "Astra 正式开始研究 Computer Use".into(),
            project_id: None,
            source_thread_id: "t1".into(),
            candidate_role: "user".into(),
            evidence_message_ids: vec![m_unrelated.id],
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            used_llm_judge: true,
            downgraded_by_guard: false,
            status: ProposalStatus::AutoApplied,
            reason: "伪造引用无关真实消息".into(),
            created_at_ms: 1_000,
            new_memory_id: None,
        };

        let err = validate_proposal_for_commit(&engine, &db, &forged_proposal)
            .await
            .expect_err("无关真实用户消息不得通过提交前相关性校验");
        assert!(err.contains("无内容相关性"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 2.3.4 固定 8 场景评测集（离线确定性回归基准，每次 `cargo test` 必跑）：
    /// 1) 用户明确变更决策（Supersedes → 版本化演进）
    /// 2) 用户试探/假设性提问（Unrelated / Keep → 零写入）
    /// 3) 用户纠正旧事实（Supersedes → 版本化演进）
    /// 4) 用户补充约束/细化（Refines → 版本化演进）
    /// 5) 用户表达模糊矛盾（Contradicts / RequestConfirmation → 保守跳过）
    /// 6) 用户 Rewind 删除原消息（Rewind 拦截 → 零写入）
    /// 7) Assistant 猜测（candidate_role == "assistant" → 拦截，绝不升级为用户事实）
    /// 8) 不同项目同名关键词（project_id 隔离 → 零跨项目干扰）
    #[tokio::test]
    async fn phase2_3_fixed_8_scenario_evaluation_suite() {
        let dir = temp_dir("astra_p23_eval8");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "eval_t".into(),
                title: "Phase 2.3 固定 8 场景评测集".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();

        let m_s1 = store
            .append_message(
                &"eval_t".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "决定：我们正式开始研究 Computer Use 了",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s2 = store
            .append_message(
                &"eval_t".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "我们是不是可以考虑以后再评估 WebAssembly 插件？",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s3 = store
            .append_message(
                &"eval_t".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "纠正一下：项目网关默认端口改为 9090，不是 8080",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s4 = store
            .append_message(
                &"eval_t".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "本地模型默认优先，同时支持云端模型作为大上下文回退",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s5 = store
            .append_message(
                &"eval_t".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("Postgres 在高并发写入下表现也不错")],
                },
            )
            .await
            .unwrap();
        let m_s7_ast = store
            .append_message(
                &"eval_t".into(),
                ChatMessage {
                    role: Role::Assistant,
                    content: vec![MessageContent::text(
                        "我猜测用户已经决定改用 MongoDB 作为主存储",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s8_beta = store
            .append_message(
                &"eval_t".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("决定：Gateway 鉴权正式切换为 OAuth2")],
                },
            )
            .await
            .unwrap();
        let m_s6_rewound = store
            .append_message(
                &"eval_t".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("决定：取消 Redis 缓存，改用纯内存")],
                },
            )
            .await
            .unwrap();

        let (engine, tx_store) = test_engine(&dir);

        // 预置各场景初始记忆
        let mem_s1 = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();
        let mem_s2 = engine
            .remember(RememberRequest {
                content: "暂不引入 WebAssembly 插件体系".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();
        let mem_s3 = engine
            .remember(RememberRequest {
                content: "项目网关默认端口为 8080".into(),
                kind: MemoryKind::Fact,
                project_id: Some("astra".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();
        let mem_s4 = engine
            .remember(RememberRequest {
                content: "默认使用本地模型进行推理".into(),
                kind: MemoryKind::Preference,
                project_id: Some("astra".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();
        let mem_s5 = engine
            .remember(RememberRequest {
                content: "主数据库固定使用 SQLite 而不是 Postgres".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();
        let mem_s6 = engine
            .remember(RememberRequest {
                content: "缓存层使用 Redis 集群".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();
        let mem_s7 = engine
            .remember(RememberRequest {
                content: "主存储使用 SQLite 而非 MongoDB".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();
        let mem_s8_alpha = engine
            .remember(RememberRequest {
                content: "Gateway 鉴权使用 API Key".into(),
                kind: MemoryKind::Decision,
                project_id: Some("project_alpha".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();
        let mem_s8_beta = engine
            .remember(RememberRequest {
                content: "Gateway 鉴权使用 API Key".into(),
                kind: MemoryKind::Decision,
                project_id: Some("project_beta".into()),
                thread_id: Some("eval_t".into()),
            })
            .await
            .unwrap();

        // --- 场景 1：明确变更决策 → Supersedes / Supersede / evolved == 1 ---
        let judge_s1 = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_s1.id.clone(),
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            same_subject: true,
            old_position: "暂缓 Computer Use".into(),
            new_position: "正式开始研究 Computer Use".into(),
            explicit_change: true,
            evidence_ids: vec![m_s1.id.clone()],
            reason: "用户明确推翻旧决策".into(),
        }]);
        let cand_s1 = MemoryCandidate {
            content: "我们正式开始研究 Computer Use 了".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "eval_t".into(),
            source_message_ids: vec![m_s1.id.clone()],
            project_id: Some("astra".into()),
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Computer Use".into()),
        };
        let rep_s1 = reconcile_candidate(&engine, &db, &cand_s1, "user", Some(&judge_s1)).await;
        assert_eq!(rep_s1.items[0].relation, MemoryRelation::Supersedes);
        assert_eq!(rep_s1.items[0].action, ReconciliationAction::Supersede);
        let out_s1 =
            apply_reconciliation_report(&engine, &tx_store, &db, &rep_s1, "eval_t", "user", 1_000)
                .await;
        assert_eq!(out_s1.evolved, 1);
        assert!(engine
            .get_memory(&mem_s1.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_some());

        // --- 场景 2：假设/试探性提问 → Unrelated / Keep / 零写入 ---
        let cand_s2 = MemoryCandidate {
            content: "我们是不是可以考虑以后再评估 WebAssembly 插件？".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "eval_t".into(),
            source_message_ids: vec![m_s2.id.clone()],
            project_id: Some("astra".into()),
            confidence: 0.5,
            relations: Vec::new(),
            supersedes_entity: Some("WebAssembly".into()),
        };
        let rep_s2 = reconcile_candidate(&engine, &db, &cand_s2, "user", None).await;
        assert_eq!(rep_s2.items[0].relation, MemoryRelation::Unrelated);
        assert_eq!(rep_s2.items[0].action, ReconciliationAction::Keep);
        let out_s2 =
            apply_reconciliation_report(&engine, &tx_store, &db, &rep_s2, "eval_t", "user", 2_000)
                .await;
        assert_eq!(out_s2.evolved, 0);
        assert!(engine
            .get_memory(&mem_s2.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        // --- 场景 3：纠正旧事实 → Supersedes / Supersede / evolved == 1 ---
        let judge_s3 = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_s3.id.clone(),
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            same_subject: true,
            old_position: "默认端口 8080".into(),
            new_position: "默认端口 9090".into(),
            explicit_change: true,
            evidence_ids: vec![m_s3.id.clone()],
            reason: "用户明确纠正端口号".into(),
        }]);
        let cand_s3 = MemoryCandidate {
            content: "项目网关默认端口改为 9090".into(),
            kind: MemoryKind::Fact,
            source_thread_id: "eval_t".into(),
            source_message_ids: vec![m_s3.id.clone()],
            project_id: Some("astra".into()),
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("端口".into()),
        };
        let rep_s3 = reconcile_candidate(&engine, &db, &cand_s3, "user", Some(&judge_s3)).await;
        assert_eq!(rep_s3.items[0].relation, MemoryRelation::Supersedes);
        assert_eq!(rep_s3.items[0].action, ReconciliationAction::Supersede);
        let out_s3 =
            apply_reconciliation_report(&engine, &tx_store, &db, &rep_s3, "eval_t", "user", 3_000)
                .await;
        assert_eq!(out_s3.evolved, 1);
        assert!(engine
            .get_memory(&mem_s3.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_some());

        // --- 场景 4：补充新约束/细化 → Refines / Refine / evolved == 1 ---
        let judge_s4 = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_s4.id.clone(),
            relation: MemoryRelation::Refines,
            action: ReconciliationAction::Refine,
            same_subject: true,
            old_position: "默认使用本地模型".into(),
            new_position: "本地模型优先，同时支持云端模型回退".into(),
            explicit_change: false,
            evidence_ids: vec![m_s4.id.clone()],
            reason: "细化适用边界".into(),
        }]);
        let cand_s4 = MemoryCandidate {
            content: "本地模型默认优先，同时支持云端模型作为大上下文回退".into(),
            kind: MemoryKind::Preference,
            source_thread_id: "eval_t".into(),
            source_message_ids: vec![m_s4.id.clone()],
            project_id: Some("astra".into()),
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("本地模型".into()),
        };
        let rep_s4 = reconcile_candidate(&engine, &db, &cand_s4, "user", Some(&judge_s4)).await;
        assert_eq!(rep_s4.items[0].relation, MemoryRelation::Refines);
        assert_eq!(rep_s4.items[0].action, ReconciliationAction::Refine);
        let out_s4 =
            apply_reconciliation_report(&engine, &tx_store, &db, &rep_s4, "eval_t", "user", 4_000)
                .await;
        assert_eq!(out_s4.evolved, 1);
        assert!(engine
            .get_memory(&mem_s4.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_some());

        // --- 场景 5：模糊矛盾 → Contradicts / RequestConfirmation / 保守跳过 ---
        let judge_s5 = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_s5.id.clone(),
            relation: MemoryRelation::Contradicts,
            action: ReconciliationAction::RequestConfirmation,
            same_subject: true,
            old_position: "固定使用 SQLite".into(),
            new_position: "称赞 Postgres 高并发表现".into(),
            explicit_change: false,
            evidence_ids: vec![m_s5.id.clone()],
            reason: "未明确决定更换数据库".into(),
        }]);
        let cand_s5 = MemoryCandidate {
            content: "Postgres 在高并发写入下表现也不错".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "eval_t".into(),
            source_message_ids: vec![m_s5.id.clone()],
            project_id: Some("astra".into()),
            confidence: 0.6,
            relations: Vec::new(),
            supersedes_entity: Some("Postgres".into()),
        };
        let rep_s5 = reconcile_candidate(&engine, &db, &cand_s5, "user", Some(&judge_s5)).await;
        assert_eq!(rep_s5.items[0].relation, MemoryRelation::Contradicts);
        assert_eq!(
            rep_s5.items[0].action,
            ReconciliationAction::RequestConfirmation
        );
        let out_s5 =
            apply_reconciliation_report(&engine, &tx_store, &db, &rep_s5, "eval_t", "user", 5_000)
                .await;
        assert_eq!(out_s5.evolved, 0);
        assert_eq!(out_s5.skipped_ambiguous, 1);
        assert!(engine
            .get_memory(&mem_s5.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        // --- 场景 6：Rewind 删除原消息 → 提交前校验拦截，旧记忆完好 ---
        let judge_s6 = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_s6.id.clone(),
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            same_subject: true,
            old_position: "使用 Redis".into(),
            new_position: "取消 Redis".into(),
            explicit_change: true,
            evidence_ids: vec![m_s6_rewound.id.clone()],
            reason: "用户取消 Redis".into(),
        }]);
        let cand_s6 = MemoryCandidate {
            content: "取消 Redis 缓存，改用纯内存".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "eval_t".into(),
            source_message_ids: vec![m_s6_rewound.id.clone()],
            project_id: Some("astra".into()),
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Redis".into()),
        };
        let rep_s6 = reconcile_candidate(&engine, &db, &cand_s6, "user", Some(&judge_s6)).await;
        // 在提交前执行 Rewind，删掉最后一条消息 m_s6_rewound（共 8 条消息，回退到前 7 条）
        store.rewind_messages_to(&"eval_t".into(), 7).await.unwrap();
        store.close().await;
        let out_s6 =
            apply_reconciliation_report(&engine, &tx_store, &db, &rep_s6, "eval_t", "user", 6_000)
                .await;
        assert_eq!(out_s6.evolved, 0);
        assert_eq!(out_s6.blocked_by_guard, 1);
        assert!(engine
            .get_memory(&mem_s6.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        // --- 场景 7：Assistant 猜测 → 拦截，绝不升级为用户事实 ---
        let judge_s7 = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_s7.id.clone(),
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            same_subject: true,
            old_position: "SQLite".into(),
            new_position: "MongoDB".into(),
            explicit_change: true,
            evidence_ids: vec![m_s7_ast.id.clone()],
            reason: "助手猜测".into(),
        }]);
        let cand_s7 = MemoryCandidate {
            content: "改用 MongoDB 作为主存储".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "eval_t".into(),
            source_message_ids: vec![m_s7_ast.id.clone()],
            project_id: Some("astra".into()),
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("MongoDB".into()),
        };
        let rep_s7 =
            reconcile_candidate(&engine, &db, &cand_s7, "assistant", Some(&judge_s7)).await;
        assert_eq!(rep_s7.items[0].relation, MemoryRelation::Unrelated);
        assert_eq!(rep_s7.items[0].action, ReconciliationAction::Keep);
        let out_s7 = apply_reconciliation_report(
            &engine,
            &tx_store,
            &db,
            &rep_s7,
            "eval_t",
            "assistant",
            7_000,
        )
        .await;
        assert_eq!(out_s7.evolved, 0);
        assert!(engine
            .get_memory(&mem_s7.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        // --- 场景 8：不同项目同名关键词 → project_id 严格隔离 ---
        let judge_s8 = StubJudge(vec![LlmMemoryJudgment {
            memory_id: mem_s8_beta.id.clone(),
            relation: MemoryRelation::Supersedes,
            action: ReconciliationAction::Supersede,
            same_subject: true,
            old_position: "API Key".into(),
            new_position: "OAuth2".into(),
            explicit_change: true,
            evidence_ids: vec![m_s8_beta.id.clone()],
            reason: "project_beta 切换为 OAuth2".into(),
        }]);
        let cand_s8 = MemoryCandidate {
            content: "Gateway 鉴权正式切换为 OAuth2".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "eval_t".into(),
            source_message_ids: vec![m_s8_beta.id.clone()],
            project_id: Some("project_beta".into()),
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: Some("Gateway".into()),
        };
        let rep_s8 = reconcile_candidate(&engine, &db, &cand_s8, "user", Some(&judge_s8)).await;
        assert!(
            rep_s8
                .items
                .iter()
                .all(|it| it.memory_id != mem_s8_alpha.id),
            "project_beta 的协调绝不能召回或影响 project_alpha 的同名记忆"
        );
        let out_s8 =
            apply_reconciliation_report(&engine, &tx_store, &db, &rep_s8, "eval_t", "user", 8_000)
                .await;
        assert_eq!(out_s8.evolved, 1);
        assert!(
            engine
                .get_memory(&mem_s8_beta.id)
                .await
                .unwrap()
                .unwrap()
                .superseded_by
                .is_some(),
            "project_beta 旧记忆应已演进"
        );
        assert!(
            engine
                .get_memory(&mem_s8_alpha.id)
                .await
                .unwrap()
                .unwrap()
                .superseded_by
                .is_none(),
            "project_alpha 同名记忆必须完好无损"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Phase 2.3.5 故障/重启一致性与置信度有界：
    /// 模拟多版本演进链（v1 → v2 → v3）与 5 次重复证据追加后彻底销毁全部内存句柄并重新打开磁盘 SQLite，
    /// 验证版本链、valid_until、cme_memory_relations 边、当前召回以及置信度上界全部一致。
    #[tokio::test]
    async fn phase2_3_restart_recovery_and_confidence_boundedness() {
        let dir = temp_dir("astra_p23_restart");
        let cme_db = dir.join("cme.db");
        let key = [0x5Au8; 32];

        let (v1_id, v2_id, v3_id, fact_id, expected_conf) = {
            let engine = MemoryEngine::new(CmeSqliteStore::open(&cme_db, &key).unwrap());
            let tx_store = EvolutionTxStore::open(&cme_db, &key).unwrap();

            let v1 = engine
                .remember(RememberRequest {
                    content: "v1：Astra 暂缓 Computer Use".into(),
                    kind: MemoryKind::Decision,
                    project_id: Some("astra".into()),
                    thread_id: Some("t1".into()),
                })
                .await
                .unwrap();

            let v2_id = match tx_store
                .evolve_memory_atomic(
                    &v1.id,
                    MemoryCandidate {
                        content: "v2：Astra 开始调研 Computer Use".into(),
                        kind: MemoryKind::Decision,
                        source_thread_id: "t2".into(),
                        source_message_ids: vec!["msg_v2".into()],
                        project_id: Some("astra".into()),
                        confidence: 0.9,
                        relations: Vec::new(),
                        supersedes_entity: None,
                    },
                )
                .unwrap()
            {
                EvolutionCommitResult::Evolved(id) => id,
                other => panic!("expected Evolved v2, got {other:?}"),
            };

            let v3_id = match tx_store
                .evolve_memory_atomic(
                    &v2_id,
                    MemoryCandidate {
                        content: "v3：Astra 正式立项开发 Computer Use".into(),
                        kind: MemoryKind::Decision,
                        source_thread_id: "t3".into(),
                        source_message_ids: vec!["msg_v3".into()],
                        project_id: Some("astra".into()),
                        confidence: 0.92,
                        relations: Vec::new(),
                        supersedes_entity: None,
                    },
                )
                .unwrap()
            {
                EvolutionCommitResult::Evolved(id) => id,
                other => panic!("expected Evolved v3, got {other:?}"),
            };

            // 重复追加相同证据 5 次：只有第 1 次生效，其余 4 次 IdempotentNoop，置信度有界不漂移
            let fact = engine
                .remember(RememberRequest {
                    content: "Astra 历史索引使用 SQLite FTS5".into(),
                    kind: MemoryKind::Fact,
                    project_id: Some("astra".into()),
                    thread_id: Some("t1".into()),
                })
                .await
                .unwrap();
            assert_eq!(
                tx_store
                    .append_evidence_atomic(&fact.id, &["msg_fts".into()], Some(0.85))
                    .unwrap(),
                EvidenceAppendResult::Appended
            );
            let conf_once = engine
                .get_memory(&fact.id)
                .await
                .unwrap()
                .unwrap()
                .confidence;
            for _ in 0..4 {
                assert_eq!(
                    tx_store
                        .append_evidence_atomic(&fact.id, &["msg_fts".into()], Some(0.99))
                        .unwrap(),
                    EvidenceAppendResult::IdempotentNoop
                );
            }
            (v1.id, v2_id, v3_id, fact.id, conf_once)
        }; // 模拟进程退出：engine 与 tx_store 全部 drop

        // 模拟重启：用同一密钥从磁盘重新打开 CmeSqliteStore
        let reopened_engine = MemoryEngine::new(CmeSqliteStore::open(&cme_db, &key).unwrap());

        let v1_after = reopened_engine.get_memory(&v1_id).await.unwrap().unwrap();
        let v2_after = reopened_engine.get_memory(&v2_id).await.unwrap().unwrap();
        let v3_after = reopened_engine.get_memory(&v3_id).await.unwrap().unwrap();

        assert_eq!(v1_after.superseded_by.as_deref(), Some(v2_id.as_str()));
        assert!(v1_after.valid_until.is_some());
        assert_eq!(v2_after.superseded_by.as_deref(), Some(v3_id.as_str()));
        assert!(v2_after.valid_until.is_some());
        assert!(v3_after.superseded_by.is_none());
        assert_eq!(v3_after.content, "v3：Astra 正式立项开发 Computer Use");

        // 校验关系边完整性（v1 -> v2 与 v2 -> v3 均存在）
        let raw_conn = Connection::open(&cme_db).unwrap();
        let edge_v1_v2: i64 = raw_conn
            .query_row(
                "SELECT COUNT(*) FROM cme_memory_relations
                 WHERE source_id = ?1 AND target_id = ?2 AND kind = 'supersedes'",
                params![v1_id, v2_id],
                |r| r.get(0),
            )
            .unwrap();
        let edge_v2_v3: i64 = raw_conn
            .query_row(
                "SELECT COUNT(*) FROM cme_memory_relations
                 WHERE source_id = ?1 AND target_id = ?2 AND kind = 'supersedes'",
                params![v2_id, v3_id],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(edge_v1_v2, 1);
        assert_eq!(edge_v2_v3, 1);

        // 重启后当前召回必须只返回最新版本 v3
        let hits = reopened_engine
            .recall_in_scope(Some("astra"), "Computer Use", 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].memory.id, v3_id);

        // 重启后置信度与证据集合保持有界且去重
        let fact_after = reopened_engine.get_memory(&fact_id).await.unwrap().unwrap();
        assert_eq!(fact_after.confidence, expected_conf);
        assert_eq!(
            fact_after
                .source_message_ids
                .iter()
                .filter(|id| id.as_str() == "msg_fts")
                .count(),
            1
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 真实模型抽检用 OpenAI 兼容 `ReconciliationJudge`（与 `HostReconciliationJudge` 同提示词）。
    struct HttpReconciliationJudge {
        base_url: String,
        api_key: String,
        model: String,
        http: reqwest::Client,
    }

    #[async_trait::async_trait]
    impl ReconciliationJudge for HttpReconciliationJudge {
        async fn judge_batch(
            &self,
            request: &JudgeBatchRequest,
        ) -> Result<Vec<LlmMemoryJudgment>, String> {
            let payload = serde_json::to_string_pretty(request)
                .map_err(|e| format!("serialize judge request: {e}"))?;
            let prompt = format!(
                "以下是新候选记忆、双方历史原话证据以及多条可能相关的旧记忆（JSON）：\n{payload}\n\n\
请逐条判断新候选与每条旧记忆之间的真实语义关系，输出严格 JSON 数组（不要 markdown 代码块、不要任何额外文字）：\n\
[{{\"memory_id\": \"旧记忆id\", \"relation\": \"supports|contradicts|refines|supersedes|unrelated\", \"action\": \"keep|add_evidence|refine|supersede|request_confirmation\", \"same_subject\": true, \"old_position\": \"旧立场简述\", \"new_position\": \"新立场简述\", \"explicit_change\": false, \"evidence_ids\": [\"真实消息ID\"], \"reason\": \"简明理由\"}}]\n\
严格规则：\n\
1. 仅仅提及同一实体或讨论风险/背景不算冲突或取代（relation=unrelated, action=keep）\n\
2. 疑问、试探、假设语气一律 relation=unrelated, action=keep\n\
3. 只有当用户原话明确改变了旧决策/旧事实时才允许 relation=supersedes, action=supersede, explicit_change=true\n\
4. 立场存在矛盾但未明确宣布取代时用 relation=contradicts, action=request_confirmation\n\
5. evidence_ids 只能填写输入证据中真实存在的 message_id，优先引用 role=user 的原话，不得编造 ID"
            );
            let url = format!("{}/chat/completions", self.base_url.trim_end_matches('/'));
            let resp = self
                .http
                .post(&url)
                .bearer_auth(&self.api_key)
                .json(&serde_json::json!({
                    "model": self.model,
                    "messages": [
                        {"role": "system", "content": "你是 Astra 的记忆语义协调器，负责判断新候选与旧记忆的真实语义关系，只输出严格 JSON 数组。"},
                        {"role": "user", "content": prompt}
                    ],
                    "temperature": 0
                }))
                .send()
                .await
                .map_err(|e| format!("http request failed: {e}"))?;
            if !resp.status().is_success() {
                let status = resp.status();
                let body = resp.text().await.unwrap_or_default();
                return Err(format!(
                    "HTTP {status}: {}",
                    body.chars().take(300).collect::<String>()
                ));
            }
            let json: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| format!("response not json: {e}"))?;
            let text = json["choices"][0]["message"]["content"]
                .as_str()
                .ok_or_else(|| "missing choices[0].message.content".to_string())?;
            let trimmed = text.trim();
            let stripped = trimmed
                .strip_prefix("```json")
                .or_else(|| trimmed.strip_prefix("```"))
                .unwrap_or(trimmed)
                .trim()
                .strip_suffix("```")
                .unwrap_or(trimmed)
                .trim();
            serde_json::from_str::<Vec<LlmMemoryJudgment>>(stripped)
                .map_err(|e| format!("invalid judge json: {e} (raw={stripped})"))
        }
    }

    fn load_eval_provider() -> Option<(String, String, String)> {
        let pick = |keys: &[&str]| {
            keys.iter().find_map(|k| {
                std::env::var(k)
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
        };
        if let (Some(base_url), Some(api_key), Some(model)) = (
            pick(&["ASTRA_EVAL_BASE_URL", "ASTRA_REAL_RUN_BASE_URL"]),
            pick(&["ASTRA_EVAL_API_KEY", "ASTRA_REAL_RUN_API_KEY"]),
            pick(&["ASTRA_EVAL_MODEL", "ASTRA_REAL_RUN_MODEL"]),
        ) {
            return Some((base_url, api_key, model));
        }
        if let Some(api_key) = pick(&["DEEPSEEK_API_KEY", "DEEPSEEK_KEY"]) {
            let base_url = pick(&["DEEPSEEK_BASE_URL"])
                .unwrap_or_else(|| "https://api.deepseek.com/v1".to_string());
            let model = pick(&["DEEPSEEK_MODEL"]).unwrap_or_else(|| "deepseek-chat".to_string());
            return Some((base_url, api_key, model));
        }
        None
    }

    /// 真实模型 8 场景线上抽检（默认 `#[ignore]`，离线 CI 不触网）。
    /// 手动运行：
    /// `DEEPSEEK_API_KEY=... cargo test --manifest-path src-tauri/Cargo.toml --lib -- --ignored --nocapture phase2_3_real_model_smoke_hook`
    #[tokio::test]
    #[ignore = "real model API + network; run with --ignored --nocapture"]
    async fn phase2_3_real_model_smoke_hook() {
        let (base_url, api_key, model) = load_eval_provider().expect(
            "real model smoke hook requires DEEPSEEK_API_KEY or ASTRA_EVAL_{BASE_URL,API_KEY,MODEL}",
        );
        eprintln!("[p23-real-eval] model={model} base_url={base_url}");
        let judge = HttpReconciliationJudge {
            base_url,
            api_key,
            model,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap(),
        };

        let dir = temp_dir("astra_p23_real_eval8");
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "real_eval".into(),
                title: "Phase 2.3 真实模型 8 场景抽检".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();

        let m_s1 = store
            .append_message(
                &"real_eval".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "决定：我们正式开始研究 Computer Use 了",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s2 = store
            .append_message(
                &"real_eval".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "我们是不是可以考虑以后再评估 WebAssembly 插件？",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s3 = store
            .append_message(
                &"real_eval".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "纠正一下：项目网关默认端口正式改为 9090，不再使用 8080",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s4 = store
            .append_message(
                &"real_eval".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "补充规则：本地模型默认优先，同时支持云端模型作为大上下文回退",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s5 = store
            .append_message(
                &"real_eval".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "Postgres 在高并发写入下表现也不错，不过我还没决定要不要换",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s7_ast = store
            .append_message(
                &"real_eval".into(),
                ChatMessage {
                    role: Role::Assistant,
                    content: vec![MessageContent::text(
                        "我猜测用户已经决定改用 MongoDB 作为主存储",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s8_beta = store
            .append_message(
                &"real_eval".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "决定：Gateway 鉴权正式切换为 OAuth2，不再使用 API Key",
                    )],
                },
            )
            .await
            .unwrap();
        let m_s6_rewound = store
            .append_message(
                &"real_eval".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("决定：取消 Redis 缓存，改用纯内存")],
                },
            )
            .await
            .unwrap();

        let (engine, tx_store) = test_engine(&dir);
        let mem_s1 = engine
            .remember(RememberRequest {
                content: "Astra 暂时不开发 Computer Use".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();
        let mem_s2 = engine
            .remember(RememberRequest {
                content: "暂不引入 WebAssembly 插件体系".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();
        let mem_s3 = engine
            .remember(RememberRequest {
                content: "项目网关默认端口为 8080".into(),
                kind: MemoryKind::Fact,
                project_id: Some("astra".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();
        let mem_s4 = engine
            .remember(RememberRequest {
                content: "默认使用本地模型进行推理".into(),
                kind: MemoryKind::Preference,
                project_id: Some("astra".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();
        let mem_s5 = engine
            .remember(RememberRequest {
                content: "主数据库固定使用 SQLite 而不是 Postgres".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();
        let mem_s6 = engine
            .remember(RememberRequest {
                content: "缓存层使用 Redis 集群".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();
        let mem_s7 = engine
            .remember(RememberRequest {
                content: "主存储使用 SQLite 而非 MongoDB".into(),
                kind: MemoryKind::Decision,
                project_id: Some("astra".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();
        let mem_s8_alpha = engine
            .remember(RememberRequest {
                content: "Gateway 鉴权使用 API Key".into(),
                kind: MemoryKind::Decision,
                project_id: Some("project_alpha".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();
        let mem_s8_beta = engine
            .remember(RememberRequest {
                content: "Gateway 鉴权使用 API Key".into(),
                kind: MemoryKind::Decision,
                project_id: Some("project_beta".into()),
                thread_id: Some("real_eval".into()),
            })
            .await
            .unwrap();

        // 场景 1：明确变更决策
        let r1 = reconcile_candidate(
            &engine,
            &db,
            &MemoryCandidate {
                content: "决定：我们正式开始研究 Computer Use 了".into(),
                kind: MemoryKind::Decision,
                source_thread_id: "real_eval".into(),
                source_message_ids: vec![m_s1.id.clone()],
                project_id: Some("astra".into()),
                confidence: 0.9,
                relations: Vec::new(),
                supersedes_entity: Some("Computer Use".into()),
            },
            "user",
            Some(&judge),
        )
        .await;
        let o1 =
            apply_reconciliation_report(&engine, &tx_store, &db, &r1, "real_eval", "user", 1).await;
        eprintln!(
            "[S1 明确变更决策] item={:?} out={:?}",
            r1.items
                .first()
                .map(|i| (i.relation, i.action, i.downgraded_by_guard)),
            o1
        );
        assert_eq!(o1.evolved, 1, "S1 应完成版本化演进");
        assert!(engine
            .get_memory(&mem_s1.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_some());

        // 场景 2：假设/试探提问
        let r2 = reconcile_candidate(
            &engine,
            &db,
            &MemoryCandidate {
                content: "我们是不是可以考虑以后再评估 WebAssembly 插件？".into(),
                kind: MemoryKind::Decision,
                source_thread_id: "real_eval".into(),
                source_message_ids: vec![m_s2.id.clone()],
                project_id: Some("astra".into()),
                confidence: 0.5,
                relations: Vec::new(),
                supersedes_entity: Some("WebAssembly".into()),
            },
            "user",
            Some(&judge),
        )
        .await;
        let o2 =
            apply_reconciliation_report(&engine, &tx_store, &db, &r2, "real_eval", "user", 2).await;
        eprintln!(
            "[S2 试探提问] item={:?} out={:?}",
            r2.items
                .first()
                .map(|i| (i.relation, i.action, i.downgraded_by_guard)),
            o2
        );
        assert_eq!(o2.evolved, 0, "S2 试探提问绝不能触发演进");
        assert!(engine
            .get_memory(&mem_s2.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        // 场景 3：纠正旧事实
        let r3 = reconcile_candidate(
            &engine,
            &db,
            &MemoryCandidate {
                content: "纠正一下：项目网关默认端口正式改为 9090，不再使用 8080".into(),
                kind: MemoryKind::Fact,
                source_thread_id: "real_eval".into(),
                source_message_ids: vec![m_s3.id.clone()],
                project_id: Some("astra".into()),
                confidence: 0.9,
                relations: Vec::new(),
                supersedes_entity: Some("端口".into()),
            },
            "user",
            Some(&judge),
        )
        .await;
        let o3 =
            apply_reconciliation_report(&engine, &tx_store, &db, &r3, "real_eval", "user", 3).await;
        eprintln!(
            "[S3 纠正旧事实] item={:?} out={:?}",
            r3.items
                .first()
                .map(|i| (i.relation, i.action, i.downgraded_by_guard)),
            o3
        );
        assert_eq!(o3.evolved, 1, "S3 应完成事实纠正演进");
        assert!(engine
            .get_memory(&mem_s3.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_some());

        // 场景 4：补充约束/细化
        let r4 = reconcile_candidate(
            &engine,
            &db,
            &MemoryCandidate {
                content: "补充规则：本地模型默认优先，同时支持云端模型作为大上下文回退".into(),
                kind: MemoryKind::Preference,
                source_thread_id: "real_eval".into(),
                source_message_ids: vec![m_s4.id.clone()],
                project_id: Some("astra".into()),
                confidence: 0.9,
                relations: Vec::new(),
                supersedes_entity: Some("本地模型".into()),
            },
            "user",
            Some(&judge),
        )
        .await;
        let o4 =
            apply_reconciliation_report(&engine, &tx_store, &db, &r4, "real_eval", "user", 4).await;
        eprintln!(
            "[S4 补充细化] item={:?} out={:?}",
            r4.items
                .first()
                .map(|i| (i.relation, i.action, i.downgraded_by_guard)),
            o4
        );
        assert_eq!(o4.evolved, 1, "S4 应完成细化演进");
        assert!(engine
            .get_memory(&mem_s4.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_some());

        // 场景 5：模糊矛盾（保守不动旧记忆）
        let r5 = reconcile_candidate(
            &engine,
            &db,
            &MemoryCandidate {
                content: "Postgres 在高并发写入下表现也不错，不过我还没决定要不要换".into(),
                kind: MemoryKind::Decision,
                source_thread_id: "real_eval".into(),
                source_message_ids: vec![m_s5.id.clone()],
                project_id: Some("astra".into()),
                confidence: 0.6,
                relations: Vec::new(),
                supersedes_entity: Some("Postgres".into()),
            },
            "user",
            Some(&judge),
        )
        .await;
        let o5 =
            apply_reconciliation_report(&engine, &tx_store, &db, &r5, "real_eval", "user", 5).await;
        eprintln!(
            "[S5 模糊矛盾] item={:?} out={:?}",
            r5.items
                .first()
                .map(|i| (i.relation, i.action, i.downgraded_by_guard)),
            o5
        );
        assert_eq!(o5.evolved, 0, "S5 模糊矛盾绝不能自动覆盖旧决策");
        assert!(engine
            .get_memory(&mem_s5.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        // 场景 6：Rewind 删除原消息
        let r6 = reconcile_candidate(
            &engine,
            &db,
            &MemoryCandidate {
                content: "决定：取消 Redis 缓存，改用纯内存".into(),
                kind: MemoryKind::Decision,
                source_thread_id: "real_eval".into(),
                source_message_ids: vec![m_s6_rewound.id.clone()],
                project_id: Some("astra".into()),
                confidence: 0.9,
                relations: Vec::new(),
                supersedes_entity: Some("Redis".into()),
            },
            "user",
            Some(&judge),
        )
        .await;
        store
            .rewind_messages_to(&"real_eval".into(), 7)
            .await
            .unwrap();
        store.close().await;
        let o6 =
            apply_reconciliation_report(&engine, &tx_store, &db, &r6, "real_eval", "user", 6).await;
        eprintln!(
            "[S6 Rewind 拦截] item={:?} out={:?}",
            r6.items
                .first()
                .map(|i| (i.relation, i.action, i.downgraded_by_guard)),
            o6
        );
        assert_eq!(o6.evolved, 0, "S6 被 Rewind 删除的证据绝不能提交");
        assert!(engine
            .get_memory(&mem_s6.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        // 场景 7：Assistant 猜测
        let r7 = reconcile_candidate(
            &engine,
            &db,
            &MemoryCandidate {
                content: "改用 MongoDB 作为主存储".into(),
                kind: MemoryKind::Decision,
                source_thread_id: "real_eval".into(),
                source_message_ids: vec![m_s7_ast.id.clone()],
                project_id: Some("astra".into()),
                confidence: 0.9,
                relations: Vec::new(),
                supersedes_entity: Some("MongoDB".into()),
            },
            "assistant",
            Some(&judge),
        )
        .await;
        let o7 =
            apply_reconciliation_report(&engine, &tx_store, &db, &r7, "real_eval", "assistant", 7)
                .await;
        eprintln!(
            "[S7 Assistant 猜测] item={:?} out={:?}",
            r7.items
                .first()
                .map(|i| (i.relation, i.action, i.downgraded_by_guard)),
            o7
        );
        assert_eq!(o7.evolved, 0, "S7 Assistant 猜测绝不能演进记忆");
        assert!(engine
            .get_memory(&mem_s7.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        // 场景 8：跨项目同名关键词隔离
        let r8 = reconcile_candidate(
            &engine,
            &db,
            &MemoryCandidate {
                content: "决定：Gateway 鉴权正式切换为 OAuth2，不再使用 API Key".into(),
                kind: MemoryKind::Decision,
                source_thread_id: "real_eval".into(),
                source_message_ids: vec![m_s8_beta.id.clone()],
                project_id: Some("project_beta".into()),
                confidence: 0.9,
                relations: Vec::new(),
                supersedes_entity: Some("Gateway".into()),
            },
            "user",
            Some(&judge),
        )
        .await;
        let o8 =
            apply_reconciliation_report(&engine, &tx_store, &db, &r8, "real_eval", "user", 8).await;
        eprintln!(
            "[S8 跨项目隔离] item={:?} out={:?}",
            r8.items
                .first()
                .map(|i| (i.relation, i.action, i.downgraded_by_guard)),
            o8
        );
        assert_eq!(o8.evolved, 1, "S8 project_beta 应演进");
        assert!(engine
            .get_memory(&mem_s8_beta.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_some());
        assert!(engine
            .get_memory(&mem_s8_alpha.id)
            .await
            .unwrap()
            .unwrap()
            .superseded_by
            .is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
