//! 宿主侧记忆集成（astra-memory CME → Astra 桌面）。
//!
//! 分层（astra-memory docs/12 + docs/02 铁律）：
//! - `MemoryHost` 拥有 cme `MemoryEngine`：加密 SQLite 存储
//!   （app_data_dir/memory-cme.sqlite，主密钥在 memory.key，缺失时用两个
//!   UUIDv4 生成 32 字节后落盘）。旧版 memory.sqlite（legacy 引擎 schema）
//!   在 init 时删除——CME 与 legacy 表结构不兼容，历史数据已确认废弃。
//! - `CmeMemoryProvider` 适配 agent-core 冻结的 `MemoryProvider`，经
//!   `ThreadConfig.memory` 注入每个 Run —— core 侧自动做 recall 注入
//!   （REMEMBERED CONTEXT，见 astra-core run.rs）。
//! - 对话采集是宿主能力：Run 结束后把用户输入 ingest 进 CME 待处理队列
//!   （agent.rs），达到阈值后由 `process_pending` 压缩并提炼长期记忆。
//!   提炼是确定性规则（RuleExtractor），无模型依赖；judge / embedding /
//!   proposer 等 legacy 管线已随 legacy 引擎退役。

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use astra_memory::cme::compactor::{AgentSummary, AgentSummaryClient, ConversationMessage};
use astra_memory::cme::consolidate::SupersedeReviewer;
use astra_memory::cme::engine::{MemoryEngine, RememberRequest};
use astra_memory::cme::extract::{AgentExtractionClient, AgentMemoryCandidate};
use astra_memory::cme::model::{MemoryKind, SessionSummary};
use astra_memory::cme::store::MemoryError;
use astra_memory::cme::store_sqlite::CmeSqliteStore;
use astra_memory_provider::CmeMemoryProvider;
use tauri::AppHandle;

const KEY_FILE: &str = "memory.key";
/// CME 独立的库文件：与 legacy 的 memory.sqlite schema 不兼容。
const DB_FILE: &str = "memory-cme.sqlite";
/// legacy 库文件（旧引擎数据，确认废弃，init 时删除）。
const LEGACY_DB_FILE: &str = "memory.sqlite";
/// 管理接口单次返回的条数上限
const DEFAULT_SEARCH_LIMIT: usize = 50;

pub struct MemoryHost {
    engine: Arc<MemoryEngine<CmeSqliteStore>>,
    /// Phase 2.3 原子演进事务句柄（与 engine 共享同一加密 SQLite WAL 库，不引入第二套库）。
    evolution_store: Arc<crate::memory::evolution::EvolutionTxStore>,
    provider: Arc<CmeMemoryProvider<CmeSqliteStore>>,
    db_path: PathBuf,
    /// 语义确认通道（docs/13 W2）：Some = 宿主 agent LLM 逐条裁决待确认
    /// 的 supersedes 意图；None = 意图留在队列里，永不自动建链（保守）。
    supersede_reviewer: Option<std::sync::Arc<dyn SupersedeReviewer>>,
    /// Phase 2.1 三层记忆协调的第二层 LLM 语义裁决器（复用现有 Agent 模型通道）。
    reconciliation_judge: Option<std::sync::Arc<dyn crate::memory::reconcile::ReconciliationJudge>>,
}

/// 记忆引擎初始化选项（lib.rs setup 按 settings.json 组装）。
#[derive(Default)]
pub struct MemoryInitOptions {
    /// 摘要路径开关的实体：Some = 宿主 agent LLM 做会话总结（客户端失败
    /// 或输出不可用时自动降级回规则合并）；None = 纯规则（默认）。
    /// client 的构造需要 AppHandle，由调用方完成，本模块不依赖 tauri 状态。
    pub agent_summary_client: Option<Box<dyn AgentSummaryClient>>,
    /// 提炼路径开关的实体（docs/13 W1）：Some = 宿主 agent LLM 产出结构化
    /// 记忆候选（逐条校验 + 降级回规则提炼）；None = 纯规则（默认）。
    pub agent_extraction_client: Option<Box<dyn AgentExtractionClient>>,
    /// 语义确认通道的实体（docs/13 W2）：Some = 宿主 agent LLM 裁决待确认
    /// 的 supersedes 意图（确认才建链，拒绝/失败都保守并存）；None = 不裁决。
    pub supersede_reviewer: Option<Box<dyn SupersedeReviewer>>,
    /// Phase 2.1 三层记忆协调的 LLM 语义裁决器；None = 走保守规则降级。
    pub reconciliation_judge: Option<Box<dyn crate::memory::reconcile::ReconciliationJudge>>,
}

impl MemoryHost {
    /// 打开（或首次创建）加密存储并装配引擎。任何失败都由调用方降级为
    /// memory-off（agent 照常运行，只是没有 recall 注入）。
    pub fn init(dir: &Path, options: MemoryInitOptions) -> Result<Self, String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("create memory dir: {e}"))?;
        // 旧引擎的库文件直接删除（用户确认历史数据废弃）；失败不阻断。
        match std::fs::remove_file(dir.join(LEGACY_DB_FILE)) {
            Ok(()) => eprintln!("[memory] removed legacy memory.sqlite (deprecated schema)"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("[memory] could not remove legacy memory.sqlite: {e}"),
        }
        let key = load_or_create_key(&dir.join(KEY_FILE))?;
        let db_path = dir.join(DB_FILE);
        let store =
            CmeSqliteStore::open(&db_path, &key).map_err(|e| format!("open memory store: {e}"))?;
        let evolution_store = Arc::new(
            crate::memory::evolution::EvolutionTxStore::open(&db_path, &key)
                .map_err(|e| format!("open memory evolution tx store: {e}"))?,
        );
        let engine = MemoryEngine::new(store);
        let engine = match options.agent_summary_client {
            Some(client) => {
                eprintln!("[memory] agent summary enabled");
                engine.with_agent_summary(client)
            }
            None => engine,
        };
        let engine = match options.agent_extraction_client {
            Some(client) => {
                eprintln!("[memory] agent extraction enabled");
                engine.with_extractor(Box::new(astra_memory::cme::extract::AgentExtractor::new(
                    client,
                )))
            }
            None => engine,
        };
        let supersede_reviewer = options
            .supersede_reviewer
            .map(|r| std::sync::Arc::from(r) as std::sync::Arc<dyn SupersedeReviewer>);
        if supersede_reviewer.is_some() {
            eprintln!("[memory] agent supersede reviewer enabled");
        }
        let reconciliation_judge = options.reconciliation_judge.map(|j| {
            std::sync::Arc::from(j)
                as std::sync::Arc<dyn crate::memory::reconcile::ReconciliationJudge>
        });
        if reconciliation_judge.is_some() {
            eprintln!("[memory] agent reconciliation judge enabled");
        }
        let engine = Arc::new(engine);
        let provider = Arc::new(CmeMemoryProvider::new(Arc::clone(&engine)));
        Ok(Self {
            engine,
            evolution_store,
            provider,
            db_path,
            supersede_reviewer,
            reconciliation_judge,
        })
    }

    /// 对话采集入口（宿主 ingest 用；agent 模型永不接触）。
    pub(crate) fn engine(&self) -> &Arc<MemoryEngine<CmeSqliteStore>> {
        &self.engine
    }

    /// agent-core `MemoryProvider` 适配器（注入 ThreadConfig.memory 用）。
    pub fn provider(&self) -> Arc<CmeMemoryProvider<CmeSqliteStore>> {
        Arc::clone(&self.provider)
    }

    /// 语义确认通道（Run 收尾的 resolve 用）；None = 不裁决，意图留队。
    pub(crate) fn supersede_reviewer(&self) -> Option<std::sync::Arc<dyn SupersedeReviewer>> {
        self.supersede_reviewer.clone()
    }

    /// Phase 2.1 三层记忆协调的 LLM 语义裁决器；None = 保守降级。
    pub(crate) fn reconciliation_judge(
        &self,
    ) -> Option<std::sync::Arc<dyn crate::memory::reconcile::ReconciliationJudge>> {
        self.reconciliation_judge.clone()
    }

    /// Phase 2.3 原子演进事务句柄（与 engine 共享同一加密 CME SQLite 库）。
    pub(crate) fn evolution_store(&self) -> Arc<crate::memory::evolution::EvolutionTxStore> {
        Arc::clone(&self.evolution_store)
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }
}

/// 密钥包装格式魔数：`ASTRA-WRAP1\n` + 信封 JSON（P0-3 起 memory.key
/// 不再裸字节落盘，改用 machine KEK 包装）。
const WRAP_MAGIC: &str = "ASTRA-WRAP1\n";

/// 32 字节主密钥：存在则读，不存在则生成并落盘（0600）。
/// P0-3 起落盘为 KEK 包装格式；读到旧版裸字节时返回原密钥并 best-effort
/// 升级重写为包装格式；<32 字节的异常文件仍拒绝静默轮换（已有数据会不可读）。
fn load_or_create_key(path: &Path) -> Result<Vec<u8>, String> {
    // KEK 与 secrets.json 共用同一份 `~/.astra/.astra-kek`：进程内缓存是全局的，
    // 两个目录各放一份会导致两个调用方拿到同一把内存 KEK、却写出两份互相
    // 覆盖不了的主密钥（重启后另一份解不开）。
    let kek = crate::app::secret::machine_kek(&crate::app::accounts::astra_home())?;
    load_or_create_key_with_kek(path, &kek)
}

/// 指定 KEK 的版本（单测用，避免触碰真实 keychain）。
fn load_or_create_key_with_kek(path: &Path, kek: &[u8; 32]) -> Result<Vec<u8>, String> {
    if let Ok(bytes) = std::fs::read(path) {
        // 新格式：WRAP_MAGIC + 信封 JSON
        if bytes.starts_with(WRAP_MAGIC.as_bytes()) {
            let envelope = std::str::from_utf8(&bytes[WRAP_MAGIC.len()..])
                .map_err(|e| format!("{} is not valid UTF-8: {}", path.display(), e))?;
            let plain = crate::app::secret::decrypt_envelope(kek, envelope)
                .ok_or_else(|| format!("{}: unwrap failed (KEK changed?)", path.display()))?;
            if plain.len() != 32 {
                return Err(format!(
                    "{}: unwrapped key has {} bytes, expected 32",
                    path.display(),
                    plain.len()
                ));
            }
            return Ok(plain);
        }
        if bytes.len() >= 32 {
            // legacy 裸密钥：返回原值；恰为 32 字节时 best-effort 升级为包装格式
            if bytes.len() == 32 {
                let key: [u8; 32] = bytes.clone().try_into().unwrap();
                match store_wrapped_key(path, &key, kek) {
                    Ok(()) => {
                        eprintln!("[memory] upgraded {} to KEK-wrapped format", path.display())
                    }
                    Err(e) => eprintln!(
                        "[memory] could not wrap {}: {} (keeping legacy raw format)",
                        path.display(),
                        e
                    ),
                }
            }
            return Ok(bytes);
        }
        return Err(format!(
            "{} exists but is shorter than 32 bytes; refusing to silently rotate the key (existing data would be unreadable)",
            path.display()
        ));
    }
    // 两个 UUIDv4 = 32 字节随机（uuid crate 无 getrandom 特性也能用），
    // 生成后直接写包装格式
    let mut key = [0u8; 32];
    key[..16].copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..]);
    key[16..].copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..]);
    store_wrapped_key(path, &key, kek)?;
    Ok(key.to_vec())
}

fn store_wrapped_key(path: &Path, key: &[u8; 32], kek: &[u8; 32]) -> Result<(), String> {
    let envelope = crate::app::secret::encrypt_to_envelope(kek, key)?;
    std::fs::write(path, format!("{}{}", WRAP_MAGIC, envelope))
        .map_err(|e| format!("write {KEY_FILE}: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

// ===== agent 摘要客户端（summary_mode = agent 时由引擎回调） =====

/// 单条消息在摘要 prompt 中的截断上限；与采集截断（agent.rs 2000 chars）
/// 同量级，防止长工具输出撑爆 prompt。
const SUMMARY_MSG_TRUNCATE: usize = 2000;
/// 单批送入模型的最大消息数。
const SUMMARY_MAX_MESSAGES: usize = 50;
/// 模型返回摘要的最大长度（超出截断，保护存储）。
const SUMMARY_OUTPUT_TRUNCATE: usize = 8000;

/// astra-memory `AgentSummaryClient` 的宿主实现：用 config.toml 的
/// `[model].summary`（或第一个可用 provider）直接调 OpenAI 兼容
/// /chat/completions（无工具循环）。任何
/// 失败（无可用 provider / HTTP 错误 / 解析失败 / 空摘要）都返回 Err，
/// 由引擎侧降级回规则合并 —— 摘要模型故障永不阻断记忆管线。
/// failure or unusable output (empty summary text). Fallbacks are counted
/// for observability.
pub struct HostAgentSummaryClient {
    app: AppHandle,
    /// `[model].summary` 原文（`<provider>/<model>`）；None = 自动选第一个可用 provider
    model_ref: Option<String>,
    http: reqwest::Client,
}

impl HostAgentSummaryClient {
    pub fn new(app: AppHandle, model_ref: Option<String>) -> Self {
        Self {
            app,
            model_ref,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap_or_default(),
        }
    }

    /// 选模型来源：显式配置的 `<provider>/<model>` 优先（不可用则报错，不静默换），
    /// 否则取第一个配置齐全（base_url + api_key + active_model）的。
    fn pick_provider(&self) -> Result<(String, String, String), String> {
        pick_provider_for(&self.app, self.model_ref.as_deref())
    }
}

/// 选模型来源（记忆 agent 通道共用：摘要 / 提炼 / 语义确认）：
/// - `model_ref = "<provider>/<model>"`：用该 provider + 显式模型（缺 model 部分则取 active_model）；
/// - `model_ref = None`：第一个配置齐全（base_url + api_key + active_model）的 provider。
fn pick_provider_for(
    app: &AppHandle,
    model_ref: Option<&str>,
) -> Result<(String, String, String), String> {
    let providers = crate::providers::list_providers(app.clone())?;
    if let Some(raw) = model_ref {
        let (pid, explicit_model) = match raw.split_once('/') {
            Some((pid, model)) => (pid, Some(model.trim()).filter(|m| !m.is_empty())),
            None => (raw, None),
        };
        let p = providers
            .iter()
            .find(|p| p.id == pid)
            .ok_or_else(|| format!("记忆摘要模型引用的 provider '{pid}' 不存在"))?;
        let model = explicit_model
            .map(str::to_string)
            .or_else(|| p.active_model.clone())
            .filter(|m| !m.trim().is_empty())
            .ok_or_else(|| format!("provider '{pid}' 没有可用模型"))?;
        return Ok((p.base_url.clone(), p.api_key.clone(), model));
    }
    providers
        .iter()
        .filter_map(|p| {
            let model = p.active_model.as_deref()?.trim();
            if model.is_empty() || p.base_url.trim().is_empty() || p.api_key.is_empty() {
                return None;
            }
            Some((p.base_url.clone(), p.api_key.clone(), model.to_string()))
        })
        .next()
        .ok_or_else(|| {
            "没有可用的模型来源（需要在 Providers 页配置 base_url、api_key 和活动模型）".to_string()
        })
}

/// OpenAI 兼容 /chat/completions（无工具循环），返回首条回复文本。任何
/// 失败（HTTP 错误 / 非 JSON / 缺字段）都返回 Err，由引擎侧降级。
async fn chat_completion(
    http: &reqwest::Client,
    base_url: &str,
    api_key: &str,
    model: &str,
    system: &str,
    user: &str,
) -> Result<String, MemoryError> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let resp = http
        .post(&url)
        .bearer_auth(api_key)
        .json(&serde_json::json!({
            "model": model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user}
            ],
            "temperature": 0
        }))
        .send()
        .await
        .map_err(|e| MemoryError::Storage(format!("memory agent request failed: {e}")))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(MemoryError::Storage(format!(
            "memory agent HTTP {status}: {}",
            body.chars().take(300).collect::<String>()
        )));
    }
    let payload: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| MemoryError::Storage(format!("memory agent response not json: {e}")))?;
    payload["choices"][0]["message"]["content"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            MemoryError::Storage("memory agent response missing choices[0].message.content".into())
        })
}

/// 容忍模型包一层 ```json 代码块（与摘要客户端原有剥离逻辑一致）。
fn strip_json_fence(text: &str) -> &str {
    let trimmed = text.trim();
    trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed)
        .trim()
        .strip_suffix("```")
        .unwrap_or(trimmed)
        .trim()
}

#[async_trait::async_trait]
impl AgentSummaryClient for HostAgentSummaryClient {
    async fn summarize(
        &self,
        previous: Option<&SessionSummary>,
        new_messages: &[ConversationMessage],
    ) -> Result<AgentSummary, MemoryError> {
        let (base_url, api_key, model) = self.pick_provider().map_err(MemoryError::Storage)?;

        // 组装 prompt：已有摘要 + 新增消息，要求全量 JSON 状态。
        let mut conversation = String::new();
        for msg in new_messages.iter().take(SUMMARY_MAX_MESSAGES) {
            let role = match msg.role {
                astra_memory::cme::compactor::MessageRole::User => "用户",
                astra_memory::cme::compactor::MessageRole::Assistant => "助手",
                astra_memory::cme::compactor::MessageRole::Tool => "工具",
            };
            let content: String = msg.content.chars().take(SUMMARY_MSG_TRUNCATE).collect();
            conversation.push_str(&format!("[{role}] {content}\n"));
        }
        let previous_json = match previous {
            Some(p) => serde_json::to_string(p)
                .map_err(|e| MemoryError::Storage(format!("serialize previous summary: {e}")))?,
            None => "null".to_string(),
        };
        let prompt = format!(
            "已有摘要（JSON，可能为 null）：\n{previous_json}\n\n新增消息：\n{conversation}\n\n\n把已有摘要与新增消息合并为一份新的当前状态，输出严格 JSON（不要 markdown 代码块、不要任何额外文字）：\n{{\"summary\": \"一段连贯的摘要\", \"open_items\": [\"尚未完成的事项\"], \"decisions\": [\"已确认的决策\"]}}\n要求：\n1. open_items / decisions 是全量当前状态而非增量：已解决的从 open_items 移除，被推翻的决策不再出现在 decisions，新确认的加入\n2. summary 简洁连贯，保留关键上下文（项目名、路径、原因）\n3. 不要编造消息里没有的内容"
        );

        let text = chat_completion(
            &self.http,
            &base_url,
            &api_key,
            &model,
            "你是 Astra 的会话记忆摘要器，只输出严格 JSON。",
            &prompt,
        )
        .await?;

        let stripped = strip_json_fence(&text);
        let parsed: AgentSummaryOutput = serde_json::from_str(stripped)
            .map_err(|e| MemoryError::Storage(format!("summary output not valid JSON: {e}")))?;

        if parsed.summary.trim().is_empty() {
            return Err(MemoryError::Storage(
                "summary model returned an empty summary".into(),
            ));
        }
        Ok(AgentSummary {
            summary: parsed
                .summary
                .chars()
                .take(SUMMARY_OUTPUT_TRUNCATE)
                .collect(),
            open_items: parsed.open_items,
            decisions: parsed.decisions,
        })
    }
}

/// 模型输出的严格形状（未知字段忽略，缺失字段默认空）。
#[derive(serde::Deserialize)]
struct AgentSummaryOutput {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    open_items: Vec<String>,
    #[serde(default)]
    decisions: Vec<String>,
}

// ===== agent 提炼客户端（docs/13 W1：宿主 agent LLM 产出记忆候选）=====

/// astra-memory `AgentExtractionClient` 的宿主实现：与摘要客户端同一条
/// provider 通道。返回原始候选数组（严格 JSON），逐条校验（内容/类型/
/// 引用）由引擎侧的 AgentExtractor 负责 —— 这里任何失败（无 provider /
/// HTTP 错误 / 整体非 JSON）都返回 Err，由引擎降级回规则提炼。模型输出
/// 空数组（闲聊）是合法结果，不是错误。
pub struct HostAgentExtractionClient {
    app: AppHandle,
    /// `[model].summary` 原文（`<provider>/<model>`）
    model_ref: Option<String>,
    http: reqwest::Client,
}

impl HostAgentExtractionClient {
    pub fn new(app: AppHandle, model_ref: Option<String>) -> Self {
        Self {
            app,
            model_ref,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap_or_default(),
        }
    }
}

#[async_trait::async_trait]
impl AgentExtractionClient for HostAgentExtractionClient {
    async fn extract_candidates(
        &self,
        messages: &[ConversationMessage],
    ) -> Result<Vec<AgentMemoryCandidate>, MemoryError> {
        let (base_url, api_key, model) = pick_provider_for(&self.app, self.model_ref.as_deref())
            .map_err(MemoryError::Storage)?;

        let mut conversation = String::new();
        for (i, msg) in messages.iter().take(SUMMARY_MAX_MESSAGES).enumerate() {
            let role = match msg.role {
                astra_memory::cme::compactor::MessageRole::User => "用户",
                astra_memory::cme::compactor::MessageRole::Assistant => "助手",
                astra_memory::cme::compactor::MessageRole::Tool => "工具",
            };
            let content: String = msg.content.chars().take(SUMMARY_MSG_TRUNCATE).collect();
            conversation.push_str(&format!("[{i}][{role}] {content}\n"));
        }
        let prompt = format!(
            "新消息（[序号][角色] 内容）：\n{conversation}\n\n\n从上面的消息中提炼值得跨会话保留的长期记忆候选，输出严格 JSON 数组（不要 markdown 代码块、不要任何额外文字）：\n[{{\"content\": \"一条完整、自包含的记忆\", \"kind\": \"fact|preference|decision|experience|task\", \"confidence\": 0.1 到 0.9 的小数, \"cites\": [支持的原始消息序号], \"supersedes_entity\": null 或被取代事实中提到的关键词}}]\n要求：\n1. 只提炼有复用价值的信息：已确认的决策、长期偏好、经工具验证的环境事实（路径/版本/配置）、排查确认的原因与修复方案、进行中的任务；闲聊、普通问答、一次性内容输出 []\n2. content 必须自包含（含路径、命令、限制等执行细节），不要写“上面的消息”这类引用\n3. cites 必须引用真实存在的消息序号；零引用的候选会被丢弃\n4. 助手说过但不代表已验证的内容置信度不超过 0.5；不确定的信息宁可不输出"
        );

        let text = chat_completion(
            &self.http,
            &base_url,
            &api_key,
            &model,
            "你是 Astra 的长期记忆提炼器，只输出严格 JSON。",
            &prompt,
        )
        .await?;
        let stripped = strip_json_fence(&text);
        let parsed: Vec<AgentMemoryCandidate> = serde_json::from_str(stripped)
            .map_err(|e| MemoryError::Storage(format!("extraction output not valid JSON: {e}")))?;
        Ok(parsed)
    }
}

// ===== agent 语义确认客户端（docs/13 W2：supersedes 建链裁决）=====

/// astra-memory `SupersedeReviewer` 的宿主实现：逐条裁决“新记忆是否真正
/// 取代旧记忆”。任何失败（无 provider / HTTP 错误 / 解析失败）返回 Err，
/// 引擎侧按“不建链、两条并存”处理 —— 永不比不问更糟（D21）。
pub struct HostSupersedeReviewer {
    app: AppHandle,
    /// `[model].summary` 原文（`<provider>/<model>`）
    model_ref: Option<String>,
    http: reqwest::Client,
}

impl HostSupersedeReviewer {
    pub fn new(app: AppHandle, model_ref: Option<String>) -> Self {
        Self {
            app,
            model_ref,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap_or_default(),
        }
    }
}

/// MemoryKind 的英文标签（与 memory_tool.rs 的 kind_label 同一套词表）。
fn kind_label(kind: MemoryKind) -> &'static str {
    match kind {
        MemoryKind::Fact => "fact",
        MemoryKind::Preference => "preference",
        MemoryKind::Decision => "decision",
        MemoryKind::Experience => "experience",
        MemoryKind::Task => "task",
    }
}

#[async_trait::async_trait]
impl SupersedeReviewer for HostSupersedeReviewer {
    async fn confirms_supersede(
        &self,
        kind: MemoryKind,
        new_content: &str,
        old_content: &str,
    ) -> Result<bool, MemoryError> {
        let (base_url, api_key, model) = pick_provider_for(&self.app, self.model_ref.as_deref())
            .map_err(MemoryError::Storage)?;
        let prompt = format!(
            "记忆类型：{kind_label}（{label_zh}）\n\n旧记忆：\n{old}\n\n新记忆：\n{new}\n\n判断：新记忆是否是旧记忆所描述的同一事实的更新版本（新取代旧）？仅仅主题相关或内容不同不算取代；不确定必须答 false。输出严格 JSON（不要 markdown 代码块、不要任何额外文字）：{{\"supersede\": true}} 或 {{\"supersede\": false}}",
            kind_label = kind_label(kind),
            label_zh = match kind {
                MemoryKind::Fact => "事实",
                MemoryKind::Preference => "偏好",
                MemoryKind::Decision => "决策",
                MemoryKind::Experience => "经验",
                MemoryKind::Task => "任务",
            },
            old = old_content.chars().take(SUMMARY_MSG_TRUNCATE).collect::<String>(),
            new = new_content.chars().take(SUMMARY_MSG_TRUNCATE).collect::<String>(),
        );

        let text = chat_completion(
            &self.http,
            &base_url,
            &api_key,
            &model,
            "你是 Astra 的记忆一致性审查器，只输出严格 JSON。",
            &prompt,
        )
        .await?;
        let stripped = strip_json_fence(&text);
        #[derive(serde::Deserialize)]
        struct Out {
            supersede: bool,
        }
        let parsed: Out = serde_json::from_str(stripped)
            .map_err(|e| MemoryError::Storage(format!("supersede output not valid JSON: {e}")))?;
        Ok(parsed.supersede)
    }
}

// ===== Phase 2.1 三层记忆协调 LLM 语义裁决器（复用现有 Agent 模型通道）=====

/// `ReconciliationJudge` 的宿主实现：单次批量评估新候选与多条召回旧记忆的语义关系。
/// 任何失败（无可用 provider / HTTP 错误 / JSON 解析失败）都返回 Err，由协调层平滑降级。
pub struct HostReconciliationJudge {
    app: AppHandle,
    model_ref: Option<String>,
    http: reqwest::Client,
}

impl HostReconciliationJudge {
    pub fn new(app: AppHandle, model_ref: Option<String>) -> Self {
        Self {
            app,
            model_ref,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(60))
                .build()
                .unwrap_or_default(),
        }
    }
}

#[async_trait::async_trait]
impl crate::memory::reconcile::ReconciliationJudge for HostReconciliationJudge {
    async fn judge_batch(
        &self,
        request: &crate::memory::reconcile::JudgeBatchRequest,
    ) -> Result<Vec<crate::memory::reconcile::LlmMemoryJudgment>, String> {
        let (base_url, api_key, model) = pick_provider_for(&self.app, self.model_ref.as_deref())?;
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
        let text = chat_completion(
            &self.http,
            &base_url,
            &api_key,
            &model,
            "你是 Astra 的记忆语义协调器，负责判断新候选与旧记忆的真实语义关系，只输出严格 JSON 数组。",
            &prompt,
        )
        .await
        .map_err(|e| e.to_string())?;
        let stripped = strip_json_fence(&text);
        serde_json::from_str::<Vec<crate::memory::reconcile::LlmMemoryJudgment>>(stripped)
            .map_err(|e| format!("reconciliation judge output not valid JSON: {e}"))
    }
}

// ===== DTO（不把 astra-memory 内部结构直接暴露给前端） =====

#[derive(serde::Serialize)]
pub struct MemoryItem {
    pub id: String,
    pub content: String,
    pub kind: String,
    pub confidence: f32,
    pub created_at: u64,
}

#[derive(serde::Serialize)]
pub struct MemoryStatus {
    pub enabled: bool,
    /// 提炼管线描述（CME v1 为确定性规则，无决策模型）
    pub model: String,
    pub db_path: String,
}

fn item_from_memory(memory: astra_memory::cme::model::Memory) -> MemoryItem {
    MemoryItem {
        id: memory.id,
        content: memory.content,
        kind: serde_json::to_value(memory.kind)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "other".into()),
        confidence: memory.confidence,
        created_at: (memory.created_at.max(0) as u64) / 1000,
    }
}

// ===== Tauri 命令（memory 关闭时统一报错，不静默） =====

/// MemoryHost 关键字段的拥有式快照：从 RwLock 读锁里提取 Arc 克隆后立即
/// 释放锁，命令的 .await 段不持锁（否则 future 非 Send，Tauri 命令编译不过）。
struct HostHandles {
    engine: Arc<MemoryEngine<CmeSqliteStore>>,
}

fn host_handles(state: &tauri::State<'_, crate::agent::AgentState>) -> Result<HostHandles, String> {
    let guard = state
        .memory
        .read()
        .map_err(|_| "memory host lock poisoned".to_string())?;
    match guard.as_ref() {
        Some(host) => Ok(HostHandles {
            engine: Arc::clone(&host.engine),
        }),
        None => Err("memory is unavailable (init failed or not started)".to_string()),
    }
}

#[tauri::command]
pub fn memory_status(state: tauri::State<'_, crate::agent::AgentState>) -> MemoryStatus {
    let guard = state.memory.read().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(host) => MemoryStatus {
            enabled: true,
            model: "cme-rule".into(),
            db_path: host.db_path().display().to_string(),
        },
        None => MemoryStatus {
            enabled: false,
            model: "none".into(),
            db_path: String::new(),
        },
    }
}

/// 语义检索（全局作用域，最相关在前）；空查询明确拒绝。
#[tauri::command]
pub async fn memory_search(
    state: tauri::State<'_, crate::agent::AgentState>,
    query: String,
    limit: Option<usize>,
) -> Result<Vec<MemoryItem>, String> {
    let host = host_handles(&state)?;
    let query = query.trim().to_owned();
    if query.is_empty() {
        return Err("query must not be empty".to_string());
    }
    let hits = host
        .engine
        .recall_in_scope(None, &query, limit.unwrap_or(DEFAULT_SEARCH_LIMIT).min(500))
        .await
        .map_err(|e| e.to_string())?;
    Ok(hits
        .into_iter()
        .map(|hit| item_from_memory(hit.memory))
        .collect())
}

/// 显式写入（UI「添加记忆」按钮）；置信度钉 1.0，重复内容自动去重强化。
#[tauri::command]
pub async fn memory_remember(
    state: tauri::State<'_, crate::agent::AgentState>,
    content: String,
) -> Result<MemoryItem, String> {
    let host = host_handles(&state)?;
    let req = RememberRequest {
        content: content.trim().to_owned(),
        kind: MemoryKind::Preference,
        project_id: None,
        thread_id: None,
    };
    if req.content.is_empty() {
        return Err("content must not be empty".to_string());
    }
    let memory = host.engine.remember(req).await.map_err(|e| e.to_string())?;
    Ok(item_from_memory(memory))
}

/// 遗忘单条（docs/13 D2 双模式）：默认逻辑遗忘 —— `valid_until = now`，
/// 立即退出召回但保留行供审计；`purge = true` 才物理删除（级联关系与
/// 版本链引用）。未知 id 两种模式都返回错误，不静默。
#[tauri::command]
pub async fn memory_forget(
    state: tauri::State<'_, crate::agent::AgentState>,
    id: String,
    purge: Option<bool>,
) -> Result<(), String> {
    let host = host_handles(&state)?;
    let forgotten = if purge.unwrap_or(false) {
        host.engine.forget(&id).await
    } else {
        host.engine.logically_forget(&id).await
    }
    .map_err(|e| e.to_string())?;
    if !forgotten {
        return Err("memory not found".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_roundtrip_and_short_key_rejected(dir: &Path) {
        let kek = [0x42u8; 32];
        let key_path = dir.join(KEY_FILE);
        let first = load_or_create_key_with_kek(&key_path, &kek).unwrap();
        assert_eq!(first.len(), 32);
        let second = load_or_create_key_with_kek(&key_path, &kek).unwrap();
        assert_eq!(first, second, "key must be stable across restarts");

        std::fs::write(&key_path, b"short").unwrap();
        assert!(load_or_create_key_with_kek(&key_path, &kek).is_err());
    }

    #[test]
    fn key_legacy_raw_bytes_are_upgraded_to_wrapped() {
        let kek = [0x11u8; 32];
        let dir = std::env::temp_dir().join(format!("astra-mem-key-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key_path = dir.join(KEY_FILE);
        // 旧版裸 32 字节主密钥
        let raw: Vec<u8> = (0..32u8).collect();
        std::fs::write(&key_path, &raw).unwrap();

        let key = load_or_create_key_with_kek(&key_path, &kek).unwrap();
        assert_eq!(key, raw, "legacy key value must be preserved");

        // 文件已升级为包装格式，且盘上不再有裸密钥字节
        let on_disk = std::fs::read(&key_path).unwrap();
        assert!(on_disk.starts_with(WRAP_MAGIC.as_bytes()));
        let text = std::fs::read_to_string(&key_path).unwrap();
        assert!(!text.contains("\x00\x01\x02"));
        // 升级后再读：同 KEK 稳定，异 KEK 报错
        assert_eq!(load_or_create_key_with_kek(&key_path, &kek).unwrap(), raw);
        assert!(load_or_create_key_with_kek(&key_path, &[0x22u8; 32]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn key_roundtrip_and_short_key_rejected_tmp() {
        let dir = std::env::temp_dir().join(format!("astra-mem-key-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        key_roundtrip_and_short_key_rejected(&dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn init_creates_store_and_cme_roundtrip() {
        let dir = std::env::temp_dir().join(format!("astra-mem-cme-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // 预置一个 legacy 库文件，验证 init 会清掉它。
        std::fs::write(dir.join(LEGACY_DB_FILE), b"old data").unwrap();

        let host = MemoryHost::init(&dir, MemoryInitOptions::default()).unwrap();
        assert!(
            !dir.join(LEGACY_DB_FILE).exists(),
            "legacy db must be removed"
        );
        assert!(dir.join(DB_FILE).exists(), "cme db must be created");

        // 显式写入 → 检索 → 删除 全链路（走 provider 的冻结通道之一 + 引擎动词）。
        let memory = host
            .engine
            .remember(RememberRequest {
                content: "用户偏好简洁回答".into(),
                kind: MemoryKind::Preference,
                project_id: None,
                thread_id: None,
            })
            .await
            .unwrap();
        let hits = host.engine.recall_in_scope(None, "简洁", 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].memory.id, memory.id);
        assert!(host.engine.forget(&memory.id).await.unwrap());
        assert!(host
            .engine
            .recall_in_scope(None, "简洁", 10)
            .await
            .unwrap()
            .is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
