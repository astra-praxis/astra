//! Shell 命令执行模块
//!
//! 提供安全的命令执行能力，支持流式输出和超时控制。
//!
//! 与 Agent Shell（`astra-tools` 的 shell_execute/shell_background）共用同一套
//! 底层可靠性能力：
//! - Shell 选择：`astra_process::agent_shell()`（unix POSIX sh / Windows
//!   PowerShell 7 → 5.1，见 P0-1）
//! - PATH：`astra_process::enriched_path()`
//! - 输出解码：`astra_process::OutputDecoder`（UTF-8 优先 + Windows ANSI
//!   code page 回退，见 P0-2）
//! - 进程树终止：`astra_process::ProcessGroup`（unix 进程组 / Windows Job
//!   Object，见 P0-3）
//!
//! 上层职责保持不变（Tauri 事件流式输出）。

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::time::Duration;
use tauri::{AppHandle, Emitter};

use astra_process::{OutputDecoder, ProcessGroup};

/// 执行结果（最终状态）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub success: bool,
}

/// 执行 shell 命令，流式输出到前端
///
/// # 事件
/// - `command-stdout`: 标准输出行 (String)
/// - `command-stderr`: 标准错误行 (String)
/// - `command-done`: 执行完成，payload = CommandResult
/// - `command-error`: 执行失败，payload = 错误消息 (String)
///
/// # 参数
/// - `command`: 要执行的 shell 命令
/// - `cwd`: 工作目录（可选）
/// - `timeout_secs`: 超时秒数（默认 300 秒）
#[tauri::command]
pub async fn run_command(
    app: AppHandle,
    command: String,
    cwd: Option<String>,
    timeout_secs: Option<u64>,
) -> Result<String, String> {
    // 与 Agent 工具同一套 Shell 发现逻辑（Windows: pwsh → PowerShell 5.1，
    // 不可用时明确报错，不静默退回 cmd）
    let shell = match astra_process::agent_shell() {
        Ok(shell) => shell,
        Err(e) => {
            let message = e.to_string();
            app_log!(error, "command", "run_command shell unavailable: {message}");
            let _ = app.emit("command-error", message.clone());
            return Err(message);
        }
    };
    let mut cmd = shell.std_command(&command);
    cmd.env("PATH", astra_process::enriched_path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // 独立进程组：超时可整棵子树终止（与 Agent Shell 一致）
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    crate::proc_util::hide_window(&mut cmd);

    if let Some(ref dir) = cwd {
        cmd.current_dir(dir);
    }

    app_log!(
        info,
        "command",
        "run_command start: {} (cwd: {:?}, shell: {:?})",
        command,
        cwd,
        shell.program
    );

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            app_log!(
                error,
                "command",
                "run_command spawn failed: {} ({})",
                command,
                e
            );
            let _ = app.emit("command-error", format!("启动命令失败: {}", e));
            return Err(format!("启动命令失败: {}", e));
        }
    };

    let pid = child.id();
    // windows: Job Object（杀整棵树）；unix: 进程组句柄
    let group = ProcessGroup::attach_std(&child);
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    // 读取 stdout（阻塞式解码放到 blocking 线程池，不占用 tokio async worker）
    let app_stdout = app.clone();
    let stdout_handle = tokio::task::spawn_blocking(move || {
        if let Some(stdout) = stdout {
            pump_stream(stdout, app_stdout, "command-stdout");
        }
    });

    // 读取 stderr（独立解码状态，放到 blocking 线程池）
    let app_stderr = app.clone();
    let stderr_handle = tokio::task::spawn_blocking(move || {
        if let Some(stderr) = stderr {
            pump_stream(stderr, app_stderr, "command-stderr");
        }
    });

    // 等待命令完成（带超时）
    let timeout = Duration::from_secs(timeout_secs.unwrap_or(300)); // 默认 5 分钟
    let start = std::time::Instant::now();

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                // 命令完成
                let _ = stdout_handle.await;
                let _ = stderr_handle.await;

                let exit_code = status.code().unwrap_or(-1);
                let success = status.success();

                let result = CommandResult {
                    exit_code,
                    stdout: String::new(), // stdout 已流式输出
                    stderr: String::new(),
                    success,
                };

                let _ = app.emit("command-done", &result);
                app_log!(
                    info,
                    "command",
                    "run_command done: pid={} exit={} success={}",
                    pid,
                    exit_code,
                    success
                );
                return Ok(format!("pid:{}", pid));
            }
            Ok(None) => {
                // 还在运行，检查超时
                if start.elapsed() > timeout {
                    // 先杀整棵树（npm → node → …），再兜底杀直接子进程并回收避免僵尸进程
                    if let Some(group) = &group {
                        group.kill();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    app_log!(
                        error,
                        "command",
                        "run_command timeout ({}s): pid={} {}",
                        timeout.as_secs(),
                        pid,
                        command
                    );
                    let _ = app.emit(
                        "command-error",
                        format!("命令执行超时（{}秒）", timeout.as_secs()),
                    );
                    return Err(format!("命令执行超时（{}秒）", timeout.as_secs()));
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Err(e) => {
                app_log!(
                    error,
                    "command",
                    "run_command wait failed: pid={} ({})",
                    pid,
                    e
                );
                let _ = app.emit("command-error", format!("等待命令失败: {}", e));
                return Err(format!("等待命令失败: {}", e));
            }
        }
    }
}

/// 按行读取子进程输出，逐行 emit。
///
/// 解码策略与 Agent Shell 一致：UTF-8 优先，Windows 上遇到确定的非法字节
/// 切换为系统 ANSI code page（GBK 等）解码；无法解码的字节变成 U+FFFD，
/// 不再整行丢弃。解码状态跨行保留，多字节字符不会被截断。
fn pump_stream<R: std::io::Read>(stream: R, app: AppHandle, event: &'static str) {
    let mut decoder = OutputDecoder::new();
    let mut reader = BufReader::new(stream);
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let mut line = decoder.push(&buf);
                while line.ends_with('\n') || line.ends_with('\r') {
                    line.pop();
                }
                let _ = app.emit(event, line);
            }
            Err(_) => break,
        }
    }
    let tail = decoder.finish();
    let tail = tail.trim_end_matches(['\n', '\r']);
    if !tail.is_empty() {
        let _ = app.emit(event, tail.to_owned());
    }
}
