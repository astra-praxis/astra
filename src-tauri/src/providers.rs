use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tauri::AppHandle;

use agent_core::astra_config::providers::ProviderKind as ConfigProviderKind;
use agent_core::astra_config::{self, edit};

// ===== 类型定义 =====

/// 服务商协议类型（前端 wire format）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    #[default]
    #[serde(rename = "openai")]
    OpenAi,
    Anthropic,
}

impl ProviderKind {
    /// 写入 config.toml 的 `kind` 值。
    fn config_str(self) -> &'static str {
        match self {
            Self::OpenAi => "openai-compatible",
            Self::Anthropic => "anthropic",
        }
    }

    fn from_config(kind: ConfigProviderKind) -> Self {
        match kind {
            ConfigProviderKind::Anthropic => Self::Anthropic,
            _ => Self::OpenAi,
        }
    }
}

/// 前端可见的模型条目：能力已完成字典推导/内联覆盖。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelView {
    pub id: String,
    pub context_window: u32,
    pub max_output_tokens: Option<u32>,
    pub tools: bool,
    pub vision: bool,
    pub reasoning: bool,
    /// true = TOML 里是内联表（有覆盖）；false = 纯字符串（全部推导）
    pub detailed: bool,
}

/// 前端提交的模型条目（只带需要覆盖的字段；全空 = 纯字符串）。
#[derive(Debug, Clone, Deserialize)]
pub struct ModelInput {
    pub id: String,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    #[serde(default)]
    pub tools: Option<bool>,
    #[serde(default)]
    pub vision: Option<bool>,
    #[serde(default)]
    pub reasoning: Option<bool>,
}

impl ModelInput {
    /// 没有任何覆盖 = 写回纯字符串（保持 TOML 清爽）。
    fn is_simple(&self) -> bool {
        self.context_window.is_none()
            && self.max_output_tokens.is_none()
            && self.tools.is_none()
            && self.vision.is_none()
            && self.reasoning.is_none()
    }
}

/// 前端可见的服务商：结构来自 `config.toml` 的 `[providers.<id>]`，
/// 密钥在返回前由 secrets.json 解密。时间戳不再有存储位置，已删除。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    /// 解密后的真实密钥（用于表单回填与测试连接）
    pub api_key: String,
    /// 配置里的原始引用：`secret:providers/<id>` / `env:<VAR>`；UI 据此展示只读环境变量标签
    #[serde(default)]
    pub api_key_ref: Option<String>,
    /// 全局默认模型（仅在 `[model].active` 指向本 provider 时有值）
    pub active_model: Option<String>,
    /// 候选模型清单（含能力）
    #[serde(default)]
    pub models: Vec<ModelView>,
    #[serde(default)]
    pub kind: ProviderKind,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub object: Option<String>,
    pub created: Option<i64>,
    pub owned_by: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelsResponse {
    /// OpenAI 返回 "list"；Anthropic /models 无此字段 → Option 兼容两种协议
    pub object: Option<String>,
    pub data: Vec<ModelInfo>,
}

// ===== 辅助函数（config.toml + secrets.json 是唯一存储） =====

fn astra_home() -> PathBuf {
    crate::app::accounts::astra_home()
}

fn config_path() -> PathBuf {
    astra_home().join("config.toml")
}

/// 软加载：坏段降级为日志（不因 `[providers]` 写错就丢掉 `[mcp]`）。
fn load_config() -> astra_config::AstraConfig {
    let outcome = astra_config::load();
    for warning in &outcome.warnings {
        app_log!(warn, "providers", "{warning}");
    }
    if let Some(error) = &outcome.error {
        app_log!(error, "providers", "config.toml 不可解析: {error}");
    }
    outcome.config
}

fn validate_id(id: &str) -> Result<(), String> {
    if astra_config::providers::is_valid_id(id) {
        Ok(())
    } else {
        Err(format!(
            "无效的服务商 id '{id}'：只允许字母/数字/下划线/连字符，长度 1-64"
        ))
    }
}

/// 名称 → id：ASCII 字母数字转小写，其余折成 `-`；完全非 ASCII 时用短随机后缀。
fn slugify(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_string();
    if slug.is_empty() {
        let hex = uuid::Uuid::new_v4().simple().to_string();
        format!("provider-{}", &hex[..6])
    } else {
        slug
    }
}

fn unique_id<'a>(base: &str, existing: impl Iterator<Item = &'a String>) -> String {
    let taken: std::collections::HashSet<&str> = existing.map(String::as_str).collect();
    if !taken.contains(base) {
        return base.to_string();
    }
    for n in 2..1000 {
        let candidate = format!("{base}-{n}");
        if !taken.contains(candidate.as_str()) {
            return candidate;
        }
    }
    format!("{base}-{}", uuid::Uuid::new_v4().simple())
}

/// 第一个可解析的 `provider/model` 引用（删除默认 provider 后重新指向用）。
fn first_active_ref(cfg: &astra_config::AstraConfig) -> Option<String> {
    cfg.providers.iter().find_map(|(id, entry)| {
        entry
            .model_ids()
            .first()
            .map(|model| format!("{id}/{model}"))
    })
}

fn provider_view(
    id: &str,
    entry: &agent_core::astra_config::ProviderEntry,
    home: &std::path::Path,
    active: Option<&str>,
) -> ProviderConfig {
    // active_model 严格来自 `[model].active`：只在它指向本 provider 时有值。
    // 不能用「第一个候选模型」冒充，否则非默认 provider 也会被显示成主模型。
    let active_model = active
        .and_then(|a| a.strip_prefix(&format!("{id}/")))
        .map(str::to_string);
    ProviderConfig {
        id: id.to_string(),
        name: entry.display_name(id),
        base_url: entry.resolved_base_url().unwrap_or_default(),
        api_key: entry
            .api_key
            .as_deref()
            .map(|raw| crate::app::secret::resolve_key_ref(home, raw))
            .unwrap_or_default(),
        api_key_ref: entry.api_key.clone(),
        active_model,
        models: entry
            .model_entries()
            .iter()
            .map(|model| {
                let caps = model.capabilities();
                ModelView {
                    id: model.id().to_string(),
                    context_window: caps.context_window,
                    max_output_tokens: caps.max_output_tokens,
                    tools: caps.tools,
                    vision: caps.vision,
                    reasoning: caps.reasoning,
                    detailed: !model.is_simple(),
                }
            })
            .collect(),
        kind: ProviderKind::from_config(entry.kind),
    }
}

fn write_error(e: impl std::fmt::Display) -> String {
    format!("写入 config.toml 失败: {e}")
}

#[tauri::command]
pub fn list_providers(_app: AppHandle) -> Result<Vec<ProviderConfig>, String> {
    let cfg = load_config();
    let home = astra_home();
    let active = cfg.model.as_ref().map(|m| m.active.trim().to_string());
    let mut out = Vec::new();
    for (id, entry) in &cfg.providers {
        out.push(provider_view(id, entry, &home, active.as_deref()));
    }
    Ok(out)
}

#[tauri::command]
pub fn save_provider(
    app: AppHandle,
    id: Option<String>,
    name: String,
    base_url: String,
    api_key: String,
    active_model: Option<String>,
    kind: Option<ProviderKind>,
    // Some(list) = 用这份清单替换候选模型（UI 模型区的增/删/能力覆盖都走它）；
    // None = 保留已有清单（不重写 models 键）
    models: Option<Vec<ModelInput>>,
) -> Result<ProviderConfig, String> {
    let home = astra_home();
    let path = config_path();
    let cfg = load_config();

    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("服务商名称不能为空".to_string());
    }
    let base_url = base_url.trim().to_string();
    if base_url.is_empty() {
        return Err("Base URL 不能为空".to_string());
    }
    let id = match id {
        Some(id) => {
            validate_id(&id)?;
            id
        }
        None => unique_id(&slugify(&name), cfg.providers.keys()),
    };
    let kind = kind.unwrap_or_default();
    let existing = cfg.providers.get(&id).cloned();
    let api_key = api_key.trim();

    let existing_key = existing
        .as_ref()
        .and_then(|e| e.api_key.as_deref())
        .map(|raw| crate::app::secret::resolve_key_ref(&home, raw))
        .unwrap_or_default();
    if api_key.is_empty() && existing_key.is_empty() {
        return Err("API Key 不能为空".to_string());
    }

    // 候选模型清单：显式传入则整体替换，否则保留已有；顺手去空去重
    let mut model_inputs: Option<Vec<ModelInput>> = models.map(|list| {
        let mut out: Vec<ModelInput> = Vec::new();
        for mut model in list {
            model.id = model.id.trim().to_string();
            if model.id.is_empty() || out.iter().any(|m| m.id == model.id) {
                continue;
            }
            out.push(model);
        }
        out
    });
    let active_model = active_model
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty());
    // 选中的默认模型保证在清单里
    if let (Some(model), Some(list)) = (&active_model, &mut model_inputs) {
        if !list.iter().any(|m| &m.id == model) {
            list.push(ModelInput {
                id: model.clone(),
                context_window: None,
                max_output_tokens: None,
                tools: None,
                vision: None,
                reasoning: None,
            });
        }
    }
    let model_ids: Vec<String> = match &model_inputs {
        Some(list) => list.iter().map(|m| m.id.clone()).collect(),
        None => existing.as_ref().map(|e| e.model_ids()).unwrap_or_default(),
    };

    // 1) 密钥先写 secrets.json（结构落盘失败只是留下孤儿密钥，无害）
    let key_ref = if !api_key.is_empty() {
        crate::app::secret::set_secret(&home, "providers", &id, api_key)?;
        format!("secret:providers/{id}")
    } else {
        existing
            .as_ref()
            .and_then(|e| e.api_key.clone())
            .unwrap_or_default()
    };

    // 2) 结构写 config.toml。默认模型只在「全局还没配默认」时引导式设定；
    //    已有默认指向其他 provider 时绝不抢主模型（用户点星标才走 set_active_model）。
    let bootstrap_active = if cfg.model.is_none() {
        active_model
            .clone()
            .or_else(|| model_ids.first().cloned())
            .map(|model| format!("{id}/{model}"))
    } else {
        None
    };
    let kind_str = kind.config_str();
    edit::update(&path, home.clone(), |doc| {
        edit::set_string(doc, &["providers", &id, "label"], &name);
        edit::set_string(doc, &["providers", &id, "kind"], kind_str);
        edit::set_string(doc, &["providers", &id, "base_url"], &base_url);
        edit::set_string(doc, &["providers", &id, "api_key"], &key_ref);
        if let Some(list) = &model_inputs {
            let mut array = toml_edit::Array::new();
            for model in list {
                if model.is_simple() {
                    array.push(model.id.as_str());
                    continue;
                }
                let mut table = toml_edit::InlineTable::new();
                table.insert("id", model.id.as_str().into());
                if let Some(v) = model.context_window {
                    table.insert("context_window", i64::from(v).into());
                }
                if let Some(v) = model.max_output_tokens {
                    table.insert("max_output_tokens", i64::from(v).into());
                }
                if let Some(v) = model.tools {
                    table.insert("tools", v.into());
                }
                if let Some(v) = model.vision {
                    table.insert("vision", v.into());
                }
                if let Some(v) = model.reasoning {
                    table.insert("reasoning", v.into());
                }
                array.push(table);
            }
            edit::set_item(doc, &["providers", &id, "models"], toml_edit::value(array));
        }
        if let Some(active) = &bootstrap_active {
            edit::set_string(doc, &["model", "active"], active);
        }
        Ok(())
    })
    .map_err(write_error)?;

    app_log!(
        info,
        "providers",
        "save_provider ok: id={} name={} kind={:?} models={}",
        id,
        name,
        kind,
        model_ids.len()
    );

    // 回读一次：把覆盖后的能力（字典推导结果）原样返回给 UI
    get_provider_inner(&app, &id).map_err(|e| format!("保存后回读失败: {e}"))
}

#[tauri::command]
pub fn delete_provider(_app: AppHandle, id: String) -> Result<(), String> {
    let home = astra_home();
    let path = config_path();
    let mut cfg = load_config();

    if cfg.providers.remove(&id).is_none() {
        app_log!(error, "providers", "delete_provider: not found: id={}", id);
        return Err("找不到要删除的配置".to_string());
    }

    // 默认模型指向被删 provider → 改指第一个剩下的模型；一个都不剩则整段删掉
    let new_active = match cfg.model.as_ref().map(|m| m.active.trim().to_string()) {
        Some(active) if active.starts_with(&format!("{id}/")) => first_active_ref(&cfg),
        Some(active) => Some(active),
        None => None,
    };

    edit::update(&path, home.clone(), |doc| {
        edit::remove(doc, &["providers", &id]);
        match &new_active {
            Some(active) => edit::set_string(doc, &["model", "active"], active),
            None => {
                edit::remove(doc, &["model"]);
            }
        }
        Ok(())
    })
    .map_err(write_error)?;

    // 密钥跟着 provider 一起走（失败不回滚结构：孤儿密钥无害）
    if let Err(e) = crate::app::secret::delete_secret(&home, "providers", &id) {
        app_log!(
            warn,
            "providers",
            "delete_provider: 删密钥失败（忽略）: {e}"
        );
    }
    app_log!(info, "providers", "delete_provider ok: id={}", id);
    Ok(())
}

#[tauri::command]
pub async fn fetch_provider_models(
    base_url: String,
    api_key: String,
    kind: Option<ProviderKind>,
) -> Result<Vec<ModelInfo>, String> {
    // 日志只记 base_url 与 kind，严禁包含 api_key
    let kind_val = kind.clone().unwrap_or_default();
    app_log!(
        info,
        "providers",
        "fetch_provider_models start: base_url={} kind={:?}",
        base_url,
        kind_val
    );
    match kind.unwrap_or_default() {
        // Anthropic 原生 /models：x-api-key 认证，无 chat 探测回退
        // （chat/completions 探测对 Messages API 无意义，只会得到 404）
        ProviderKind::Anthropic => {
            try_get_models_list(&base_url, &api_key, ProviderKind::Anthropic).await
        }
        ProviderKind::OpenAi => {
            // 第一步：优先请求标准的 /models 接口
            let step1 = try_get_models_list(&base_url, &api_key, ProviderKind::OpenAi).await;
            if let Ok(models) = &step1 {
                if !models.is_empty() {
                    app_log!(
                        info,
                        "providers",
                        "fetch_provider_models ok via /models: {} models ({})",
                        models.len(),
                        base_url
                    );
                    return Ok(models.clone());
                }
            }

            // 第二步：models 为空 / 请求失败时，回降为探测 chat/completions
            // 一些 LLM 网关（如本例的 domain=gateway）不在 /models 暴露模型，
            // 但在请求非法模型名时，错误信息里会给出可用模型列表。
            let step2 = try_probe_models_via_chat(&base_url, &api_key).await;
            if let Ok(models) = &step2 {
                if !models.is_empty() {
                    app_log!(
                        info,
                        "providers",
                        "fetch_provider_models ok via chat probe: {} models ({})",
                        models.len(),
                        base_url
                    );
                    return Ok(models.clone());
                }
            }

            // 任一步成功但都没数据 → 返回空（让前端提示手动添加）
            if step1.is_ok() || step2.is_ok() {
                app_log!(
                    warn,
                    "providers",
                    "fetch_provider_models: requests ok but empty ({})",
                    base_url
                );
                return Ok(vec![]);
            }

            // 两步都真正失败 → 返回错误信息（优先第一步的错误）
            let err = step1.err().unwrap_or_else(|| "获取模型失败".to_string());
            app_log!(
                error,
                "providers",
                "fetch_provider_models failed: base_url={} err={}",
                base_url,
                err
            );
            Err(err)
        }
    }
}

// ===== 内部辅助 =====

/// 判断 base 的最后一段是否为 `v<数字>` 版本段（与 astra-model 的
/// anthropic::has_version_segment 语义一致）。
fn anthropic_has_version_segment(base: &str) -> bool {
    base.rsplit('/')
        .next()
        .map(|seg| {
            seg.len() > 1 && seg.starts_with('v') && seg[1..].bytes().all(|b| b.is_ascii_digit())
        })
        .unwrap_or(false)
}

async fn try_get_models_list(
    base_url: &str,
    api_key: &str,
    kind: ProviderKind,
) -> Result<Vec<ModelInfo>, String> {
    let base = base_url.trim_end_matches('/');
    // Anthropic 按 Claude Code 惯例补全版本段（同 astra-model 的 messages_url）。
    // OpenAI 保持原有约定：base 由用户写全（现有 provider 均已含 /v1 或 /v3）。
    let url = if kind == ProviderKind::Anthropic && !anthropic_has_version_segment(base) {
        format!("{base}/v1/models")
    } else {
        format!("{base}/models")
    };

    let client = crate::net_util::client_builder_for(&url)
        .build()
        .map_err(|e| format!("/models 客户端创建失败: {}", e))?;
    let mut request = client.get(&url);
    match kind {
        // 同时发两种认证头：官方 Anthropic 认 x-api-key（忽略 Authorization），
        // Ark 等网关认 Authorization: Bearer（忽略 x-api-key）。实测互不干扰。
        ProviderKind::OpenAi | ProviderKind::Anthropic => {
            request = request
                .header("Authorization", format!("Bearer {}", api_key))
                .header("x-api-key", api_key);
        }
    }
    if kind == ProviderKind::Anthropic {
        request = request.header("anthropic-version", "2023-06-01");
    }
    let response = request
        .send()
        .await
        .map_err(|e| format!("/models 请求失败: {}", e))?;

    if !response.status().is_success() {
        let status = response.status();
        let body = response.text().await.unwrap_or_default();
        return Err(format!("/models 返回错误 ({}): {}", status, body));
    }

    let models_response: ModelsResponse = response
        .json()
        .await
        .map_err(|e| format!("/models 解析响应失败: {}", e))?;

    Ok(models_response.data)
}

async fn try_probe_models_via_chat(
    base_url: &str,
    api_key: &str,
) -> Result<Vec<ModelInfo>, String> {
    let url = if base_url.ends_with('/') {
        format!("{}chat/completions", base_url)
    } else {
        format!("{}/chat/completions", base_url)
    };

    let client = crate::net_util::client_builder_for(&url)
        .build()
        .map_err(|e| format!("chat/completions 客户端创建失败: {}", e))?;
    // 故意使用非法模型名，期望网关返回包含可用模型列表的错误响应
    let payload = serde_json::json!({
        "model": "__probe_invalid_model__",
        "messages": [{"role": "user", "content": "hi"}],
        "max_tokens": 1,
    });

    let response = client
        .post(&url)
        .header("Authorization", format!("Bearer {}", api_key))
        .header("Content-Type", "application/json")
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("chat/completions 探测失败: {}", e))?;

    // 不关心状态码，直接读取正文试图从中解析模型列表
    let text = response
        .text()
        .await
        .map_err(|e| format!("读取响应失败: {}", e))?;

    Ok(parse_models_from_text(&text))
}

/// 从一段文本（通常是错误响应正文）里提取形如 ['a','b',"c"] 的模型名列表。
/// 优先解析为 JSON 并扫描常见的错误字段；找不到再回退到全文搜索。
fn parse_models_from_text(text: &str) -> Vec<ModelInfo> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
        // 直接命中标准 OpenAI 的 /models 响应也算解析成功
        if let Some(data) = value.get("data").and_then(|v| v.as_array()) {
            let models: Vec<ModelInfo> = data
                .iter()
                .filter_map(|m| {
                    let id = m.get("id").and_then(|v| v.as_str())?.to_string();
                    Some(ModelInfo {
                        object: m.get("object").and_then(|v| v.as_str()).map(String::from),
                        created: m.get("created").and_then(|v| v.as_i64()),
                        owned_by: m.get("owned_by").and_then(|v| v.as_str()).map(String::from),
                        id,
                    })
                })
                .collect();
            if !models.is_empty() {
                return models;
            }
        }

        // 扫描常见的错误信息字段
        for field in ["msg", "message", "error", "detail", "reason"] {
            if let Some(s) = value.get(field).and_then(|v| v.as_str()) {
                let models = parse_bracket_list(s, "gateway");
                if !models.is_empty() {
                    return models;
                }
            }
        }
    }

    // 最后回退到全文搜索
    parse_bracket_list(text, "gateway")
}

/// 解析字符串里第一对方括号内的逗号分隔列表。
/// 元素两侧可能包围着单引号或双引号，全部去除。
fn parse_bracket_list(msg: &str, owned_by: &str) -> Vec<ModelInfo> {
    let start = match msg.find('[') {
        Some(i) => i,
        None => return vec![],
    };
    let end = match msg[start..].find(']') {
        Some(i) => start + i,
        None => return vec![],
    };
    let list_str = &msg[start + 1..end];

    list_str
        .split(',')
        .filter_map(|s| {
            let trimmed = s
                .trim()
                .trim_matches('\'')
                .trim_matches('"')
                .trim()
                .to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(ModelInfo {
                    id: trimmed,
                    object: Some("list".to_string()),
                    created: None,
                    owned_by: Some(owned_by.to_string()),
                })
            }
        })
        .collect()
}

#[tauri::command]
pub fn set_active_model(
    _app: AppHandle,
    provider_id: String,
    model_id: String,
) -> Result<(), String> {
    let home = astra_home();
    let path = config_path();
    let cfg = load_config();
    let entry = cfg
        .providers
        .get(&provider_id)
        .ok_or_else(|| "找不到配置".to_string())?;

    let mut models = entry.model_ids();
    if !models.iter().any(|m| m == &model_id) {
        models.push(model_id.clone());
    }
    let active = format!("{provider_id}/{model_id}");

    edit::update(&path, home, |doc| {
        edit::set_string_array(doc, &["providers", &provider_id, "models"], &models);
        edit::set_string(doc, &["model", "active"], &active);
        Ok(())
    })
    .map_err(write_error)?;

    app_log!(
        info,
        "providers",
        "set_active_model ok: provider={} model={}",
        provider_id,
        model_id
    );
    Ok(())
}

#[tauri::command]
pub fn get_provider(app: AppHandle, id: String) -> Result<ProviderConfig, String> {
    get_provider_inner(&app, &id)
}

/// 设置 / 清除记忆摘要小模型（`[model].summary`）：
/// 两个参数都省略 = 关闭 agent 摘要。
#[tauri::command]
pub fn set_summary_model(
    _app: AppHandle,
    provider_id: Option<String>,
    model_id: Option<String>,
) -> Result<(), String> {
    let home = astra_home();
    let path = config_path();
    let cfg = load_config();

    let provider_id = provider_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let model_id = model_id
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let reference = match (provider_id, model_id) {
        (Some(pid), Some(mid)) => Some(format!("{pid}/{mid}")),
        (None, None) => None,
        _ => return Err("provider_id 与 model_id 需要同时给出（清除时二者都省略）".to_string()),
    };

    if reference.is_some() && cfg.model.is_none() {
        return Err("请先把某个模型设为主模型（[model].active），再设置记忆摘要模型".to_string());
    }

    edit::update(&path, home, |doc| {
        match &reference {
            Some(reference) => edit::set_string(doc, &["model", "summary"], reference),
            None => {
                edit::remove(doc, &["model", "summary"]);
            }
        }
        Ok(())
    })
    .map_err(write_error)?;

    app_log!(info, "providers", "set_summary_model ok: {:?}", reference);
    Ok(())
}

/// 已保存 provider 的远端模型列表（用 secrets 里的密钥鉴权）。
/// 与 `fetch_provider_models`（表单草稿 / 测试连接）区分：这个不需要 UI 传密钥。
#[tauri::command]
pub async fn fetch_provider_models_by_id(provider_id: String) -> Result<Vec<ModelInfo>, String> {
    let cfg = load_config();
    let home = astra_home();
    let entry = cfg
        .providers
        .get(&provider_id)
        .ok_or_else(|| format!("找不到服务商 '{provider_id}'"))?;
    let base_url = entry
        .resolved_base_url()
        .ok_or_else(|| format!("[providers.{provider_id}] 缺少 base_url"))?;
    let api_key = entry
        .api_key
        .as_deref()
        .map(|raw| crate::app::secret::resolve_key_ref(&home, raw))
        .unwrap_or_default();
    let kind = ProviderKind::from_config(entry.kind);
    app_log!(
        info,
        "providers",
        "fetch_provider_models_by_id: provider={} base_url={}",
        provider_id,
        base_url
    );
    try_get_models_list(&base_url, &api_key, kind).await
}

/// 当前推理强度（`[model].reasoning_effort`，缺省 medium）。
#[tauri::command]
pub fn get_reasoning_effort() -> String {
    load_config()
        .model
        .map(|m| m.reasoning_effort.as_str().to_string())
        .unwrap_or_else(|| "medium".to_string())
}

/// 设置推理强度：off | low | medium | high。
#[tauri::command]
pub fn set_reasoning_effort(_app: AppHandle, effort: String) -> Result<(), String> {
    let home = astra_home();
    let path = config_path();
    let effort = effort.trim().to_ascii_lowercase();
    if !matches!(effort.as_str(), "off" | "low" | "medium" | "high") {
        return Err(format!("无效的 reasoning_effort '{effort}'"));
    }
    if load_config().model.is_none() {
        return Err("请先配置默认模型（[model].active）".to_string());
    }
    edit::update(&path, home, |doc| {
        edit::set_string(doc, &["model", "reasoning_effort"], &effort);
        Ok(())
    })
    .map_err(write_error)?;
    app_log!(info, "providers", "set_reasoning_effort ok: {}", effort);
    Ok(())
}

/// 内部复用版本：供 chat / memory 模块直接调用
pub fn get_provider_inner(_app: &AppHandle, id: &str) -> Result<ProviderConfig, String> {
    let cfg = load_config();
    let home = astra_home();
    let active = cfg.model.as_ref().map(|m| m.active.trim().to_string());
    cfg.providers
        .get(id)
        .map(|entry| provider_view(id, entry, &home, active.as_deref()))
        .ok_or_else(|| "找不到配置".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_anthropic_version_segment_detection() {
        // Claude Code 惯例：裸 base 无版本段 → 需要补 /v1
        assert!(!anthropic_has_version_segment(
            "https://ark.cn-beijing.volces.com/api/coding"
        ));
        assert!(!anthropic_has_version_segment("https://api.anthropic.com"));
        // 显式版本段 → 不再补
        assert!(anthropic_has_version_segment(
            "https://api.anthropic.com/v1"
        ));
        assert!(anthropic_has_version_segment(
            "https://ark.cn-beijing.volces.com/api/coding/v1"
        ));
        assert!(anthropic_has_version_segment("https://gateway.internal/v3"));
        // 非 v<数字> 的尾段不算版本段
        assert!(!anthropic_has_version_segment(
            "https://gateway.internal/api"
        ));
        assert!(!anthropic_has_version_segment(
            "https://gateway.internal/anthropic"
        ));
    }

    #[test]
    fn test_parse_gateway_error_message() {
        // 模拟本例网关返回的真实错误结构
        let text = r#"{"req_id":"abc","code":403,"domain":"gateway","error_code":"model_not_available","msg":"模型 gpt-3.5-turbo 无权限，可用模型：['MiniMax-M2.7-highspeed', 'minimax-auto', 'glm-5.2','deepseek-v4-pro']}"}刘海"#;
        let models = parse_models_from_text(text);
        assert_eq!(models.len(), 4);
        assert_eq!(models[0].id, "MiniMax-M2.7-highspeed");
        assert_eq!(models[1].id, "minimax-auto");
        assert_eq!(models[2].id, "glm-5.2");
        assert_eq!(models[3].id, "deepseek-v4-pro");
        assert_eq!(models[0].owned_by.as_deref(), Some("gateway"));
    }

    #[test]
    fn test_parse_plain_brackets() {
        let text = "可用：['a', 'b', 'c']结尾";
        let models = parse_models_from_text(text);
        assert_eq!(models.len(), 3);
        assert_eq!(models[0].id, "a");
        assert_eq!(models[1].id, "b");
        assert_eq!(models[2].id, "c");
    }

    #[test]
    fn test_parse_double_quoted_list() {
        let text = r#"["model-a", "model-b"]"#;
        let models = parse_models_from_text(text);
        assert_eq!(models.len(), 2);
        assert_eq!(models[0].id, "model-a");
        assert_eq!(models[1].id, "model-b");
    }

    #[test]
    fn test_parse_standard_models_response() {
        // 同时能识别标准 OpenAI /models 响应，用于后续进一步扩展
        let text =
            r#"{"object":"list","data":[{"id":"gpt-4o","object":"model","owned_by":"openai"}]}"#;
        let models = parse_models_from_text(text);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "gpt-4o");
    }

    #[test]
    fn test_parse_no_models_returns_empty() {
        let text = "no models here";
        let models = parse_models_from_text(text);
        assert!(models.is_empty());
    }

    #[test]
    fn test_parse_real_gateway_response_e2e() {
        // 2026-07-03 从内部网关（地址已脱敏）的 /v1/chat/completions 用
        // 非法模型名 __probe_invalid_model__ 实际拿到的网关响应
        let text = "{\"req_id\":\"f4abd85d-0e07-49f0-8048-de45e6f3981f\",\"code\":403,\"domain\":\"gateway\",\"error_code\":\"model_not_available\",\"msg\":\"模型 __probe_invalid_model__ 无权限，可用模型：['MiniMax-M2.7-highspeed', 'minimax-auto', 'MiniMax-M2.5', 'MiniMax-M2.5-highspeed', 'MiniMax-M2.7', 'MiniMax-M3', 'glm-4.7', 'glm-auto', 'glm-5.1', 'kimi-k2.5', 'kimi-auto', 'glm-5', 'glm-5.2', 'ark-code-latest', 'minimax-m2.5', 'qwen3-coder-plus', 'qwen-coder-auto', 'qwen3.5-plus', 'qwen-plus-auto', 'qwen3.7-plus', 'qwen3-coder-next', 'qwen3.6-plus', 'MiniMax-auto', 'deepseek-v4-pro', 'deepseek-v4-flash']\"}";
        let models = parse_models_from_text(text);
        assert_eq!(models.len(), 25);
        assert_eq!(models[0].id, "MiniMax-M2.7-highspeed");
        assert_eq!(models[12].id, "glm-5.2");
        assert_eq!(models[23].id, "deepseek-v4-pro");
        assert_eq!(models[24].id, "deepseek-v4-flash");
    }

    #[test]
    fn test_provider_kind_wire_format() {
        // 序列化为前端期望的 "openai"（而非 rename_all 生成的 "open_ai"）
        assert_eq!(
            serde_json::to_string(&ProviderKind::OpenAi).unwrap(),
            "\"openai\""
        );
        assert_eq!(
            serde_json::to_string(&ProviderKind::Anthropic).unwrap(),
            "\"anthropic\""
        );
        assert_eq!(
            serde_json::from_str::<ProviderKind>("\"openai\"").unwrap(),
            ProviderKind::OpenAi
        );
        assert_eq!(
            serde_json::from_str::<ProviderKind>("\"anthropic\"").unwrap(),
            ProviderKind::Anthropic
        );
    }

    #[test]
    fn slugify_ascii_and_fallback() {
        assert_eq!(slugify("OpenAI"), "openai");
        assert_eq!(slugify("Volcano Ark"), "volcano-ark");
        // 纯中文名无法拼出 ASCII：退化成短随机 id
        let cn = slugify("火山方舟");
        assert!(cn.starts_with("provider-"), "{cn}");

        let existing = vec!["openai".to_string()];
        assert_eq!(unique_id("openai", existing.iter()), "openai-2");
    }
}
