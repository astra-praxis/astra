//! 跨平台进程辅助：Windows 闪窗抑制、子进程 PATH 补全。
//!
//! Windows 控制台闪窗抑制：
//! GUI 子系统的宿主进程（Tauri 桌面）spawn 控制台子系统程序（`cmd`、
//! `git`、`node`、`npx`、`.cmd` 批处理入口…）时，Windows 默认为子进程
//! 新建控制台窗口，表现为对话框闪一下黑框。加 `CREATE_NO_WINDOW` 创建
//! 标志即可抑制；pipe 重定向与输出采集不受影响。
//!
//! PATH 补全统一委托 `astra-process`（与 Agent Shell / `run_command`
//! 同一套规则，P0-5/P1-3 收敛）：macOS Homebrew、fnm/nvm/volta/asdf/pnpm
//! shim 目录、Windows 的 fnm/nvm-windows/Volta/Python/Git 安装位置都会
//! 参与解析，GUI 启动（Finder/开始菜单）时也能找到用户终端里的工具链。

/// 给 `std::process::Command` 加 Windows `CREATE_NO_WINDOW`；其他平台无操作。
pub(crate) fn hide_window(cmd: &mut std::process::Command) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    {
        let _ = cmd;
    }
}

/// 补全继承来的 `PATH`，供所有 spawn 子进程的地方统一使用。
///
/// 打包后的 Tauri 应用由 Finder / 开始菜单启动时拿不到用户 shell 配置，
/// 继承的 `PATH` 里常常没有 `pnpm`、`node`、`fnm`/`nvm` 管理的版本目录。
/// 具体规则（按平台）见 `astra_process::enriched_path`；这里只做 String
/// 适配，保证返回非空——空 `PATH` 会让 `sh -c` 在 spawn 阶段直接报
/// `os error 2`，极难定位。
pub(crate) fn full_path() -> String {
    let enriched = astra_process::enriched_path();
    let text = enriched.to_string_lossy().into_owned();
    if text.is_empty() {
        std::env::var("PATH").unwrap_or_default()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(path: &str) -> Vec<std::path::PathBuf> {
        std::env::split_paths(path).collect()
    }

    #[test]
    fn full_path_is_never_empty() {
        // 回归：空 PATH 会让所有 `sh -c` 调用在 spawn 阶段报 os error 2
        let out = full_path();
        assert!(!out.is_empty(), "补全后的 PATH 不能为空");
        assert!(!parts(&out).is_empty());
    }

    #[test]
    fn full_path_keeps_inherited_entries_and_dedupes() {
        // 继承的 PATH 必须在结果中（可能追加在后面），且不能重复。
        let existing = std::env::var("PATH").unwrap_or_default();
        let out = full_path();
        let out_dirs = parts(&out);
        let mut seen = std::collections::HashSet::new();
        for dir in &out_dirs {
            assert!(seen.insert(dir.clone()), "duplicate dir in PATH: {dir:?}");
        }
        if !existing.is_empty() {
            for dir in parts(&existing) {
                if dir.as_os_str().is_empty() {
                    continue;
                }
                assert!(
                    out_dirs.contains(&dir),
                    "inherited dir dropped from PATH: {dir:?}"
                );
            }
        }
    }
}
