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

    /// 组装 ingest 消息：用户输入在前，采集到的运行事件随后。id 用事件
    /// event_id（重放稳定）；空则回退到时间序合成 id。
    pub(crate) fn into_messages(
        self,
        user_text: &str,
        now_ms: u64,
    ) -> Vec<astra_memory::cme::compactor::ConversationMessage> {
        let mut messages: Vec<astra_memory::cme::compactor::ConversationMessage> = Vec::new();
        let text = user_text.trim();
        if !text.is_empty() {
            messages.push(astra_memory::cme::compactor::ConversationMessage {
                id: format!("u_{now_ms}"),
                thread_id: String::new(), // ingest 按 session 盖章
                role: astra_memory::cme::compactor::MessageRole::User,
                content: text.to_owned(),
                created_at: now_ms as i64,
            });
        }
        for (role, content, event_id) in self.collected {
            let id = if event_id.is_empty() {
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

/// Run 结束后的记忆提交（observe spawn 与真实 Run 测试共用）：登记采集
/// 消息进 CME 待处理队列，含优先级线索时立即压缩提炼；有待确认的
/// supersedes 意图且语义确认通道可用时，逐条裁决建链（docs/13 W2）。
/// 任何失败只记日志：记忆故障永不阻断 agent（D21）。返回是否走了立即
/// 处理路径（priority gate 触发），测试用于断言。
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
) -> bool {
    if let Err(error) = engine.set_thread_scope(session_id, project).await {
        crate::elog!("[memory] cme set_thread_scope failed (session {session_id}): {error}");
    }
    let messages = collector.into_messages(user_text, now_ms);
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
}
