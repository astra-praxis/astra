//! 桌面应用外壳：工作空间、设置、窗口与本地服务

pub(crate) mod accounts;
pub(crate) mod command_runner;
pub(crate) mod config_watch;
pub(crate) mod file_preview;
pub(crate) mod i18n;
pub(crate) mod instance_lock;
// 本地推理（llama.cpp 托管）已移除：需要本地端点时配普通 provider。
pub(crate) mod secret;
pub(crate) mod settings;
pub(crate) mod window;
pub(crate) mod workspace;
