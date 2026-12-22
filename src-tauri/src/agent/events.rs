use agent_core::Envelope;
use serde_json::Value;
use tauri::AppHandle;

// ===== 事件日志（JSONL，一行一个 Envelope，供排查对话问题） =====

/// 截断记忆采集用的长文本（按字符，不劈开 UTF-8 序列），附带长度标记。
pub(crate) fn truncate_for_memory(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let head: String = s.chars().take(max_chars).collect();
    format!("{head}…[truncated]")
}

/// 记忆采集器：从 Run 事件流中提取值得进入记忆管线的内容，纯逻辑、
/// 无 AppHandle 依赖——宿主 observe spawn 与集成测试共用同一段代码。
///
/// 采集边界：助手最终回答（unverified，只进摘要不成记忆）、已验证成功的
/// 工具结果、工具失败原因（进摘要，解决方案需验证后才进记忆）。内容截断，
/// 记忆模块不需要完整工具输出。MessageDelta / Started / Permission 等忽略。
pub(crate) struct MemoryRunCollector {
    collected: Vec<(astra_memory::cme::compactor::MessageRole, String, String)>,
}

impl MemoryRunCollector {
    pub(crate) fn new() -> Self {
        Self {
            collected: Vec::new(),
        }
    }

    pub(crate) fn observe(&mut self, env: &Envelope) {
        match &env.event {
            agent_core::RunEvent::RunCompleted { final_text } => {
                let text = final_text.trim();
                if text.chars().count() >= 6 {
                    self.collected.push((
                        astra_memory::cme::compactor::MessageRole::Assistant,
                        truncate_for_memory(text, 2000),
                        env.event_id.clone(),
                    ));
                }
            }
            agent_core::RunEvent::ToolCallCompleted {
                tool_name,
                result_summary,
                raw_output,
                ..
            } => {
                let body = match raw_output {
                    Some(raw) if !raw.trim().is_empty() => truncate_for_memory(raw.trim(), 2000),
                    _ => truncate_for_memory(result_summary.trim(), 2000),
                };
                if !body.is_empty() {
                    self.collected.push((
                        astra_memory::cme::compactor::MessageRole::Tool,
                        format!("{tool_name}: {body}"),
                        env.event_id.clone(),
                    ));
                }
            }
            agent_core::RunEvent::ToolCallFailed {
                tool_name, error, ..
            } => {
                let body = error.trim();
                if !body.is_empty() {
                    self.collected.push((
                        astra_memory::cme::compactor::MessageRole::Tool,
                        format!(
                            "[tool failed] {tool_name}: {}",
                            truncate_for_memory(body, 2000)
                        ),
                        env.event_id.clone(),
                    ));
                }
            }
            _ => {}
        }
    }

    /// 返回采集到的最后一条助手最终回答文本（用于反查 `messages.id`）。
    fn last_assistant_text(&self) -> Option<&str> {
        self.collected
            .iter()
            .rev()
            .find(|(role, _, _)| *role == astra_memory::cme::compactor::MessageRole::Assistant)
            .map(|(_, content, _)| content.as_str())
    }

    /// 组装 ingest 消息：用户输入在前，采集到的运行事件随后。id 用事件
    /// event_id（重放稳定）；空则回退到时间序合成 id。
    /// Production path is `into_messages_with_ids`; this wrapper is test-only.
    #[cfg(test)]
    pub(crate) fn into_messages(
        self,
        user_text: &str,
        now_ms: u64,
    ) -> Vec<astra_memory::cme::compactor::ConversationMessage> {
        self.into_messages_with_ids(user_text, now_ms, None, None)
    }

    /// 组装 ingest 消息，并优先携带权威 `agent_threads.sqlite3.messages.id`
    /// （解析不到时优雅回退到 `u_{now_ms}` / `event_id`）。
    pub(crate) fn into_messages_with_ids(
        self,
        user_text: &str,
        now_ms: u64,
        real_user_id: Option<String>,
        real_assistant_id: Option<String>,
    ) -> Vec<astra_memory::cme::compactor::ConversationMessage> {
        let mut messages: Vec<astra_memory::cme::compactor::ConversationMessage> = Vec::new();
        let text = user_text.trim();
        if !text.is_empty() {
            messages.push(astra_memory::cme::compactor::ConversationMessage {
                id: real_user_id.unwrap_or_else(|| format!("u_{now_ms}")),
                thread_id: String::new(), // ingest 按 session 盖章
                role: astra_memory::cme::compactor::MessageRole::User,
                content: text.to_owned(),
                created_at: now_ms as i64,
            });
        }
        let last_assistant_idx = self.collected.iter().rposition(|(role, _, _)| {
            *role == astra_memory::cme::compactor::MessageRole::Assistant
        });
        let mut real_assistant_id = real_assistant_id;
        for (idx, (role, content, event_id)) in self.collected.into_iter().enumerate() {
            let id = if Some(idx) == last_assistant_idx {
                if let Some(real_id) = real_assistant_id.take() {
                    real_id
                } else if event_id.is_empty() {
                    format!("{now_ms}_{}", messages.len())
                } else {
                    event_id
                }
            } else if event_id.is_empty() {
                format!("{now_ms}_{}", messages.len())
            } else {
                event_id
            };
            messages.push(astra_memory::cme::compactor::ConversationMessage {
                id,
                thread_id: String::new(),
                role,
                content,
                created_at: now_ms as i64,
            });
        }
        messages
    }
}

/// 从 `ChatMessage` JSON 中提取纯文本内容与角色（只用于反查真实 `messages.id`）。
fn extract_chat_message_text(raw_json: &str) -> Option<(agent_core::Role, String)> {
    let msg: agent_core::ChatMessage = serde_json::from_str(raw_json).ok()?;
    let mut parts = Vec::new();
    for block in &msg.content {
        if let agent_core::MessageContent::Text { text } = block {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some((msg.role, parts.join("\n")))
}

/// 只读反查当前会话在 `agent_threads.sqlite3.messages` 中最新写入的用户消息与助手消息真实 ID。
/// 找不到、表不存在或打开失败时静默返回 `(None, None)`，绝不阻塞记忆提交。
fn resolve_real_message_ids(
    history_db: &std::path::Path,
    thread_id: &str,
    user_text: &str,
    assistant_text: Option<&str>,
) -> (Option<String>, Option<String>) {
    let user_trimmed = user_text.trim();
    let assistant_prefix = assistant_text
        .map(|s| s.trim().strip_suffix("…[truncated]").unwrap_or(s.trim()))
        .filter(|s| !s.is_empty());
    if user_trimmed.is_empty() && assistant_prefix.is_none() {
        return (None, None);
    }

    let Ok(conn) = rusqlite::Connection::open_with_flags(
        history_db,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) else {
        return (None, None);
    };
    let Ok(mut stmt) = conn.prepare(
        "SELECT id, message FROM messages WHERE thread_id = ?1 ORDER BY seq DESC LIMIT 12",
    ) else {
        return (None, None);
    };
    let Ok(rows) = stmt.query_map(rusqlite::params![thread_id], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    }) else {
        return (None, None);
    };

    let mut real_user_id: Option<String> = None;
    let mut real_assistant_id: Option<String> = None;

    for row in rows.flatten() {
        let (id, raw_json) = row;
        let Some((role, extracted)) = extract_chat_message_text(&raw_json) else {
            continue;
        };
        if role == agent_core::Role::User
            && real_user_id.is_none()
            && !user_trimmed.is_empty()
            && (extracted == user_trimmed
                || extracted.ends_with(user_trimmed)
                || extracted.contains(user_trimmed))
        {
            real_user_id = Some(id);
        } else if role == agent_core::Role::Assistant
            && real_assistant_id.is_none()
            && assistant_prefix.is_some()
        {
            let prefix = assistant_prefix.unwrap();
            if extracted == prefix
                || extracted.starts_with(prefix)
                || prefix.starts_with(&extracted)
            {
                real_assistant_id = Some(id);
            }
        }
        let user_done = user_trimmed.is_empty() || real_user_id.is_some();
        let assistant_done = assistant_prefix.is_none() || real_assistant_id.is_some();
        if user_done && assistant_done {
            break;
        }
    }

    (real_user_id, real_assistant_id)
}

/// Run 结束后的记忆提交（observe spawn 与真实 Run 测试共用）：登记采集
/// 消息进 CME 待处理队列，含优先级线索时立即压缩提炼；有待确认的
/// supersedes 意图且语义确认通道可用时，逐条裁决建链（docs/13 W2）。
///
/// 当提供 `history_db`（`agent_threads.sqlite3`）时：
/// 1. 优先反查本轮用户/助手消息在权威 `messages` 表中的真实 ID，写入 CME provenance；
/// 2. 在 `ingest` 之前执行 Phase 2.1 只读记忆协调观察（`reconcile_candidate`），
///    仅记录结构化观察日志，不修改 `cme_memories`。
///
/// 任何失败只记日志：记忆故障永不阻断 agent（D21）。返回是否走了立即
/// 处理路径（priority gate 触发），测试用于断言。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn commit_collected_memory(
    engine: &std::sync::Arc<
        astra_memory::cme::engine::MemoryEngine<astra_memory::cme::store_sqlite::CmeSqliteStore>,
    >,
    collector: MemoryRunCollector,
    session_id: &str,
    project: Option<&str>,
    user_text: &str,
    now_ms: u64,
    reviewer: Option<&dyn astra_memory::cme::consolidate::SupersedeReviewer>,
    history_db: Option<&std::path::Path>,
    judge: Option<&dyn crate::memory::reconcile::ReconciliationJudge>,
    evolution_store: Option<&crate::memory::evolution::EvolutionTxStore>,
) -> bool {
    if let Err(error) = engine.set_thread_scope(session_id, project).await {
        crate::elog!("[memory] cme set_thread_scope failed (session {session_id}): {error}");
    }

    let (real_user_id, real_assistant_id) = match history_db.filter(|p| p.exists()) {
        Some(db) => {
            let db_path = db.to_path_buf();
            let tid = session_id.to_owned();
            let utext = user_text.to_owned();
            let atext = collector.last_assistant_text().map(str::to_owned);
            let ids = tokio::task::spawn_blocking(move || {
                resolve_real_message_ids(&db_path, &tid, &utext, atext.as_deref())
            })
            .await
            .unwrap_or((None, None));

            // Phase 2.1 三层只读观察：在写入新记忆前检查本轮用户输入与已有记忆的关系。
            let trimmed_user = user_text.trim();
            if !trimmed_user.is_empty() {
                let candidate = astra_memory::cme::model::MemoryCandidate {
                    content: trimmed_user.to_owned(),
                    kind: astra_memory::cme::model::MemoryKind::Decision,
                    source_thread_id: session_id.to_owned(),
                    source_message_ids: ids.0.clone().into_iter().collect(),
                    project_id: project.map(str::to_owned),
                    confidence: 0.5,
                    relations: Vec::new(),
                    supersedes_entity: None,
                };
                let report = crate::memory::reconcile::reconcile_candidate(
                    engine, db, &candidate, "user", judge,
                )
                .await;
                for item in &report.items {
                    if item.relation != crate::memory::reconcile::MemoryRelation::Unrelated
                        || !item.missing_source_ids.is_empty()
                    {
                        crate::app_log!(
                            info,
                            "memory_reconcile",
                            "session={} memory_id={} relation={:?} action={:?} used_llm={} verified={} downgraded={} evidence={} missing_sources={} reason={}",
                            session_id,
                            item.memory_id,
                            item.relation,
                            item.action,
                            item.used_llm_judge,
                            item.candidate_evidence_verified,
                            item.downgraded_by_guard,
                            item.evidence.len(),
                            item.missing_source_ids.len(),
                            item.reason
                        );
                        crate::elog!(
                            "[memory][reconcile] session={} memory_id={} relation={:?} action={:?} used_llm={} verified={} downgraded={} evidence={} missing_sources={} reason={}",
                            session_id,
                            item.memory_id,
                            item.relation,
                            item.action,
                            item.used_llm_judge,
                            item.candidate_evidence_verified,
                            item.downgraded_by_guard,
                            item.evidence.len(),
                            item.missing_source_ids.len(),
                            item.reason
                        );
                    }
                }
                if let Some(tx_store) = evolution_store {
                    let outcome = crate::memory::evolution::apply_reconciliation_report(
                        engine,
                        tx_store,
                        db,
                        &report,
                        session_id,
                        "user",
                        now_ms as i64,
                    )
                    .await;
                    if outcome.evidence_added > 0
                        || outcome.evolved > 0
                        || outcome.idempotent_noop > 0
                        || outcome.concurrent_conflict > 0
                        || outcome.skipped_ambiguous > 0
                        || outcome.blocked_by_guard > 0
                    {
                        crate::app_log!(
                            info,
                            "memory_evolution",
                            "session={} evidence_added={} evolved={} idempotent_noop={} concurrent_conflict={} skipped_ambiguous={} blocked_by_guard={}",
                            session_id,
                            outcome.evidence_added,
                            outcome.evolved,
                            outcome.idempotent_noop,
                            outcome.concurrent_conflict,
                            outcome.skipped_ambiguous,
                            outcome.blocked_by_guard
                        );
                        crate::elog!(
                            "[memory][evolution] session={} evidence_added={} evolved={} idempotent_noop={} concurrent_conflict={} skipped_ambiguous={} blocked_by_guard={}",
                            session_id,
                            outcome.evidence_added,
                            outcome.evolved,
                            outcome.idempotent_noop,
                            outcome.concurrent_conflict,
                            outcome.skipped_ambiguous,
                            outcome.blocked_by_guard
                        );
                    }
                }
            }
            ids
        }
        None => (None, None),
    };

    let messages =
        collector.into_messages_with_ids(user_text, now_ms, real_user_id, real_assistant_id);
    if messages.is_empty() {
        return false;
    }
    engine.ingest(session_id, messages);
    // 含重要线索（决策/纠正/偏好/已验证工具结果）立即处理，不让关键信息
    // 滞留在待处理队列；普通对话走阈值批处理。
    let force = engine.has_priority_pending();
    if let Err(error) = engine.process_pending(force).await {
        crate::elog!("[memory] cme process_pending failed (session {session_id}): {error}");
    }
    // 语义确认（docs/13 W2）：规则发现的非 Decision supersedes 意图只有
    // 宿主 agent 裁决后才建链；拒绝/失败都保守并存，意图不重复入队。
    if engine.pending_supersede_count() > 0 {
        match reviewer {
            Some(reviewer) => match engine.resolve_pending_supersedes(reviewer).await {
                Ok(r) => crate::elog!(
                    "[memory] supersede resolved (session {session_id}): chained={} rejected={} unresolved={} vanished={}",
                    r.chained, r.rejected, r.unresolved, r.vanished
                ),
                Err(error) => {
                    crate::elog!(
                        "[memory] cme resolve_supersedes failed (session {session_id}): {error}"
                    )
                }
            },
            None => crate::elog!(
                "[memory] {} supersede intent(s) pending (semantic reviewer disabled)",
                engine.pending_supersede_count()
            ),
        }
    }
    force
}

const MAX_EVENT_LOG_SIZE: u64 = 5 * 1024 * 1024;
const EVENT_TAIL_READ_MAX_BYTES: u64 = 1024 * 1024;
static EVENT_LOG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 把事件追加写入 log_dir/agent_events.log（JSONL），超过 5MB 自动轮转为 `.old`。
/// 失败只忽略——日志不能影响对话本身。
///
/// log_dir 由调用方在 Run 启动时捕获后传入，而不是这里解析：账户热切换
/// 会重绑 data_dir，若在写入时解析，旧 Run 取消收尾的尾部事件会落进
/// 新账户的事件日志（跨账户串写）。
pub(crate) fn log_event(log_dir: &std::path::Path, env: &Envelope) {
    let Ok(mut line) = serde_json::to_value(env) else {
        return;
    };
    // 时间戳便于离线量化每步耗时（事件流本身无时序信息）
    line["logged_at"] = Value::String(chrono::Local::now().to_rfc3339());
    let Ok(s) = serde_json::to_string(&line) else {
        return;
    };
    let path = log_dir.join("agent_events.log");
    let _guard = EVENT_LOG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > MAX_EVENT_LOG_SIZE {
            let _ = std::fs::rename(&path, log_dir.join("agent_events.log.old"));
        }
    }
    let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    use std::io::Write;
    let _ = writeln!(f, "{s}");
}

/// 读取最近 N 条事件日志（最新在后），供 /logs 页或前端排查。
/// 仅从文件尾部读取（最多 1MB），避免大日志文件整文件载入内存。
#[tauri::command]
pub fn agent_recent_events(app: AppHandle, limit: Option<u32>) -> Result<Vec<Value>, String> {
    let dir =
        crate::app::accounts::data_dir(&app).map_err(|e| format!("无法定位应用数据目录: {e}"))?;
    let path = dir.join("agent_events.log");
    let limit = (limit.unwrap_or(200) as usize).clamp(1, 2000);
    let lines = crate::logging::read_tail_lines(&path, limit, EVENT_TAIL_READ_MAX_BYTES)
        .unwrap_or_default();
    Ok(lines
        .iter()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("astra_events_test_{}_{}", std::process::id(), id));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn test_envelope(seq: u64) -> Envelope {
        Envelope {
            schema_version: agent_core::events::EVENT_SCHEMA_VERSION,
            event_id: format!("ev-{seq}"),
            timestamp: 1_700_000_000_000,
            session_id: "sess-events-test".into(),
            run_id: "run-events-test".into(),
            sequence: seq,
            event: agent_core::RunEvent::RunCompleted {
                final_text: "done".into(),
            },
        }
    }

    /// 超过 5MB 时 log_event 把旧文件轮转成 `.old`，新写入从空文件开始；
    /// 未超阈值时继续追加、不再轮转。
    #[test]
    fn log_event_rotates_when_over_limit() {
        let dir = temp_dir();
        let path = dir.join("agent_events.log");
        // 造一个刚好超过 5MB 阈值的旧日志
        let junk = vec![b'x'; MAX_EVENT_LOG_SIZE as usize + 1];
        fs::write(&path, &junk).unwrap();

        log_event(&dir, &test_envelope(1));

        // 旧内容整体挪到 .old，新文件只剩刚写入的一条
        let rotated = fs::metadata(dir.join("agent_events.log.old")).unwrap();
        assert!(rotated.len() > MAX_EVENT_LOG_SIZE);
        let lines = fs::read_to_string(&path).unwrap();
        assert_eq!(lines.lines().count(), 1);
        assert!(lines.contains("\"ev-1\""));

        log_event(&dir, &test_envelope(2));
        let lines = fs::read_to_string(&path).unwrap();
        assert_eq!(lines.lines().count(), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    /// 尾部读取：只返回最后 limit 行（旧→新）；max_bytes 截断时丢弃被劈开的
    /// 半行（每条返回都必须是完整 JSON）；文件不存在返回空。
    #[test]
    fn read_tail_lines_returns_last_lines_within_byte_budget() {
        let dir = temp_dir();
        let path = dir.join("agent_events.log");

        // 不存在 → 空
        assert!(crate::logging::read_tail_lines(&path, 10, 1024)
            .unwrap()
            .is_empty());

        let mut body = String::new();
        for i in 0..30 {
            body.push_str(&format!("{{\"seq\":{i}}}\n"));
        }
        fs::write(&path, &body).unwrap();

        // 全量预算 → 最后 10 行，顺序旧→新
        let tail = crate::logging::read_tail_lines(&path, 10, u64::MAX).unwrap();
        assert_eq!(tail.len(), 10);
        assert_eq!(tail[0], "{\"seq\":20}");
        assert_eq!(tail[9], "{\"seq\":29}");

        // 极小预算 → 只剩尾部窗口内的完整行，仍旧→新
        let tail = crate::logging::read_tail_lines(&path, 10, 40).unwrap();
        assert!(!tail.is_empty());
        assert!(tail.len() < 30);
        assert_eq!(tail.last().unwrap(), "{\"seq\":29}");
        for line in &tail {
            serde_json::from_str::<Value>(line)
                .unwrap_or_else(|e| panic!("truncated line leaked into tail read: {line:?} ({e})"));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn resolve_real_message_ids_handles_skill_wrapper_and_truncated_assistant() {
        use agent_core::astra_store_sqlite::SqliteThreadStore;
        use agent_core::{ChatMessage, MessageContent, Role, ThreadRecord, ThreadStore};

        let dir = temp_dir();
        let db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "sess-wrap".into(),
                title: "wrapper test".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let u = store
            .append_message(
                &"sess-wrap".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(
                        "【用户通过 /demo 指定了技能】\n\n---\n\n用户任务：决定统一使用 SQLite",
                    )],
                },
            )
            .await
            .unwrap();
        let long_reply = "A".repeat(2500);
        let a = store
            .append_message(
                &"sess-wrap".into(),
                ChatMessage {
                    role: Role::Assistant,
                    content: vec![MessageContent::text(long_reply.clone())],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let truncated_reply = truncate_for_memory(&long_reply, 2000);
        let (uid, aid) = resolve_real_message_ids(
            &db,
            "sess-wrap",
            "决定统一使用 SQLite",
            Some(&truncated_reply),
        );
        assert_eq!(uid.as_deref(), Some(u.id.as_str()));
        assert_eq!(aid.as_deref(), Some(a.id.as_str()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn commit_collected_memory_uses_real_message_ids_when_history_db_present() {
        use agent_core::astra_store_sqlite::SqliteThreadStore;
        use agent_core::{ChatMessage, MessageContent, Role, ThreadRecord, ThreadStore};
        use astra_memory::cme::engine::MemoryEngine;
        use astra_memory::cme::model::{MemoryCandidate, MemoryKind};
        use astra_memory::cme::store_sqlite::CmeSqliteStore;

        let dir = temp_dir();
        let history_db = dir.join("agent_threads.sqlite3");
        let store = SqliteThreadStore::open(&history_db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "sess-real-id".into(),
                title: "真实 ID 测试".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        let user_text = "我们决定：Astra 暂时不开发 Computer Use。";
        let m_user = store
            .append_message(
                &"sess-real-id".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text(user_text)],
                },
            )
            .await
            .unwrap();
        let reply_text = "明白，已记录暂时不开发 Computer Use 的决定。";
        let m_assistant = store
            .append_message(
                &"sess-real-id".into(),
                ChatMessage {
                    role: Role::Assistant,
                    content: vec![MessageContent::text(reply_text)],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let cme_db = dir.join("memory-cme.sqlite");
        let engine = std::sync::Arc::new(MemoryEngine::new(
            CmeSqliteStore::open(&cme_db, &[5u8; 32]).unwrap(),
        ));
        let mut collector = MemoryRunCollector::new();
        collector.observe(&Envelope {
            schema_version: agent_core::events::EVENT_SCHEMA_VERSION,
            event_id: "evt-assistant-1".into(),
            timestamp: 1_700_000_000_000,
            session_id: "sess-real-id".into(),
            run_id: "run-1".into(),
            sequence: 1,
            event: agent_core::RunEvent::RunCompleted {
                final_text: reply_text.into(),
            },
        });

        let forced = commit_collected_memory(
            &engine,
            collector,
            "sess-real-id",
            Some("astra"),
            user_text,
            1_700_000_000_000,
            None,
            Some(&history_db),
            None,
            None,
        )
        .await;
        assert!(forced, "决策线索应触发立即提炼");

        // 1. CME 持久化记忆的 source_message_ids 必须携带真实 messages.id（而非合成 u_*）
        let hits = engine
            .recall_in_scope(Some("astra"), "Computer Use", 5)
            .await
            .unwrap();
        assert!(!hits.is_empty(), "应提炼出 Computer Use 决策记忆");
        let mem = &hits[0].memory;
        assert!(
            mem.source_message_ids.contains(&m_user.id),
            "source_message_ids 应包含真实用户消息 ID {}，实际为 {:?}",
            m_user.id,
            mem.source_message_ids
        );
        assert!(
            mem.source_message_ids
                .iter()
                .all(|id| !id.starts_with("u_")),
            "不应再写入合成 u_* ID：{:?}",
            mem.source_message_ids
        );

        // 2. 后续 Phase 2.1 reconcile_candidate 直查 messages.id 必须命中 direct_id，无缺失 ID
        let cand = MemoryCandidate {
            content: "现在可以正式开始研究 Computer Use 了".into(),
            kind: MemoryKind::Decision,
            source_thread_id: "sess-real-id-2".into(),
            source_message_ids: Vec::new(),
            project_id: Some("astra".into()),
            confidence: 0.9,
            relations: Vec::new(),
            supersedes_entity: None,
        };
        let report = crate::memory::reconcile::reconcile_candidate(
            &engine,
            &history_db,
            &cand,
            "user",
            None,
        )
        .await;
        assert_eq!(report.items.len(), 1);
        assert!(
            report.items[0].missing_source_ids.is_empty(),
            "携带真实 ID 后不应存在缺失来源：{:?}",
            report.items[0].missing_source_ids
        );
        assert!(
            report.items[0]
                .evidence
                .iter()
                .any(|e| e.origin == "direct_id" && e.message_id == m_user.id),
            "应通过 direct_id 命中真实原话证据"
        );
        // 顺带验证 assistant 消息 ID 也能正确解析
        let (_, aid) =
            resolve_real_message_ids(&history_db, "sess-real-id", user_text, Some(reply_text));
        assert_eq!(aid.as_deref(), Some(m_assistant.id.as_str()));

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn commit_collected_memory_falls_back_gracefully_without_history_db() {
        use astra_memory::cme::engine::MemoryEngine;
        use astra_memory::cme::store_sqlite::CmeSqliteStore;

        let dir = temp_dir();
        let cme_db = dir.join("memory-cme.sqlite");
        let engine = std::sync::Arc::new(MemoryEngine::new(
            CmeSqliteStore::open(&cme_db, &[6u8; 32]).unwrap(),
        ));
        let collector = MemoryRunCollector::new();
        let forced = commit_collected_memory(
            &engine,
            collector,
            "sess-no-db",
            Some("astra"),
            "我们决定：测试环境使用内存配置。",
            1_700_000_000_123,
            None,
            None,
            None,
            None,
        )
        .await;
        assert!(forced);

        let hits = engine
            .recall_in_scope(Some("astra"), "内存配置", 5)
            .await
            .unwrap();
        assert!(!hits.is_empty());
        assert!(
            hits[0]
                .memory
                .source_message_ids
                .contains(&"u_1700000000123".to_owned()),
            "无 history_db 时应优雅回退到合成 ID u_<now_ms>"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
