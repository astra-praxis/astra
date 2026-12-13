use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use agent_core::astra_config::edit;

// ===== 配置（config.toml 的 [tools.image_gen]）=====

/// 生成供应商配置；段缺失 = 默认值（disabled）。密钥存 secrets.json。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GenerationConfig {
    pub enabled: bool,
    pub base_url: String,
    pub api_key: String,
    pub model_id: String,
}

impl GenerationConfig {
    /// 归一化（trim + 去尾部 /），写入前调用
    pub(crate) fn normalized(mut self) -> Self {
        self.base_url = self.base_url.trim().trim_end_matches('/').to_string();
        self.api_key = self.api_key.trim().to_string();
        self.model_id = self.model_id.trim().to_string();
        self
    }

    /// enabled 且配置完整（api_key / model_id 非空）才可用
    pub(crate) fn usable(&self) -> bool {
        self.enabled && !self.api_key.is_empty() && !self.model_id.is_empty()
    }
}

/// secrets.json 里生图密钥的命名空间 / 键。
const SECRET_NS: &str = "tools";
const SECRET_KEY: &str = "image_gen";

fn astra_home() -> PathBuf {
    crate::app::accounts::astra_home()
}

fn config_path(home: &Path) -> PathBuf {
    home.join("config.toml")
}

/// 从 config.toml + secrets.json 读生图配置（坏配置按默认值处理）。
pub fn load_config(_app: &AppHandle) -> GenerationConfig {
    let home = astra_home();
    let cfg = agent_core::astra_config::load().config;
    let section = cfg.tools.image_gen;
    let api_key = section
        .api_key
        .as_deref()
        .map(|raw| crate::app::secret::resolve_key_ref(&home, raw))
        .unwrap_or_default();
    GenerationConfig {
        enabled: section.enabled,
        base_url: section.base_url.unwrap_or_default(),
        api_key,
        model_id: section.model.unwrap_or_default(),
    }
}

#[tauri::command]
pub fn generation_get_config(app: AppHandle) -> Result<GenerationConfig, String> {
    Ok(load_config(&app))
}

/// 保存生图配置：结构与开关进 `[tools.image_gen]`，密钥进 secrets.json。
/// 新配置对之后新建的会话生效（已开 Thread 的工具集合冻结）。
#[tauri::command]
pub fn generation_set_config(_app: AppHandle, config: GenerationConfig) -> Result<(), String> {
    let config = config.normalized();
    let home = astra_home();
    let path = config_path(&home);

    let key_ref = if config.api_key.is_empty() {
        String::new()
    } else {
        crate::app::secret::set_secret(&home, SECRET_NS, SECRET_KEY, &config.api_key)?;
        format!("secret:{SECRET_NS}/{SECRET_KEY}")
    };

    edit::update(&path, home, |doc| {
        const BASE: [&str; 2] = ["tools", "image_gen"];
        edit::set_bool(doc, &[BASE[0], BASE[1], "enabled"], config.enabled);
        if config.base_url.is_empty() {
            edit::remove(doc, &[BASE[0], BASE[1], "base_url"]);
        } else {
            edit::set_string(doc, &[BASE[0], BASE[1], "base_url"], &config.base_url);
        }
        if config.model_id.is_empty() {
            edit::remove(doc, &[BASE[0], BASE[1], "model"]);
        } else {
            edit::set_string(doc, &[BASE[0], BASE[1], "model"], &config.model_id);
        }
        if key_ref.is_empty() {
            edit::remove(doc, &[BASE[0], BASE[1], "api_key"]);
        } else {
            edit::set_string(doc, &[BASE[0], BASE[1], "api_key"], &key_ref);
        }
        Ok(())
    })
    .map_err(|e| format!("写入 config.toml 失败: {e}"))
}
