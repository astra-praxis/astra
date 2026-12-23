use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use agent_core::{Decision, PermissionBridge, PermissionRequest};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use tokio::sync::oneshot;

// ===== 权限 hub：前端决定 → 运行循环 =====

/// 多级放权级别。Off = 全部弹确认卡；All = 全部自动批准（原「放权模式」）；
/// Project / Workspace 为路径级放权：仅当请求参数全部落在对应边界内才自动批准，
/// 否则回退到正常确认流程（shell 等无路径参数的 Confirm 类永远弹卡）。
/// Deny 类硬规则（未注册工具、提权命令、路径逃逸）不受任何级别影响。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum AutoMode {
    #[default]
    Off = 0,
    Project = 1,
    Workspace = 2,
    All = 3,
}

impl AutoMode {
    pub(crate) fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Project,
            2 => Self::Workspace,
            3 => Self::All,
            _ => Self::Off,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Project => "project",
            Self::Workspace => "workspace",
            Self::All => "all",
        }
    }

    pub(crate) fn parse(s: &str) -> Result<Self, String> {
        match s {
            "off" => Ok(Self::Off),
            "project" => Ok(Self::Project),
            "workspace" => Ok(Self::Workspace),
            "all" => Ok(Self::All),
            other => Err(format!(
                "未知的放权级别: {other}（可选 off | project | workspace | all）"
            )),
        }
    }
}

/// 权限授权生命周期：
/// - `Once`：仅放行当前这次 tool_call_id
/// - `Session`：本会话内同类工具自动放行（重置会话或退出应用后失效）
/// - `Project`：当前项目内同类工具自动放行（高危工具与工具内付费确认禁止此作用域）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionScope {
    #[default]
    Once,
    Session,
    Project,
}

impl PermissionScope {
    pub(crate) fn parse(s: &str) -> Result<Self, String> {
        match s {
            "once" => Ok(Self::Once),
            "session" => Ok(Self::Session),
            "project" => Ok(Self::Project),
            other => Err(format!(
                "未知的授权范围: {other}（可选 once | session | project）"
            )),
        }
    }
}

/// 禁止提升到 Project 级别自动放行的工具（高副作用 / 删除 / 系统命令 / 配置变更）。
/// 这些工具最多允许 Session 级放行，确保切换会话或重开项目时仍需重新确认。
pub(crate) const PROJECT_GRANT_BLOCKED_TOOLS: &[&str] = &[
    "delete_path",
    "shell_execute",
    "shell_background",
    "shell_kill",
    "mcp_config_write",
];

/// 计算某次权限请求允许的授权范围。
/// - 工具内部付费/单次确认（`in_tool == true`，如 `generate_image`）仅允许 `Once`
/// - 高危工具（`PROJECT_GRANT_BLOCKED_TOOLS`）最高到 `Session`
/// - 普通工具在绑定项目时允许 `Once | Session | Project`，纯聊天模式最高到 `Session`
pub(crate) fn allowed_scopes_for(
    tool_name: &str,
    has_project: bool,
    in_tool: bool,
) -> Vec<PermissionScope> {
    if in_tool {
        return vec![PermissionScope::Once];
    }
    let mut scopes = vec![PermissionScope::Once, PermissionScope::Session];
    if has_project && !PROJECT_GRANT_BLOCKED_TOOLS.contains(&tool_name) {
        scopes.push(PermissionScope::Project);
    }
    scopes
}

#[derive(Debug, Clone, Serialize)]
pub struct AutoModePolicyDto {
    pub mode: &'static str,
    pub label: String,
    pub summary: String,
    pub allowed: Vec<String>,
    pub requires_approval: Vec<String>,
    pub always_enforced: Vec<String>,
    pub escalation_warning: Option<String>,
    pub risk_level: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct PermissionPolicySnapshot {
    pub current_mode: &'static str,
    pub has_project: bool,
    pub workspace_count: usize,
    pub confirm_tools: Vec<String>,
    pub project_grant_blocked_tools: Vec<String>,
    pub modes: Vec<AutoModePolicyDto>,
}

/// 从真实后端 `AutoMode` + `host_tool_policy()` 生成面向前端的策略说明，
/// 避免前端维护第二套权限规则。
pub(crate) fn build_permission_policy_snapshot(
    lang: &str,
    current_mode: AutoMode,
    project_root: Option<&Path>,
    workspace_roots: &[PathBuf],
) -> PermissionPolicySnapshot {
    let en = lang == "en";
    let policy = crate::agent::registry::host_tool_policy();
    let has_project = project_root.is_some();
    let workspace_count = workspace_roots.len();

    let always_enforced: Vec<String> = if en {
        vec![
            "Hard deny rules (unregistered tools, privilege escalation, path escape) are never bypassed.".into(),
            "Paid or sensitive in-tool confirmations (e.g. image generation) remain subject to explicit approval.".into(),
        ]
    } else {
        vec![
            "硬安全拦截（未注册工具、提权命令、路径逃逸）在任何模式下都不会被绕过。".into(),
            "工具内部付费或单次确认（如生图）仍受显式授权约束。".into(),
        ]
    };

    let modes = vec![
        AutoModePolicyDto {
            mode: AutoMode::Off.as_str(),
            label: if en { "Ask every time" } else { "逐次审批" }.into(),
            summary: if en {
                "Every side-effecting tool pauses for your confirmation."
            } else {
                "所有有副作用的操作都会弹出确认卡，等待你审批后执行。"
            }
            .into(),
            allowed: if en {
                vec!["Read-only inspection and search tools run automatically.".into()]
            } else {
                vec!["只读查看与搜索类工具自动执行。".into()]
            },
            requires_approval: if en {
                vec![
                    "File writes, edits, copies, moves, deletes, and directory creation.".into(),
                    "Shell commands, network fetches, MCP config writes, and subagent delegation.".into(),
                ]
            } else {
                vec![
                    "写文件、编辑、复制、移动、删除、创建目录等文件变更。".into(),
                    "Shell 命令、外部网络请求、MCP 配置写入与子任务委托。".into(),
                ]
            },
            always_enforced: always_enforced.clone(),
            escalation_warning: None,
            risk_level: "safe",
        },
        AutoModePolicyDto {
            mode: AutoMode::Project.as_str(),
            label: if en { "Current project" } else { "当前项目" }.into(),
            summary: if en {
                "Path operations inside the bound project directory run automatically."
            } else {
                "当前绑定项目目录内的路径类操作自动放行，越界或命令仍需审批。"
            }
            .into(),
            allowed: if en {
                vec![
                    "Read-only tools and path-scoped file edits, moves, and deletes inside the current project folder.".into(),
                ]
            } else {
                vec!["只读工具，以及当前项目目录内的文件读写、编辑、移动、删除与建目录。".into()]
            },
            requires_approval: if en {
                vec![
                    "Any file path outside the current project directory.".into(),
                    "Shell commands, external fetches, subagent delegation, and tools without path bounds.".into(),
                ]
            } else {
                vec![
                    "超出当前项目目录范围的路径操作（未绑定项目时全部弹卡）。".into(),
                    "Shell 命令、网络抓取、子任务委托等无路径边界的操作。".into(),
                ]
            },
            always_enforced: always_enforced.clone(),
            escalation_warning: if !has_project {
                Some(
                    if en {
                        "No project folder is bound in this session, so path auto-approval will not trigger until you bind one."
                    } else {
                        "当前会话未绑定项目目录，开启此模式后仍会逐次弹出确认卡。"
                    }
                    .into(),
                )
            } else {
                None
            },
            risk_level: "moderate",
        },
        AutoModePolicyDto {
            mode: AutoMode::Workspace.as_str(),
            label: if en { "Workspace" } else { "工作空间" }.into(),
            summary: if en {
                "Path operations across all configured workspaces run automatically."
            } else {
                "已配置工作空间内的路径类操作自动放行，超出边界或命令仍需审批。"
            }
            .into(),
            allowed: if en {
                vec![
                    "Read-only tools and file modifications inside any configured workspace root.".into(),
                ]
            } else {
                vec!["只读工具，以及所有已配置工作空间内的文件读写与修改操作。".into()]
            },
            requires_approval: if en {
                vec![
                    "Paths outside configured workspaces.".into(),
                    "Shell commands, external fetches, subagent delegation, and non-path tools.".into(),
                ]
            } else {
                vec![
                    "工作空间之外的路径操作。".into(),
                    "Shell 命令、网络抓取、子任务委托等无路径边界的操作。".into(),
                ]
            },
            always_enforced: always_enforced.clone(),
            escalation_warning: Some(
                if workspace_count == 0 {
                    if en {
                        "No workspaces are configured yet; path operations will still ask for approval."
                    } else {
                        "尚未配置任何工作空间，路径操作仍会回退到确认卡。"
                    }
                } else if en {
                    "Agent can modify files across all configured workspaces without asking per file."
                } else {
                    "Agent 可在所有已配置工作空间内直接修改文件，不再逐文件弹窗确认。"
                }
                .into(),
            ),
            risk_level: "elevated",
        },
        AutoModePolicyDto {
            mode: AutoMode::All.as_str(),
            label: if en { "Allow all" } else { "全部放行" }.into(),
            summary: if en {
                "All confirmation-class actions (including Shell) run automatically, while hard safety rules still apply."
            } else {
                "所有确认类操作（含 Shell 命令）自动放行；硬安全底线依然生效。"
            }
            .into(),
            allowed: if en {
                vec![
                    "All confirmation-class tools, including file edits, Shell commands, fetches, and subagents.".into(),
                ]
            } else {
                vec!["全部确认类工具（含文件修改、Shell 命令、网络请求与子任务委托）自动执行。".into()]
            },
            requires_approval: if en {
                vec!["None for confirmation-class tools; hard deny rules still block unsafe operations.".into()]
            } else {
                vec!["确认类操作不再弹窗；触发硬安全规则的危险操作仍会被直接拦截。".into()]
            },
            always_enforced,
            escalation_warning: Some(
                if en {
                    "High autonomy: Shell commands and file edits execute without confirmation prompts. Hard deny vetoes and safety boundaries still apply."
                } else {
                    "高放权范围：Shell 命令与文件修改将直接执行且不再弹窗；危险操作 veto 与硬安全边界依然生效。"
                }
                .into(),
            ),
            risk_level: "high",
        },
    ];

    PermissionPolicySnapshot {
        current_mode: current_mode.as_str(),
        has_project,
        workspace_count,
        confirm_tools: policy.confirm_tools,
        project_grant_blocked_tools: PROJECT_GRANT_BLOCKED_TOOLS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
        modes,
    }
}

#[derive(Default)]
struct PermissionGrantStore {
    /// 会话级授权：(session_id, tool_name)
    session_grants: HashSet<(String, String)>,
    /// 项目级授权：(project_root, tool_name)
    project_grants: HashSet<(PathBuf, String)>,
}

/// 等待用户决定的权限请求集合（tool_call_id → oneshot 发送端）与运行时授权表
#[derive(Default)]
pub struct PermissionHub {
    pending: Mutex<HashMap<String, PendingDecision>>,
    grants: Mutex<PermissionGrantStore>,
    /// 多级放权级别（AutoMode as u8），见 AutoMode 文档
    auto_mode: std::sync::atomic::AtomicU8,
}

/// Pending map entry with its owning session & tool context:
/// per-session cancel must deny only this session's requests, and scoped
/// decisions need the verified tool_name / project_root / in_tool flag.
struct PendingDecision {
    pub(crate) session_id: String,
    pub(crate) tool_name: String,
    pub(crate) project_root: Option<PathBuf>,
    pub(crate) in_tool: bool,
    tx: oneshot::Sender<Decision>,
}

impl PermissionHub {
    pub fn set_auto_mode(&self, mode: AutoMode) {
        use std::sync::atomic::Ordering;
        self.auto_mode.store(mode as u8, Ordering::Relaxed);
    }

    pub fn auto_mode(&self) -> AutoMode {
        use std::sync::atomic::Ordering;
        AutoMode::from_u8(self.auto_mode.load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(crate) fn register(
        &self,
        session_id: &str,
        tool_call_id: String,
    ) -> oneshot::Receiver<Decision> {
        self.register_request(session_id, tool_call_id, "", None, false)
    }

    pub(crate) fn register_request(
        &self,
        session_id: &str,
        tool_call_id: String,
        tool_name: &str,
        project_root: Option<PathBuf>,
        in_tool: bool,
    ) -> oneshot::Receiver<Decision> {
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(
            tool_call_id,
            PendingDecision {
                session_id: session_id.to_string(),
                tool_name: tool_name.to_string(),
                project_root,
                in_tool,
                tx,
            },
        );
        rx
    }

    /// 检查是否已存在有效的会话级或项目级授权。
    /// 工具内部单次确认（`in_tool == true`）永远返回 false。
    pub(crate) fn is_granted(
        &self,
        session_id: &str,
        project_root: Option<&Path>,
        tool_name: &str,
        in_tool: bool,
    ) -> bool {
        if in_tool || tool_name.is_empty() {
            return false;
        }
        let grants = self.grants.lock().unwrap();
        if grants
            .session_grants
            .contains(&(session_id.to_string(), tool_name.to_string()))
        {
            return true;
        }
        if let Some(root) = project_root {
            if !PROJECT_GRANT_BLOCKED_TOOLS.contains(&tool_name)
                && grants
                    .project_grants
                    .contains(&(root.to_path_buf(), tool_name.to_string()))
            {
                return true;
            }
        }
        false
    }

    pub(crate) fn decide(&self, tool_call_id: &str, d: Decision) -> Result<(), String> {
        self.decide_with_scope(tool_call_id, d, PermissionScope::Once)
    }

    pub(crate) fn decide_with_scope(
        &self,
        tool_call_id: &str,
        d: Decision,
        scope: PermissionScope,
    ) -> Result<(), String> {
        let mut pending_map = self.pending.lock().unwrap();
        // 先校验 scope 合法性再取出 pending，非法 scope 不会误吞挂起请求
        if d == Decision::Allow && scope != PermissionScope::Once {
            let meta = pending_map
                .get(tool_call_id)
                .ok_or_else(|| format!("没有等待中的权限请求: {tool_call_id}"))?;
            let allowed =
                allowed_scopes_for(&meta.tool_name, meta.project_root.is_some(), meta.in_tool);
            if !allowed.contains(&scope) {
                return Err(format!(
                    "工具 '{}' 不支持 {:?} 级别授权",
                    meta.tool_name, scope
                ));
            }
        }
        let pending = pending_map
            .remove(tool_call_id)
            .ok_or_else(|| format!("没有等待中的权限请求: {tool_call_id}"))?;
        drop(pending_map);

        if d == Decision::Allow && !pending.tool_name.is_empty() {
            match scope {
                PermissionScope::Once => {}
                PermissionScope::Session => {
                    self.grants
                        .lock()
                        .unwrap()
                        .session_grants
                        .insert((pending.session_id.clone(), pending.tool_name.clone()));
                }
                PermissionScope::Project => {
                    if let Some(root) = pending.project_root.clone() {
                        self.grants
                            .lock()
                            .unwrap()
                            .project_grants
                            .insert((root, pending.tool_name.clone()));
                    }
                }
            }
        }
        let _ = pending.tx.send(d);
        Ok(())
    }

    /// 清理指定会话的会话级授权（重置会话时调用；取消单次 Run 不清会话授权）
    pub(crate) fn clear_session_grants(&self, session_id: &str) {
        self.grants
            .lock()
            .unwrap()
            .session_grants
            .retain(|(sid, _)| sid != session_id);
    }

    /// 取消 / 重置时丢弃全部挂起请求（对应 receiver 会收到 Err → Deny）
    pub(crate) fn drop_all(&self) {
        self.pending.lock().unwrap().clear();
        self.grants.lock().unwrap().session_grants.clear();
    }

    /// 取消单个会话时只丢弃该会话的挂起请求（P3 并发：其他会话的
    /// 确认卡不受影响，继续等待用户决策）
    pub(crate) fn drop_session(&self, session_id: &str) {
        self.pending
            .lock()
            .unwrap()
            .retain(|_, p| p.session_id != session_id);
    }
}

/// PermissionBridge 宿主实现：注册 oneshot 并等待前端决定。
/// 发送端被清理（重置会话）时返回 Deny，保证不会挂死运行循环。
/// 多级放权（AutoMode）：All 级别所有 Confirm 直接 Allow；Project / Workspace
/// 级别仅当参数路径全部落在对应边界内才 Allow，否则回退正常确认流程
/// （Deny 不经此桥，不受影响）。
///
/// 工具内部权限（ToolContext::request_permission，如 generate_image 的付费
/// 确认，astra-core/docs/MULTIMODAL.md §4）不经 run_loop 发事件：本层补发一条可见的
/// agent-event Envelope，前端复用既有确认卡渲染与 agent_permission_decide
/// 回传（同 QuestionBridge 自己发 agent-question 的模式），无需前端改动。
pub(crate) struct HubBridge {
    pub(crate) hub: Arc<PermissionHub>,
    pub(crate) app: AppHandle,
    pub(crate) session_id: String,
    /// 本会话绑定的项目根（None = 纯聊天）；路径级放权的判定基准
    pub(crate) project_root: Option<std::path::PathBuf>,
}

/// 已知携带路径参数的工具参数键（覆盖宿主注册的全部路径类工具：
/// fs_tools 的 path/from/to 等）。MCP 等外部工具的任意参数不在内：
/// 含未知键时回退确认，保守不放行。
pub(crate) const PATH_ARG_KEYS: &[&str] =
    &["path", "from", "to", "output", "file_path", "directory"];

/// 提取工具参数中的候选路径（只取已知键下的字符串值；无路径参数返回空）
pub(crate) fn candidate_paths(args: &serde_json::Value) -> Vec<String> {
    let Some(obj) = args.as_object() else {
        return Vec::new();
    };
    PATH_ARG_KEYS
        .iter()
        .filter_map(|k| obj.get(*k))
        .filter_map(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

/// 解析工具参数中的路径：支持 `~` 展开、相对路径相对项目根、
/// 词法归一化（消除 `.` / `..`）。无法解析（无项目根的相对路径等）返回 None。
pub(crate) fn resolve_arg_path(
    raw: &str,
    project_root: Option<&std::path::Path>,
) -> Option<std::path::PathBuf> {
    let expanded = if raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\") {
        let home = dirs::home_dir()?;
        let rest = raw.strip_prefix('~').unwrap_or("");
        let rest = rest
            .strip_prefix('/')
            .or_else(|| rest.strip_prefix('\\'))
            .unwrap_or("");
        home.join(rest)
    } else {
        std::path::PathBuf::from(raw)
    };
    let p = if expanded.is_absolute() {
        expanded
    } else {
        project_root?.join(expanded)
    };
    let mut out = std::path::PathBuf::new();
    for comp in p.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    Some(out)
}

/// 解析后的路径是否落在任一边界内（组件级前缀匹配，非字符串前缀）
pub(crate) fn within_any(resolved: &std::path::Path, boundaries: &[std::path::PathBuf]) -> bool {
    boundaries.iter().any(|b| resolved.starts_with(b))
}

/// 多级放权的纯判定：该请求是否可自动 Allow。
/// 规则：Off 永不；All 恒真；Project / Workspace 要求至少提取到一个路径参数，
/// 且全部解析成功并落在对应边界内。无路径参数（shell 等）或含未知参数形状
/// 的请求一律回退确认（false）。
pub(crate) fn auto_allow(
    mode: AutoMode,
    args: &serde_json::Value,
    project_root: Option<&std::path::Path>,
    workspace_roots: &[std::path::PathBuf],
) -> bool {
    match mode {
        AutoMode::Off => false,
        AutoMode::All => true,
        AutoMode::Project => {
            let Some(root) = project_root else {
                return false;
            };
            paths_in(args, project_root, &[root.to_path_buf()])
        }
        AutoMode::Workspace => paths_in(args, project_root, workspace_roots),
    }
}

/// Project / Workspace 级别的公共判定：提取参数路径并逐个检查边界。
/// workspace_roots 为空（未配置工作空间）时回退确认。
pub(crate) fn paths_in(
    args: &serde_json::Value,
    project_root: Option<&std::path::Path>,
    boundaries: &[std::path::PathBuf],
) -> bool {
    if boundaries.is_empty() {
        return false;
    }
    let paths = candidate_paths(args);
    if paths.is_empty() {
        return false;
    }
    paths
        .iter()
        .all(|raw| match resolve_arg_path(raw, project_root) {
            Some(resolved) => within_any(&resolved, boundaries),
            None => false,
        })
}

/// 工具内部 / 子 Agent 权限请求的可见 id / 序号（与 run_loop 的 tc-* call id 区分）
static IN_TOOL_PERM_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub(crate) fn in_tool_permission_id() -> String {
    let seq = IN_TOOL_PERM_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("perm-tool-{seq}")
}

/// 子 Agent 循环级权限请求的可见 id：使用独立前缀（非 `perm-tool-`），
/// 既避免并行子 Run 的 `tool_call_id` 碰撞，又让前端保留 Session / Project 授权按钮。
pub(crate) fn child_run_permission_id() -> String {
    let seq = IN_TOOL_PERM_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("perm-child-{seq}")
}

/// 按 `PermissionOrigin` 解析权限请求在宿主层的语义：
/// - `in_tool`：是否工具内部单次确认（仅允许 `Once`，不走授权表）
/// - `needs_bridge_event`：是否需要本桥补发 `permission_requested` / `permission_decided`
/// - `call_id`：前端确认卡与 `PermissionHub::pending` 使用的唯一请求 ID
pub(crate) fn resolve_permission_request_meta(req: &PermissionRequest) -> (bool, bool, String) {
    let in_tool = req.is_in_tool();
    let needs_bridge_event = req.needs_bridge_event();
    let call_id = if in_tool {
        in_tool_permission_id()
    } else if needs_bridge_event {
        child_run_permission_id()
    } else {
        req.tool_call_id.clone()
    };
    (in_tool, needs_bridge_event, call_id)
}

/// 工具内部权限事件的 Envelope 载荷（纯函数便于单测）。run_id 为空：
/// 请求发生在工具执行中，宿主侧无法拿到 run 上下文；sequence 用独立
/// 大序号避免与 run_loop 每 Run 从 1 重启的序号混淆。
pub(crate) fn permission_envelope(session_id: &str, event: Value) -> Value {
    let seq = IN_TOOL_PERM_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let mut env = json!({
        "schema_version": agent_core::events::EVENT_SCHEMA_VERSION,
        "event_id": format!("evt_in_tool_{seq}"),
        "timestamp": chrono::Utc::now().timestamp_millis(),
        "session_id": session_id,
        "run_id": "",
        "sequence": seq,
    });
    if let (Some(base), Some(obj)) = (env.as_object_mut(), event.as_object()) {
        for (k, v) in obj {
            base.insert(k.clone(), v.clone());
        }
    }
    env
}

pub(crate) fn in_tool_permission_event(
    session_id: &str,
    tool_call_id: &str,
    tool_name: &str,
    summary: &str,
) -> Value {
    permission_envelope(
        session_id,
        json!({
            "type": "permission_requested",
            "tool_call_id": tool_call_id,
            "tool_name": tool_name,
            "summary": summary,
        }),
    )
}

pub(crate) fn decision_str(d: Decision) -> &'static str {
    match d {
        Decision::Allow => "allow",
        Decision::Confirm => "confirm",
        Decision::Deny => "deny",
    }
}

pub(crate) fn in_tool_permission_decided_event(
    session_id: &str,
    tool_call_id: &str,
    decision: Decision,
) -> Value {
    permission_envelope(
        session_id,
        json!({
            "type": "permission_decided",
            "tool_call_id": tool_call_id,
            "decision": decision_str(decision),
        }),
    )
}

#[async_trait::async_trait]
impl PermissionBridge for HubBridge {
    async fn request(&self, req: PermissionRequest) -> Decision {
        // 多级放权：All 直接 Allow；Project / Workspace 仅当参数路径全部
        // 落在对应边界内才 Allow，否则回退正常确认流程。硬规则 Deny 在
        // 到达本桥之前已被 core 拦截，放权不影响安全边界。
        let mode = self.hub.auto_mode();
        if mode != AutoMode::Off {
            let workspace_roots = if mode == AutoMode::Workspace {
                crate::workspace_roots(&self.app)
            } else {
                Vec::new()
            };
            if auto_allow(
                mode,
                &req.arguments,
                self.project_root.as_deref(),
                &workspace_roots,
            ) {
                return Decision::Allow;
            }
        }
        // 按 PermissionOrigin 区分顶层 Run / 子 Agent Run / 工具内部单次确认：
        // - TopLevelRun：run_loop 已发可见事件，复用 req.tool_call_id
        // - ChildRun：子事件被协调器吞掉，需本桥补发可见事件（perm-child-*），
        //   同时继承父会话的 Session / Project 授权且允许用户选择授权范围
        // - InTool：工具内单次付费/敏感确认，需本桥补发事件（perm-tool-*），
        //   永不走授权表且仅允许 Once
        let (in_tool, needs_bridge_event, id) = resolve_permission_request_meta(&req);
        // 已授予的会话级 / 项目级权限直接放行（工具内单次付费确认永不走授权表）
        if self.hub.is_granted(
            &self.session_id,
            self.project_root.as_deref(),
            &req.tool_name,
            in_tool,
        ) {
            return Decision::Allow;
        }
        if needs_bridge_event {
            let event =
                in_tool_permission_event(&self.session_id, &id, &req.tool_name, &req.summary);
            let _ = self.app.emit("agent-event", &event);
            crate::mobile_bridge::broadcast_event("agent-event", &event);
        }
        let rx = self.hub.register_request(
            &self.session_id,
            id.clone(),
            &req.tool_name,
            self.project_root.clone(),
            in_tool,
        );
        let decision = match rx.await {
            Ok(d) => d,
            Err(_) => Decision::Deny,
        };
        // 回执 permission_decided：前端确认卡落定（复用既有渲染）
        if needs_bridge_event {
            let event = in_tool_permission_decided_event(&self.session_id, &id, decision);
            let _ = self.app.emit("agent-event", &event);
            crate::mobile_bridge::broadcast_event("agent-event", &event);
        }
        decision
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::oneshot::error::TryRecvError;

    /// 交错批准/拒绝：结果只作用于各自的 tool_call_id，不误伤并发请求
    #[test]
    fn interleave_decisions_route_to_their_own_request() {
        let hub = PermissionHub::default();
        let mut rx_a = hub.register("s1", "call-a".into());
        let mut rx_b = hub.register("s1", "call-b".into());

        hub.decide("call-a", Decision::Allow).unwrap();
        hub.decide("call-b", Decision::Deny).unwrap();

        assert_eq!(rx_a.try_recv(), Ok(Decision::Allow));
        assert_eq!(rx_b.try_recv(), Ok(Decision::Deny));
    }

    /// 决定 A 后 B 仍在等待用户：oneshot 处于 Empty 而非被误清理
    #[test]
    fn deciding_one_request_leaves_the_other_pending() {
        let hub = PermissionHub::default();
        let _rx_a = hub.register("s1", "call-a".into());
        let mut rx_b = hub.register("s1", "call-b".into());

        hub.decide("call-a", Decision::Allow).unwrap();

        assert!(matches!(rx_b.try_recv(), Err(TryRecvError::Empty)));
    }

    /// drop_session 只清该会话：其他会话的挂起请求不受影响且仍可决策
    #[test]
    fn drop_session_only_clears_that_session() {
        let hub = PermissionHub::default();
        let mut rx_a = hub.register("s1", "call-a".into());
        let mut rx_b = hub.register("s2", "call-b".into());

        hub.drop_session("s1");

        assert!(matches!(rx_a.try_recv(), Err(TryRecvError::Closed)));
        assert!(matches!(rx_b.try_recv(), Err(TryRecvError::Empty)));
        hub.decide("call-b", Decision::Allow).unwrap();
        assert_eq!(rx_b.try_recv(), Ok(Decision::Allow));
    }

    /// drop_all：receiver 断开，HubBridge 侧将 Err 映射为 Deny，运行循环不会挂死
    #[test]
    fn drop_all_disconnects_receivers_as_deny_fallback() {
        let hub = PermissionHub::default();
        let mut rx = hub.register("s1", "call-a".into());

        hub.drop_all();

        assert!(matches!(rx.try_recv(), Err(TryRecvError::Closed)));
    }

    /// 前端回执不存在的请求 → 报错，不 panic
    #[test]
    fn decide_unknown_id_is_an_error() {
        let hub = PermissionHub::default();
        assert!(hub.decide("nope", Decision::Allow).is_err());
    }

    /// receiver 已被 drop（如会话取消）：sender 发送失败被忽略，decide 正常返回
    #[test]
    fn deciding_after_receiver_dropped_does_not_panic() {
        let hub = PermissionHub::default();
        let rx = hub.register("s1", "call-a".into());
        drop(rx);

        assert!(hub.decide("call-a", Decision::Deny).is_ok());
    }

    #[test]
    fn session_and_project_grants_respect_lifecycle_and_safety_boundaries() {
        let hub = PermissionHub::default();
        let proj = PathBuf::from("/tmp/astra-proj");

        // 1. Session grant: applies only to that session + tool, cleared by clear_session_grants
        let mut rx =
            hub.register_request("s1", "c1".into(), "edit_file", Some(proj.clone()), false);
        hub.decide_with_scope("c1", Decision::Allow, PermissionScope::Session)
            .unwrap();
        assert_eq!(rx.try_recv(), Ok(Decision::Allow));
        assert!(hub.is_granted("s1", Some(&proj), "edit_file", false));
        assert!(!hub.is_granted("s2", Some(&proj), "edit_file", false));
        assert!(!hub.is_granted("s1", Some(&proj), "write_file", false));

        hub.clear_session_grants("s1");
        assert!(!hub.is_granted("s1", Some(&proj), "edit_file", false));

        // 2. Project grant: applies across sessions within the same project
        let mut rx2 =
            hub.register_request("s1", "c2".into(), "edit_file", Some(proj.clone()), false);
        hub.decide_with_scope("c2", Decision::Allow, PermissionScope::Project)
            .unwrap();
        assert_eq!(rx2.try_recv(), Ok(Decision::Allow));
        assert!(hub.is_granted("s2", Some(&proj), "edit_file", false));
        assert!(!hub.is_granted("s2", Some(Path::new("/tmp/other")), "edit_file", false));

        // 3. High-risk tools (shell_execute, delete_path) reject Project scope without consuming pending request
        let mut rx3 = hub.register_request(
            "s1",
            "c3".into(),
            "shell_execute",
            Some(proj.clone()),
            false,
        );
        assert!(hub
            .decide_with_scope("c3", Decision::Allow, PermissionScope::Project)
            .is_err());
        assert!(matches!(rx3.try_recv(), Err(TryRecvError::Empty)));
        // Session scope still succeeds for shell_execute
        hub.decide_with_scope("c3", Decision::Allow, PermissionScope::Session)
            .unwrap();
        assert_eq!(rx3.try_recv(), Ok(Decision::Allow));
        assert!(hub.is_granted("s1", Some(&proj), "shell_execute", false));
        assert!(!hub.is_granted("s2", Some(&proj), "shell_execute", false));

        let mut rx_del = hub.register_request(
            "s1",
            "c3-del".into(),
            "delete_path",
            Some(proj.clone()),
            false,
        );
        assert!(hub
            .decide_with_scope("c3-del", Decision::Allow, PermissionScope::Project)
            .is_err());
        assert!(matches!(rx_del.try_recv(), Err(TryRecvError::Empty)));
        hub.decide_with_scope("c3-del", Decision::Allow, PermissionScope::Session)
            .unwrap();
        assert_eq!(rx_del.try_recv(), Ok(Decision::Allow));
        assert!(hub.is_granted("s1", Some(&proj), "delete_path", false));
        assert!(!hub.is_granted("s2", Some(&proj), "delete_path", false));

        // 4. In-tool paid confirmation only allows Once
        let mut rx4 = hub.register_request(
            "s1",
            "perm-tool-1".into(),
            "generate_image",
            Some(proj.clone()),
            true,
        );
        assert!(hub
            .decide_with_scope("perm-tool-1", Decision::Allow, PermissionScope::Session)
            .is_err());
        assert!(matches!(rx4.try_recv(), Err(TryRecvError::Empty)));
        hub.decide_with_scope("perm-tool-1", Decision::Allow, PermissionScope::Once)
            .unwrap();
        assert_eq!(rx4.try_recv(), Ok(Decision::Allow));
        assert!(!hub.is_granted("s1", Some(&proj), "generate_image", true));
    }

    #[test]
    fn permission_policy_snapshot_covers_all_modes_and_hard_safety_rules() {
        let snap = build_permission_policy_snapshot(
            "zh",
            AutoMode::Workspace,
            Some(Path::new("/tmp/proj")),
            &[PathBuf::from("/tmp")],
        );
        assert_eq!(snap.current_mode, "workspace");
        assert!(snap.has_project);
        assert_eq!(snap.workspace_count, 1);
        assert_eq!(snap.modes.len(), 4);
        assert!(snap
            .project_grant_blocked_tools
            .contains(&"shell_execute".to_string()));
        assert!(snap
            .project_grant_blocked_tools
            .contains(&"delete_path".to_string()));
        let all = snap.modes.iter().find(|m| m.mode == "all").unwrap();
        assert_eq!(all.risk_level, "high");
        assert!(all.escalation_warning.is_some());
        assert!(!all.always_enforced.is_empty());
    }

    /// Phase 1A：按 PermissionOrigin 区分顶层 Run / 子 Agent Run / 工具内单次确认，
    /// 子 Agent 不误降级为 Once，且前端可见 ID 前缀不与 perm-tool- 混淆。
    #[test]
    fn permission_origin_routes_top_level_child_and_in_tool_distinctly() {
        let top = PermissionRequest {
            tool_call_id: "tc-top-1".into(),
            tool_name: "edit_file".into(),
            summary: "edit a.rs".into(),
            arguments: json!({"path": "a.rs"}),
            origin: agent_core::PermissionOrigin::TopLevelRun,
            correlation: agent_core::PermissionCorrelation::default(),
        };
        let (in_tool, needs_event, call_id) = resolve_permission_request_meta(&top);
        assert!(!in_tool);
        assert!(!needs_event);
        assert_eq!(call_id, "tc-top-1");

        let child = PermissionRequest {
            tool_call_id: "tc-child-1".into(),
            tool_name: "edit_file".into(),
            summary: "edit a.rs".into(),
            arguments: json!({"path": "a.rs"}),
            origin: agent_core::PermissionOrigin::ChildRun,
            correlation: agent_core::PermissionCorrelation {
                run_id: Some("run-child".into()),
                parent_run_id: Some("run-parent".into()),
                parent_tool_call_id: Some("tc-delegate-1".into()),
            },
        };
        let (child_in_tool, child_needs_event, child_id) = resolve_permission_request_meta(&child);
        assert!(!child_in_tool);
        assert!(child_needs_event);
        assert!(child_id.starts_with("perm-child-"), "got: {child_id}");
        assert!(!child_id.starts_with("perm-tool-"));

        let in_tool_req = PermissionRequest {
            tool_call_id: String::new(),
            tool_name: "generate_image".into(),
            summary: "generate 1 image".into(),
            arguments: json!({"prompt": "cat"}),
            origin: agent_core::PermissionOrigin::InTool,
            correlation: agent_core::PermissionCorrelation::default(),
        };
        let (t_in_tool, t_needs_event, t_id) = resolve_permission_request_meta(&in_tool_req);
        assert!(t_in_tool);
        assert!(t_needs_event);
        assert!(t_id.starts_with("perm-tool-"), "got: {t_id}");

        // 子 Agent 审批支持 Session / Project 授权并被父/子同会话继承
        let hub = PermissionHub::default();
        let proj = PathBuf::from("/tmp/astra-child-proj");
        let mut rx = hub.register_request(
            "s-child",
            child_id.clone(),
            "edit_file",
            Some(proj.clone()),
            child_in_tool,
        );
        hub.decide_with_scope(&child_id, Decision::Allow, PermissionScope::Session)
            .unwrap();
        assert_eq!(rx.try_recv(), Ok(Decision::Allow));
        assert!(hub.is_granted("s-child", Some(&proj), "edit_file", false));
    }
}
