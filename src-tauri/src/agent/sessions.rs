use crate::agent::AgentState;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use super::session_store;

// ===== 类型 =====

/// Agent 会话历史记录（持久化在 `agent_threads.sqlite3` 的 `ui_sessions` 表）。
/// entries 存前端条目流的原始 JSON（消息/工具卡/权限卡），恢复时原样回放。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSession {
    pub id: String,
    /// 绑定的项目路径（空 = 纯聊天）
    pub project_path: String,
    pub project_name: String,
    /// 首条用户消息截断，作列表标题
    pub title: String,
    pub entries: serde_json::Value,
    pub created_at: u64,
    pub updated_at: u64,
    /// 归档标记：true 时前端历史面板默认隐藏（历史不再物理删除，只归档）
    #[serde(default)]
    pub archived: bool,
}

// ===== Tauri 命令 =====

/// 列出所有 Agent 会话（按更新时间倒序）
#[tauri::command]
pub async fn list_agent_sessions(
    app: AppHandle,
    state: State<'_, AgentState>,
) -> Result<Vec<AgentSession>, String> {
    let _files = state.session_files.lock().await;
    let data_dir = crate::app::accounts::data_dir(&app)?;
    tokio::task::spawn_blocking(move || session_store::list_sessions(&data_dir))
        .await
        .map_err(|e| format!("会话存储任务异常: {e}"))?
}

/// 保存 Agent 会话（按 id upsert；id 由前端生成并保持稳定）
#[tauri::command]
pub async fn save_agent_session(
    app: AppHandle,
    state: State<'_, AgentState>,
    id: String,
    project_path: String,
    project_name: String,
    title: String,
    entries: serde_json::Value,
) -> Result<AgentSession, String> {
    let deleted = state.session_files.lock().await;
    if deleted.contains(&id) {
        return Err("Cannot save a deleted agent session".into());
    }
    let data_dir = crate::app::accounts::data_dir(&app)?;
    tokio::task::spawn_blocking(move || {
        session_store::upsert_session(&data_dir, id, project_path, project_name, title, entries)
    })
    .await
    .map_err(|e| format!("会话存储任务异常: {e}"))?
}

/// 归档 / 取消归档 Agent 会话（历史不再物理删除，只打标记；
/// 归档的会话由前端在历史面板默认隐藏，可随时恢复）
#[tauri::command]
pub async fn agent_archive_session(
    app: AppHandle,
    state: State<'_, AgentState>,
    id: String,
    archived: bool,
) -> Result<(), String> {
    let _deleted = state.session_files.lock().await;
    let data_dir = crate::app::accounts::data_dir(&app)?;
    tokio::task::spawn_blocking(move || {
        session_store::set_session_archived(&data_dir, &id, archived)
    })
    .await
    .map_err(|e| format!("会话存储任务异常: {e}"))?
}

/// 删除 Agent 会话
#[tauri::command]
pub async fn delete_agent_session(
    app: AppHandle,
    state: State<'_, AgentState>,
    id: String,
) -> Result<(), String> {
    // Reject rather than race any active Run, including its cancelled write tail.
    let mut threads = state
        .threads
        .try_lock()
        .map_err(|_| "Agent is running or draining; wait before deleting".to_string())?;
    let mut deleted = state.session_files.lock().await;
    let directory = crate::app::accounts::data_dir(&app)?;
    threads
        .open(&directory, std::sync::Arc::clone(&state.persistence_errors))
        .await?;
    threads.delete(&id).await?;
    // 释放该会话登记的扩展 manager（MCP 子进程随 Arc 归零结束）。
    state.extensions.lock().await.remove(&id);
    // 该会话的 MCP 任务连接随 manager 释放；后端路由表同步摘除，
    // 在册任务下次 refresh 收敛 Failed（D7 有界失败）。
    state.mcp_tasks.unregister_session(&id).await;
    // A failed write can be retried; never permit a delayed save to resurrect it.
    deleted.insert(id.clone());
    state
        .persistence_errors
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&id);
    tokio::task::spawn_blocking(move || session_store::delete_session(&directory, &id))
        .await
        .map_err(|e| format!("会话存储任务异常: {e}"))?
}
