//! Agent 记忆工具（对话内显式记忆 / 统一检索）。
//!
//! 边界（astra-memory docs/12 + Phase 2.4 统一检索入口）：
//! - `memory_recall`（默认对外统一检索入口）：单次调用同时编排 CME 结构化记忆与
//!   `agent_threads.sqlite3` 原始对话历史，按来源严格分离返回 `memories` 与 `history`；
//!   不合并底层存储，也不因摘要与原话冲突而丢弃原话。`memory-off` 时自动降级为仅查原话。
//! - `memory_remember`：显式写入，立即持久化（confidence 1.0，绕过阈值批
//!   处理），走引擎同一套去重——重复内容只强化不重复。项目绑定取
//!   `ctx.project_root`（与 ingest/recall 两侧同一作用域键：根目录名），
//!   无项目 = 全局（User 级，跨项目可见）。
//! - `memory_forget`：逻辑遗忘（`valid_until = now`，保留行供审计），需先通过
//!   `memory_recall` 获取 `memory_id`。
//! - `memory_search` / `recall_history`：保留为内部底层检索实现，默认不暴露给普通 Agent。
//!
//! 自动采集（用户输入 / 工具结果 / Run 结束压缩）不经过这些工具——它们
//! 只是让 agent 在对话里能主动「记住这个」「查一下之前」和「忘掉过时记忆」。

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
         需要 memory_recall 先拿到记忆 memory_id。只用于明确的失效场景：工具路径变更、\
         决策被推翻、用户说「别再提这个了」。不确定时先询问用户，不要凭猜测遗忘"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {
                    "type": "string",
                    "description": "要遗忘的记忆 id（从 memory_recall 结果的 memories[].memory_id 获取；\
                                    当前检索结果不含 memory_id 时无法遗忘）"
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
                "已遗忘：该记忆立即退出自动召回（历史行保留供审计，可用 memory_recall 确认）。\
                 如需彻底删除，请让用户在设置界面操作。"
                    .to_string(),
            ))
        } else {
            Ok(ToolOutput::from(format!(
                "未找到 id 为 {id} 的记忆，未做任何更改。请先用 memory_recall 确认。"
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

// ===== memory_recall（统一记忆检索入口） =====

/// Agent 默认唯一的记忆检索入口：统一编排 CME 结构化记忆与 `agent_threads.sqlite3`
/// 原始对话历史，不合并底层存储，输出严格区分 `memories`（`source="memory"`）与
/// `history`（`source="history"`），且永不因摘要与原话冲突而丢弃原话。
pub struct MemoryRecallTool {
    engine: Option<Arc<MemoryEngine<CmeSqliteStore>>>,
    history_db: std::path::PathBuf,
}

impl MemoryRecallTool {
    pub fn new(
        engine: Option<Arc<MemoryEngine<CmeSqliteStore>>>,
        history_db: std::path::PathBuf,
    ) -> Self {
        Self { engine, history_db }
    }
}

fn memory_status_label(memory: &astra_memory::cme::model::Memory, now_ms: i64) -> &'static str {
    if memory.superseded_by.is_some() {
        "superseded"
    } else if memory.valid_until.is_some_and(|t| t <= now_ms) {
        "expired"
    } else {
        "active"
    }
}

#[async_trait::async_trait]
impl AgentTool for MemoryRecallTool {
    fn name(&self) -> &str {
        "memory_recall"
    }
    fn description(&self) -> &str {
        "统一记忆检索入口：同时查询结构化长期记忆（CME：事实、偏好、决策、经验）与原始对话历史（原话与相邻上下文），\
         按来源严格分离返回 memories（source=\"memory\"）与 history（source=\"history\"）。\
         当用户提到「上次/之前/我们之前决定的/我之前说过什么」或需要查证历史讨论细节时使用。\
         注意：memories 是提炼认知，不能当成用户原话；history 是带 message_id 与时间戳的原始记录，两者冲突时都会完整保留。\
         证据不足时可传 sources=\"history\"、role、since_days、until_ms、context_window 或 scope=\"all\" 深入查证原话。\
         memories[].memory_id 可直接传给 memory_forget 让过时记忆退出召回"
    }
    fn parameters_schema(&self) -> Value {
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "description": "检索关键词。建议包含具体实体词（项目名、文件名、工具名、概念词）；\
                                    原始历史检索中 3 个及以上字符走全文索引，1-2 个字符走最近 5000 条有限扫描"
                },
                "scope": {
                    "type": "string",
                    "enum": ["project", "all"],
                    "description": "检索范围：project=当前项目作用域（默认，无项目时为纯聊天/全局作用域）；\
                                    all=原始历史跨全部项目检索（结构化记忆仍遵守全局+当前项目隔离）"
                },
                "sources": {
                    "type": "string",
                    "enum": ["all", "memory", "history"],
                    "description": "检索来源：all=同时查结构化记忆与原始历史（默认）；\
                                    memory=仅查结构化记忆；history=仅深入检索原始对话消息"
                },
                "role": {
                    "type": "string",
                    "enum": ["user", "assistant"],
                    "description": "可选（仅作用于 history）：按消息发送者过滤用户原话（user）或助手回复（assistant）"
                },
                "since_days": {
                    "type": "integer",
                    "description": "可选（仅作用于 history）：仅检索最近 N 天内的原始消息（>= 1）"
                },
                "until_ms": {
                    "type": "integer",
                    "description": "可选（仅作用于 history）：截止时间戳（UNIX 毫秒），用于翻页或缩小短词扫描范围"
                },
                "limit": {
                    "type": "integer",
                    "description": "每个来源的返回条数上限（1-20，默认 5）"
                },
                "context_window": {
                    "type": "integer",
                    "description": "可选（仅作用于 history）：每条命中原话前后各附带的相邻消息数（0-3，默认 1）"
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
            .ok_or_else(|| Error::tool("memory_recall", "query 不能为空"))?
            .to_owned();

        let scope = match args.get("scope").and_then(Value::as_str) {
            Some("all") => "all",
            _ => "project",
        };
        let sources = match args.get("sources").and_then(Value::as_str) {
            Some("memory") => "memory",
            Some("history") => "history",
            _ => "all",
        };
        let want_memory = matches!(sources, "all" | "memory");
        let want_history = matches!(sources, "all" | "history");

        let limit = limit_from(&args);
        let project_scope = scope_key(ctx);
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);

        let mut warnings: Vec<String> = Vec::new();
        let memory_available = self.engine.is_some();

        // 1. 结构化记忆（CME）检索：与原始历史独立查询，互不吞没
        let mut memories_json: Vec<Value> = Vec::new();
        let mut memory_err: Option<String> = None;
        if want_memory {
            match &self.engine {
                Some(engine) => match engine
                    .recall_in_scope(project_scope.as_deref(), &query_text, limit)
                    .await
                {
                    Ok(hits) => {
                        for hit in hits {
                            let m = hit.memory;
                            memories_json.push(json!({
                                "source": "memory",
                                "memory_id": m.id,
                                "kind": kind_label(m.kind),
                                "status": memory_status_label(&m, now_ms),
                                "content": m.content,
                                "confidence": (m.confidence * 100.0).round() / 100.0,
                                "project_id": m.project_id,
                                "source_message_ids": m.source_message_ids,
                                "created_at": m.created_at,
                                "updated_at": m.updated_at,
                            }));
                        }
                    }
                    Err(e) => {
                        let msg = format!("结构化记忆检索失败（已降级为空）: {e}");
                        warnings.push(msg.clone());
                        memory_err = Some(msg);
                    }
                },
                None => {
                    warnings.push(
                        "结构化记忆当前未启用（memory-off），本次仅返回原始对话历史。".to_owned(),
                    );
                }
            }
        }

        // 2. 原始对话历史检索（agent_threads.sqlite3 / FTS5）
        let mut history_json: Vec<Value> = Vec::new();
        let mut scan_capped = false;
        let mut scanned_count = 0usize;
        let mut oldest_scanned_ts_ms: Option<i64> = None;
        let mut history_err: Option<String> = None;

        let history_project_id = match scope {
            "all" => None,
            _ => Some(project_scope.clone().unwrap_or_default()),
        };

        if want_history {
            let role = match args.get("role").and_then(Value::as_str) {
                Some("user") => Some("user".to_owned()),
                Some("assistant") => Some("assistant".to_owned()),
                _ => None,
            };
            let since_ms = args
                .get("since_days")
                .and_then(Value::as_u64)
                .filter(|&d| d > 0)
                .map(|days| now_ms.saturating_sub((days as i64).saturating_mul(86_400_000)));
            let until_ms = args.get("until_ms").and_then(Value::as_i64);
            let context_window = args
                .get("context_window")
                .and_then(Value::as_u64)
                .map(|n| (n as usize).min(3))
                .unwrap_or(1);

            let req = crate::memory::history_index::HistoryQuery {
                query: query_text.clone(),
                project_id: history_project_id.clone(),
                role,
                since_ms,
                until_ms,
                limit,
                context_window,
            };
            let db_path = self.history_db.clone();
            let search_res = tokio::task::spawn_blocking(move || {
                crate::memory::history_index::search_history(&db_path, &req)
            })
            .await
            .map_err(|e| format!("原始历史检索任务失败: {e}"))
            .and_then(|r| r);

            match search_res {
                Ok(res) => {
                    scan_capped = res.scan_capped;
                    scanned_count = res.scanned_count;
                    oldest_scanned_ts_ms = res.oldest_scanned_ts_ms;
                    if res.scan_capped {
                        let cursor_hint = res
                            .oldest_scanned_ts_ms
                            .map(|ts| format!("，下一页可传 until_ms={}", ts.saturating_sub(1)))
                            .unwrap_or_default();
                        warnings.push(format!(
                            "1-2 字符短词检索已触及最近 {} 条扫描上限（本次扫描 {} 条）{}，或改用 3+ 字符关键词走全文索引。",
                            crate::memory::history_index::SHORT_QUERY_SCAN_CAP,
                            res.scanned_count,
                            cursor_hint
                        ));
                    }
                    for hit in res.hits {
                        let ctx_before: Vec<Value> = hit
                            .context_before
                            .into_iter()
                            .map(|c| {
                                json!({
                                    "message_id": c.message_id,
                                    "seq": c.seq,
                                    "role": c.role,
                                    "timestamp": format_ts_utc(c.created_at),
                                    "ts_ms": c.created_at,
                                    "content": c.text,
                                })
                            })
                            .collect();
                        let ctx_after: Vec<Value> = hit
                            .context_after
                            .into_iter()
                            .map(|c| {
                                json!({
                                    "message_id": c.message_id,
                                    "seq": c.seq,
                                    "role": c.role,
                                    "timestamp": format_ts_utc(c.created_at),
                                    "ts_ms": c.created_at,
                                    "content": c.text,
                                })
                            })
                            .collect();
                        history_json.push(json!({
                            "source": "history",
                            "message_id": hit.message_id,
                            "thread_id": hit.thread_id,
                            "thread_title": hit.thread_title,
                            "project_id": hit.project_id,
                            "seq": hit.seq,
                            "role": hit.role,
                            "timestamp": format_ts_utc(hit.created_at),
                            "ts_ms": hit.created_at,
                            "content": hit.text,
                            "context_before": ctx_before,
                            "context_after": ctx_after,
                        }));
                    }
                }
                Err(e) => {
                    let msg = format!("原始历史检索失败: {e}");
                    warnings.push(msg.clone());
                    history_err = Some(msg);
                }
            }
        }

        // 仅当显式只查某一个来源且该来源报错时才向上报错；双源查询时保留另一侧结果。
        if sources == "history" {
            if let Some(err) = history_err {
                return Err(Error::tool("memory_recall", err));
            }
        } else if sources == "memory" {
            if let Some(err) = memory_err {
                return Err(Error::tool("memory_recall", err));
            }
        }

        let memory_scope_desc = match &project_scope {
            Some(p) => format!("global + project({p})"),
            None => "global".to_owned(),
        };
        let history_scope_desc = match &history_project_id {
            None => "all_projects".to_owned(),
            Some(p) if p.is_empty() => "chat_only".to_owned(),
            Some(p) => format!("project({p})"),
        };

        let payload = json!({
            "query": query_text,
            "scope": scope,
            "sources_requested": sources,
            "memories": memories_json,
            "history": history_json,
            "meta": {
                "memory_available": memory_available,
                "memory_count": memories_json.len(),
                "history_count": history_json.len(),
                "memory_scope": memory_scope_desc,
                "history_scope": history_scope_desc,
                "scan_capped": scan_capped,
                "scanned_count": scanned_count,
                "oldest_scanned_ts_ms": oldest_scanned_ts_ms,
                "warnings": warnings,
            }
        });

        let formatted =
            serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
        Ok(ToolOutput::from(formatted))
    }
}

// ===== 注册 =====

/// 注册面向普通 Agent 的写入/遗忘记忆工具（`memory_remember` / `memory_forget`）。
/// 不注册底层 `memory_search`：检索统一由 `memory_recall` 承载。
pub fn register_write_tools(
    reg: agent_core::ToolRegistry,
    engine: Arc<MemoryEngine<CmeSqliteStore>>,
) -> agent_core::ToolRegistry {
    reg.register(MemoryRememberTool::new(Arc::clone(&engine)))
        .register(MemoryForgetTool::new(engine))
}

/// 注册面向普通 Agent 的统一记忆检索入口（`memory_recall`）。
/// `engine` 为 `None`（`memory-off`）时仍可注册并自动降级为仅查原始对话历史。
pub fn register_unified_recall(
    reg: agent_core::ToolRegistry,
    engine: Option<Arc<MemoryEngine<CmeSqliteStore>>>,
    history_db: std::path::PathBuf,
) -> agent_core::ToolRegistry {
    reg.register(MemoryRecallTool::new(engine, history_db))
}

/// 内部/高级工作流保留：注册全部 CME 底层工具（含 `memory_search`）。
/// 普通 Agent 默认不调用此函数。
#[allow(dead_code)]
pub fn register(
    reg: agent_core::ToolRegistry,
    engine: Arc<MemoryEngine<CmeSqliteStore>>,
) -> agent_core::ToolRegistry {
    reg.register(MemoryRememberTool::new(Arc::clone(&engine)))
        .register(MemorySearchTool::new(Arc::clone(&engine)))
        .register(MemoryForgetTool::new(engine))
}

/// 内部/高级工作流保留：单独注册原始历史检索工具（`recall_history`）。
/// 普通 Agent 默认不调用此函数。
#[allow(dead_code)]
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

    async fn setup_history_db(
        label: &str,
        messages: &[(agent_core::Role, &str)],
    ) -> (std::path::PathBuf, std::path::PathBuf) {
        use agent_core::astra_store_sqlite::SqliteThreadStore;
        use agent_core::{ChatMessage, MessageContent, ThreadRecord, ThreadStore};

        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "astra-recall-unified-{label}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("agent_threads.sqlite3");

        let store = SqliteThreadStore::open(&db).await.unwrap();
        store
            .create(ThreadRecord {
                id: "s-recall".into(),
                title: "统一检索测试会话".into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
        for (role, text) in messages {
            store
                .append_message(
                    &"s-recall".into(),
                    ChatMessage {
                        role: *role,
                        content: vec![MessageContent::text(*text)],
                    },
                )
                .await
                .unwrap();
        }
        store.close().await;
        (dir, db)
    }

    #[tokio::test]
    async fn memory_recall_returns_separated_memories_and_history_with_ids_and_timestamps() {
        use agent_core::Role;

        let engine = test_engine();
        let remember = MemoryRememberTool::new(Arc::clone(&engine));
        let ctx = test_ctx(None);
        remember
            .call(
                json!({
                    "content": "记忆演进由 AI 自主判断，不再走硬编码规则",
                    "kind": "decision"
                }),
                &ctx,
            )
            .await
            .unwrap();

        let (dir, db) = setup_history_db(
            "both",
            &[
                (
                    Role::User,
                    "关于记忆演进，我决定由 AI 自主判断，不要写死规则",
                ),
                (
                    Role::Assistant,
                    "明白，已确认记忆演进改为模型自主判断并保留原话核查。",
                ),
            ],
        )
        .await;

        let tool = MemoryRecallTool::new(Some(Arc::clone(&engine)), db);
        let out = tool.call(json!({"query": "记忆演进"}), &ctx).await.unwrap();
        let parsed: Value = serde_json::from_str(&out.content).expect("valid JSON output");

        let memories = parsed["memories"].as_array().unwrap();
        let history = parsed["history"].as_array().unwrap();
        assert_eq!(memories.len(), 1, "expected 1 structured memory: {parsed}");
        assert_eq!(memories[0]["source"], "memory");
        assert_eq!(memories[0]["kind"], "decision");
        assert_eq!(memories[0]["status"], "active");
        assert!(
            memories[0]["memory_id"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "memory_id must be present"
        );

        assert!(!history.is_empty(), "expected raw history hits: {parsed}");
        assert_eq!(history[0]["source"], "history");
        assert!(
            history[0]["message_id"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "message_id must be preserved"
        );
        assert!(
            history[0]["timestamp"]
                .as_str()
                .is_some_and(|s| !s.is_empty()),
            "timestamp must be preserved"
        );
        assert!(history[0]["ts_ms"].as_i64().is_some());
        assert_eq!(parsed["meta"]["memory_available"], true);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_recall_preserves_raw_history_when_conflicting_with_structured_memory() {
        use agent_core::Role;

        let engine = test_engine();
        let remember = MemoryRememberTool::new(Arc::clone(&engine));
        let ctx = test_ctx(None);
        // 结构化记忆记录了与原话冲突的内容
        remember
            .call(
                json!({
                    "content": "项目计划优先开发 Computer Use 自动化能力",
                    "kind": "decision"
                }),
                &ctx,
            )
            .await
            .unwrap();

        let (dir, db) = setup_history_db(
            "conflict",
            &[(
                Role::User,
                "我们决定暂缓 Computer Use，优先完善图片和视频在聊天记录中的展示",
            )],
        )
        .await;

        let tool = MemoryRecallTool::new(Some(engine), db);
        let out = tool
            .call(json!({"query": "Computer Use"}), &ctx)
            .await
            .unwrap();
        let parsed: Value = serde_json::from_str(&out.content).unwrap();

        let memories = parsed["memories"].as_array().unwrap();
        let history = parsed["history"].as_array().unwrap();
        assert_eq!(memories.len(), 1);
        assert_eq!(history.len(), 1);
        assert!(memories[0]["content"]
            .as_str()
            .unwrap()
            .contains("优先开发 Computer Use"));
        assert!(history[0]["content"]
            .as_str()
            .unwrap()
            .contains("暂缓 Computer Use"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_recall_supports_history_drilldown_and_role_filter() {
        use agent_core::Role;

        let engine = test_engine();
        let (dir, db) = setup_history_db(
            "drilldown",
            &[
                (Role::User, "为什么当时选了 SQLite FTS5 trigram 方案？"),
                (
                    Role::Assistant,
                    "因为 SQLite FTS5 trigram 零外部依赖且天然支持中文子串检索。",
                ),
            ],
        )
        .await;

        let tool = MemoryRecallTool::new(Some(engine), db);
        let out = tool
            .call(
                json!({
                    "query": "trigram",
                    "sources": "history",
                    "role": "user",
                    "context_window": 1
                }),
                &test_ctx(None),
            )
            .await
            .unwrap();
        let parsed: Value = serde_json::from_str(&out.content).unwrap();

        assert_eq!(parsed["memories"].as_array().unwrap().len(), 0);
        let history = parsed["history"].as_array().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0]["role"], "user");
        assert_eq!(history[0]["context_after"].as_array().unwrap().len(), 1);
        assert_eq!(history[0]["context_after"][0]["role"], "assistant");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn memory_recall_degrades_gracefully_when_memory_off() {
        use agent_core::Role;

        let (dir, db) = setup_history_db(
            "mem-off",
            &[(Role::User, "纯聊天模式下也要能查到这段历史原话")],
        )
        .await;

        let tool = MemoryRecallTool::new(None, db);
        let out = tool
            .call(json!({"query": "历史原话"}), &test_ctx(None))
            .await
            .unwrap();
        let parsed: Value = serde_json::from_str(&out.content).unwrap();

        assert_eq!(parsed["meta"]["memory_available"], false);
        assert!(parsed["memories"].as_array().unwrap().is_empty());
        assert_eq!(parsed["history"].as_array().unwrap().len(), 1);
        assert!(!parsed["meta"]["warnings"].as_array().unwrap().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn default_agent_registration_exposes_memory_recall_without_legacy_search_tools() {
        let engine = test_engine();
        let reg = register_write_tools(agent_core::ToolRegistry::default(), Arc::clone(&engine));
        let reg = register_unified_recall(
            reg,
            Some(engine),
            std::env::temp_dir().join("unused-history.sqlite3"),
        );

        assert!(reg.get("memory_recall").is_some());
        assert!(reg.get("memory_remember").is_some());
        assert!(reg.get("memory_forget").is_some());
        // 底层工具保留实现，但默认不暴露给普通 Agent
        assert!(reg.get("memory_search").is_none());
        assert!(reg.get("recall_history").is_none());

        let policy = crate::agent::registry::host_tool_policy();
        assert!(policy
            .allowed_readonly
            .iter()
            .any(|name| name == "memory_recall"));
    }
}
