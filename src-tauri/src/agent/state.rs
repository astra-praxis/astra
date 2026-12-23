use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use agent_core::RunHandle;

use super::*;
// ===== 全局状态 =====

/// One live Run per session (SESSION_RUNTIME_SPEC P3). `generation` fences
/// cleanup: an interrupt-send starts a newer Run for the same session while
/// the old Run's forwarder is still draining, and only the forwarder whose
/// generation matches the stored entry may release the slot.
#[derive(Clone)]
pub(crate) struct ActiveRun {
    pub(crate) generation: u64,
    pub(crate) handle: RunHandle,
}

pub(crate) static RUN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 宿主级全局委托并发预算（Phase 1D）：多会话同时委托子 Agent 时共享此上限，
/// 单会话仍各自受 `with_max_concurrent_delegations(8)` 约束。
pub(crate) const DEFAULT_GLOBAL_DELEGATION_SLOTS: usize = 8;

pub struct AgentState {
    pub(crate) hub: Arc<PermissionHub>,
    pub(crate) questions: Arc<QuestionHub>,
    pub(crate) active: Arc<Mutex<HashMap<String, ActiveRun>>>,
    pub(crate) threads: Arc<tokio::sync::Mutex<crate::agent::threads::AgentThreads>>,
    pub(crate) persistence_errors: crate::agent::threads::PersistenceErrors,
    // Serialize UI JSON updates and reject delayed saves after deletion.
    pub(crate) session_files: tokio::sync::Mutex<std::collections::HashSet<String>>,
    /// Background task registry shared by every session's tool registry.
    /// Project-level lifetime: dev servers survive session switches; killed
    /// on app exit (ProcessManager::drop → process-group teardown).
    pub(crate) processes: Arc<agent_core::shell_background::ProcessManager>,
    /// 统一异步任务运行时（TASK_SPEC）：shell_background spawn 的进程经
    /// adopt 收编进来，task_status/task_result/task_cancel 跨会话跟踪。
    /// 默认内存态；setup 阶段经 `restore_tasks` 切换为 SQLite 持久化与重启恢复。
    tasks: std::sync::RwLock<Arc<agent_core::TaskManager>>,
    /// 宿主级子 Agent 委托全局并发信号量（Phase 1D）：跨会话共享总配额。
    pub(crate) global_delegation_slots: Arc<tokio::sync::Semaphore>,
    /// MCP 配置指纹（会话 id → 建 Thread 时的 config.toml 内容哈希）：
    /// 配置变更后，会话的下一次 agent_start_run 检测到不匹配即卸载重建，
    /// 实现「当前对话下一句生效」而无需新建会话。
    pub(crate) mcp_config_fps: std::sync::Mutex<HashMap<String, u64>>,
    /// 会话 id → 本次 Run 使用的模型名（agent_start_run 每次刷新，与
    /// bind_image_config 同源）。子任务胶囊展示模型名用：v1 子 Agent 与
    /// 父 Run 同模型（SUBAGENT_SPEC §0 模型选择），按 activity.session_id
    /// （= 父会话）查这里即可。
    pub(crate) session_models: std::sync::Mutex<HashMap<String, String>>,
    /// MCP 任务后端（TASK_SPEC D6 修订版）：MCP server 物化的任务经
    /// adapter 收编进 tasks，路由回各会话的 McpManager 连接轮询。
    pub(crate) mcp_tasks: Arc<astra_mcp::McpTaskBackend>,
    /// 运行中的扩展 manager（每会话一份，attach_extensions 时登记）：
    /// 保活让 MCP 崩溃降级 / 懒重连继续可用，并支撑运行状态查询。
    pub(crate) extensions: Arc<tokio::sync::Mutex<HashMap<String, SessionExtensions>>>,
    /// 子 Agent 委托（SUBAGENT_SPEC）："subagent" 后端，一次性注册进
    /// tasks（kind 路由），协调器在 agent_start_run 按 Run 装配时引用
    /// 同一实例——任务查询/取消跨会话可用，执行真相在 backend。
    pub(crate) subagent_backend: Arc<agent_core::subagent::ChildRunBackend>,
    /// 多模态生成（astra-core/docs/MULTIMODAL.md §4）：generation 栈。backend 在构造期
    /// 一次性注册进 tasks；provider 按配置懒构建/懒切换（agent_start_run
    /// 每次 sync，新会话生效），disabled 时工具不注册、不阻塞会话。
    pub(crate) generation: crate::agent_generation::GenerationStack,
    /// 记忆宿主（astra-memory 集成）：setup 阶段初始化（需要 app_data_dir），
    /// 失败降级为 memory-off（agent 照常运行，无 recall 注入）。
    /// 热切换账户时整体替换（ RwLock<Option>，None = memory-off）。
    pub(crate) memory: Arc<std::sync::RwLock<Option<crate::memory::host::MemoryHost>>>,
    /// 会话 → 变更追踪器（FileChanges 卡片的数据源）：建 Thread 时创建并
    /// 注册，快照持久化在 data_dir/agent_changes/<session>/，重启后重新
    /// open 同目录即可恢复历史记录。热切换账户时清空。
    pub(crate) change_trackers:
        std::sync::Mutex<HashMap<String, std::sync::Arc<agent_core::ChangeTracker>>>,
}

impl AgentState {
    /// 获取当前活跃的 TaskManager（默认内存态；`restore_tasks` 完成后指向 SQLite 持久化实例）。
    pub(crate) fn tasks(&self) -> Arc<agent_core::TaskManager> {
        Arc::clone(&self.tasks.read().unwrap_or_else(|e| e.into_inner()))
    }

    fn attach_task_backends(&self, manager: agent_core::TaskManager) -> agent_core::TaskManager {
        let scope = crate::app::accounts::task_scope();
        manager
            .with_scope(scope)
            .with_backend(Arc::clone(&self.mcp_tasks) as Arc<dyn agent_core::TaskBackend>)
            .with_backend(Arc::new(agent_core::ShellTaskBackend::new(
                // root only serves direct backend.start (host path is
                // adoption via shell_background); temp dir is a safe stub.
                std::env::temp_dir(),
                Arc::clone(&self.processes),
            )))
            // 多模态 M5：generation 后端一次性注册（TASK_SOURCE kind
            // "generation" 路由）；provider 是否可用由配置决定，
            // disabled 时无工具入口，后端闲置不产生任何任务。
            .with_backend(self.generation.task_backend() as Arc<dyn agent_core::TaskBackend>)
            // 子 Agent 委托（SUBAGENT_SPEC）：kind "subagent" 路由。
            .with_backend(Arc::clone(&self.subagent_backend) as Arc<dyn agent_core::TaskBackend>)
    }

    /// 宿主启动时接入 `SqliteTaskStore` 并执行 `TaskManager::restore`（Phase 1B）：
    /// 恢复历史终态任务记录，并将上次退出前未完成的中断任务标记为 `Failed`
    ///（`SubmissionUnknown` 保留原状）。失败时保留默认内存态，不阻断应用启动。
    pub(crate) async fn restore_tasks(&self, data_dir: &std::path::Path) -> Result<(), String> {
        let db_path = data_dir.join("agent_tasks.sqlite3");
        let store = agent_core::astra_store_sqlite::SqliteTaskStore::open(&db_path)
            .await
            .map_err(|e| format!("open task store {}: {e}", db_path.display()))?;
        let restored = agent_core::TaskManager::restore(
            agent_core::task::DEFAULT_MAX_TASKS,
            None,
            Arc::new(store),
        )
        .await
        .map_err(|e| format!("restore tasks from {}: {e}", db_path.display()))?;
        let manager = Arc::new(self.attach_task_backends(restored));
        *self.tasks.write().unwrap_or_else(|e| e.into_inner()) = manager;
        Ok(())
    }
}

/// 一次会话装配产生的扩展 manager 句柄（Arc 保活）。
#[derive(Default)]
pub(crate) struct SessionExtensions {
    pub mcp: Vec<std::sync::Arc<astra_mcp::McpManager>>,
}

impl Default for AgentState {
    fn default() -> Self {
        // G2 账户隔离：进程/任务注册表共享 accounts::task_scope 句柄，
        // 任务创建时戳记当前账户，跨账户默认不可见、不可查、不可取消。
        let scope = crate::app::accounts::task_scope();
        let processes =
            Arc::new(agent_core::shell_background::ProcessManager::new().with_scope(scope.clone()));
        let mcp_tasks = Arc::new(astra_mcp::McpTaskBackend::new());
        let generation = crate::agent_generation::GenerationStack::new();
        let subagent_backend = Arc::new(agent_core::subagent::ChildRunBackend::new());
        let state = Self {
            hub: Arc::new(PermissionHub::default()),
            questions: Arc::new(QuestionHub::default()),
            active: Arc::new(Mutex::new(HashMap::new())),
            threads: Arc::new(tokio::sync::Mutex::new(
                crate::agent::threads::AgentThreads::default(),
            )),
            persistence_errors: Arc::new(Mutex::new(HashMap::new())),
            session_files: tokio::sync::Mutex::new(std::collections::HashSet::new()),
            extensions: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            processes,
            tasks: std::sync::RwLock::new(Arc::new(agent_core::TaskManager::new(
                agent_core::task::DEFAULT_MAX_TASKS,
                None,
            ))),
            global_delegation_slots: Arc::new(tokio::sync::Semaphore::new(
                DEFAULT_GLOBAL_DELEGATION_SLOTS,
            )),
            mcp_tasks,
            subagent_backend,
            generation,
            mcp_config_fps: Mutex::new(HashMap::new()),
            session_models: Mutex::new(HashMap::new()),
            memory: Arc::new(std::sync::RwLock::new(None)),
            change_trackers: Mutex::new(HashMap::new()),
        };
        let initial = Arc::new(state.attach_task_backends(agent_core::TaskManager::new(
            agent_core::task::DEFAULT_MAX_TASKS,
            None,
        )));
        *state.tasks.write().unwrap_or_else(|e| e.into_inner()) = initial;
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Phase 1B & 1D：重启后 `restore_tasks` 恢复终态任务结果、将中断的非终态任务
    /// 标记为 `Failed`，并验证宿主全局委托并发槽位默认值。
    #[tokio::test]
    async fn restore_tasks_persists_completed_and_marks_interrupted_failed() {
        let dir = tempfile::tempdir().unwrap();
        let state1 = AgentState::default();
        assert_eq!(
            state1.global_delegation_slots.available_permits(),
            DEFAULT_GLOBAL_DELEGATION_SLOTS
        );
        state1.restore_tasks(dir.path()).await.unwrap();
        let tm1 = state1.tasks();

        // 1. 通过真实 Shell 后端启动并等待完成（写终态结果落盘）
        let done_view = tm1
            .start(agent_core::task::StartRequest {
                run_id: "run-done".into(),
                source: agent_core::TaskSource::Shell {
                    command: "echo persisted-output; exit 0".into(),
                },
            })
            .await
            .unwrap();
        let mut status = agent_core::TaskStatus::Running;
        for _ in 0..50 {
            status = tm1.refresh(&done_view.id).await.unwrap();
            if status.is_terminal() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        }
        assert_eq!(status, agent_core::TaskStatus::Completed);

        // 2. 运行中任务（模拟应用退出中断）
        let interrupted_view = tm1
            .adopt(
                "run-interrupted".into(),
                agent_core::TaskSource::Internal {
                    name: "interrupted job".into(),
                },
                agent_core::task::TaskHandle {
                    kind: "internal".into(),
                    external_id: "ext-running".into(),
                },
            )
            .await
            .unwrap();
        // 等待 write-through 异步持久化落盘
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        drop(tm1);
        drop(state1);

        // 模拟应用重启：全新 AgentState 接入同一 data_dir
        let state2 = AgentState::default();
        state2.restore_tasks(dir.path()).await.unwrap();
        let tm2 = state2.tasks();

        assert_eq!(
            tm2.status(&done_view.id).await.unwrap(),
            agent_core::TaskStatus::Completed
        );
        let res = tm2.result(&done_view.id).await.unwrap();
        assert!(res.ok);
        assert!(
            res.text.contains("persisted-output"),
            "unexpected restored output: {}",
            res.text
        );

        assert_eq!(
            tm2.status(&interrupted_view.id).await.unwrap(),
            agent_core::TaskStatus::Failed
        );
    }
}
