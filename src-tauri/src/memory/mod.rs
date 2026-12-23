//! 记忆与检索：astra-memory 宿主集成、历史原话索引、RAG 索引管线
//!
//! - `host`：CME 记忆宿主（加密 SQLite + recall 注入 + 提炼/确认通道）
//! - `history_index`：跨会话原话全文检索（FTS5 trigram + 高水位增量同步）
//! - `reconcile`：记忆验证与演进协调层（Phase 2.1 只读检测、原话回溯、关系判断）
//! - `evolution`：受控记忆更新提案队列与版本化演进提交（Phase 2.2）
//! - `tool`：memory_recall（统一检索入口）/ memory_remember / memory_forget（内部保留 memory_search / recall_history）
//! - `embedding` / `indexer` / `vector_store`：项目索引 RAG 管线

pub(crate) mod embedding;
pub(crate) mod evolution;
pub(crate) mod history_index;
pub(crate) mod host;
pub(crate) mod indexer;
pub(crate) mod reconcile;
pub(crate) mod tool;
pub(crate) mod vector_store;
