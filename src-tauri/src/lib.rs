// app_log! 宏需要 #[macro_use] 且必须声明在使用它的模块之前
#[macro_use]
mod logging;
mod agent;
mod agent_generation;
mod app;
pub mod cli;
mod extensions;
mod friendly;
mod memory;
mod mobile_bridge;
mod mobile_keys;
mod mobile_relay;
mod net_util;
mod onboard;
mod proc_util;
mod providers;
mod skills;

// 非 panic 版 eprintln!：stderr 写失败（如冷切换后死管道 EPIPE）时静默。
// eprintln! 写失败会 panic；若发生在 panic hook 内则二次 panic 直接 abort。
#[macro_export]
macro_rules! elog {
    ($($arg:tt)*) => {{
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

use tauri::Manager;

// 拆分后的模块在 crate 根的转发绑定（agent 等兄弟模块经 crate:: 访问）
use app::settings::{get_settings, workspace_roots};

// ===== 应用入口 =====

/// 记忆宿主初始化（CME）：加密 SQLite + 主密钥，失败降级 memory-off。
/// setup 阶段调用一次（重复调用会用当前数据目录重建）。
pub(crate) fn init_memory_host(app: &tauri::AppHandle) {
    let settings = get_settings(app.clone());
    // `[model].summary` = "<provider>/<small model>"；存在即开启 agent 摘要
    let summary_ref = settings.memory_summary_ref.clone();
    let agent_summary_client = if settings.memory_agent_summary {
        elog!(
            "[memory] agent summary enabled (model: {})",
            summary_ref.as_deref().unwrap_or("auto")
        );
        app_log!(
            info,
            "memory",
            "agent summary enabled (model: {})",
            summary_ref.as_deref().unwrap_or("auto")
        );
        Some(Box::new(crate::memory::host::HostAgentSummaryClient::new(
            app.clone(),
            summary_ref.clone(),
        ))
            as Box<dyn astra_memory::cme::compactor::AgentSummaryClient>)
    } else {
        None
    };
    // 同一开关（agent 摘要）同时控制提炼路径（W1）与 supersedes 语义确认（W2）：
    // 都复用宿主 agent LLM 通道，失败各自降级。
    let agent_extraction_client = if settings.memory_agent_summary {
        Some(
            Box::new(crate::memory::host::HostAgentExtractionClient::new(
                app.clone(),
                summary_ref.clone(),
            )) as Box<dyn astra_memory::cme::extract::AgentExtractionClient>,
        )
    } else {
        None
    };
    let supersede_reviewer = if settings.memory_agent_summary {
        Some(Box::new(crate::memory::host::HostSupersedeReviewer::new(
            app.clone(),
            summary_ref.clone(),
        ))
            as Box<dyn astra_memory::cme::consolidate::SupersedeReviewer>)
    } else {
        None
    };
    let reconciliation_judge = if settings.memory_agent_summary {
        Some(Box::new(crate::memory::host::HostReconciliationJudge::new(
            app.clone(),
            summary_ref,
        ))
            as Box<dyn crate::memory::reconcile::ReconciliationJudge>)
    } else {
        None
    };
    match app::accounts::data_dir(app) {
        Ok(dir) => {
            match crate::memory::host::MemoryHost::init(
                &dir,
                crate::memory::host::MemoryInitOptions {
                    agent_summary_client,
                    agent_extraction_client,
                    supersede_reviewer,
                    reconciliation_judge,
                },
            ) {
                Ok(host) => {
                    if let Ok(mut guard) = app.state::<agent::AgentState>().memory.write() {
                        *guard = Some(host);
                    }
                    app_log!(info, "memory", "host init ok");
                }
                Err(error) => {
                    elog!("[memory] init failed, memory disabled: {error}");
                    app_log!(error, "memory", "init failed, memory disabled: {error}");
                }
            }
        }
        Err(error) => {
            elog!("[memory] app_data_dir unavailable, memory disabled: {error}");
            app_log!(error, "memory", "app_data_dir unavailable: {error}");
        }
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Panic 落盘：Windows GUI 子系统无控制台，panic 信息默认无人可见，
    // 启动即崩时连应用日志都来不及建。写临时目录固定文件（%TEMP%\astra-panic.log），
    // 任何机器崩溃后用户都能直接反馈该文件。stderr 同步保留（CI 重定向可捕获）。
    std::panic::set_hook(Box::new(|info| {
        let msg = format!("panicked: {info}\n");
        // panic hook 内绝不能 panic：不用 eprintln!/elog!（writeln! 失败静默）
        {
            use std::io::Write;
            let _ = std::io::stderr().write_all(msg.as_bytes());
        }
        crate::logging::log("error", "panic", info.to_string().trim());
        let log = std::env::temp_dir().join("astra-panic.log");
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
        {
            use std::io::Write;
            let _ = f.write_all(msg.as_bytes());
        }
    }));

    // Logging: surface tracing output (agent-core recall failures/skips were
    // invisible before). ASTRA_LOG overrides; default info level.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .try_init();

    tauri::Builder::default()
        .manage(memory::indexer::IndexCancelFlag(
            std::sync::atomic::AtomicBool::new(false),
        ))
        .manage(agent::AgentState::default())
        .manage(mobile_bridge::MobileBridgeState::default())
        // 单实例必须最先注册：第二实例在任何窗口创建之前就被终止（Windows
        // 上 WebView2 冷启动慢，用户连点会拉起多个实例，pid 文件锁在
        // setup 里检查来不及且存在竞态）。回调里聚焦已有主窗口。
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            use tauri::Manager;
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.show();
                let _ = window.set_focus();
            }
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_fs::init())
        .setup(|app| {
            use tauri::{
                menu::{Menu, MenuItem},
                tray::TrayIconBuilder,
                Manager,
            };

            // ===== 单实例锁 =====
            let app_root = match app.path().app_data_dir() {
                Ok(dir) => dir,
                Err(e) => {
                    elog!("[app] app_data_dir unavailable: {e}");
                    std::process::exit(1);
                }
            };
            match app::instance_lock::InstanceLock::acquire(&app_root) {
                Ok(lock) => {
                    app.manage(app::instance_lock::InstanceLockState(
                        std::sync::Mutex::new(lock),
                    ));
                }
                Err(e) => {
                    elog!("[app] {e}");
                    std::process::exit(1);
                }
            }

            // 宿主侧文案语言：与运行时 TextPack 同源（设置 auto 时跟随系统）
            app::i18n::set_language(app::settings::effective_language(app.handle()));

            // 首次启动：带注释的 config.toml 模板 + .gitignore（不覆盖已有）
            if let Err(e) = app::config_watch::ensure_scaffold() {
                elog!("[config] scaffold failed: {e}");
            }
            // 旧多账户时期留下的 ASTRA_HOME 会静默把读写重定向到 accounts/<id>/astra-home：
            // 不改行为，但留一条醒目日志，避免以后再踩「配置改了不生效」。
            if let Ok(home) = std::env::var("ASTRA_HOME") {
                if home.contains("/accounts/") || home.contains("\\accounts\\") {
                    app_log!(
                        warn,
                        "config",
                        "ASTRA_HOME points into a legacy accounts dir ({home}); all config reads/writes go there. Unset ASTRA_HOME to use ~/.astra."
                    );
                }
            }
            // 主密钥定位种子：老版本在应用数据目录，新版本与 secrets.json 同放
            // ~/.astra（不删源：旧 memory.key 仍能解开）
            app::secret::seed_kek_from(&app_root, &app::accounts::astra_home());
            // 外部编辑器改 config.toml → 360ms 去抖后发 config-changed
            match app::config_watch::spawn(app.handle().clone()) {
                Ok(watcher) => {
                    app.manage(watcher);
                }
                Err(e) => {
                    elog!("[config] watcher failed: {e}");
                    app_log!(warn, "config", "watcher failed: {e}");
                }
            }

            // 功能点落盘日志：Windows GUI 无控制台，关键事件写
            // %APPDATA%\com.astra.app\astra.log，用户可直接反馈该文件。
            if let Ok(dir) = app::accounts::data_dir(&*app) {
                logging::init(&dir);
                app_log!(
                    info,
                    "app",
                    "astra start v{} ({} {})",
                    env!("CARGO_PKG_VERSION"),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                );
                // Phase 1B：接入 SqliteTaskStore 并恢复历史任务（失败降级内存态，不阻断启动）
                if let Err(error) = tauri::async_runtime::block_on(
                    app.state::<agent::AgentState>().restore_tasks(&dir),
                ) {
                    elog!("[tasks] restore failed, using in-memory task manager: {error}");
                    app_log!(
                        warn,
                        "tasks",
                        "restore failed, using in-memory fallback: {error}"
                    );
                } else {
                    app_log!(info, "tasks", "task store restored");
                }
            }

            // 记忆宿主初始化（astra-memory CME）：加密 SQLite + 主密钥文件。
            // 失败降级为 memory-off：agent 照常运行（无 recall 注入）。
            // 摘要路径开关（memory_agent_summary）重启后生效；开启时用
            // settings 里指定的 provider（或自动选第一个可用的）做总结。
            init_memory_host(app.handle());

            // 手机中继断线自动重连（原挂在登录/解锁成功后，拍扁账户后启动即拉起）
            tauri::async_runtime::spawn(mobile_relay::relay_auto_resume(app.handle().clone()));

            // 内置技能（astra-memory 记忆指南 + astra-find-skills 找装技能）：
            // 技能库中已有同名技能时不覆盖，用户修改优先。best-effort。
            if let Err(error) = skills::user::ensure_builtin_skills(app.handle()) {
                elog!("[skills] builtin memory skill install failed: {error}");
                app_log!(error, "skills", "builtin skills install failed: {error}");
            }

            // 用户全局规则模板（~/.astra/rules/global.md）：首次安装生成一份注释模板，
            // 已存在不覆盖；always_apply 时由 agent::rules 注入每次会话。best-effort。
            if let Err(error) = agent::rules::ensure_global_rules_template() {
                elog!("[rules] global rules template init failed: {error}");
                app_log!(error, "rules", "global rules template init failed: {error}");
            }

            let show_item = MenuItem::with_id(app, "show", "显示窗口", true, None::<&str>)?;
            let separator = tauri::menu::PredefinedMenuItem::separator(app)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出", true, Some("CmdOrCtrl+Q"))?;
            let menu = Menu::with_items(app, &[&show_item, &separator, &quit_item])?;

            let mut tray_builder = TrayIconBuilder::new().tooltip("Astra").menu(&menu);
            if let Ok(decoded) = image::load_from_memory_with_format(
                include_bytes!("../icons/tray-icon.png"),
                image::ImageFormat::Png,
            ) {
                let rgba = decoded.to_rgba8();
                let (w, h) = rgba.dimensions();
                tray_builder = tray_builder.icon(tauri::image::Image::new_owned(
                    rgba.into_raw(),
                    w,
                    h,
                ));
            } else if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _tray = tray_builder
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "quit" => {
                        app.exit(0);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    use tauri::tray::{MouseButton, MouseButtonState, TrayIconEvent};
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        let app = tray.app_handle();
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                })
                .build(app)?;

            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    // 主窗口点关闭 → 隐藏到托盘（常驻）；其他窗口（如 Serve
                    // 控制台子窗口）照常真正关闭，否则 X 无效且外链页面
                    // 的轮询/Webview 一直存活。
                    if window.label() == "main" {
                        app_log!(
                            info,
                            "window",
                            "close requested: label=main -> hide to tray"
                        );
                        window.hide().ok();
                        api.prevent_close();
                    } else {
                        app_log!(
                            info,
                            "window",
                            "close requested: label={} -> real close",
                            window.label()
                        );
                    }
                }
                tauri::WindowEvent::Destroyed => {
                    app_log!(info, "window", "destroyed: label={}", window.label());
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            greet,
            logging::frontend_log,
            logging::read_recent_logs,
            app::workspace::scan_workspace,
            app::workspace::list_project_files,
            app::workspace::list_dir_entries,
            app::workspace::create_project,
            app::workspace::file_meta,
            app::settings::get_settings,
            app::settings::get_effective_language,
            app::settings::save_settings,
            app::settings::open_in_editor,
            app::file_preview::preview_read_file,
            app::file_preview::preview_file_thumb,
            app::file_preview::path_exists,
            app::command_runner::run_command,
            app::settings::get_preset_editors,
            skills::registry::list_skills,
            skills::registry::delete_skill,
            skills::registry::read_skill_doc,
            skills::registry::update_skill,
            skills::registry::update_all_skills,
            app::workspace::agent_read_project_file,
            app::settings::add_workspace,
            app::settings::remove_workspace,
            app::settings::set_active_workspace,
            app::config_watch::config_status,
            app::window::minimize_to_tray,
            app::window::drag_window,
            app::window::set_window_background,
            // Providers
            providers::list_providers,
            providers::save_provider,
            providers::delete_provider,
            providers::fetch_provider_models,
            providers::fetch_provider_models_by_id,
            providers::get_reasoning_effort,
            providers::set_reasoning_effort,
            providers::set_active_model,
            providers::set_summary_model,
            providers::get_provider,
            // Agent
            agent::run::agent_start_run,
            agent::images::agent_normalize_image,
            agent::commands::agent_cancel,
            agent::commands::agent_permission_decide,
            agent::commands::agent_permission_policies,
            agent::commands::agent_question_answer,
            agent::commands::agent_set_auto_mode,
            agent::commands::agent_reset_session,
            agent::status::agent_status,
            agent::events::agent_recent_events,
            agent::artifacts::agent_spill_paste,
            agent::artifacts::agent_import_pasted_files,
            agent::artifacts::agent_save_upload,
            // Agent Generation（多模态 M5：生成供应商配置）
            agent_generation::generation_get_config,
            agent_generation::generation_set_config,
            agent_generation::media_read_asset,
            agent_generation::media_open_asset,
            // Agent Checkpoints
            agent::checkpoints::agent_checkpoint_list,
            agent::checkpoints::agent_checkpoint_create,
            agent::checkpoints::agent_checkpoint_restore,
            agent::checkpoints::agent_rewind_to_user_message,
            // Agent Artifacts（ARTIFACT_SPEC：产物元数据登记）
            // Agent ChangeSet（FileChanges 卡片：查询 / diff / 恢复）
            agent::changes::agent_change_sets,
            agent::changes::agent_change_diff,
            agent::changes::agent_change_restore,
            // Memory（astra-memory 集成：recall 注入 + 显式管理）
            memory::host::memory_status,
            memory::host::memory_search,
            memory::host::memory_remember,
            memory::host::memory_forget,
            // 手机遥控桥（LAN 配对 + WS 镜像 + 队列转发）
            mobile_bridge::mobile_bridge_start,
            mobile_bridge::mobile_bridge_stop,
            mobile_bridge::mobile_bridge_status,
            mobile_bridge::mobile_bridge_push_queue,
            mobile_bridge::mobile_bridge_push_view,
            mobile_bridge::mobile_bridge_push_event,
            mobile_bridge::mobile_bridge_server_event,
            mobile_bridge::mobile_bridge_key_create,
            mobile_bridge::mobile_bridge_key_list,
            mobile_bridge::mobile_bridge_key_revoke,
            mobile_bridge::mobile_bridge_key_delete,
            mobile_relay::mobile_bridge_relay_start,
            mobile_relay::mobile_bridge_relay_stop,
            mobile_relay::mobile_relay_config_get,
            mobile_relay::mobile_relay_config_save,
            // Agent Sessions
            agent::sessions::list_agent_sessions,
            agent::sessions::save_agent_session,
            agent::sessions::delete_agent_session,
            agent::sessions::agent_archive_session,
            // Agent Preview（后台任务预览窗口）
            agent::preview::agent_preview_tasks,
            agent::preview::agent_open_preview,
            // 运行中子任务（Agent 页执行时间胶囊）与并行协作任务组（TaskGroup）
            agent::preview::agent_tasks_running,
            agent::preview::agent_task_groups,
            agent::preview::agent_task_result,
            agent::preview::agent_task_cancel,
            // User Skills
            skills::user::list_user_skills,
            skills::user::create_user_skill,
            skills::user::import_user_skill,
            skills::user::sync_global_skills,
            skills::user::list_user_skill_files,
            skills::user::read_user_skill_file,
            skills::user::write_user_skill_file,
            skills::user::delete_user_skill_file,
            skills::user::delete_user_skill,
            // Extensions 市场（状态展示；安装走 Agent 对话）
            extensions::market::market_status,
            // Extensions 管理（MCP 启停、编辑、删除）
            extensions::extensions_list,
            extensions::extensions_set_enabled,
            extensions::extensions_remove,
            extensions::extensions_update,
            agent::commands::agent_unload_all_sessions,
            agent::status::extensions_runtime_status,
            // Embedding
            memory::embedding::embed_text,
            memory::embedding::test_embedding_source,
            // Vector Store
            memory::vector_store::store_chunks,
            memory::vector_store::delete_project_index,
            memory::vector_store::search_similar,
            memory::vector_store::get_index_stats,
            // Indexer
            memory::indexer::index_project,
            memory::indexer::cancel_index,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
// ===== 保留默认 greet =====

#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {}! You've been greeted from Rust!", name)
}
