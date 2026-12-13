//! 全局单实例锁（pid 文件 + 存活探测）。
//!
//! 从 `app::accounts` 拆出：单实例约束与账户无关，拍扁多账户后仍然需要，
//! 避免第二个实例并发写同一份 SQLite / 配置文件。

use std::path::PathBuf;

/// 单实例锁守卫：持有时进程独占实例；Drop 时释放。
/// 锁文件写 pid，持锁进程崩溃后由 pid 存活检测判定锁失效（可抢回）。
#[derive(Debug)]
pub(crate) struct InstanceLock {
    path: PathBuf,
    held: bool,
}

impl InstanceLock {
    /// 尝试获取全局实例锁。已有存活实例持锁 → Err（含持有者 pid 提示）。
    /// 锁文件存在但 pid 已死 → 判定陈旧锁，抢回。
    pub(crate) fn acquire(app_data_root: &std::path::Path) -> Result<Self, String> {
        std::fs::create_dir_all(app_data_root).map_err(|e| format!("创建数据目录失败: {e}"))?;
        let path = app_data_root.join(".astra-instance.lock");
        if path.exists() {
            if let Ok(raw) = std::fs::read_to_string(&path) {
                if let Ok(pid) = raw.trim().parse::<i32>() {
                    if pid != std::process::id() as i32 && pid_alive(pid) {
                        return Err(format!(
                            "Astra 已在运行（pid {pid}）。同一安装同时只允许一个实例。"
                        ));
                    }
                }
            }
            // 陈旧锁（持锁进程已死或内容损坏）：覆盖抢回
        }
        std::fs::write(&path, std::process::id().to_string())
            .map_err(|e| format!("写入实例锁失败: {e}"))?;
        Ok(InstanceLock { path, held: true })
    }

    /// 主动释放（仅测试使用；生产路径由 Drop 清理）。
    #[cfg(test)]
    pub(crate) fn release(&mut self) {
        self.held = false;
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for InstanceLock {
    fn drop(&mut self) {
        if self.held {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// pid 存活检测（不杀进程，只探测）
fn pid_alive(pid: i32) -> bool {
    #[cfg(unix)]
    {
        // kill(pid, 0)：权限不足返回 EPERM 也说明进程存在
        unsafe {
            libc::kill(pid, 0) == 0
                || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        }
    }
    #[cfg(windows)]
    {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW,
            PROCESS_QUERY_LIMITED_INFORMATION,
        };
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32);
            if handle.is_null() {
                return false;
            }
            let mut exit_code: u32 = 0;
            let alive = GetExitCodeProcess(handle, &mut exit_code) != 0
                // STILL_ACTIVE 在 windows-sys 0.59 里是 NTSTATUS(i32)，而
                // GetExitCodeProcess 写的是 u32，显式转类型再比较
                && exit_code == STILL_ACTIVE as u32;
            if !alive {
                CloseHandle(handle);
                return false;
            }
            // pid 会被系统复用给无关进程：镜像名与当前进程一致才认定是本应用实例
            let mut buf = [0u16; 1024];
            let mut len = buf.len() as u32;
            let alive = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) != 0
                && (|| {
                    let end = buf[..len as usize]
                        .iter()
                        .position(|&c| c == 0)
                        .unwrap_or(len as usize);
                    let queried = OsString::from_wide(&buf[..end])
                        .to_string_lossy()
                        .to_ascii_lowercase();
                    match std::env::current_exe()
                        .ok()
                        .as_deref()
                        .and_then(std::path::Path::file_name)
                    {
                        // 拿不到自身镜像名时退回存活语义，避免误判实例已死
                        Some(self_name) => {
                            queried == self_name.to_string_lossy().to_ascii_lowercase()
                        }
                        None => true,
                    }
                })();
            CloseHandle(handle);
            alive
        }
    }
}

/// Tauri 托管的锁（Mutex 保证跨命令可见，Drop 随应用退出）。
/// 字段只靠 Drop 生效，不读取——托管本身就是目的。
#[allow(dead_code)]
pub(crate) struct InstanceLockState(pub(crate) std::sync::Mutex<InstanceLock>);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acquire_and_release_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut lock = InstanceLock::acquire(dir.path()).unwrap();
        assert!(dir.path().join(".astra-instance.lock").exists());
        lock.release();
        assert!(!dir.path().join(".astra-instance.lock").exists());
    }

    #[test]
    fn stale_lock_from_dead_pid_is_reclaimed() {
        let dir = tempfile::tempdir().unwrap();
        // 内容损坏/非 pid 的陈旧锁 → 抢回
        std::fs::write(dir.path().join(".astra-instance.lock"), "not-a-pid").unwrap();
        let lock = InstanceLock::acquire(dir.path()).unwrap();
        assert!(lock.held);
    }
}
