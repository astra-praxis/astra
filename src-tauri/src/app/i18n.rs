//! 宿主侧文案（中文 / 英文）：与前端共用 `src/src/locales/*.json`。
//!
//! 背景：Tauri 命令返回的错误串会被前端直接展示（`String(e)`、错误横幅、
//! 弹窗提示），所以后端自己产出的文案也必须双语。
//!
//! 约定：
//! - **文案唯一来源是前端语言包**（`src/src/locales/{zh,en}.json`），这里用
//!   `include_str!` 编译期嵌入，运行时按 key 查表，避免两套文案各自漂移；
//! - 语言沿用 `settings.language`（`auto` 由系统判定），与运行时 `TextPack` 同源：
//!   启动与保存设置时调 [`set_language`] 刷新；
//! - 占位符用 `{}`，与前端 `t(key, vars)` 完全一致；
//! - 查不到 key 时回退中文，再回退 key 本身（不会出现空白）。

use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

const ZH_JSON: &str = include_str!("../../../src/src/locales/zh.json");
const EN_JSON: &str = include_str!("../../../src/src/locales/en.json");

fn parse(raw: &str) -> HashMap<String, String> {
    serde_json::from_str(raw).unwrap_or_default()
}

fn zh() -> &'static HashMap<String, String> {
    static ZH: OnceLock<HashMap<String, String>> = OnceLock::new();
    ZH.get_or_init(|| parse(ZH_JSON))
}

fn en() -> &'static HashMap<String, String> {
    static EN: OnceLock<HashMap<String, String>> = OnceLock::new();
    EN.get_or_init(|| parse(EN_JSON))
}

/// 当前生效语言（`zh` / `en`），由 [`set_language`] 写入，默认中文
fn language() -> &'static RwLock<String> {
    static LANG: OnceLock<RwLock<String>> = OnceLock::new();
    LANG.get_or_init(|| RwLock::new("zh".to_string()))
}

/// 刷新当前语言（启动时与保存设置后调用）
pub(crate) fn set_language(lang: &str) {
    if let Ok(mut guard) = language().write() {
        *guard = if lang == "en" { "en" } else { "zh" }.to_string();
    }
}

/// 当前语言（`zh` / `en`）
pub(crate) fn current_language() -> String {
    language()
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| "zh".to_string())
}

/// 取当前语言的文案。`vars` 用于替换 `{name}` 占位符。
pub(crate) fn t(key: &str, vars: &[(&str, &str)]) -> String {
    t_in(&current_language(), key, vars)
}

/// 指定语言取文案（诊断 / 单测用）
pub(crate) fn t_in(lang: &str, key: &str, vars: &[(&str, &str)]) -> String {
    let table = if lang == "en" { en() } else { zh() };
    let template = table
        .get(key)
        .or_else(|| zh().get(key))
        .map(|s| s.as_str())
        .unwrap_or(key);
    render(template, vars)
}

/// 单次扫描替换 `{name}`；找不到的占位符原样保留
fn render(template: &str, vars: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('}') {
            Some(end) => {
                let name = &after[..end];
                if let Some((_, value)) = vars.iter().find(|(k, _)| *k == name) {
                    out.push_str(value);
                    rest = &after[end + 1..];
                } else {
                    out.push('{');
                    rest = after;
                }
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_by_language_and_fills_placeholders() {
        assert_eq!(t_in("zh", "skills.dir-not-found", &[]), "技能目录不存在");
        assert_eq!(
            t_in("en", "skills.dir-not-found", &[]),
            "Skill directory not found"
        );
        assert_eq!(
            t_in("en", "skills.read-dir-failed", &[("error", "denied")]),
            "Failed to read the skills directory: denied"
        );
    }

    #[test]
    fn unknown_key_falls_back_to_key_itself() {
        assert_eq!(t_in("en", "no.such.key", &[]), "no.such.key");
    }

    #[test]
    fn unknown_placeholder_is_left_untouched() {
        assert_eq!(
            t_in("en", "skills.read-dir-failed", &[]),
            "Failed to read the skills directory: {error}"
        );
    }
}
