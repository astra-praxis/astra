//! 路径解析。
//!
//! 本地多账户（accounts/<id>/、账户密码、登录门）与旧布局迁移都已删除：
//! 操作系统当前用户（$HOME）就是隔离边界，`~/.astra` 与 APPDATA 根目录是
//! 唯一位置。
//!
//! - [`data_dir`]：应用私有数据目录（APPDATA/com.astra.app），放会话库、
//!   事件日志等大文件。
//! - [`astra_home`]：`~/.astra`（`ASTRA_HOME` 可覆盖，测试/沙箱用），放
//!   config.toml / secrets.json / ui-state.json。
//! - [`task_scope`]：agent-core 的 opaque 任务归属标签，恒为 detached。

use std::path::PathBuf;

/// 应用数据目录（唯一的私有落盘根）。
pub(crate) fn data_dir(manager: &impl tauri::Manager<tauri::Wry>) -> Result<PathBuf, String> {
    manager
        .path()
        .app_data_dir()
        .map_err(|e| format!("获取应用数据目录失败: {e}"))
}

/// `~/.astra`（ASTRA_HOME 环境变量可覆盖）。
pub(crate) fn astra_home() -> PathBuf {
    agent_core::astra_config::resolve_astra_home()
}

/// 后台任务归属句柄：所有任务同属一个宿主。
pub(crate) fn task_scope() -> agent_core::task::ScopeHandle {
    static SCOPE: std::sync::OnceLock<agent_core::task::ScopeHandle> = std::sync::OnceLock::new();
    SCOPE
        .get_or_init(agent_core::task::ScopeHandle::new)
        .clone()
}
