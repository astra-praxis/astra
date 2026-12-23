use std::sync::Arc;

use agent_core::model::AnthropicBackend;
use agent_core::model::ImageContent;
use agent_core::skill_tools::truncate_desc;
use agent_core::{
    Envelope, MessageContent, ModelBackend, PermissionBridge, RigBackend, ThreadConfig,
    DEFAULT_AUTO_COMPACT_TOKENS,
};
use base64::Engine as _;
use serde::Deserialize;
use serde_json::json;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, State};

use crate::providers;

use super::*;

/// 事件 → 界面载荷。
///
/// 英文原文（`HTTP 400 Bad Request [InvalidParameter] ... Request id ...`、
/// `tool 'x' failed: pandoc failed ...` 这类）已经由 `log_event` 原样落盘，这里
/// 只替换**展示**文案：
///
/// * `run_failed`：错误横幅中文化，并额外带上 `retryable` —— 前端的自动重试
///   状态机据此放弃 401/403/404/400 这类确定性失败（重试必然同样失败，只是
///   白等 3 × 5s 并把排队消息一起烧掉）；
/// * `tool_call_failed`：工具卡片中文化。注意回填给**模型**的错误仍是原文
///   （runtime 写进 tool result，不经过这里）：模型要靠具体原因换做法。
///
/// 其余事件原样序列化：`Envelope` 是 `#[serde(flatten)]` 的扁平 JSON，附加
/// 字段不会破坏前端解析。
fn ui_payload(env: &Envelope) -> serde_json::Value {
    let mut value = serde_json::to_value(env).unwrap_or_else(|_| json!({}));
    match &env.event {
        agent_core::RunEvent::RunFailed { error } => {
            app_log!(warn, "agent", "run failed: {error}");
            value["retryable"] = json!(crate::friendly::is_retryable(error));
            value["error"] = json!(crate::friendly::run(error));
        }
        agent_core::RunEvent::ToolCallFailed { error, .. } => {
            app_log!(warn, "agent", "tool failed: {error}");
            value["error"] = json!(crate::friendly::tool(error));
        }
        _ => {}
    }
    value
}
// ===== 命令 =====

/// 用户附带图片的传输形状（与 astra-core `ImageContent` 对齐：base64 规范 PNG）
#[derive(Debug, Clone, Deserialize)]
pub struct AgentImageInput {
    pub data: String,
    pub width: u32,
    pub height: u32,
}

/// 轮数兑底（对齐 Zed agent 循环：工具调用不设次数上限，失控循环由上下文压缩、
/// 模型 token 上限与用户取消自然刹车，这里只留轮数一道最后防线）。
/// 不向用户暴露配置；特殊场景仍可经 AgentStartReq 覆盖
const LOOP_GUARD_MAX_TURNS: u32 = 9999;

#[derive(Debug, Deserialize)]
pub struct AgentStartReq {
    /// API 来源：provider id（必填）
    pub provider_id: Option<String>,
    /// 模型名覆盖；不传则用 provider 的 active_model
    pub model: Option<String>,
    /// 项目根目录（None = 纯聊天，不注册文件工具）
    pub project_root: Option<String>,
    pub system_prompt: Option<String>,
    /// 最大续轮数（不传用 agent-core 默认）
    pub max_turns: Option<u32>,
    /// 单次任务工具调用预算（0 = 不限制；不传用 agent-core 默认 200）
    pub max_tool_calls: Option<u32>,
    /// 上下文自动压缩阈值（估算 token 数；0 或 None = 关闭）
    pub auto_compact_tokens: Option<u64>,
    /// 用户通过 /技能名 指定的技能（内容注入本次用户消息）
    pub skill: Option<String>,
    /// 前端生成的会话 id（同会话复用 Thread 与历史）
    pub session_id: String,
    pub user_text: String,
    /// 用户附带的图片（规范 PNG 的 base64 与尺寸，经 agent_normalize_image 归一化）。
    /// 需要后端 vision 能力（image_recognition 开启）；与文本保持顺序（文本在前）。
    #[serde(default)]
    pub images: Vec<AgentImageInput>,
    /// Explicit consent for image-capable model/gateway requests. Never inferred from names.
    #[serde(default)]
    pub image_recognition: bool,
    /// Thinking mode for reasoning models; None leaves gateway defaults untouched.
    #[serde(default)]
    pub thinking_enabled: Option<bool>,
    /// Reasoning effort level (e.g. low/medium/high); requires a thinking-capable model.
    #[serde(default)]
    pub thinking_effort: Option<String>,
}

/// 单条消息最多附带图片数（与 core 的 MAX_IMAGES_PER_REQUEST 一致；
/// 工具图与本图共享该预算，超限时由 core 二次校验明确拒绝）
pub(crate) const MAX_ATTACHED_IMAGES: usize = agent_core::model::image::MAX_IMAGES_PER_REQUEST;

/// config.toml 内容指纹：检测 MCP 配置在 Thread 创建后是否变化。
/// 文件缺失/路径不可解视为同一空配置（哈希值为常数），避免无配置文件时
/// 每次都误判为变更。
fn mcp_config_fingerprint() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let content: Vec<u8> = crate::extensions::market::astra_config_path()
        .and_then(|p| std::fs::read(&p).map_err(|e| e.to_string()))
        .unwrap_or_default();
    content.hash(&mut hasher);
    hasher.finish()
}

/// 按当前运行时能力过滤注入 system prompt 的技能摘要：
/// `memory-off`（`MemoryHost` 未就绪）时隐藏内置 `astra-memory` 技能，
/// 避免提示词教 agent 调用未注册的 `memory_search` / `memory_remember` / `memory_forget`。
fn filter_skills_summary_for_runtime(
    mut skills: Vec<agent_core::skill_tools::SkillSummary>,
    memory_available: bool,
) -> Vec<agent_core::skill_tools::SkillSummary> {
    if !memory_available {
        skills.retain(|s| s.name != crate::skills::user::BUILTIN_MEMORY_SKILL_NAME);
    }
    skills
}

/// 组装用户输入内容块（多模态 M1）。
///
/// 顺序：文本块在前（技能包装只影响文本），图片块随后。纯图片消息允许
/// （文本为空时不产生空文本块）；core 的 `try_send_content` 做最终准入校验
/// （vision 能力、预算、PNG 有效性），此处只做宿主侧的快速失败。
pub(crate) fn build_user_content(
    user_text: &str,
    images: &[AgentImageInput],
    skill: Option<&str>,
    skills_dir: &Option<std::path::PathBuf>,
) -> Result<Vec<MessageContent>, String> {
    if images.len() > MAX_ATTACHED_IMAGES {
        return Err(format!("单条消息最多附带 {MAX_ATTACHED_IMAGES} 张图片"));
    }
    let text = match skill {
        None => user_text.to_string(),
        Some(skill_name) => {
            let dir = skills_dir
                .as_ref()
                .ok_or_else(|| format!("技能库不可用，无法加载技能 '{skill_name}'"))?;
            let content = crate::skills::user::read_skill_content(dir, skill_name, None)
                .map_err(|e| e.to_string())?;
            format!(
                "【用户通过 /{skill_name} 指定了技能，请先阅读以下技能说明并严格按其执行】\n\n{content}\n\n---\n\n用户任务：{user_text}"
            )
        }
    };
    let mut content = Vec::new();
    if !text.trim().is_empty() {
        content.push(MessageContent::text(text));
    }
    for img in images {
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(img.data.as_bytes())
            .map_err(|_| "图片数据不是合法的 base64".to_string())?;
        let image = ImageContent::from_png(&bytes, img.width, img.height)
            .map_err(|e| format!("图片未通过规范校验：{e}"))?;
        content.push(MessageContent::Image { image });
    }
    if content.is_empty() {
        return Err("消息内容为空".into());
    }
    Ok(content)
}

/// 启动一次 Run（多轮对话中的一轮）。事件经 `agent-event` 流出。
/// 返回会话 id。
#[tauri::command]
pub async fn agent_start_run(
    app: AppHandle,
    state: State<'_, AgentState>,
    req: AgentStartReq,
) -> Result<String, String> {
    // P3 concurrent runs (SESSION_RUNTIME_SPEC §5): the host lock now only
    // covers admission (store open, config bind, Thread build). Each Thread
    // serializes its own Runs via its execution lock, so different sessions
    // stream in parallel and only two simultaneous admissions queue here.
    let mut threads = Arc::clone(&state.threads).lock_owned().await;
    let directory = crate::app::accounts::data_dir(&app)?;
    threads
        .open(&directory, Arc::clone(&state.persistence_errors))
        .await?;

    // 1. 模型来源（URL 约定与 chat.rs 一致）。kind 决定后端协议：
    // openai = chat/completions，anthropic = Messages API。
    let (base_url, api_key, model_name, anthropic, context_window) =
        if let Some(pid) = &req.provider_id {
            let p = providers::get_provider_inner(&app, pid)?;
            let model = req.model.or(p.active_model).ok_or_else(|| {
                app_log!(
                    error,
                    "agent",
                    "agent_start_run: provider '{}' has no active model",
                    pid
                );
                format!("provider '{}' 没有设置活动模型", pid)
            })?;
            let anthropic = p.kind == crate::providers::ProviderKind::Anthropic;
            // 动态上下文压缩阈值：用模型真实窗口（字典推导或用户内联覆盖），
            // 由 core 按 auto_compact 比例换算；未知时 core 回退 60k 默认值。
            let context_window = p
                .models
                .iter()
                .find(|m| m.id == model)
                .map(|m| m.context_window);
            (p.base_url, p.api_key, model, anthropic, context_window)
        } else {
            app_log!(error, "agent", "agent_start_run rejected: no model source");
            return Err("请先选择模型来源".into());
        };
    // bind_image_config 的目的地键：协议类型参与变更判定（同一 endpoint+model
    // 在两种协议间切换也必须重建 Thread）。openai 保持裸 URL，旧会话记录不因
    // 本次升级产生虚假的目的地变更。
    let dest_endpoint = if anthropic {
        format!("anthropic://{base_url}")
    } else {
        base_url.clone()
    };

    // 2. 项目根（提供了但无效 → 明确报错，不静默降级为纯聊天）
    let project_root = match &req.project_root {
        None => None,
        Some(p) => {
            let pb = PathBuf::from(p);
            if !pb.is_dir() {
                app_log!(
                    error,
                    "agent",
                    "agent_start_run rejected: project root not found: {}",
                    p
                );
                return Err(format!("项目目录不存在: {p}"));
            }
            Some(pb)
        }
    };

    let session_id = req.session_id;
    let user_text = req.user_text;

    // 记忆作用域键：取项目根目录名（稳定、跨机器可复现）。ingest 侧
    // set_thread_scope 与 recall 侧 ProjectBoundProvider 必须用同一个键，
    // 项目记忆才能对上。
    let bound_project = project_root.as_ref().map(|p| {
        p.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.to_string_lossy().into_owned())
    });

    // 2.5 技能库：注册发现/读取工具 + system prompt 注入摘要（跨会话复用，建 Thread 时生效）
    let skills_dir = crate::skills::user::app_skills_dir(&app).ok();
    let memory_available = state
        .memory
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_some();
    let skills_summary = filter_skills_summary_for_runtime(
        skills_dir
            .as_deref()
            .map(crate::skills::user::summary_in)
            .unwrap_or_default(),
        memory_available,
    );

    let dest_changed = threads
        .bind_image_config(
            &session_id,
            req.image_recognition,
            &dest_endpoint,
            &model_name,
        )
        .await?;
    // 记录本次 Run 的模型名（供 agent_tasks_running 给子任务胶囊标模型）:
    // 每次 Run 刷新，与会话可自由切换模型语义一致；v1 子 Agent 与父 Run
    // 同模型，查父会话 id 即可
    state
        .session_models
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(session_id.clone(), model_name.clone());

    // 2.6 多模态生成（astra-core/docs/MULTIMODAL.md §4）：读取生成配置并按需构建 provider。
    // enabled 且配置完整 → build_registry 注册 generate_image；
    // disabled / 缺配置 / 构建失败 → None（不注册、不报错、不阻塞会话）。
    // 配置变更只对新会话生效（已开 Thread 的工具集合冻结）。
    let generation = state
        .generation
        .sync(&directory, crate::agent_generation::load_config(&app));

    // 2.7 MCP 配置变更检测：config.toml 在 Thread 创建后发生变化
    // （对话里装了新扩展 / 扩展管理页开关）→ 卸载缓存 Thread，本条消息
    // 按新配置重建，实现「当前对话下一句生效」而无需新建会话。历史已
    // 持久化在 SQLite，Thread::load 无损恢复。运行中/未落盘的会话跳过
    //（下次对话再试），与 agent_unload_all_sessions 同语义。
    let config_fp = mcp_config_fingerprint();
    if threads.threads.contains_key(&session_id)
        && state
            .mcp_config_fps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&session_id)
            .copied()
            != Some(config_fp)
    {
        let running = state
            .active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&session_id);
        if running {
            app_log!(
                info,
                "agent",
                "mcp config changed, session {session_id} busy - reload deferred"
            );
        } else {
            match threads.unload(&session_id, &state.persistence_errors) {
                Ok(()) => {
                    app_log!(
                        info,
                        "agent",
                        "mcp config changed, session {session_id} rebuilt with new config"
                    );
                }
                Err(e) => {
                    // 未落盘尾部：保留旧 Thread 继续对话，下次再试
                    app_log!(
                        warn,
                        "agent",
                        "mcp config changed but reload failed, keeping old thread: {e}"
                    );
                }
            }
        }
    }

    // 3. 取或建 Thread（绑定 root/backend/policy；历史保留在消息序列里）
    {
        if dest_changed && threads.threads.contains_key(&session_id) {
            // P3: never unload a Thread whose Run is still streaming — a
            // reload would build a second in-memory instance diverging from
            // the live run. Stop it first, then switch model source.
            if state
                .active
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&session_id)
            {
                return Err("会话正在运行，请先停止再切换模型来源".into());
            }
            // 模型来源切换：卸载缓存 Thread 后按新 backend 重建。历史消息
            // 已持久化在 SQLite，Thread::load 会恢复；存在持久化错误（未
            // 落盘尾部）时卸载会失败，此处明确报错而不是静默丢消息。
            threads
                .unload(&session_id, &state.persistence_errors)
                .map_err(|e| format!("切换模型来源失败：{e}"))?;
        }
        if !threads.threads.contains_key(&session_id) {
            let policy = host_tool_policy();
            let mut system_prompt = req.system_prompt.unwrap_or_else(|| {
                crate::agent::prompts::agent_system_prompt(state.hub.auto_mode())
            });
            // 规则层：内置工程底线（最小改动 / 密钥零容忍）+ 用户全局规则
            // （~/.astra/rules/global.md，always_apply 时）。用户自定义系统提示词
            // 也会拼上——它们是底线，不该被覆盖掉。
            system_prompt.push_str(&crate::agent::rules::prompt_section());
            if !skills_summary.is_empty() {
                system_prompt.push_str(&crate::agent::prompts::agent_skills_section());
                for s in &skills_summary {
                    system_prompt.push_str(&format!(
                        "- {}: {}\n",
                        s.name,
                        truncate_desc(&s.description)
                    ));
                }
            }
            let mut config = ThreadConfig::new(session_id.clone(), system_prompt);
            config.project_root = project_root.clone();
            config.max_turns = req.max_turns.unwrap_or(LOOP_GUARD_MAX_TURNS);
            // 工具调用不设次数上限（对齐 Zed）：隐性预算 = 上下文窗口
            // （auto_compact 压缩 → 撞模型 token 上限自然终止）+ 用户取消；
            // 轮数 9999 兑底。AgentStartReq.max_tool_calls 保留配置口子：
            // >0 显式设限，0 / 不传 = 不限制
            config.max_tool_calls = req.max_tool_calls.filter(|&n| n > 0);
            config.auto_compact_tokens = req
                .auto_compact_tokens
                .or(Some(DEFAULT_AUTO_COMPACT_TOKENS))
                .filter(|&t| t > 0);
            config.policy = policy;
            // 记忆集成：注入 MemoryProvider，每个 Run 由 agent-core 自动
            // recall 最新用户输入进 system prompt（REMEMBERED CONTEXT）。
            // memory-off（init 失败）时保持 None，prompt 逐字节不变。
            // 项目绑定：core 的 recall 恒传 scope=None（冻结接口），这里用
            // ProjectBoundProvider 把本次 Run 的项目绑定进搜索范围
            // （全局偏好 + 本项目记忆），项目私有记忆不会跨项目串线。
            if let Some(memory) = state
                .memory
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                config.memory = Some(Arc::new(astra_memory_provider::ProjectBoundProvider::new(
                    memory.provider(),
                    bound_project.clone(),
                )));
            }
            // Artifact records share the threads sqlite file; a failure to
            // open it keeps artifacts event-only (same degradation as before
            // this wiring) instead of blocking the run.
            if let Ok(artifacts) = threads.artifacts() {
                config.artifact_registry = Some(artifacts);
            }
            config.texts = std::sync::Arc::new(crate::app::settings::text_pack(&app));
            config.thinking_enabled = req.thinking_enabled;
            config.thinking_effort = req.thinking_effort.clone();
            // Anthropic 原生 Messages API 后端（vision/tool_call 为协议内建
            // 能力，无需 image_encoding 开关）；其余走 OpenAI 兼容 SSE。
            let backend: Arc<dyn ModelBackend> = if anthropic {
                let backend = AnthropicBackend::new(base_url, api_key, model_name.clone());
                match context_window {
                    Some(ctx) => Arc::new(backend.with_context_tokens(ctx)),
                    None => Arc::new(backend),
                }
            } else {
                let backend = RigBackend::new(base_url, api_key, model_name.clone())
                    .with_image_encoding(image_encoding(req.image_recognition));
                match context_window {
                    Some(ctx) => Arc::new(backend.with_context_tokens(ctx)),
                    None => Arc::new(backend),
                }
            };
            let bridge: Arc<dyn PermissionBridge> = Arc::new(HubBridge {
                hub: Arc::clone(&state.hub),
                app: app.clone(),
                session_id: session_id.clone(),
                project_root: project_root.clone(),
            });
            let question_bridge: Arc<dyn agent_core::UserQuestionBridge> =
                Arc::new(QuestionBridge {
                    hub: Arc::clone(&state.questions),
                    app: app.clone(),
                    session_id: session_id.clone(),
                });
            // FileChanges 卡片数据源：共享 FileStateCache + 变更追踪器，
            // 快照持久化在 data_dir/agent_changes/<session>/（重启后重开同
            // 目录恢复记录）。目录创建失败降级为 None：工具照常运行，无卡片。
            let fs_tracking = match crate::app::accounts::data_dir(&app) {
                Ok(dir) => {
                    let tracker = agent_core::ChangeTracker::open(
                        dir.join("agent_changes").join(&session_id),
                    );
                    let tracker = std::sync::Arc::new(tracker);
                    let cache = std::sync::Arc::new(agent_core::FileStateCache::default());
                    cache.set_change_tracker(std::sync::Arc::clone(&tracker));
                    state
                        .change_trackers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(session_id.clone(), std::sync::Arc::clone(&tracker));
                    Some((cache, tracker))
                }
                Err(e) => {
                    app_log!(warn, "agent", "change tracker unavailable: {e}");
                    None
                }
            };
            let memory_engine = state
                .memory
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|m| m.engine().clone());
            let tasks = state.tasks();
            let mut registry = build_registry(
                &session_id,
                project_root.as_ref(),
                skills_dir.as_deref(),
                question_bridge,
                settings_search(&app),
                Arc::clone(&state.processes),
                Arc::clone(&tasks),
                generation,
                // 生成图片回读（MULTIMODAL.md §4）：恒可用，与媒体目录绑定
                Some(state.generation.media()
                    as std::sync::Arc<dyn agent_core::astra_generation::AssetSource>),
                memory_engine.clone(),
                fs_tracking,
            );
            // 统一记忆检索入口（memory_recall）：同时编排 CME 结构化记忆与
            // agent_threads.sqlite3 原始对话历史；memory-off 时自动降级为仅查原话。
            // 底层 memory_search 与 recall_history 保留为内部实现，默认不暴露给普通 Agent。
            registry = crate::memory::tool::register_unified_recall(
                registry,
                memory_engine,
                directory.join("agent_threads.sqlite3"),
            );
            // 子 Agent 委托（SUBAGENT_SPEC §2）：协调器在此装配。注册表快照
            // 取 MCP attach 之前的基础集——子注册表 = 快照克隆并移除
            // delegate_task，构造性保证子集关系且外部扩展不下放（§2.4）。
            // 模型与父 Run 同源（v1 不做模型路由，§7）；子任务预算钳制在
            // 协调器上限内（new() 默认：50 turns / 10min / 16KiB summary）。
            let coordinator = Arc::new(
                agent_core::subagent::DelegationCoordinator::new(
                    session_id.clone(),
                    Arc::clone(&backend),
                    registry.clone(),
                    Arc::clone(&tasks),
                    Arc::clone(&state.subagent_backend),
                )
                .with_policy(host_tool_policy())
                .with_texts(Arc::clone(&config.texts))
                .with_prompt_template(crate::agent::prompts::subagent_child_system_prompt())
                .with_summary_hint("\n\n[完整结果可通过 task_result 查询，task_id: {task_id}]")
                // v1.6 有界并发：桌面端对齐 Zed 的多子 Agent 并行。8 =
                // run.rs 单轮工具并发上限（MAX_CONCURRENT_TOOL_CALLS），即
                // 委托不再受额外限制，实际顶点由工具并发槽决定；槽位不足时
                // 排队（受父 Run 剩余时间与取消约束）。
                .with_max_concurrent_delegations(8)
                // Phase 1D：宿主级全局并发预算，多会话共享总配额
                .with_global_delegation_slots(Arc::clone(&state.global_delegation_slots)),
            );
            registry = registry
                .register(agent_core::subagent::DelegateTaskTool::new(Arc::clone(
                    &coordinator,
                )))
                .register(agent_core::subagent::DelegateBatchTool::new(coordinator));
            // MCP 装配（MCP_SPEC §14 宿主清单）：
            // 账户感知的 config.toml 的 [mcp] 段加载外部能力并注册进本次
            // registry；required 失败阻断启动，其余失败降级（工具不出现）。
            // manager 句柄登记到 state.extensions：运行状态查询 + MCP 懒重连。
            let mut ext = SessionExtensions::default();
            // MCP 子进程 cwd：项目会话绑项目根，纯聊天绑主目录（GUI 下
            // 宿主 cwd 是 "/"，不可继承）。
            let ext_cwd = project_root.clone().or_else(dirs::home_dir);
            registry = attach_extensions(
                registry,
                &mut config,
                &mut ext,
                &session_id,
                Arc::clone(&state.mcp_tasks),
                Arc::clone(&tasks),
                ext_cwd,
            )
            .await?;
            state
                .extensions
                .lock()
                .await
                .insert(session_id.clone(), ext);
            threads
                .load_or_create(config, backend, registry, bridge)
                .await?;
            // 记录建 Thread 时的配置指纹：之后的 agent_start_run 以此
            // 检测 config.toml 变更并自动重建（见上方 2.7）。
            state
                .mcp_config_fps
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(session_id.clone(), config_fp);
        }
    }

    let (tx, mut rx) = tokio::sync::mpsc::channel::<Envelope>(1024);
    // 多模态 M1：组装用户输入内容块（文本在前、图片随后，保持原始顺序）。
    // /技能名 指定：技能内容只包装文本块（技能匹配从不接触图片数据）。
    let content = build_user_content(&user_text, &req.images, req.skill.as_deref(), &skills_dir)?;
    let thread = threads
        .threads
        .get(&session_id)
        .ok_or_else(|| "Agent thread is unavailable".to_string())?;
    // Apply explicit request settings after restore, before admitting the Run.
    // Await persistence and preserve the error instead of starting with stale settings.
    if req.thinking_enabled.is_some() || req.thinking_effort.is_some() {
        thread
            .set_thinking(req.thinking_enabled, req.thinking_effort)
            .await
            .map_err(|error| error.to_string())?;
    }
    let previous_error = state
        .persistence_errors
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&session_id);
    // 3.5 无感快照（隐形保险层）：每个发送前自动锚定 BeforeTurn checkpoint
    // （对话游标 + git 工作区快照），供「回到出错前 / 编辑重发」回退使用。
    // 用户不感知、无常驻 UI；捕获失败按 CHECKPOINT spec §5.3 降级为仅锚点，
    // 打点本身失败只记日志，绝不阻断 Run。
    if project_root.is_some() {
        match threads.checkpoints() {
            Ok(checkpoints) => {
                let provider = agent_core::astra_workspace::GitWorkspaceCheckpointProvider::new();
                if let Err(error) = thread
                    .create_checkpoint(
                        checkpoints,
                        Some(Arc::new(provider)),
                        agent_core::CheckpointKind::BeforeTurn,
                        None,
                        None,
                    )
                    .await
                {
                    crate::elog!(
                        "[checkpoint] auto before_turn failed (session {session_id}): {error}"
                    );
                }
            }
            // 快照存储不可用只损失回退能力，不阻断发送
            Err(error) => {
                crate::elog!("[checkpoint] store unavailable (session {session_id}): {error}")
            }
        }
    }
    let handle = match thread.try_send_content(content, tx) {
        Ok(handle) => handle,
        Err(error) => {
            app_log!(
                error,
                "agent",
                "agent_start_run send failed: session={} ({})",
                session_id,
                error
            );
            if let Some(previous_error) = previous_error {
                state
                    .persistence_errors
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(session_id.clone(), previous_error);
            }
            return Err(error.to_string());
        }
    };
    // Register the run with a generation so the forwarder below only
    // releases its own slot (an interrupt-send may already have started a
    // newer run for the same session before this one finished draining).
    let generation = RUN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    state
        .active
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(session_id.clone(), ActiveRun { generation, handle });
    app_log!(
        info,
        "agent",
        "agent_start_run ok: session={} model={}",
        session_id,
        model_name
    );

    // user_message 不在这里镜像：手机端的首条用户气泡由前端在 pushUser（按下
    // 发送）时即时广播（mobile_bridge_push_event），不等本命令的启动开销
    //（checkpoint / MCP 装配可达数秒，原准入广播让消息几乎与回复同时出现）；
    // 隐形继续/重试不进对话流，也不该在手机端产生幽灵气泡

    // 4. 事件转发任务：Envelope → agent-event + JSONL 日志；Run 结束（tx 全部 drop）后自然退出
    let forward_app = app.clone();
    let active = Arc::clone(&state.active);
    let errors = Arc::clone(&state.persistence_errors);
    let settled_session = session_id.clone();
    // 日志目录在 Run 启动时定格：账户热切换会重绑 data_dir，若尾部事件
    // 在切换后写入时解析，会落进新账户的事件日志（跨账户串写）。
    let log_dir = crate::app::accounts::data_dir(&app).ok();
    // 记忆采集（宿主能力，不暴露给 agent 模型）：Run 结束后把用户输入、
    // 助手最终回答和已完成的工具结果 ingest 进 CME 待处理队列，达到阈值时
    // 压缩会话并提炼长期记忆。提炼是确定性规则，无模型调用；异步 spawn，
    // 不阻塞 Run 结束路径。任何失败只记日志：记忆故障永不阻断 agent（D21）。
    let memory_read = state.memory.read().unwrap_or_else(|e| e.into_inner());
    let observe_engine = memory_read.as_ref().map(|m| m.engine().clone());
    let observe_reviewer = memory_read.as_ref().and_then(|m| m.supersede_reviewer());
    let observe_judge = memory_read.as_ref().and_then(|m| m.reconciliation_judge());
    drop(memory_read);
    let observe_text = user_text.clone();
    let observe_project = bound_project.clone();
    tokio::spawn(async move {
        // 边转发边采集（采集边界见 MemoryRunCollector 文档）。任何失败只记
        // 日志：记忆故障永不阻断 agent（D21）。
        let mut collector = MemoryRunCollector::new();
        while let Some(env) = rx.recv().await {
            collector.observe(&env);
            if let Some(dir) = &log_dir {
                log_event(dir, &env);
            }
            // 同一载荷：桌面 Tauri 事件 + 手机遥控 WS 镜像（无人连接时 no-op）
            let ui = ui_payload(&env);
            let _ = forward_app.emit("agent-event", &ui);
            crate::mobile_bridge::broadcast_event("agent-event", &ui);
        }
        // 先结算后记忆：流关闭即释放准入并通知 UI（底部 loading 随渲染
        // 完成立即消失），记忆提交放在 settled 之后后台执行——开 agent
        // 提炼时 process_pending 要调 LLM（可达十几秒），不能让用户看着
        // loading 等记忆。与下一 Run 的记忆提交并发时由 CME 游标 CAS 兜底
        // （冲突只记日志，不丢消息）。
        let persistence_error = errors
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&settled_session)
            .cloned();
        // Release this run's slot before notifying the UI that another send
        // is safe. Generation fence: a newer run for the same session owns
        // the slot when this forwarder lost the interrupt-send race.
        {
            let mut active = active.lock().unwrap_or_else(|e| e.into_inner());
            if active.get(&settled_session).map(|r| r.generation) == Some(generation) {
                active.remove(&settled_session);
            }
        }
        let settled_payload = json!({
            "session_id": settled_session,
            "persistence_error": persistence_error,
        });
        let _ = forward_app.emit("agent-run-settled", &settled_payload);
        crate::mobile_bridge::broadcast_event("run-settled", &settled_payload);
        if let Some(engine) = observe_engine {
            // 项目绑定：本 Run 提炼的记忆落到对应项目作用域，避免跨项目串线。
            // best-effort：失败只记日志。键与 recall 侧 ProjectBoundProvider
            // 同源（bound_project），否则项目记忆对不上。
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let history_db = log_dir.as_ref().map(|d| d.join("agent_threads.sqlite3"));
            commit_collected_memory(
                &engine,
                collector,
                &settled_session,
                observe_project.as_deref(),
                &observe_text,
                now_ms,
                observe_reviewer.as_deref(),
                history_db.as_deref(),
                observe_judge.as_deref(),
            )
            .await;
        }
    });

    Ok(session_id)
}

#[cfg(test)]
mod ui_payload_tests {
    use super::*;

    fn payload(event: agent_core::RunEvent) -> serde_json::Value {
        ui_payload(&event.with_meta("sess", "run_1", 7))
    }

    #[test]
    fn run_failed_is_translated_and_flags_non_retryable() {
        let v = payload(agent_core::RunEvent::RunFailed {
            error: "model request failed: HTTP 404 Not Found [UnsupportedModel]: The requested \
                    model does not support the coding plan feature"
                .into(),
        });
        assert_eq!(v["type"], "run_failed");
        assert_eq!(v["retryable"], false);
        let text = v["error"].as_str().unwrap();
        assert!(text.contains("开放"), "{text}");
        assert!(!text.contains("HTTP"), "{text}");
        assert!(!text.contains("UnsupportedModel"), "{text}");
    }

    #[test]
    fn transient_failures_stay_retryable() {
        let v = payload(agent_core::RunEvent::RunFailed {
            error: "model request failed: error sending request for url (http://127.0.0.1:8080/v1)"
                .into(),
        });
        assert_eq!(v["retryable"], true);
        assert!(v["error"].as_str().unwrap().contains("连不上"));
    }

    #[test]
    fn tool_failures_are_translated_for_the_card_only() {
        let v = payload(agent_core::RunEvent::ToolCallFailed {
            tool_call_id: "t1".into(),
            tool_name: "extract_document".into(),
            error: "pandoc failed: Unknown input format 'pdf'".into(),
        });
        assert_eq!(v["type"], "tool_call_failed");
        // 事件里没有 retryable：自动重试只看 run 级失败
        assert!(v.get("retryable").is_none());
        let text = v["error"].as_str().unwrap();
        assert!(text.contains("格式暂时读不了"), "{text}");
        assert!(!text.contains("pandoc"), "{text}");
    }

    #[test]
    fn other_events_pass_through_untouched() {
        let v = payload(agent_core::RunEvent::MessageDelta {
            text: "你好".into(),
        });
        assert_eq!(v["type"], "message_delta");
        assert_eq!(v["text"], "你好");
        assert_eq!(v["session_id"], "sess");
    }

    #[test]
    fn memory_skill_is_filtered_out_when_memory_unavailable() {
        let skills = vec![
            agent_core::skill_tools::SkillSummary {
                name: crate::skills::user::BUILTIN_MEMORY_SKILL_NAME.into(),
                description: "memory guide".into(),
            },
            agent_core::skill_tools::SkillSummary {
                name: "git-commit".into(),
                description: "commit guide".into(),
            },
        ];

        let when_off = filter_skills_summary_for_runtime(skills.clone(), false);
        assert_eq!(when_off.len(), 1);
        assert_eq!(when_off[0].name, "git-commit");

        let when_on = filter_skills_summary_for_runtime(skills, true);
        assert_eq!(when_on.len(), 2);
        assert!(when_on
            .iter()
            .any(|s| s.name == crate::skills::user::BUILTIN_MEMORY_SKILL_NAME));
    }
}
