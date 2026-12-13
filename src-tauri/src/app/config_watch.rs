//! `~/.astra/config.toml` 热重载监听 + 首次启动脚手架。
//!
//! - **脚手架**：首次启动写一份带注释的 config.toml 模板与 `.astra/.gitignore`
//!   （默认忽略密钥/缓存，仅允许纯配置与 Prompt 资产进版本库）。已存在的文件
//!   绝不覆盖。
//! - **热重载**：用 notify 监听 astra_home 目录（编辑器保存常用「临时文件 +
//!   rename」替换，监听目录比监听文件可靠），360ms 去抖后发 `config-changed`
//!   事件；前端收到后重新拉取配置，用户在 Vim/VS Code 里改完保存即刻生效。

use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex};
use std::time::Duration;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// 去抖窗口：编辑器保存常常连发 2~3 个事件。
const DEBOUNCE: Duration = Duration::from_millis(360);

/// 持有 watcher 句柄（drop 即停止监听）。
pub(crate) struct ConfigWatcher {
    _watcher: Mutex<RecommendedWatcher>,
}

fn config_path(home: &Path) -> PathBuf {
    home.join("config.toml")
}

fn touches_config(event: &notify::Event, config: &Path) -> bool {
    event.paths.iter().any(|path| path == config)
}

/// 首次启动的 config.toml 模板（整份都是注释，解析出来 = 全默认）。
const TEMPLATE: &str = r#"# Astra 配置（唯一事实源：CLI / 桌面端 / astra-daemon 共用这一份）
# 密钥不写在这里：api_key 只填引用 "secret:<ns>/<key>"（~/.astra/secrets.json）
# 或 "env:<VAR>"（环境变量）。

# 默认模型：<provider_id>/<model_id>
# [model]
# active  = "openai/gpt-5.2"
# summary = "openai/gpt-4o-mini"   # 可选：后台记忆摘要用的便宜小模型

# [providers.openai]
# label    = "OpenAI"
# kind     = "openai-compatible"   # openai-compatible | anthropic
# base_url = "https://api.openai.com/v1"
# api_key  = "secret:providers/openai"
# models   = ["gpt-5.2", "o4-mini"]

# [tools.search]
# engine   = "duckduckgo"          # bing | duckduckgo | searxng
# endpoint = ""                    # searxng 时必填

# [tools.image_gen]
# enabled  = false
# base_url = "https://api.openai.com/v1"
# model    = "gpt-image-1"
# api_key  = "secret:tools/image_gen"

# [permission]
# preset = "standard"              # standard | strict

# 扩展见 docs/MCP_SPEC.md：
# [mcp.servers.xxx]
"#;

const GITIGNORE: &str = r#"# 默认忽略所有密钥、缓存与运行时文件，仅允许纯配置与 Prompt 资产进版本库
*
!.gitignore
!config.toml
!rules/
!rules/**
!skills/
!skills/**
"#;

/// 首次启动写入模板与 .gitignore（已存在 = 不动）。
pub(crate) fn ensure_scaffold() -> Result<(), String> {
    let home = crate::app::accounts::astra_home();
    std::fs::create_dir_all(&home).map_err(|e| format!("创建 ~/.astra 失败: {e}"))?;

    let config = config_path(&home);
    if !config.exists() {
        std::fs::write(&config, TEMPLATE).map_err(|e| format!("写入 config.toml 模板失败: {e}"))?;
        app_log!(info, "config", "scaffolded {}", config.display());
    }

    let gitignore = home.join(".gitignore");
    if !gitignore.exists() {
        let _ = std::fs::write(&gitignore, GITIGNORE);
    }
    Ok(())
}

/// 配置健康状态（前端顶栏告警用）。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct ConfigStatus {
    pub path: String,
    /// 单段降级 / 未知顶层键等非致命问题
    pub warnings: Vec<String>,
    /// 整份文件不可解析（此时运行时用默认配置，UI 应锁住写回）
    pub error: Option<String>,
}

#[tauri::command]
pub(crate) fn config_status() -> ConfigStatus {
    let outcome = agent_core::astra_config::load();
    ConfigStatus {
        path: outcome.path.display().to_string(),
        warnings: outcome.warnings,
        error: outcome.error,
    }
}

/// 启动监听（app setup 调用一次，句柄交给 Tauri state 保活）。
pub(crate) fn spawn(app: AppHandle) -> Result<ConfigWatcher, String> {
    let home = crate::app::accounts::astra_home();
    std::fs::create_dir_all(&home).map_err(|e| format!("创建 ~/.astra 失败: {e}"))?;
    let config = config_path(&home);

    let (tx, rx) = mpsc::channel();
    let mut watcher = notify::recommended_watcher(move |res| {
        let _ = tx.send(res);
    })
    .map_err(|e| format!("config watcher init failed: {e}"))?;
    watcher
        .watch(&home, RecursiveMode::NonRecursive)
        .map_err(|e| format!("config watcher watch failed: {e}"))?;

    std::thread::Builder::new()
        .name("astra-config-watch".to_string())
        .spawn(move || loop {
            match rx.recv() {
                Err(_) => break,
                Ok(Ok(event)) => {
                    if !touches_config(&event, &config) {
                        continue;
                    }
                    // 去抖：吞掉窗口内后续事件，只发一次
                    while let Ok(Ok(_)) = rx.recv_timeout(DEBOUNCE) {}
                    if let Err(e) = app.emit("config-changed", ()) {
                        app_log!(warn, "config", "emit config-changed failed: {e}");
                    }
                }
                Ok(Err(e)) => app_log!(warn, "config", "watcher error: {e}"),
            }
        })
        .map_err(|e| format!("config watcher thread failed: {e}"))?;

    Ok(ConfigWatcher {
        _watcher: Mutex::new(watcher),
    })
}
