//! 扩展管理（MCP 配置面）：
//!
//! - 读侧走 astra-config 冻结 schema（`load()`，deny_unknown_fields，
//!   解析失败原样暴露给 UI，不让坏配置静默消失）
//! - 写侧统一走 `agent_core::astra_config::edit`（基于 `toml_edit` AST 保留注释与未托管键，
//!   写前 schema 校验 + 原子落盘）
//! - 修改后各会话的下一次对话自动生效：agent_start_run 检测 config.toml
//!   指纹变化并重建缓存 Thread（历史在 SQLite，无损恢复），无需新建会话

pub(crate) mod market;
pub(crate) mod mcp_config_tool;

use agent_core::astra_config::{self, edit};
use serde::Serialize;
use toml_edit::DocumentMut;

// ===== DTO =====

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct McpExtensionInfo {
    pub id: String,
    pub enabled: bool,
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    /// 环境变量名（值在宿主环境，不在配置文件）
    pub env: Vec<String>,
    pub required: bool,
    /// 权限摘要（allow / deny 工具名，其余默认 Confirm）
    pub allow: Vec<String>,
    pub deny: Vec<String>,
    pub call_timeout_secs: u64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionsList {
    pub mcp: Vec<McpExtensionInfo>,
    pub config_path: String,
    /// 配置解析失败时的错误（坏配置也能在 UI 看到，而不是空白）
    pub parse_error: Option<String>,
}

// ===== 读取 =====

#[tauri::command]
pub fn extensions_list() -> Result<ExtensionsList, String> {
    let path = crate::extensions::market::astra_config_path()?;
    let config_path = path.display().to_string();
    let outcome = astra_config::load();
    let cfg = outcome.config;
    Ok(ExtensionsList {
        mcp: cfg
            .mcp
            .servers
            .iter()
            .map(|(id, e)| McpExtensionInfo {
                id: id.clone(),
                enabled: e.enabled,
                transport: e.transport.clone(),
                command: e.command.clone(),
                args: e.args.clone(),
                env: e.env.clone(),
                required: e.required,
                allow: e.permissions.allow.clone(),
                deny: e.permissions.deny.clone(),
                call_timeout_secs: e.limits.call_timeout_secs,
            })
            .collect(),

        config_path,
        // 只有整份文件不可解析（语法级）才算「解析失败」；
        // 单段降级 / 废弃键只是警告，交给顶栏 config-status 横幅，不在这里报错
        parse_error: outcome.error,
    })
}

// ===== 基于 toml_edit 的配置段修改 =====

fn validate_mcp_target(kind: &str, id: &str) -> Result<(), String> {
    if kind != "mcp" {
        return Err(format!("未知扩展类型: {kind}"));
    }
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!("无效的扩展 id: '{id}'"));
    }
    Ok(())
}

fn has_mcp_server(doc: &DocumentMut, id: &str) -> bool {
    doc.get("mcp")
        .and_then(|v| v.as_table_like())
        .and_then(|t| t.get("servers"))
        .and_then(|v| v.as_table_like())
        .and_then(|t| t.get(id))
        .is_some()
}

fn apply_set_enabled(doc: &mut DocumentMut, id: &str, enabled: bool) -> Result<(), String> {
    if !has_mcp_server(doc, id) {
        return Err(format!("配置中未找到段 [mcp.servers.{id}]"));
    }
    edit::set_bool(doc, &["mcp", "servers", id, "enabled"], enabled);
    Ok(())
}

fn apply_remove(doc: &mut DocumentMut, id: &str) -> Result<(), String> {
    if !has_mcp_server(doc, id) {
        return Err(format!("配置中未找到段 [mcp.servers.{id}]"));
    }
    edit::remove(doc, &["mcp", "servers", id]);
    Ok(())
}

fn apply_update(
    doc: &mut DocumentMut,
    id: &str,
    command: &str,
    args: &[String],
    env: &[String],
    required: bool,
) -> Result<(), String> {
    if !has_mcp_server(doc, id) {
        return Err(format!("配置中未找到段 [mcp.servers.{id}]"));
    }
    edit::set_string(doc, &["mcp", "servers", id, "command"], command);
    edit::set_string_array(doc, &["mcp", "servers", id, "args"], args);
    edit::set_string_array(doc, &["mcp", "servers", id, "env"], env);
    edit::set_bool(doc, &["mcp", "servers", id, "required"], required);
    Ok(())
}

fn edit_config_file(
    mutate: impl FnOnce(&mut DocumentMut) -> Result<(), String>,
) -> Result<(), String> {
    let path = crate::extensions::market::astra_config_path()?;
    let home = astra_config::resolve_astra_home();
    let mut doc = edit::load_document(&path).map_err(|e| format!("读取配置失败: {e}"))?;
    mutate(&mut doc)?;
    let new_text = edit::render(&doc);
    edit::validate_text(&new_text, home).map_err(|e| format!("配置校验失败（已拒绝写入）: {e}"))?;
    edit::save_atomic(&path, &new_text).map_err(|e| format!("写入配置失败: {e}"))
}

// ===== 写入命令 =====

/// 启用 / 停用（enabled = false 后装配直接跳过；保存后各会话下次对话自动重建生效）
#[tauri::command]
pub fn extensions_set_enabled(kind: String, id: String, enabled: bool) -> Result<(), String> {
    validate_mcp_target(&kind, &id)?;
    edit_config_file(|doc| apply_set_enabled(doc, &id, enabled))
}

/// 删除扩展配置段（含 permissions / limits 子表）
#[tauri::command]
pub fn extensions_remove(kind: String, id: String) -> Result<(), String> {
    validate_mcp_target(&kind, &id)?;
    edit_config_file(|doc| apply_remove(doc, &id))
}

/// 编辑核心运行参数（command / args / env 名单 / required）。
/// 不动的键（permissions / limits / enabled）原样保留。
#[tauri::command]
pub fn extensions_update(
    kind: String,
    id: String,
    command: String,
    args: Vec<String>,
    env: Vec<String>,
    required: bool,
) -> Result<(), String> {
    validate_mcp_target(&kind, &id)?;
    let command = command.trim().to_string();
    if command.is_empty() {
        return Err("command 不能为空".into());
    }
    let mut cleaned_env = Vec::with_capacity(env.len());
    for name in &env {
        let trimmed = name.trim();
        if trimmed.is_empty() || trimmed.contains('=') {
            return Err(format!(
                "环境变量名无效: '{name}'（只填变量名，值在宿主环境导出）"
            ));
        }
        cleaned_env.push(trimmed.to_string());
    }
    let cleaned_args: Vec<String> = args.iter().map(|s| s.trim().to_string()).collect();
    edit_config_file(|doc| apply_update(doc, &id, &command, &cleaned_args, &cleaned_env, required))
}

// ===== 单测 =====

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "# browser comment\n\
[mcp.servers.browser]\nenabled = true\ncommand = \"npx\"\nargs = [\"-y\", \"@playwright/mcp\"]\n\n\
[mcp.servers.browser.permissions]\nallow = [\"browser_navigate\"]\n\n\
# fs comment\n\
[mcp.servers.fs]\ncommand = \"npx\"\nargs = [\n  \"-y\",\n  \"@modelcontextprotocol/server-filesystem\",\n]\n";

    #[test]
    fn test_set_enabled_existing_key() {
        let mut doc: DocumentMut = SAMPLE.parse().unwrap();
        apply_set_enabled(&mut doc, "browser", false).unwrap();
        let out = edit::render(&doc);
        assert!(out.contains("enabled = false"));
        // 子表不动
        assert!(out.contains("allow = [\"browser_navigate\"]"));
        // 其他段不动
        assert!(out.contains("[mcp.servers.fs]"));
    }

    #[test]
    fn test_set_enabled_missing_key_inserted() {
        let mut doc: DocumentMut = SAMPLE.parse().unwrap();
        apply_set_enabled(&mut doc, "fs", true).unwrap();
        let out = edit::render(&doc);
        assert!(out.contains("[mcp.servers.fs]"));
        assert!(out.contains("enabled = true"));
    }

    #[test]
    fn test_replace_multiline_array() {
        let mut doc: DocumentMut = SAMPLE.parse().unwrap();
        apply_update(
            &mut doc,
            "fs",
            "npx",
            &["-y".into(), "other".into()],
            &[],
            false,
        )
        .unwrap();
        let out = edit::render(&doc);
        assert!(out.contains("args = [\"-y\", \"other\"]"));
        assert!(!out.contains("@modelcontextprotocol/server-filesystem"));
    }

    #[test]
    fn test_remove_section_with_children() {
        let mut doc: DocumentMut = SAMPLE.parse().unwrap();
        apply_remove(&mut doc, "browser").unwrap();
        let out = edit::render(&doc);
        assert!(!out.contains("@playwright/mcp"));
        assert!(!out.contains("browser_navigate"));
        // 后续段与其注释原样保留
        assert!(out.contains("[mcp.servers.fs]"));
        assert!(out.contains("# fs comment"));
    }

    #[test]
    fn test_remove_missing_section_errors() {
        let mut doc: DocumentMut = SAMPLE.parse().unwrap();
        assert!(apply_remove(&mut doc, "nope").is_err());
    }
}
