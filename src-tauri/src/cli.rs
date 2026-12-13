//! 轻量 CLI 入口：`astra init [dir] [--force]`
//!
//! 只处理无界面的命令行场景，其余情况一律返回 `None` 交回 Tauri 启动。
//! macOS 双击启动时系统会带 `-psn_0_xxxxx` 之类的参数，这类未知参数必须
//! 继续走 GUI，不能被当成子命令处理。

use std::path::PathBuf;

/// 若本次进程是在跑 CLI 子命令，返回退出码；否则 `None`（正常启动 GUI）。
pub fn maybe_run() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str)? {
        "init" => Some(run_init(&args[1..])),
        _ => None,
    }
}

fn run_init(args: &[String]) -> i32 {
    let mut force = false;
    let mut dir: Option<PathBuf> = None;

    for arg in args {
        match arg.as_str() {
            "--force" | "-f" => force = true,
            "-h" | "--help" => {
                print_help();
                return 0;
            }
            other if other.starts_with('-') => {
                eprintln!("未知参数：{other}");
                print_help();
                return 2;
            }
            other => dir = Some(PathBuf::from(other)),
        }
    }

    let root = dir.unwrap_or_else(|| PathBuf::from("."));
    let root = std::fs::canonicalize(&root).unwrap_or(root);

    match crate::onboard::write_agents_md(&root, force) {
        Ok(path) => {
            println!("✔ 已生成 {}", path.display());
            println!("  下一步：核对命令与目录；补上 §3 里的约定与禁区（带着 TODO 的条目）。");
            0
        }
        Err(error) => {
            eprintln!("✘ {error}");
            1
        }
    }
}

fn print_help() {
    println!(
        "astra init [目录] [--force]\n\n\
         扫描项目结构与构建文件，生成 ≤60 行的 AGENTS.md（默认不覆盖已有文件）。\n\n\
         参数：\n  \
         --force, -f   覆盖已存在的 AGENTS.md\n  \
         -h, --help    显示帮助"
    );
}
