// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // 无界面子命令（如 `astra init`）；其它情况照常启动 GUI
    if let Some(code) = astra_lib::cli::maybe_run() {
        std::process::exit(code);
    }
    astra_lib::run()
}
