//! 规则层：内置工程底线 + 用户全局规则（`~/.astra/rules/global.md`）。
//!
//! 分两层，职责不同：
//! - **内置隐式规则**：编译进二进制、不落盘，任何会话都追加到系统提示词末尾。
//!   只放不可协商的底线（最小改动、密钥零容忍），不放风格偏好。
//! - **用户全局规则**：首次启动在 `~/.astra/rules/global.md` 生成一份带注释的
//!   模板，用户按自己的习惯改；带 `always_apply: true` 时自动注入每次会话。
//!
//! 语言规则按仓库/用户消息判断，不在这里强制；这里只给通用的工程底线。
//! 特定语言的规范（如 Rust 的 unwrap 禁令）不放内置层，走 `astra rule add rust`
//! 这类按需模板，避免给不用该技术栈的用户塞无关内容。

use std::fs;
use std::path::{Path, PathBuf};

use crate::app::i18n;

// ===== 内置隐式规则（编译期常量，不落盘）=====

const BUILTIN_RULES_ZH: &str = "\
## 工程底线（不可协商）

- **最小改动**：只修改与当前任务直接相关的代码。不顺手格式化无关文件、不重排 import、
  不删改用户原有的注释；发现的其他问题只提出，不擅自修改。
- **密钥零容忍**：任何情况下都不把 API Key、Token、密码、私钥写进源码或普通配置文件
  （包括 `config.toml`、示例文件、测试夹具）。需要凭据时用环境变量或用户已有的配置目录，
  并在回复里提醒用户如何注入。";

const BUILTIN_RULES_EN: &str = "\
## Engineering floor (non-negotiable)

- **Minimal change**: touch only code directly related to the task. Do not reformat unrelated
  files, reorder imports, or remove the user's existing comments; report other issues instead
  of fixing them on your own.
- **Zero tolerance for secrets**: never write API keys, tokens, passwords, or private keys into
  source code or ordinary config files (including `config.toml`, samples, and test fixtures).
  Use environment variables or the user's existing config directory, and tell the user how to
  provide the value.";

/// 全局规则文件的默认模板（首次启动落盘，用户可自由修改）
const GLOBAL_RULES_TEMPLATE: &str = r#"# 全局规则（astra）

> 这里写**个人习惯**，每条一行，以 `- ` 开头。
> `always_apply: true` 时每次会话都会注入系统提示词；改成 `false` 即临时停用。
> 语言规范（Rust/Python/TS…）不要写在这里，按需安装对应技能或规则模板。

---
description: "个人全局交互与编码通用偏好"
always_apply: true
---

- 默认使用简体中文与我交流，代码注释和 Git Commit 保持与原仓库语言一致。
- 修改完代码后，优先运行最小范围的单测或类型检查验证，不要每次都跑全量耗时测试。
"#;

fn is_en() -> bool {
    i18n::current_language() == "en"
}

/// 内置工程底线（按界面语言）
pub(crate) fn builtin_rules() -> &'static str {
    if is_en() {
        BUILTIN_RULES_EN
    } else {
        BUILTIN_RULES_ZH
    }
}

/// 全局规则文件路径：`<astra_home>/rules/global.md`
pub(crate) fn global_rules_path() -> PathBuf {
    agent_core::astra_config::resolve_astra_home()
        .join("rules")
        .join("global.md")
}

/// 读取用户全局规则正文；`always_apply` 非 true 或文件缺失时返回 None。
/// 返回内容已去掉 frontmatter 与首尾空白。
pub(crate) fn load_global_rules() -> Option<String> {
    load_global_rules_at(&global_rules_path())
}

pub(crate) fn load_global_rules_at(path: &Path) -> Option<String> {
    let content = fs::read_to_string(path).ok()?;
    let always = agent_core::skill_tools::parse_frontmatter_field(&content, "always_apply");
    if always.trim() != "true" {
        return None;
    }
    let body = strip_frontmatter(&content).trim().to_string();
    if body.is_empty() {
        None
    } else {
        Some(body)
    }
}

/// 拼成要追加到系统提示词末尾的一节；内置规则恒在，全局规则按需。
pub(crate) fn prompt_section() -> String {
    let mut out = String::from("\n\n");
    out.push_str(builtin_rules());
    if let Some(global) = load_global_rules() {
        out.push_str("\n\n## ");
        out.push_str(if is_en() {
            "User global rules"
        } else {
            "用户全局规则"
        });
        out.push_str("\n\n");
        out.push_str(&global);
    }
    out.push('\n');
    out
}

/// 首次启动生成全局规则模板；文件已存在时不覆盖。
pub(crate) fn ensure_global_rules_template() -> Result<(), String> {
    ensure_global_rules_template_at(&global_rules_path())
}

fn ensure_global_rules_template_at(path: &Path) -> Result<(), String> {
    if path.is_file() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("创建 rules 目录失败: {e}"))?;
    }
    fs::write(path, GLOBAL_RULES_TEMPLATE).map_err(|e| format!("写入全局规则模板失败: {e}"))
}

/// 去掉 `---` 包裹的 frontmatter（保留正文原样）
fn strip_frontmatter(content: &str) -> &str {
    let trimmed = content.trim_start();
    let Some(rest) = trimmed.strip_prefix("---") else {
        return content;
    };
    match rest.find("\n---") {
        Some(idx) => &rest[idx + 4..],
        None => content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("astra-rules-{label}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("global.md")
    }

    #[test]
    fn strip_frontmatter_keeps_body() {
        let doc = "---\nalways_apply: true\n---\n\n- 规则一\n- 规则二\n";
        assert_eq!(strip_frontmatter(doc).trim(), "- 规则一\n- 规则二");
    }

    #[test]
    fn loads_rules_only_when_always_apply() {
        let path = temp_file("load");
        fs::write(&path, "---\nalways_apply: true\n---\n- 规则一\n").unwrap();
        assert_eq!(load_global_rules_at(&path).as_deref(), Some("- 规则一"));

        fs::write(&path, "---\nalways_apply: false\n---\n- 规则一\n").unwrap();
        assert!(load_global_rules_at(&path).is_none());

        fs::write(&path, "- 没有 frontmatter\n").unwrap();
        assert!(load_global_rules_at(&path).is_none());
    }

    #[test]
    fn template_seeded_once() {
        let path = temp_file("seed");
        ensure_global_rules_template_at(&path).unwrap();
        let first = fs::read_to_string(&path).unwrap();
        assert!(first.contains("always_apply: true"));

        fs::write(&path, "user-edited").unwrap();
        ensure_global_rules_template_at(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "user-edited");
    }

    #[test]
    fn prompt_section_contains_floor_rules() {
        let section = prompt_section();
        assert!(section.starts_with("\n\n"));
        assert!(section.contains("最小改动") || section.contains("Minimal change"));
        assert!(section.contains("密钥") || section.contains("secrets"));
    }
}
