//! Agent 记忆工具（对话内显式记忆 / 主动检索）。
//!
//! 边界（astra-memory docs/12）：
//! - `memory_remember`：显式写入，立即持久化（confidence 1.0，绕过阈值批
//!   处理），走引擎同一套去重——重复内容只强化不重复。项目绑定取
//!   `ctx.project_root`（与 ingest/recall 两侧同一作用域键：根目录名），
//!   无项目 = 全局（User 级，跨项目可见）。
//! - `memory_search`：主动检索，作用域 = 全局 + 当前项目（与 Run 的自动
//!   召回 REMEMBERED CONTEXT 同一可见范围）。只读，故障降级为空结果说明。
//!
//! 自动采集（用户输入 / 工具结果 / Run 结束压缩）不经过这两个工具——它们
//! 只是让 agent 在对话里能主动「记住这个」和「查一下之前」。

use agent_core::tool::{ToolContext, ToolOutput};
use agent_core::{AgentTool, Error, Result, ToolCategory, ToolRisk};
use astra_memory::cme::engine::{MemoryEngine, RememberRequest};
use astra_memory::cme::model::MemoryKind;
use astra_memory::cme::store_sqlite::CmeSqliteStore;
use serde_json::{json, Value};
use std::sync::Arc;

/// 与 agent.rs 侧 bound_project（ingest 的 set_thread_scope / recall 的
/// ProjectBoundProvider 都用它）完全同源的作用域键：项目根目录名（稳定、
/// 跨机器可复现），无 file_name 时回退全路径。
fn scope_key(ctx: &ToolContext) -> Option<String> {
    ctx.project_root.as_ref().map(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.to_string_lossy().into_owned())
    })
}

fn limit_from(args: &Value) -> usize {
    args.get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 20))
        .unwrap_or(5)
}

fn kind_label(kind: MemoryKind) -> &'static str {
    match kind {
        MemoryKind::Fact => "fact",
        MemoryKind::Preference => "preference",
        MemoryKind::Decision => "decision",
        MemoryKind::Experience => "experience",
        MemoryKind::Task => "task",
    }
}

// ===== memory_remember =====

pub struct MemoryRememberTool {
    engine: Arc<MemoryEngine<CmeSqliteStore>>,
}

impl MemoryRememberTool {
    pub fn new(engine: Arc<MemoryEngine<CmeSqliteStore>>) -> Self {
        Self { engine }
    }
}

#[async_trait::async_trait]
impl AgentTool for MemoryRememberTool {
    fn name(&self) -> &str {
        "memory_remember"
    }
    fn description(&self) -> &str {
        "把一条值得跨会话复用的信息写入长期记忆（立即生效）。只记有复用价值的：\
         用户明确要求记住的偏好、已确认的决策、经工具验证的环境事实（路径/版本/配置）、\
         排查后确认的问题原因与修复方案。不要记一次性任务、普通问答、闲聊内容。\
         用户说「记住：…」「以后都…」时主动使用"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["content"],
            "properties": {
                "content": {
                    "type": "string",
                    "description": "一条完整、自包含的记忆。写清主体与范围（哪个项目/什么环境），\
                                    不要只写代词指代。例：「astra 项目的 Pandoc 路径是 /opt/homebrew/bin/pandoc（2026-01 验证）」"
                },
                "kind": {
                    "type": "string",
                    "enum": ["preference", "decision", "fact", "experience", "task"],
                    "description": "记忆类型：preference=用户偏好（默认）、decision=已确认决策、\
                                    fact=环境/项目事实、experience=经验/解决方案、task=待续任务"
                }
            }
        })
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::External
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Low
    }
    async fn call(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let content = args
            .get("content")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::tool("memory_remember", "content 不能为空"))?;
        let kind = match args.get("kind").and_then(Value::as_str) {
            Some("decision") => MemoryKind::Decision,
            Some("fact") => MemoryKind::Fact,
            Some("experience") => MemoryKind::Experience,
            Some("task") => MemoryKind::Task,
            _ => MemoryKind::Preference,
        };
        let req = RememberRequest {
            content: content.to_owned(),
            kind,
            project_id: scope_key(ctx),
            thread_id: None,
        };
        let memory = self
            .engine
            .remember(req)
            .await
            .map_err(|e| Error::tool("memory_remember", e.to_string()))?;
        Ok(ToolOutput::from(format!(
            "已记住（kind={}, id={}）。重复提交相同内容只会强化，不会产生重复记忆。",
            kind_label(memory.kind),
            memory.id
        )))
    }
}

// ===== memory_search =====

pub struct MemorySearchTool {
    engine: Arc<MemoryEngine<CmeSqliteStore>>,
}

impl MemorySearchTool {
    pub fn new(engine: Arc<MemoryEngine<CmeSqliteStore>>) -> Self {
        Self { engine }
    }
}

#[async_trait::async_trait]
impl AgentTool for MemorySearchTool {
    fn name(&self) -> &str {
        "memory_search"
    }
    fn description(&self) -> &str {
        "检索跨会话长期记忆（用户偏好、历史决策、工具经验、项目事实），\
         范围 = 全局 + 当前项目。当用户提到「上次/之前/我记得/我们之前决定的」\
         且对话上下文里没有答案时，先用它查，不要凭空猜测。结果含记忆 id，\
         配合 memory_forget 可让过时记忆退出召回"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "description": "检索词。必须包含具体实体词（项目名、路径、工具名等），\
                                    纯中文问句可能检索不到；多给几个关键词"
                },
                "limit": {
                    "type": "integer",
                    "description": "返回条数上限（1-20，默认 5）"
                }
            }
        })
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::External
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Low
    }
    async fn call(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::tool("memory_search", "query 不能为空"))?;
        let hits = self
            .engine
            .recall_in_scope(scope_key(ctx).as_deref(), query, limit_from(&args))
            .await
            .map_err(|e| Error::tool("memory_search", e.to_string()))?;
        if hits.is_empty() {
            return Ok(ToolOutput::from(
                "记忆中没有相关内容（当前可见范围 = 全局 + 当前项目）。\
                 可以换个包含具体实体词的检索词重试，或如实告知用户没有相关记忆。"
                    .to_string(),
            ));
        }
        let mut lines = Vec::with_capacity(hits.len());
        for hit in hits {
            let kind = hit.memory.kind;
            let content = hit.memory.content.replace('\n', " ");
            lines.push(format!(
                "- [{}] (id={}, confidence {:.2}) {content}",
                kind_label(kind),
                hit.memory.id,
                hit.memory.confidence
            ));
        }
        Ok(ToolOutput::from(format!(
            "找到 {} 条相关记忆：\n{}",
            lines.len(),
            lines.join("\n")
        )))
    }
}

// ===== memory_forget =====

/// 对话内遗忘：只能逻辑遗忘（立即退出召回，保留行供审计）。物理删除
/// 不暴露给 agent——删除正文属于用户在 UI 的显式操作，不属于模型权限
/// （docs/13 D2：物理删除需显式传参，且审计不留正文）。
pub struct MemoryForgetTool {
    engine: Arc<MemoryEngine<CmeSqliteStore>>,
}

impl MemoryForgetTool {
    pub fn new(engine: Arc<MemoryEngine<CmeSqliteStore>>) -> Self {
        Self { engine }
    }
}

#[async_trait::async_trait]
impl AgentTool for MemoryForgetTool {
    fn name(&self) -> &str {
        "memory_forget"
    }
    fn description(&self) -> &str {
        "让一条已过时/已失效/用户不再希望自动注入的记忆立即退出召回（逻辑遗忘）。\
         需要 memory_search 先拿到记忆 id。只用于明确的失效场景：工具路径变更、\
         决策被推翻、用户说「别再提这个了」。不确定时先询问用户，不要凭猜测遗忘"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {
                    "type": "string",
                    "description": "要遗忘的记忆 id（从 memory_search 结果获取；\
                                    当前搜索结果不含 id 时无法遗忘）"
                }
            }
        })
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::External
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Low
    }
    async fn call(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let _ = ctx;
        let id = args
            .get("id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::tool("memory_forget", "id 不能为空"))?;
        let forgotten = self
            .engine
            .logically_forget(id)
            .await
            .map_err(|e| Error::tool("memory_forget", e.to_string()))?;
        if forgotten {
            Ok(ToolOutput::from(
                "已遗忘：该记忆立即退出自动召回（历史行保留供审计，可用 memory_search 确认）。\
                 如需彻底删除，请让用户在设置界面操作。"
                    .to_string(),
            ))
        } else {
            Ok(ToolOutput::from(format!(
                "未找到 id 为 {id} 的记忆，未做任何更改。请先用 memory_search 确认。"
            )))
        }
    }
}

// ===== recall_history =====

/// 跨会话原话检索工具：直接查询 `agent_threads.sqlite3` 里的历史消息投影与 FTS5 索引，
/// 回查权威 `messages` 表返回原始消息与相邻上下文。只读，不依赖 `astra-memory` CME 开关。
pub struct RecallHistoryTool {
    db_path: std::path::PathBuf,
}

impl RecallHistoryTool {
    pub fn new(db_path: std::path::PathBuf) -> Self {
        Self { db_path }
    }
}

fn format_ts_utc(ms: i64) -> String {
    if ms <= 0 {
        return "unknown".to_owned();
    }
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.format("%Y-%m-%d %H:%M UTC").to_string())
        .unwrap_or_else(|| ms.to_string())
}

#[async_trait::async_trait]
impl AgentTool for RecallHistoryTool {
    fn name(&self) -> &str {
        "recall_history"
    }
    fn description(&self) -> &str {
        "检索过去对话中的原始消息原话（支持中文、英文与代码标识符，跨会话查询并附带相邻上下文）。\
         当用户问「我之前说过什么」「上次我们讨论的 XX 方案原话」「查一下之前聊过的某个文件名/函数/报错」\
         或 memory_search 摘要不够具体需要核对原话时使用。结果来自真实消息历史，不是 AI 摘要"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "description": "检索关键词（支持中文、英文、文件名、函数名；3 个及以上字符走全文索引，1-2 个字符走最近 5000 条有限扫描）"
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "all"],
                    "description": "检索范围：project=仅当前项目作用域（默认，无项目时为纯聊天作用域）；all=跨全部项目"
                },
                "role": {
                    "type": "string",
                    "enum": ["user", "assistant"],
                    "description": "可选，仅检索用户原话（user）或助手回复（assistant）"
                },
                "since_days": {
                    "type": "integer",
                    "description": "可选，仅检索最近 N 天内的消息（>= 1）"
                },
                "until_ms": {
                    "type": "integer",
                    "description": "可选，截止时间戳（UNIX 毫秒），用于翻页或缩小短词扫描时间范围"
                },
                "limit": {
                    "type": "integer",
                    "description": "返回条数上限（1-20，默认 5）"
                },
                "context_window": {
                    "type": "integer",
                    "description": "每条命中消息前后各附带的相邻消息数（0-3，默认 1）"
                }
            }
        })
    }
    fn category(&self) -> ToolCategory {
        ToolCategory::External
    }
    fn risk(&self) -> ToolRisk {
        ToolRisk::Low
    }
    async fn call(&self, args: Value, ctx: &ToolContext) -> Result<ToolOutput> {
        let query_text = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::tool("recall_history", "query 不能为空"))?
            .to_owned();

        let scope = args
            .get("scope")
            .and_then(Value::as_str)
            .unwrap_or("project");
        let project_id = match scope {
            "all" => None,
            _ => Some(scope_key(ctx).unwrap_or_default()),
        };

        let role = match args.get("role").and_then(Value::as_str) {
            Some("user") => Some("user".to_owned()),
            Some("assistant") => Some("assistant".to_owned()),
            _ => None,
        };

        let since_ms = args
            .get("since_days")
            .and_then(Value::as_u64)
            .filter(|&d| d > 0)
            .map(|days| {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as i64)
                    .unwrap_or(0);
                now_ms.saturating_sub((days as i64).saturating_mul(86_400_000))
            });

        let until_ms = args.get("until_ms").and_then(Value::as_i64);
        let limit = limit_from(&args);
        let context_window = args
            .get("context_window")
            .and_then(Value::as_u64)
            .map(|n| (n as usize).min(3))
            .unwrap_or(1);

        let req = crate::memory::history_index::HistoryQuery {
            query: query_text,
            project_id: project_id.clone(),
            role,
            since_ms,
            until_ms,
            limit,
            context_window,
        };
        let db_path = self.db_path.clone();
        let result = tokio::task::spawn_blocking(move || {
            crate::memory::history_index::search_history(&db_path, &req)
        })
        .await
        .map_err(|e| Error::tool("recall_history", format!("检索任务执行失败: {e}")))?
        .map_err(|e| Error::tool("recall_history", e))?;

        let scope_desc = match &project_id {
            None => "全部项目".to_owned(),
            Some(p) if p.is_empty() => "纯聊天作用域".to_owned(),
            Some(p) => format!("当前项目作用域（{p}）"),
        };

        let cap_notice = if result.scan_capped {
            let cursor_hint = result
                .oldest_scanned_ts_ms
                .map(|ts| format!("（建议下一页传入 until_ms={}）", ts.saturating_sub(1)))
                .unwrap_or_default();
            format!(
                "\n[注意] 1-2 字符短词检索已触及最近 {} 条扫描上限（本次扫描 {} 条），未覆盖更早历史；如需更早记录，请传入 until_ms 缩小时间范围{}，或改用 3 个及以上字符的关键词走全文索引。",
                crate::memory::history_index::SHORT_QUERY_SCAN_CAP,
                result.scanned_count,
                cursor_hint
            )
        } else {
            String::new()
        };

        if result.hits.is_empty() {
            return Ok(ToolOutput::from(format!(
                "在{scope_desc}的历史对话中未找到相关原话。可尝试更换关键词，或将 scope 设为 \"all\" 跨项目检索。{cap_notice}"
            )));
        }

        let mut blocks = Vec::with_capacity(result.hits.len());
        for (idx, hit) in result.hits.iter().enumerate() {
            let mut lines = Vec::new();
            let proj = if hit.project_id.is_empty() {
                "无项目"
            } else {
                hit.project_id.as_str()
            };
            lines.push(format!(
                "[{}] 会话「{}」(thread={}, project={}, seq={}, time={}, ts_ms={}) [{}]:",
                idx + 1,
                hit.thread_title,
                hit.thread_id,
                proj,
                hit.seq,
                format_ts_utc(hit.created_at),
                hit.created_at,
                hit.role,
            ));
            for c in &hit.context_before {
                lines.push(format!("  [上文 seq={} {}] {}", c.seq, c.role, c.text));
            }
            lines.push(format!("  >>> 原话: {}", hit.text));
            for c in &hit.context_after {
                lines.push(format!("  [下文 seq={} {}] {}", c.seq, c.role, c.text));
            }
            blocks.push(lines.join("\n"));
        }

        Ok(ToolOutput::from(format!(
            "在{scope_desc}中找到 {} 条历史原话（按相关性/时间排序）：\n\n{}{cap_notice}",
            result.hits.len(),
            blocks.join("\n\n")
        )))
    }
}

// ===== 注册 =====

/// 记忆可用（MemoryHost 初始化成功）时注册记忆工具；memory-off 时一个都
/// 不注册——agent 不会看到无法调用的工具。
pub fn register(
    reg: agent_core::ToolRegistry,
    engine: Arc<MemoryEngine<CmeSqliteStore>>,
) -> agent_core::ToolRegistry {
    reg.register(MemoryRememberTool::new(Arc::clone(&engine)))
        .register(MemorySearchTool::new(Arc::clone(&engine)))
        .register(MemoryForgetTool::new(engine))
}

/// 注册跨会话原话检索工具（复用 `agent_threads.sqlite3`，不依赖 CME 记忆开关）。
pub fn register_history(
    reg: agent_core::ToolRegistry,
    db_path: std::path::PathBuf,
) -> agent_core::ToolRegistry {
    reg.register(RecallHistoryTool::new(db_path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::permissions::{AutoBridge, Decision};
    use tokio_util::sync::CancellationToken;

    fn test_ctx(project_root: Option<std::path::PathBuf>) -> ToolContext {
        ToolContext {
            project_root,
            bridge: Arc::new(AutoBridge(Decision::Allow)),
            cancelled: CancellationToken::new(),
            deadline: None,
            run_id: None,
            tool_call_id: None,
        }
    }

    fn test_engine() -> Arc<MemoryEngine<CmeSqliteStore>> {
        // 每次调用独立目录：并行测试共用同一 SQLite 文件会撞写锁
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("astra-mem-tool-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("cme.db");
        let key = [11u8; 32];
        Arc::new(MemoryEngine::new(CmeSqliteStore::open(&db, &key).unwrap()))
    }

    #[tokio::test]
    async fn remember_then_search_roundtrip_with_project_scope() {
        let engine = test_engine();
        let remember = MemoryRememberTool::new(Arc::clone(&engine));
        let root = std::env::temp_dir().join("astra-mem-tool-proj");
        let ctx = test_ctx(Some(root));

        let out = remember
            .call(
                json!({"content": "astra 项目的 pandoc 路径是 /opt/homebrew/bin/pandoc", "kind": "fact"}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(out.content.contains("已记住"));

        // 同项目会话可召回
        let search = MemorySearchTool::new(Arc::clone(&engine));
        let hit = search
            .call(json!({"query": "pandoc 路径"}), &ctx)
            .await
            .unwrap();
        assert!(hit.content.contains("pandoc"), "got: {}", hit.content);

        // 无项目会话只见全局：项目记忆搜不到是作用域隔离，不是丢失
        let global_ctx = test_ctx(None);
        let miss = search
            .call(json!({"query": "pandoc 路径"}), &global_ctx)
            .await
            .unwrap();
        assert!(miss.content.contains("没有相关内容"));
    }

    #[tokio::test]
    async fn remember_rejects_empty_content() {
        let engine = test_engine();
        let remember = MemoryRememberTool::new(engine);
        let err = remember
            .call(json!({"content": "   "}), &test_ctx(None))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("content 不能为空"));
    }

    #[tokio::test]
    async fn register_adds_all_memory_tools() {
        let engine = test_engine();
        let reg = register(agent_core::ToolRegistry::default(), engine);
        assert!(reg.get("memory_remember").is_some());
        assert!(reg.get("memory_search").is_some());
        assert!(reg.get("memory_forget").is_some());
    }

    /// 忘记闭环：search 返回 id → forget 逻辑遗忘 → 再搜不到；row 仍可审计。
    #[tokio::test]
    async fn forget_after_search_roundtrip() {
        let engine = test_engine();
        let remember = MemoryRememberTool::new(Arc::clone(&engine));
        let search = MemorySearchTool::new(Arc::clone(&engine));
        let forget = MemoryForgetTool::new(Arc::clone(&engine));
        let ctx = test_ctx(None);

        remember
            .call(
                json!({"content": "stale endpoint is http://old.internal", "kind": "fact"}),
                &ctx,
            )
            .await
            .unwrap();
        let out = search
            .call(json!({"query": "old.internal"}), &ctx)
            .await
            .unwrap();
        assert!(out.content.contains("id="), "search must expose ids");
        let id = out
            .content
            .split("(id=")
            .nth(1)
            .and_then(|s| s.split(',').next())
            .expect("id parseable");

        let out = forget.call(json!({"id": id}), &ctx).await.unwrap();
        assert!(out.content.contains("已遗忘"));

        let miss = search
            .call(json!({"query": "old.internal"}), &ctx)
            .await
            .unwrap();
        assert!(miss.content.contains("没有相关内容"));

        // Unknown id: informative output, no error.
        let out = forget.call(json!({"id": "mem-nope"}), &ctx).await.unwrap();
        assert!(out.content.contains("未找到"));
    }

    #[tokio::test]
    async fn forget_rejects_empty_id() {
        let engine = test_engine();
        let forget = MemoryForgetTool::new(engine);
        let err = forget
            .call(json!({"id": "   "}), &test_ctx(None))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("id 不能为空"));
    }

    #[tokio::test]
    async fn recall_history_tool_roundtrip_and_scope() {
        use agent_core::astra_store_sqlite::SqliteThreadStore;
        use agent_core::{ChatMessage, MessageContent, Role, ThreadRecord, ThreadStore};

        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("astra-hist-tool-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("agent_threads.sqlite3");

        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "s1".into(),
                title: "历史原话测试".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        store
            .append_message(
                &"s1".into(),
                ChatMessage {
                    role: Role::User,
                    content: vec![MessageContent::text("我们确定采用 FTS5 trigram 原话索引")],
                },
            )
            .await
            .unwrap();
        store.close().await;

        let reg = register_history(agent_core::ToolRegistry::default(), db.clone());
        assert!(reg.get("recall_history").is_some());

        let tool = RecallHistoryTool::new(db);
        // 无 ui_sessions 绑定时 project_id 为 ""，纯聊天上下文可直接检索并自动触发按需补齐
        let out = tool
            .call(
                json!({"query": "FTS5 trigram", "scope": "project"}),
                &test_ctx(None),
            )
            .await
            .unwrap();
        assert!(
            out.content.contains("FTS5 trigram 原话索引"),
            "got: {}",
            out.content
        );

        // 空 query 拒绝
        let err = tool
            .call(json!({"query": "  "}), &test_ctx(None))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("query 不能为空"));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
