//! 系统提示词与发往模型的纯文本统一收口层。
//!
//! 模板文件位于 `src-tauri/prompts/`，编译期经 `include_str!` 内嵌（零运行时 IO）。
//! 中英各一份（`*.zh.md` / `*.en.md`），按当前界面语言选择，与 `app::i18n` 同源。
//!
//! 占位符：
//! - `{app_name}`：应用名（[`APP_NAME`]）
//! - `{confirm_policy}`：按**当前放权级别**生成的确认策略说明
//!   （`off` 每次都问 / `project`·`workspace` 界内自动放行 / `all` 全放行且要求先说明意图）
//!
//! 修改提示词：直接编辑 `prompts/` 下的模板文件后重新编译即可，无需动 Rust 代码。
//! 全量清单（含 agent-core 侧发往模型的文本）见模块注释与 `prompts/` 目录。

use crate::agent::permissions::AutoMode;
use crate::app::i18n;

/// 应用名（提示词中的品牌名占位符，改这一处即全局生效）
pub const APP_NAME: &str = "astra";

const SYSTEM_PROMPT_ZH: &str = include_str!("../../prompts/agent_system_prompt.zh.md");
const SYSTEM_PROMPT_EN: &str = include_str!("../../prompts/agent_system_prompt.en.md");
const SKILLS_SECTION_ZH: &str = include_str!("../../prompts/agent_skills_section.zh.md");
const SKILLS_SECTION_EN: &str = include_str!("../../prompts/agent_skills_section.en.md");
const SUBAGENT_PROMPT_ZH: &str = include_str!("../../prompts/subagent_child_prompt.zh.md");
const SUBAGENT_PROMPT_EN: &str = include_str!("../../prompts/subagent_child_prompt.en.md");

// ===== 确认策略说明（按放权级别生成）=====

const CONFIRM_OFF_ZH: &str = "写文件、执行命令等有副作用的操作会弹出确认卡，等用户批准后再继续。";
const CONFIRM_PROJECT_ZH: &str =
    "当前项目目录内的文件读写等路径操作会自动放行；越界操作和其它有副作用的操作仍会弹出确认卡。";
const CONFIRM_WORKSPACE_ZH: &str =
    "已添加工作空间内的路径操作会自动放行；越界操作和其它有副作用的操作仍会弹出确认卡。";
const CONFIRM_ALL_ZH: &str = "当前是「全部放行」模式：有副作用的操作不会弹出确认卡，因此每次执行前必须先说明你要做什么、会影响哪些文件。";

const CONFIRM_OFF_EN: &str =
    "Operations with side effects (writing files, running commands, …) show a confirmation card; wait for the user's approval before continuing.";
const CONFIRM_PROJECT_EN: &str =
    "Path operations inside the current project directory are auto-approved; operations outside it and other side-effecting actions still show a confirmation card.";
const CONFIRM_WORKSPACE_EN: &str =
    "Path operations inside the configured workspaces are auto-approved; operations outside them and other side-effecting actions still show a confirmation card.";
const CONFIRM_ALL_EN: &str = "Autonomy is set to \"allow all\": side-effecting operations do not show a confirmation card, so always state what you are about to do and which files it affects before acting.";

fn confirm_policy(lang: &str, mode: AutoMode) -> &'static str {
    let en = lang == "en";
    match mode {
        AutoMode::Off => {
            if en {
                CONFIRM_OFF_EN
            } else {
                CONFIRM_OFF_ZH
            }
        }
        AutoMode::Project => {
            if en {
                CONFIRM_PROJECT_EN
            } else {
                CONFIRM_PROJECT_ZH
            }
        }
        AutoMode::Workspace => {
            if en {
                CONFIRM_WORKSPACE_EN
            } else {
                CONFIRM_WORKSPACE_ZH
            }
        }
        AutoMode::All => {
            if en {
                CONFIRM_ALL_EN
            } else {
                CONFIRM_ALL_ZH
            }
        }
    }
}

// ===== 对外入口 =====

/// Agent 默认系统提示词（当前界面语言）。用户在 Agent 页 Settings 手填的
/// 系统提示会整体覆盖它。
pub fn agent_system_prompt(mode: AutoMode) -> String {
    agent_system_prompt_in(&i18n::current_language(), mode)
}

/// 指定语言生成系统提示词（单测 / 诊断用，避免依赖全局语言状态）
pub(crate) fn agent_system_prompt_in(lang: &str, mode: AutoMode) -> String {
    let template = if lang == "en" {
        SYSTEM_PROMPT_EN
    } else {
        SYSTEM_PROMPT_ZH
    };
    render(template).replace("{confirm_policy}", confirm_policy(lang, mode))
}

/// 系统提示词中的技能库列表节头（当前界面语言）。
/// 以 "\n\n" 起始；技能条目由调用方按 `- 名称: 描述` 逐行追加。
pub fn agent_skills_section() -> String {
    agent_skills_section_in(&i18n::current_language())
}

pub(crate) fn agent_skills_section_in(lang: &str) -> String {
    let template = if lang == "en" {
        SKILLS_SECTION_EN
    } else {
        SKILLS_SECTION_ZH
    };
    format!("\n\n{}\n", render(template))
}

/// 子 Agent 委托的子任务系统提示词模板（SUBAGENT_SPEC，宿主注入，
/// core 不硬编码 prompt）。经 DelegationCoordinator 与执行约束合并。
pub fn subagent_child_system_prompt() -> String {
    subagent_child_system_prompt_in(&i18n::current_language())
}

pub(crate) fn subagent_child_system_prompt_in(lang: &str) -> String {
    let template = if lang == "en" {
        SUBAGENT_PROMPT_EN
    } else {
        SUBAGENT_PROMPT_ZH
    };
    render(template)
}

/// 模板渲染：填充 {app_name} 占位符，并去掉模板文件首尾多余空白
fn render(template: &str) -> String {
    template
        .trim()
        // 仓库检出为 CRLF 时（core.autocrlf=true），模板里同样会混入 \r，
        // 统一剥掉保证断言与拼接后的文本形状稳定
        .replace('\r', "")
        .replace("{app_name}", APP_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_fills_app_name_and_confirm_policy() {
        for lang in ["zh", "en"] {
            for mode in [
                AutoMode::Off,
                AutoMode::Project,
                AutoMode::Workspace,
                AutoMode::All,
            ] {
                let p = agent_system_prompt_in(lang, mode);
                assert!(!p.contains("{app_name}"), "占位符必须被填充：{lang}");
                assert!(
                    !p.contains("{confirm_policy}"),
                    "确认策略必须被填充：{lang}"
                );
                assert!(p.contains(APP_NAME));
            }
        }
        assert!(agent_system_prompt_in("zh", AutoMode::Off).starts_with("你是 astra 的 Agent 助手"));
        assert!(agent_system_prompt_in("en", AutoMode::Off)
            .starts_with("You are the Agent assistant inside astra"));
    }

    #[test]
    fn confirm_policy_follows_autonomy_mode() {
        assert!(agent_system_prompt_in("zh", AutoMode::Off).contains("会弹出确认卡"));
        assert!(agent_system_prompt_in("zh", AutoMode::Project).contains("当前项目目录内"));
        assert!(agent_system_prompt_in("zh", AutoMode::Workspace).contains("已添加工作空间内"));
        assert!(agent_system_prompt_in("zh", AutoMode::All).contains("全部放行"));
        assert!(agent_system_prompt_in("en", AutoMode::All).contains("allow all"));
    }

    #[test]
    fn skills_section_shape() {
        let zh = agent_skills_section_in("zh");
        assert!(zh.starts_with("\n\n## 可用技能\n"));
        assert!(zh.ends_with("：\n"));
        let en = agent_skills_section_in("en");
        assert!(en.starts_with("\n\n## Available skills\n"));
        assert!(en.ends_with(":\n"));
        for s in [zh, en] {
            assert!(!s.contains("{app_name}"));
        }
    }

    #[test]
    fn subagent_prompt_renders_in_both_languages() {
        assert!(subagent_child_system_prompt_in("zh").starts_with("你是一次性子任务的执行者"));
        assert!(subagent_child_system_prompt_in("en")
            .starts_with("You are the executor of a one-shot subtask"));
    }
}
