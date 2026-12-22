//! 跨会话原话检索索引（Astra History Index）。
//!
//! 设计边界：
//! - 复用 `agent_threads.sqlite3`（WAL + busy_timeout），不建第二套消息库，不改 `SqliteThreadStore`。
//! - 原始权威数据始终在 `messages` 表；本模块只维护轻量投影表 `memory_message_index`、
//!   FTS5 虚拟表 `memory_message_fts`（`trigram` 分词）及每线程高水位表 `memory_history_sync`。
//! - `project_id` 复用 Astra 现有项目作用域键 `bound_project`（项目目录名 `file_name()`，
//!   无项目绑定时为空串 `""`）。注意：它是作用域键而非全局唯一项目 ID，两个不同路径若目录名相同
//!   会落在同一作用域下。
//! - 一致性：`ReportingStore` 提供写入后快速路径；高水位仅在索引与高水位同事务提交时推进；
//!   每次检索前执行按需增量补齐（`sync_incremental`）；FTS 异常时自动从 `messages` 全量重建；
//!   每次检索均 `JOIN messages` 回查原消息，确保已物理 rewind / 删除的消息绝不会被返回。

use std::collections::HashMap;
use std::path::Path;

use agent_core::{ChatMessage, MessageContent, Role};
use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};

/// 单条消息进入全文索引的最大字节数（UTF-8 边界截断，防超大文本撑爆 FTS 索引）。
const MAX_INDEXED_TEXT_BYTES: usize = 16 * 1024;

/// 短词（1-2 个字符）检索的默认扫描上限，避免随历史增长退化为无界全表扫描。
pub const SHORT_QUERY_SCAN_CAP: usize = 5_000;

/// 将 `project_path` 归一化为与 `agent/run.rs::bound_project` 和 `memory/tool.rs::scope_key`
/// 完全同源的项目作用域键（目录名；空路径返回 `""`）。
pub(crate) fn project_scope_from_path(project_path: &str) -> String {
    let trimmed = project_path.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    Path::new(trimmed)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| trimmed.to_owned())
}

/// 检索请求参数。
#[derive(Debug, Clone, Default)]
pub struct HistoryQuery {
    pub query: String,
    /// `Some(scope)` 仅查该项目作用域（`""` 表示无项目纯聊天）；`None` 表示跨全部项目。
    pub project_id: Option<String>,
    /// `"user"` | `"assistant"` | `None`（不限角色）。
    pub role: Option<String>,
    /// 起始时间戳（UNIX 毫秒，含）。
    pub since_ms: Option<i64>,
    /// 截止时间戳（UNIX 毫秒，含，可用于游标翻页缩小范围）。
    pub until_ms: Option<i64>,
    /// 返回条数上限（1..=20）。
    pub limit: usize,
    /// 命中消息前后各携带的相邻上下文条数（0..=3）。
    pub context_window: usize,
}

/// 相邻上下文消息摘要。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSnippet {
    pub message_id: String,
    pub seq: u64,
    pub role: String,
    pub text: String,
    pub created_at: i64,
}

/// 单条原话检索命中结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryHit {
    pub message_id: String,
    pub thread_id: String,
    pub thread_title: String,
    pub seq: u64,
    pub project_id: String,
    pub role: String,
    /// 从权威 `messages` 表回查的原始消息文本（非 AI 摘要）。
    pub text: String,
    pub created_at: i64,
    pub context_before: Vec<ContextSnippet>,
    pub context_after: Vec<ContextSnippet>,
}

/// 检索返回包（含短词扫描上限标记，避免调用方误判为全历史扫描）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistorySearchResult {
    pub hits: Vec<HistoryHit>,
    /// 是否走了 1-2 字短词有限扫描路径。
    pub used_short_query_scan: bool,
    /// 短词路径下是否触及扫描上限（true 时提示缩小时间范围或补充更长关键词）。
    pub scan_capped: bool,
    /// 短词路径下实际扫描的候选条数。
    pub scanned_count: usize,
    /// 短词路径下本次扫描触及的最早一条消息时间戳（UNIX 毫秒），供翻页传入 `until_ms`。
    pub oldest_scanned_ts_ms: Option<i64>,
    /// 本次检索前增量同步补齐的消息条数。
    pub synced_messages: usize,
    /// 本次检索是否触发了 FTS 损坏自动重建。
    pub rebuilt_fts: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SyncStats {
    pub indexed_messages: usize,
    pub pruned_threads: usize,
}

fn unix_millis_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// 从 `ChatMessage` 提取适合进入全文索引的纯文本。
///
/// 规则：
/// - 仅索引 `Role::User` 和 `Role::Assistant`。
/// - 跳过 `Role::System`、`Role::Compaction`（不把压缩摘要当原话）。
/// - 仅提取 `MessageContent::Text`，跳过 `Image`、`ToolImage`、`ToolUse`、`ToolResult`。
pub(crate) fn extract_indexable_text(msg: &ChatMessage) -> Option<(&'static str, String)> {
    let role = match msg.role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::System | Role::Compaction => return None,
    };
    let mut parts: Vec<&str> = Vec::new();
    for block in &msg.content {
        if let MessageContent::Text { text } = block {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    let joined = parts.join("\n");
    let truncated = truncate_utf8(&joined, MAX_INDEXED_TEXT_BYTES).to_owned();
    Some((role, truncated))
}

/// 从权威 `messages.message` JSON 中提取完整原始文本（用于回查展示，不截断索引长度）。
fn extract_verbatim_text(message_json: &str) -> Option<(&'static str, String)> {
    let msg: ChatMessage = serde_json::from_str(message_json).ok()?;
    let role = match msg.role {
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::System | Role::Compaction => return None,
    };
    let mut parts: Vec<&str> = Vec::new();
    for block in &msg.content {
        if let MessageContent::Text { text } = block {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed);
            }
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some((role, parts.join("\n")))
}

fn open_conn(db_path: &Path) -> Result<Connection, String> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建数据库目录失败: {e}"))?;
    }
    let conn = Connection::open(db_path).map_err(|e| format!("打开历史索引数据库失败: {e}"))?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA busy_timeout = 5000;
        ",
    )
    .map_err(|e| format!("配置 SQLite 参数失败: {e}"))?;
    ensure_schema(&conn)?;
    Ok(conn)
}

fn ensure_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS memory_message_index (
            message_id   TEXT PRIMARY KEY,
            thread_id    TEXT NOT NULL,
            seq          INTEGER NOT NULL,
            project_id   TEXT NOT NULL DEFAULT '',
            role         TEXT NOT NULL,
            content_text TEXT NOT NULL,
            created_at   INTEGER NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_mmi_thread_seq
            ON memory_message_index(thread_id, seq);
        CREATE INDEX IF NOT EXISTS idx_mmi_project_time
            ON memory_message_index(project_id, created_at DESC);

        CREATE VIRTUAL TABLE IF NOT EXISTS memory_message_fts USING fts5(
            content_text,
            message_id UNINDEXED,
            thread_id UNINDEXED,
            tokenize = 'trigram'
        );

        CREATE TABLE IF NOT EXISTS memory_history_sync (
            thread_id        TEXT PRIMARY KEY,
            last_indexed_seq INTEGER NOT NULL DEFAULT 0,
            updated_at       INTEGER NOT NULL
        );
        ",
    )
    .map_err(|e| format!("初始化历史全文索引表失败: {e}"))
}

fn table_exists(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |_| Ok(()),
    )
    .optional()
    .ok()
    .flatten()
    .is_some()
}

fn resolve_thread_project_id(conn: &Connection, thread_id: &str) -> String {
    if !table_exists(conn, "ui_sessions") {
        return String::new();
    }
    conn.query_row(
        "SELECT project_path FROM ui_sessions WHERE id = ?1",
        params![thread_id],
        |r| r.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
    .map(|p| project_scope_from_path(&p))
    .unwrap_or_default()
}

fn resolve_thread_title(conn: &Connection, thread_id: &str) -> String {
    if table_exists(conn, "ui_sessions") {
        if let Ok(Some(title)) = conn
            .query_row(
                "SELECT title FROM ui_sessions WHERE id = ?1",
                params![thread_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
        {
            if !title.trim().is_empty() {
                return title;
            }
        }
    }
    if table_exists(conn, "threads") {
        if let Ok(Some(title)) = conn
            .query_row(
                "SELECT title FROM threads WHERE id = ?1",
                params![thread_id],
                |r| r.get::<_, String>(0),
            )
            .optional()
        {
            if !title.trim().is_empty() {
                return title;
            }
        }
    }
    thread_id.to_owned()
}

#[allow(clippy::too_many_arguments)]
fn upsert_indexed_row(
    tx: &Transaction<'_>,
    message_id: &str,
    thread_id: &str,
    seq: i64,
    project_id: &str,
    role: &str,
    content_text: &str,
    created_at: i64,
) -> Result<(), String> {
    // 幂等覆盖：仅当 message_id 已存在时按 rowid O(log N) 删除旧 FTS 记录，
    // 避免对 UNINDEXED 列做全表扫描导致批量重建退化为 O(N^2)。
    let existing_rowid: Option<i64> = tx
        .query_row(
            "SELECT rowid FROM memory_message_index WHERE message_id = ?1",
            params![message_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("查询旧索引 rowid 失败: {e}"))?;
    if let Some(old_rowid) = existing_rowid {
        tx.execute(
            "DELETE FROM memory_message_fts WHERE rowid = ?1",
            params![old_rowid],
        )
        .map_err(|e| format!("清理旧 FTS 记录失败: {e}"))?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO memory_message_index
            (message_id, thread_id, seq, project_id, role, content_text, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            message_id,
            thread_id,
            seq,
            project_id,
            role,
            content_text,
            created_at
        ],
    )
    .map_err(|e| format!("写入历史索引投影表失败: {e}"))?;
    let rowid = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO memory_message_fts (rowid, content_text, message_id, thread_id)
         VALUES (?1, ?2, ?3, ?4)",
        params![rowid, content_text, message_id, thread_id],
    )
    .map_err(|e| format!("写入历史 FTS 索引失败: {e}"))?;
    Ok(())
}

/// 快速路径：在 `ReportingStore::append_message` 成功后同步写入单条索引并推进高水位。
///
/// 严格单调高水位规则（同事务原子提交）：
/// - `seq <= current`：已索引或并发乱序旧事件，幂等跳过，绝不倒退高水位；
/// - `seq > current + 1`：存在前序缺口（如前一条索引失败），保持高水位不动，交由下次检索前 `sync_incremental` 顺序补齐；
/// - `seq == current + 1`：写入索引并推进 `last_indexed_seq = seq`。
pub fn index_message_fast(
    db_path: &Path,
    thread_id: &str,
    message_id: &str,
    seq: u64,
    message: &ChatMessage,
    created_at_ms: u64,
) -> Result<bool, String> {
    let mut conn = open_conn(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| format!("开启索引写入事务失败: {e}"))?;

    let current_seq: i64 = tx
        .query_row(
            "SELECT last_indexed_seq FROM memory_history_sync WHERE thread_id = ?1",
            params![thread_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| format!("读取索引高水位失败: {e}"))?
        .unwrap_or(0);

    let seq_i64 = seq as i64;
    if seq_i64 <= current_seq || seq_i64 > current_seq + 1 {
        return Ok(false);
    }

    if let Some((role, content_text)) = extract_indexable_text(message) {
        let project_id = resolve_thread_project_id(&tx, thread_id);
        upsert_indexed_row(
            &tx,
            message_id,
            thread_id,
            seq_i64,
            &project_id,
            role,
            &content_text,
            created_at_ms as i64,
        )?;
    }

    let now = unix_millis_now();
    tx.execute(
        "INSERT INTO memory_history_sync (thread_id, last_indexed_seq, updated_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(thread_id) DO UPDATE SET
             last_indexed_seq = MAX(last_indexed_seq, excluded.last_indexed_seq),
             updated_at = excluded.updated_at",
        params![thread_id, seq_i64, now],
    )
    .map_err(|e| format!("推进索引高水位失败: {e}"))?;

    tx.commit()
        .map_err(|e| format!("提交索引写入事务失败: {e}"))?;
    Ok(true)
}

/// 在 `ReportingStore::rewind_messages_to` 成功后同步清理被撤销消息的索引，并回调高水位。
pub fn rewind_thread(db_path: &Path, thread_id: &str, target_seq: u64) -> Result<(), String> {
    let mut conn = open_conn(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| format!("开启 rewind 索引事务失败: {e}"))?;
    let target = target_seq as i64;

    tx.execute(
        "DELETE FROM memory_message_fts
         WHERE rowid IN (
             SELECT rowid FROM memory_message_index
             WHERE thread_id = ?1 AND seq > ?2
         )",
        params![thread_id, target],
    )
    .map_err(|e| format!("rewind 清理 FTS 失败: {e}"))?;
    tx.execute(
        "DELETE FROM memory_message_index WHERE thread_id = ?1 AND seq > ?2",
        params![thread_id, target],
    )
    .map_err(|e| format!("rewind 清理索引投影表失败: {e}"))?;
    tx.execute(
        "UPDATE memory_history_sync
         SET last_indexed_seq = MIN(last_indexed_seq, ?2), updated_at = ?3
         WHERE thread_id = ?1",
        params![thread_id, target, unix_millis_now()],
    )
    .map_err(|e| format!("rewind 更新高水位失败: {e}"))?;

    tx.commit()
        .map_err(|e| format!("提交 rewind 索引事务失败: {e}"))
}

/// 在 `ReportingStore::delete` 成功后同步删除整条 Thread 的索引与高水位记录。
pub fn delete_thread(db_path: &Path, thread_id: &str) -> Result<(), String> {
    let mut conn = open_conn(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| format!("开启删除索引事务失败: {e}"))?;

    tx.execute(
        "DELETE FROM memory_message_fts
         WHERE rowid IN (
             SELECT rowid FROM memory_message_index WHERE thread_id = ?1
         )",
        params![thread_id],
    )
    .map_err(|e| format!("删除线程 FTS 记录失败: {e}"))?;
    tx.execute(
        "DELETE FROM memory_message_index WHERE thread_id = ?1",
        params![thread_id],
    )
    .map_err(|e| format!("删除线程索引记录失败: {e}"))?;
    tx.execute(
        "DELETE FROM memory_history_sync WHERE thread_id = ?1",
        params![thread_id],
    )
    .map_err(|e| format!("删除线程高水位记录失败: {e}"))?;

    tx.commit()
        .map_err(|e| format!("提交删除索引事务失败: {e}"))
}

/// 检索前按需增量补齐：清理已删除线程的孤立索引，并按高水位顺序补齐落后消息。
pub fn sync_incremental(db_path: &Path) -> Result<SyncStats, String> {
    let mut conn = open_conn(db_path)?;
    sync_incremental_conn(&mut conn)
}

fn sync_incremental_conn(conn: &mut Connection) -> Result<SyncStats, String> {
    if !table_exists(conn, "threads") || !table_exists(conn, "messages") {
        return Ok(SyncStats::default());
    }

    // 0. 读优先一致性与快速跳过检查（正常已追平场景不抢占写锁）：
    //    若投影表与 FTS5 行数不一致（如 FTS 表损坏或被重建为空），主动报错触发 rebuild_all。
    let index_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_message_index", [], |r| {
            r.get(0)
        })
        .map_err(|e| format!("检查索引投影表行数失败: {e}"))?;
    let fts_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM memory_message_fts", [], |r| r.get(0))
        .map_err(|e| format!("检查 FTS5 索引行数失败: {e}"))?;
    if index_count != fts_count {
        return Err(format!(
            "fts5 index count mismatch: index={index_count}, fts={fts_count}"
        ));
    }

    let has_ui_sessions = table_exists(conn, "ui_sessions");
    let has_work: bool = conn
        .query_row(
            "SELECT EXISTS(
                SELECT 1 FROM threads t
                LEFT JOIN memory_history_sync s ON s.thread_id = t.id
                WHERE t.last_seq > COALESCE(s.last_indexed_seq, 0)
            ) OR EXISTS(
                SELECT 1 FROM memory_history_sync s
                JOIN threads t ON t.id = s.thread_id
                WHERE s.last_indexed_seq > t.last_seq
            ) OR EXISTS(
                SELECT 1 FROM memory_history_sync s
                LEFT JOIN threads t ON t.id = s.thread_id
                WHERE t.id IS NULL
            ) OR EXISTS(
                SELECT 1 FROM memory_message_index m
                LEFT JOIN messages msg ON msg.id = m.message_id
                WHERE msg.id IS NULL
            )",
            [],
            |r| r.get::<_, i64>(0),
        )
        .map_err(|e| format!("检查高水位落后状态失败: {e}"))?
        != 0;
    let needs_project_backfill = if has_ui_sessions {
        conn.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM memory_message_index m
                JOIN ui_sessions u ON u.id = m.thread_id
                WHERE m.project_id = '' AND TRIM(u.project_path) != ''
            )",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap_or(0)
            != 0
    } else {
        false
    };
    if !has_work && !needs_project_backfill {
        return Ok(SyncStats::default());
    }

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| format!("开启增量同步事务失败: {e}"))?;

    let mut stats = SyncStats::default();

    // 1. 清理已经从 threads 表物理删除但索引残留的孤立线程
    let orphan_threads: Vec<String> = {
        let mut stmt = tx
            .prepare(
                "SELECT s.thread_id FROM memory_history_sync s
                 LEFT JOIN threads t ON t.id = s.thread_id
                 WHERE t.id IS NULL
                 UNION
                 SELECT DISTINCT m.thread_id FROM memory_message_index m
                 LEFT JOIN threads t ON t.id = m.thread_id
                 WHERE t.id IS NULL",
            )
            .map_err(|e| format!("查询孤立线程失败: {e}"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| format!("读取孤立线程失败: {e}"))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    for tid in &orphan_threads {
        tx.execute(
            "DELETE FROM memory_message_fts
             WHERE rowid IN (
                 SELECT rowid FROM memory_message_index WHERE thread_id = ?1
             )",
            params![tid],
        )
        .map_err(|e| format!("清理孤立 FTS 失败: {e}"))?;
        tx.execute(
            "DELETE FROM memory_message_index WHERE thread_id = ?1",
            params![tid],
        )
        .map_err(|e| format!("清理孤立索引失败: {e}"))?;
        tx.execute(
            "DELETE FROM memory_history_sync WHERE thread_id = ?1",
            params![tid],
        )
        .map_err(|e| format!("清理孤立高水位失败: {e}"))?;
        stats.pruned_threads += 1;
    }

    // 1.5 Rewind 崩溃窗口自愈：清理已在 messages 表中被物理删除的孤立索引行，
    //     并将超前的高水位回正到权威 messages 最大 seq（与 threads.last_seq 取较小值），
    //     避免 rewind 后新追加的消息被高水位跳过。
    let stale_threads: Vec<String> = {
        let mut stmt = tx
            .prepare(
                "SELECT DISTINCT m.thread_id FROM memory_message_index m
                 LEFT JOIN messages msg ON msg.id = m.message_id
                 WHERE msg.id IS NULL
                 UNION
                 SELECT s.thread_id FROM memory_history_sync s
                 JOIN threads t ON t.id = s.thread_id
                 WHERE s.last_indexed_seq > t.last_seq",
            )
            .map_err(|e| format!("查询 rewind 残留线程失败: {e}"))?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| format!("读取 rewind 残留线程失败: {e}"))?;
        rows.filter_map(|r| r.ok()).collect()
    };
    if !stale_threads.is_empty() {
        tx.execute(
            "DELETE FROM memory_message_fts
             WHERE rowid IN (
                 SELECT m.rowid FROM memory_message_index m
                 LEFT JOIN messages msg ON msg.id = m.message_id
                 WHERE msg.id IS NULL
             )",
            [],
        )
        .map_err(|e| format!("清理 rewind 残留 FTS 失败: {e}"))?;
        tx.execute(
            "DELETE FROM memory_message_index
             WHERE message_id NOT IN (SELECT id FROM messages)",
            [],
        )
        .map_err(|e| format!("清理 rewind 残留投影行失败: {e}"))?;
        let clamp_now = unix_millis_now();
        for tid in &stale_threads {
            let max_valid_seq: i64 = tx
                .query_row(
                    "SELECT COALESCE(MAX(seq), 0) FROM memory_message_index WHERE thread_id = ?1",
                    params![tid],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let thread_last_seq: i64 = tx
                .query_row(
                    "SELECT last_seq FROM threads WHERE id = ?1",
                    params![tid],
                    |r| r.get(0),
                )
                .optional()
                .ok()
                .flatten()
                .unwrap_or(0);
            let clamped = max_valid_seq.min(thread_last_seq);
            tx.execute(
                "UPDATE memory_history_sync
                 SET last_indexed_seq = MIN(last_indexed_seq, ?2), updated_at = ?3
                 WHERE thread_id = ?1",
                params![tid, clamped, clamp_now],
            )
            .map_err(|e| format!("回正 rewind 高水位失败: {e}"))?;
        }
    }

    // 1.6 若首条消息早于 ui_sessions 落库导致 project_id 为空，按最新 ui_sessions 回填。
    if needs_project_backfill {
        let backfill_rows: Vec<(String, String)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT DISTINCT m.thread_id, u.project_path
                     FROM memory_message_index m
                     JOIN ui_sessions u ON u.id = m.thread_id
                     WHERE m.project_id = '' AND TRIM(u.project_path) != ''",
                )
                .map_err(|e| format!("查询待回填 project_id 线程失败: {e}"))?;
            let rows = stmt
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .map_err(|e| format!("读取待回填 project_id 线程失败: {e}"))?;
            rows.filter_map(|r| r.ok()).collect()
        };
        for (tid, project_path) in backfill_rows {
            let scope = project_scope_from_path(&project_path);
            if !scope.is_empty() {
                tx.execute(
                    "UPDATE memory_message_index SET project_id = ?2
                     WHERE thread_id = ?1 AND project_id = ''",
                    params![tid, scope],
                )
                .map_err(|e| format!("回填 project_id 失败: {e}"))?;
            }
        }
    }

    // 2. 找出高水位落后的线程（O(threads)，正常情况下返回 0 行）
    let lagging: Vec<(String, i64, i64)> = {
        let mut stmt = tx
            .prepare(
                "SELECT t.id, t.last_seq, COALESCE(s.last_indexed_seq, 0)
                 FROM threads t
                 LEFT JOIN memory_history_sync s ON s.thread_id = t.id
                 WHERE t.last_seq > COALESCE(s.last_indexed_seq, 0)",
            )
            .map_err(|e| format!("查询落后线程失败: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .map_err(|e| format!("读取落后线程失败: {e}"))?;
        rows.filter_map(|r| r.ok()).collect()
    };

    let now = unix_millis_now();
    for (thread_id, thread_last_seq, indexed_seq) in lagging {
        let project_id = resolve_thread_project_id(&tx, &thread_id);
        let pending_msgs: Vec<(String, i64, String, i64)> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, seq, message, created_at
                     FROM messages
                     WHERE thread_id = ?1 AND seq > ?2
                     ORDER BY seq ASC",
                )
                .map_err(|e| format!("读取待补齐消息失败: {e}"))?;
            let rows = stmt
                .query_map(params![&thread_id, indexed_seq], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                })
                .map_err(|e| format!("遍历待补齐消息失败: {e}"))?;
            rows.filter_map(|r| r.ok()).collect()
        };

        let mut max_seq = indexed_seq;
        for (msg_id, seq, msg_json, created_at) in pending_msgs {
            if let Ok(chat_msg) = serde_json::from_str::<ChatMessage>(&msg_json) {
                if let Some((role, content_text)) = extract_indexable_text(&chat_msg) {
                    upsert_indexed_row(
                        &tx,
                        &msg_id,
                        &thread_id,
                        seq,
                        &project_id,
                        role,
                        &content_text,
                        created_at,
                    )?;
                    stats.indexed_messages += 1;
                }
            }
            if seq > max_seq {
                max_seq = seq;
            }
        }
        // 即便尾部都是已 rewind 或非索引消息，也将高水位推进到 thread.last_seq，避免每次空扫。
        let new_watermark = max_seq.max(thread_last_seq);
        tx.execute(
            "INSERT INTO memory_history_sync (thread_id, last_indexed_seq, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(thread_id) DO UPDATE SET
                 last_indexed_seq = MAX(last_indexed_seq, excluded.last_indexed_seq),
                 updated_at = excluded.updated_at",
            params![&thread_id, new_watermark, now],
        )
        .map_err(|e| format!("更新增量同步高水位失败: {e}"))?;
    }

    tx.commit()
        .map_err(|e| format!("提交增量同步事务失败: {e}"))?;
    Ok(stats)
}

/// 从权威 `messages` 表全量重建索引（用于 FTS 损坏自愈或显式重建）。
pub fn rebuild_all(db_path: &Path) -> Result<SyncStats, String> {
    let mut conn = Connection::open(db_path).map_err(|e| format!("打开数据库失败: {e}"))?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA busy_timeout = 5000;
        DROP TABLE IF EXISTS memory_message_fts;
        DROP TABLE IF EXISTS memory_message_index;
        DROP TABLE IF EXISTS memory_history_sync;
        ",
    )
    .map_err(|e| format!("重置历史索引表失败: {e}"))?;
    ensure_schema(&conn)?;
    sync_incremental_conn(&mut conn)
}

fn is_fts_corruption_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("corrupt")
        || lower.contains("malformed")
        || lower.contains("vtab")
        || lower.contains("no such table: memory_message_fts")
        || lower.contains("fts5")
        || lower.contains("sql logic error")
        || lower.contains("missing row")
        || lower.contains("unable to use function bm25")
}

/// 拆分查询词：至少 3 个字符的词走 FTS5 trigram，1-2 个字符的词走子串过滤。
fn split_query_tokens(raw: &str) -> (Vec<String>, Vec<String>) {
    let mut fts_tokens = Vec::new();
    let mut short_tokens = Vec::new();
    for tok in raw.split_whitespace() {
        let cleaned: String = tok.chars().filter(|c| !c.is_control()).collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() >= 3 {
            fts_tokens.push(trimmed.to_owned());
        } else {
            short_tokens.push(trimmed.to_owned());
        }
    }
    (fts_tokens, short_tokens)
}

fn build_fts5_match_expr(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" AND ")
}

/// 跨会话原话检索入口（自动先执行高水位增量补齐；FTS 异常时自动重建并重试一次）。
pub fn search_history(db_path: &Path, query: &HistoryQuery) -> Result<HistorySearchResult, String> {
    search_history_with_cap(db_path, query, SHORT_QUERY_SCAN_CAP)
}

pub(crate) fn search_history_with_cap(
    db_path: &Path,
    query: &HistoryQuery,
    short_scan_cap: usize,
) -> Result<HistorySearchResult, String> {
    let raw_query = query.query.trim();
    if raw_query.is_empty() {
        return Err("query 不能为空".into());
    }

    let mut rebuilt_fts = false;
    let synced_messages = match sync_incremental(db_path) {
        Ok(stats) => stats.indexed_messages,
        Err(e) if is_fts_corruption_error(&e) => {
            app_log!(
                warn,
                "history_index",
                "FTS error during sync, rebuilding: {e}"
            );
            let stats = rebuild_all(db_path)?;
            rebuilt_fts = true;
            stats.indexed_messages
        }
        Err(e) => return Err(e),
    };

    match run_search_once(db_path, query, short_scan_cap) {
        Ok(mut res) => {
            res.synced_messages = synced_messages;
            res.rebuilt_fts = rebuilt_fts;
            Ok(res)
        }
        Err(e) if !rebuilt_fts && is_fts_corruption_error(&e) => {
            app_log!(
                warn,
                "history_index",
                "FTS error during search, rebuilding: {e}"
            );
            let stats = rebuild_all(db_path)?;
            let mut res = run_search_once(db_path, query, short_scan_cap)?;
            res.synced_messages = stats.indexed_messages;
            res.rebuilt_fts = true;
            Ok(res)
        }
        Err(e) => Err(e),
    }
}

fn run_search_once(
    db_path: &Path,
    query: &HistoryQuery,
    short_scan_cap: usize,
) -> Result<HistorySearchResult, String> {
    let conn = open_conn(db_path)?;
    if !table_exists(&conn, "messages") {
        return Ok(HistorySearchResult {
            hits: Vec::new(),
            used_short_query_scan: false,
            scan_capped: false,
            scanned_count: 0,
            oldest_scanned_ts_ms: None,
            synced_messages: 0,
            rebuilt_fts: false,
        });
    }

    let limit = query.limit.clamp(1, 20);
    let context_window = query.context_window.min(3);
    let (fts_tokens, short_tokens) = split_query_tokens(query.query.trim());
    if fts_tokens.is_empty() && short_tokens.is_empty() {
        return Err("query 不能为空".into());
    }

    let mut used_short_query_scan = false;
    let mut scan_capped = false;
    let mut scanned_count = 0usize;
    let mut oldest_scanned_ts_ms: Option<i64> = None;

    // (message_id, thread_id, seq, project_id, created_at, raw_message_json)
    let matched_rows: Vec<(String, String, i64, String, i64, String)> = if !fts_tokens.is_empty() {
        // 路径 A：3+ 字符词走 FTS5 trigram，直接 JOIN 权威 messages 表防孤立脏数据
        let fts_expr = build_fts5_match_expr(&fts_tokens);
        let short_lowers: Vec<String> = short_tokens.iter().map(|t| t.to_lowercase()).collect();
        let fetch_limit = if short_lowers.is_empty() {
            limit as i64
        } else {
            ((limit as i64) * 10).max(50)
        };

        let mut stmt = conn
            .prepare(
                "SELECT m.id, m.thread_id, m.seq, mmi.project_id, m.created_at, m.message, mmi.content_text
                 FROM memory_message_fts fts
                 JOIN memory_message_index mmi ON mmi.rowid = fts.rowid
                 JOIN messages m ON m.id = mmi.message_id
                 WHERE memory_message_fts MATCH ?1
                   AND (?2 IS NULL OR mmi.project_id = ?2)
                   AND (?3 IS NULL OR mmi.role = ?3)
                   AND (?4 IS NULL OR m.created_at >= ?4)
                   AND (?5 IS NULL OR m.created_at <= ?5)
                 ORDER BY bm25(memory_message_fts), m.created_at DESC
                 LIMIT ?6",
            )
            .map_err(|e| format!("FTS5 检索准备失败: {e}"))?;

        let rows = stmt
            .query_map(
                params![
                    &fts_expr,
                    query.project_id.as_deref(),
                    query.role.as_deref(),
                    query.since_ms,
                    query.until_ms,
                    fetch_limit
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .map_err(|e| format!("FTS5 检索执行失败: {e}"))?;

        let mut out = Vec::new();
        for row in rows {
            let (id, tid, seq, pid, ts, raw_json, content_text) =
                row.map_err(|e| format!("读取 FTS5 结果失败: {e}"))?;
            if !short_lowers.is_empty() {
                let lower = content_text.to_lowercase();
                if !short_lowers.iter().all(|kw| lower.contains(kw)) {
                    continue;
                }
            }
            out.push((id, tid, seq, pid, ts, raw_json));
            if out.len() >= limit {
                break;
            }
        }
        out
    } else {
        // 路径 B：1-2 字符短词，走 (project_id, created_at DESC) 索引做有限扫描（上限 short_scan_cap）
        used_short_query_scan = true;
        let short_lowers: Vec<String> = short_tokens.iter().map(|t| t.to_lowercase()).collect();
        let probe_cap = (short_scan_cap.max(1) + 1) as i64;

        let mut stmt = conn
            .prepare(
                "SELECT m.id, m.thread_id, m.seq, mmi.project_id, m.created_at, m.message, mmi.content_text
                 FROM memory_message_index mmi
                 JOIN messages m ON m.id = mmi.message_id
                 WHERE (?1 IS NULL OR mmi.project_id = ?1)
                   AND (?2 IS NULL OR mmi.role = ?2)
                   AND (?3 IS NULL OR mmi.created_at >= ?3)
                   AND (?4 IS NULL OR mmi.created_at <= ?4)
                 ORDER BY mmi.created_at DESC, mmi.seq DESC
                 LIMIT ?5",
            )
            .map_err(|e| format!("短词检索准备失败: {e}"))?;

        let rows = stmt
            .query_map(
                params![
                    query.project_id.as_deref(),
                    query.role.as_deref(),
                    query.since_ms,
                    query.until_ms,
                    probe_cap
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                },
            )
            .map_err(|e| format!("短词检索执行失败: {e}"))?;

        let mut out = Vec::new();
        for row in rows {
            let (id, tid, seq, pid, ts, raw_json, content_text) =
                row.map_err(|e| format!("读取短词结果失败: {e}"))?;
            if scanned_count >= short_scan_cap {
                scan_capped = true;
                break;
            }
            scanned_count += 1;
            oldest_scanned_ts_ms = Some(ts);
            let lower = content_text.to_lowercase();
            if short_lowers.iter().all(|kw| lower.contains(kw)) && out.len() < limit {
                out.push((id, tid, seq, pid, ts, raw_json));
            }
        }
        out
    };

    // 回查原话正文、会话标题及相邻上下文
    let mut title_cache: HashMap<String, String> = HashMap::new();
    let mut hits = Vec::with_capacity(matched_rows.len());
    for (message_id, thread_id, seq, project_id, created_at, raw_json) in matched_rows {
        let Some((role, text)) = extract_verbatim_text(&raw_json) else {
            continue;
        };
        let thread_title = title_cache
            .entry(thread_id.clone())
            .or_insert_with(|| resolve_thread_title(&conn, &thread_id))
            .clone();

        let (context_before, context_after) = if context_window > 0 {
            fetch_adjacent_context(&conn, &thread_id, seq, context_window as i64)
        } else {
            (Vec::new(), Vec::new())
        };

        hits.push(HistoryHit {
            message_id,
            thread_id,
            thread_title,
            seq: seq.max(0) as u64,
            project_id,
            role: role.to_owned(),
            text,
            created_at,
            context_before,
            context_after,
        });
    }

    Ok(HistorySearchResult {
        hits,
        used_short_query_scan,
        scan_capped,
        scanned_count,
        oldest_scanned_ts_ms,
        synced_messages: 0,
        rebuilt_fts: false,
    })
}

fn fetch_adjacent_context(
    conn: &Connection,
    thread_id: &str,
    hit_seq: i64,
    window: i64,
) -> (Vec<ContextSnippet>, Vec<ContextSnippet>) {
    let mut before = Vec::new();
    let mut after = Vec::new();
    let low = (hit_seq - window).max(1);
    let high = hit_seq + window;

    let Ok(mut stmt) = conn.prepare(
        "SELECT id, seq, message, created_at
         FROM messages
         WHERE thread_id = ?1 AND seq >= ?2 AND seq <= ?3 AND seq != ?4
         ORDER BY seq ASC",
    ) else {
        return (before, after);
    };
    let Ok(rows) = stmt.query_map(params![thread_id, low, high, hit_seq], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    }) else {
        return (before, after);
    };

    for row in rows.flatten() {
        let (id, seq, raw_json, created_at) = row;
        if let Some((role, text)) = extract_verbatim_text(&raw_json) {
            let snippet = ContextSnippet {
                message_id: id,
                seq: seq.max(0) as u64,
                role: role.to_owned(),
                text,
                created_at,
            };
            if seq < hit_seq {
                before.push(snippet);
            } else {
                after.push(snippet);
            }
        }
    }
    (before, after)
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_core::astra_store_sqlite::SqliteThreadStore;
    use agent_core::{ThreadRecord, ThreadStore};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn temp_db_path() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir =
            std::env::temp_dir().join(format!("astra_history_idx_{}_{}", std::process::id(), id));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("agent_threads.sqlite3")
    }

    fn bind_ui_session(db_path: &Path, id: &str, project_path: &str, title: &str) {
        let conn = Connection::open(db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS ui_sessions (
                id TEXT PRIMARY KEY,
                project_path TEXT NOT NULL,
                project_name TEXT NOT NULL,
                title TEXT NOT NULL,
                entries_json TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                updated_at INTEGER NOT NULL,
                archived INTEGER NOT NULL DEFAULT 0
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO ui_sessions
                (id, project_path, project_name, title, entries_json, created_at, updated_at, archived)
             VALUES (?1, ?2, ?3, ?4, '[]', 1, 1, 0)",
            params![id, project_path, project_scope_from_path(project_path), title],
        )
        .unwrap();
    }

    fn user_msg(text: &str) -> ChatMessage {
        ChatMessage {
            role: Role::User,
            content: vec![MessageContent::text(text)],
        }
    }

    fn assistant_msg(text: &str) -> ChatMessage {
        ChatMessage {
            role: Role::Assistant,
            content: vec![MessageContent::text(text)],
        }
    }

    async fn create_thread(store: &SqliteThreadStore, id: &str, title: &str) {
        store
            .create(ThreadRecord {
                id: id.into(),
                title: title.into(),
                created_at: 0,
                updated_at: 0,
                metadata: serde_json::Map::new(),
                thinking_enabled: None,
                thinking_effort: None,
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn cross_thread_chinese_english_code_and_context() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        bind_ui_session(&db, "t1", "/work/astra", "存储方案讨论");
        bind_ui_session(&db, "t2", "/work/astra", "向量检索优化");
        create_thread(&store, "t1", "存储方案讨论").await;
        create_thread(&store, "t2", "向量检索优化").await;

        let m1 = store
            .append_message(
                &"t1".into(),
                user_msg("之前讨论过的 SQLite 存储方案怎么落地？"),
            )
            .await
            .unwrap();
        let m2 = store
            .append_message(
                &"t1".into(),
                assistant_msg("建议复用 agent_threads.sqlite3，不要另建数据库。"),
            )
            .await
            .unwrap();
        let m3 = store
            .append_message(
                &"t2".into(),
                user_msg("检查 src-tauri/src/memory/vector_store.rs 里的 search_similar_conn 函数"),
            )
            .await
            .unwrap();

        for m in [&m1, &m2, &m3] {
            index_message_fast(&db, &m.thread_id, &m.id, m.seq, &m.message, m.created_at).unwrap();
        }

        // 中文原话跨线程检索 + 上下文回查
        let res = search_history(
            &db,
            &HistoryQuery {
                query: "SQLite 存储方案".into(),
                project_id: Some("astra".into()),
                limit: 5,
                context_window: 1,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.hits.len(), 1);
        assert_eq!(res.hits[0].message_id, m1.id);
        assert_eq!(res.hits[0].thread_title, "存储方案讨论");
        assert!(res.hits[0].text.contains("之前讨论过的 SQLite 存储方案"));
        assert_eq!(res.hits[0].context_after.len(), 1);
        assert!(res.hits[0].context_after[0]
            .text
            .contains("agent_threads.sqlite3"));

        // 代码文件名与函数名检索
        let code_res = search_history(
            &db,
            &HistoryQuery {
                query: "vector_store.rs search_similar_conn".into(),
                project_id: Some("astra".into()),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(code_res.hits.len(), 1);
        assert_eq!(code_res.hits[0].thread_id, "t2");

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn skips_compaction_system_and_tool_results() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        create_thread(&store, "t1", "filter").await;

        let compaction = ChatMessage {
            role: Role::Compaction,
            content: vec![MessageContent::text("UNIQUE_COMPACTION_TOKEN_XYZ")],
        };
        let tool_only = ChatMessage {
            role: Role::User,
            content: vec![MessageContent::ToolResult {
                call_id: "c1".into(),
                content: "UNIQUE_TOOL_LOG_TOKEN_XYZ".into(),
                is_error: false,
            }],
        };
        let real = user_msg("真正的用户原话 UNIQUE_USER_TOKEN_XYZ");

        for msg in [compaction, tool_only, real] {
            let rec = store.append_message(&"t1".into(), msg).await.unwrap();
            index_message_fast(
                &db,
                &rec.thread_id,
                &rec.id,
                rec.seq,
                &rec.message,
                rec.created_at,
            )
            .unwrap();
        }

        let r1 = search_history(
            &db,
            &HistoryQuery {
                query: "UNIQUE_COMPACTION_TOKEN_XYZ".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(r1.hits.is_empty());

        let r2 = search_history(
            &db,
            &HistoryQuery {
                query: "UNIQUE_TOOL_LOG_TOKEN_XYZ".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(r2.hits.is_empty());

        let r3 = search_history(
            &db,
            &HistoryQuery {
                query: "UNIQUE_USER_TOKEN_XYZ".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(r3.hits.len(), 1);

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn short_query_respects_cap_and_filters() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        bind_ui_session(&db, "t1", "/work/astra", "权限讨论");
        create_thread(&store, "t1", "权限讨论").await;

        for i in 0..8 {
            let msg = if i == 0 {
                user_msg("最早讨论权限模型")
            } else if i == 6 {
                assistant_msg("助手回复权限校验细节")
            } else {
                user_msg(&format!("普通对话内容 {i}"))
            };
            let rec = store.append_message(&"t1".into(), msg).await.unwrap();
            index_message_fast(
                &db,
                &rec.thread_id,
                &rec.id,
                rec.seq,
                &rec.message,
                rec.created_at,
            )
            .unwrap();
        }

        // 用小上限 4 验证 scan_capped 触发且能按角色过滤
        let res = search_history_with_cap(
            &db,
            &HistoryQuery {
                query: "权限".into(),
                project_id: Some("astra".into()),
                role: Some("assistant".into()),
                limit: 5,
                ..Default::default()
            },
            4,
        )
        .unwrap();
        assert!(res.used_short_query_scan);
        assert_eq!(res.hits.len(), 1);
        assert_eq!(res.hits[0].role, "assistant");

        let capped = search_history_with_cap(
            &db,
            &HistoryQuery {
                query: "权限".into(),
                project_id: Some("astra".into()),
                limit: 5,
                ..Default::default()
            },
            4,
        )
        .unwrap();
        assert!(capped.used_short_query_scan);
        assert!(capped.scan_capped);
        assert_eq!(capped.scanned_count, 4);

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn rewind_and_delete_keep_index_consistent() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        create_thread(&store, "t1", "决策演进").await;

        let m1 = store
            .append_message(&"t1".into(), user_msg("决定使用 JSON 存储"))
            .await
            .unwrap();
        let m2 = store
            .append_message(&"t1".into(), user_msg("讨论 SQLite 方案"))
            .await
            .unwrap();
        let m3 = store
            .append_message(&"t1".into(), user_msg("最终决定使用 SQLiteWAL_REWOUND"))
            .await
            .unwrap();
        for m in [&m1, &m2, &m3] {
            index_message_fast(&db, &m.thread_id, &m.id, m.seq, &m.message, m.created_at).unwrap();
        }

        // Rewind 到 seq 2：消息 3 被删除，索引也必须同步消失
        store.rewind_messages_to(&"t1".into(), 2).await.unwrap();
        rewind_thread(&db, "t1", 2).unwrap();

        let res = search_history(
            &db,
            &HistoryQuery {
                query: "SQLiteWAL_REWOUND".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(res.hits.is_empty());

        // 即使模拟崩溃留下孤立索引行，JOIN messages 也绝不返回已删除消息
        store.rewind_messages_to(&"t1".into(), 1).await.unwrap();
        let orphan_res = search_history(
            &db,
            &HistoryQuery {
                query: "讨论 SQLite".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(orphan_res.hits.is_empty());

        // 删除整条 Thread 后，所有记录被清理
        store.delete(&"t1".into()).await.unwrap();
        delete_thread(&db, "t1").unwrap();
        let after_del = search_history(
            &db,
            &HistoryQuery {
                query: "决定使用 JSON".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(after_del.hits.is_empty());

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn crash_recovery_incremental_sync_and_fts_rebuild() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        create_thread(&store, "t1", "崩溃恢复").await;

        let m1 = store
            .append_message(&"t1".into(), user_msg("第一条正常索引 FIRST_OK"))
            .await
            .unwrap();
        index_message_fast(
            &db,
            &m1.thread_id,
            &m1.id,
            m1.seq,
            &m1.message,
            m1.created_at,
        )
        .unwrap();

        // 模拟 m2 落库成功但索引写入失败（崩溃窗口），m3 到来时发现缺口不会越过 m2 推进高水位
        let _m2 = store
            .append_message(&"t1".into(), user_msg("第二条索引漏写 SECOND_MISSED"))
            .await
            .unwrap();
        let m3 = store
            .append_message(&"t1".into(), user_msg("第三条到达 THIRD_AFTER_GAP"))
            .await
            .unwrap();
        let advanced = index_message_fast(
            &db,
            &m3.thread_id,
            &m3.id,
            m3.seq,
            &m3.message,
            m3.created_at,
        )
        .unwrap();
        assert!(!advanced, "存在缺口时快速路径不应推进高水位");

        // 下次检索自动触发 sync_incremental 补齐 m2 和 m3
        let res = search_history(
            &db,
            &HistoryQuery {
                query: "SECOND_MISSED".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.hits.len(), 1);
        assert_eq!(res.synced_messages, 2);

        // 模拟 FTS 索引损坏（删除底层 FTS 表）后自动从 messages 重建
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch("DROP TABLE memory_message_fts;")
                .unwrap();
        }
        let rebuilt = search_history(
            &db,
            &HistoryQuery {
                query: "THIRD_AFTER_GAP".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(rebuilt.rebuilt_fts, "FTS 缺失/不一致时应自动触发重建");
        assert_eq!(rebuilt.hits.len(), 1);

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn concurrent_appends_and_searches_keep_watermark_monotonic() {
        let db = temp_db_path();
        let store = Arc::new(SqliteThreadStore::open(&db).await.unwrap());
        create_thread(&store, "t-conc", "并发测试").await;

        // 模拟同一 Thread 连续追加消息时，快速路径索引与并发检索补齐相互交错：
        // 写入后不等待前一次快速路径完成即继续追加，同时并发触发多次 search_history。
        let db_reader = db.clone();
        let reader_task = tokio::spawn(async move {
            for _ in 0..8 {
                let db_c = db_reader.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    search_history(
                        &db_c,
                        &HistoryQuery {
                            query: "CONC_ITEM_".into(),
                            limit: 20,
                            ..Default::default()
                        },
                    )
                })
                .await;
            }
        });

        let mut index_tasks = Vec::new();
        for i in 0..20usize {
            let rec = store
                .append_message(
                    &"t-conc".into(),
                    user_msg(&format!("并发消息标记 CONC_ITEM_{i:02}")),
                )
                .await
                .unwrap();
            let db_c = db.clone();
            index_tasks.push(tokio::task::spawn_blocking(move || {
                let _ = index_message_fast(
                    &db_c,
                    &rec.thread_id,
                    &rec.id,
                    rec.seq,
                    &rec.message,
                    rec.created_at,
                );
            }));
        }

        for t in index_tasks {
            t.await.unwrap();
        }
        reader_task.await.unwrap();

        // 全部落盘后，一次检索应能同步齐 20 条且无重复、高水位严格等于 20
        let final_res = search_history(
            &db,
            &HistoryQuery {
                query: "CONC_ITEM_".into(),
                limit: 20,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(final_res.hits.len(), 20);

        let conn = Connection::open(&db).unwrap();
        let wm: i64 = conn
            .query_row(
                "SELECT last_indexed_seq FROM memory_history_sync WHERE thread_id = 't-conc'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(wm, 20);

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn project_scope_isolation_and_same_basename_behavior() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        bind_ui_session(&db, "t-unscoped", "", "纯聊天");
        bind_ui_session(&db, "t-astra-1", "/Users/dev/work/astra", "项目1");
        bind_ui_session(&db, "t-astra-2", "/tmp/other/astra", "同名目录项目2");
        bind_ui_session(&db, "t-other", "/Users/dev/work/beta", "其他项目");

        for (tid, text) in [
            ("t-unscoped", "SCOPE_PROBE_TOKEN 来自纯聊天"),
            ("t-astra-1", "SCOPE_PROBE_TOKEN 来自路径1的astra"),
            ("t-astra-2", "SCOPE_PROBE_TOKEN 来自路径2的同名astra"),
            ("t-other", "SCOPE_PROBE_TOKEN 来自beta项目"),
        ] {
            create_thread(&store, tid, tid).await;
            let rec = store
                .append_message(&tid.into(), user_msg(text))
                .await
                .unwrap();
            index_message_fast(
                &db,
                &rec.thread_id,
                &rec.id,
                rec.seq,
                &rec.message,
                rec.created_at,
            )
            .unwrap();
        }

        // 限定 astra 作用域：命中两个同名 astra 目录，不命中 beta 和纯聊天
        let astra_hits = search_history(
            &db,
            &HistoryQuery {
                query: "SCOPE_PROBE_TOKEN".into(),
                project_id: Some("astra".into()),
                limit: 10,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(astra_hits.hits.len(), 2);
        assert!(astra_hits.hits.iter().all(|h| h.project_id == "astra"));

        // 限定纯聊天作用域（""）：仅命中 t-unscoped
        let unscoped_hits = search_history(
            &db,
            &HistoryQuery {
                query: "SCOPE_PROBE_TOKEN".into(),
                project_id: Some(String::new()),
                limit: 10,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(unscoped_hits.hits.len(), 1);
        assert_eq!(unscoped_hits.hits[0].thread_id, "t-unscoped");

        // 跨全部项目（None）：命中全部 4 条
        let all_hits = search_history(
            &db,
            &HistoryQuery {
                query: "SCOPE_PROBE_TOKEN".into(),
                project_id: None,
                limit: 10,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(all_hits.hits.len(), 4);

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn rewind_crash_window_recovers_and_indexes_subsequent_appends() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        create_thread(&store, "t-rw", "Rewind 崩溃恢复").await;

        let m1 = store
            .append_message(&"t-rw".into(), user_msg("第一条保留消息 RW_KEEP_ONE"))
            .await
            .unwrap();
        let m2 = store
            .append_message(&"t-rw".into(), user_msg("第二条将被撤销 RW_DROPPED_TWO"))
            .await
            .unwrap();
        let m3 = store
            .append_message(&"t-rw".into(), user_msg("第三条将被撤销 RW_DROPPED_THREE"))
            .await
            .unwrap();
        for m in [&m1, &m2, &m3] {
            index_message_fast(&db, &m.thread_id, &m.id, m.seq, &m.message, m.created_at).unwrap();
        }

        // 模拟崩溃窗口：store.rewind_messages_to(1) 成功，但 history_index::rewind_thread 未执行！
        store.rewind_messages_to(&"t-rw".into(), 1).await.unwrap();
        // 随后用户在同一线程上继续追加新消息（可能复用 seq 2 或递增）
        let m_new = store
            .append_message(&"t-rw".into(), user_msg("撤销后新分支消息 RW_NEW_BRANCH"))
            .await
            .unwrap();
        // 故意不调用 index_message_fast（或即使调用，因高水位超前被跳过），验证下次检索自动自愈
        let _ = index_message_fast(
            &db,
            &m_new.thread_id,
            &m_new.id,
            m_new.seq,
            &m_new.message,
            m_new.created_at,
        );

        let dropped = search_history(
            &db,
            &HistoryQuery {
                query: "RW_DROPPED_TWO".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(dropped.hits.is_empty(), "已 rewind 的旧消息绝不能命中");

        let new_branch = search_history(
            &db,
            &HistoryQuery {
                query: "RW_NEW_BRANCH".into(),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            new_branch.hits.len(),
            1,
            "rewind 崩溃后新追加的消息必须被补齐并命中"
        );
        assert_eq!(new_branch.hits[0].message_id, m_new.id);

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn backfills_project_id_when_ui_session_arrives_late() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        create_thread(&store, "t-late", "延迟绑定项目").await;

        // 首条消息先落库并走快速路径索引，此时 ui_sessions 尚未写入
        let m1 = store
            .append_message(&"t-late".into(), user_msg("LATE_BIND_TOKEN 首条消息"))
            .await
            .unwrap();
        index_message_fast(
            &db,
            &m1.thread_id,
            &m1.id,
            m1.seq,
            &m1.message,
            m1.created_at,
        )
        .unwrap();

        // 随后前端保存 ui_sessions 绑定项目目录
        bind_ui_session(&db, "t-late", "/Users/dev/work/astra", "延迟绑定项目");

        // 按项目作用域检索应自动回填 project_id 并命中首条消息
        let hits = search_history(
            &db,
            &HistoryQuery {
                query: "LATE_BIND_TOKEN".into(),
                project_id: Some("astra".into()),
                limit: 5,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(hits.hits.len(), 1);
        assert_eq!(hits.hits[0].project_id, "astra");

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[tokio::test]
    async fn special_characters_and_fts_operators_do_not_break_search() {
        let db = temp_db_path();
        let store = SqliteThreadStore::open(&db).await.unwrap();
        create_thread(&store, "t-spec", "特殊字符").await;

        let m1 = store
            .append_message(
                &"t-spec".into(),
                user_msg("执行 --release \"foo/bar:baz\" (AND OR NOT) 校验"),
            )
            .await
            .unwrap();
        index_message_fast(
            &db,
            &m1.thread_id,
            &m1.id,
            m1.seq,
            &m1.message,
            m1.created_at,
        )
        .unwrap();

        for q in [
            "--release",
            "\"foo/bar:baz\"",
            "(AND OR NOT)",
            "foo/bar:baz \0",
        ] {
            let res = search_history(
                &db,
                &HistoryQuery {
                    query: q.into(),
                    limit: 5,
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(res.hits.len(), 1, "特殊字符查询失败: {q}");
        }

        store.close().await;
        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    /// 独立性能测试（1 万 & 10 万条消息）：
    /// 运行方式：`cargo test --manifest-path src-tauri/Cargo.toml --lib perf_benchmark_10k_and_100k_messages -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn perf_benchmark_10k_and_100k_messages() {
        for &count in &[10_000usize, 100_000usize] {
            let db = temp_db_path();
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "
                PRAGMA journal_mode = WAL;
                PRAGMA synchronous = NORMAL;
                CREATE TABLE threads (
                    id TEXT PRIMARY KEY,
                    title TEXT NOT NULL DEFAULT '',
                    created_at INTEGER NOT NULL,
                    updated_at INTEGER NOT NULL,
                    metadata TEXT NOT NULL DEFAULT '{}',
                    thinking_enabled INTEGER,
                    thinking_effort TEXT,
                    last_seq INTEGER NOT NULL DEFAULT 0
                );
                CREATE TABLE messages (
                    seq INTEGER NOT NULL,
                    thread_id TEXT NOT NULL,
                    id TEXT PRIMARY KEY,
                    message TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    UNIQUE(thread_id, seq)
                );
                CREATE INDEX idx_messages_thread ON messages(thread_id, seq);
                ",
            )
            .unwrap();
            bind_ui_session(&db, "perf-thread", "/work/astra", "性能测试会话");

            {
                let tx = conn.unchecked_transaction().unwrap();
                tx.execute(
                    "INSERT INTO threads (id, title, created_at, updated_at, last_seq)
                     VALUES ('perf-thread', '性能测试会话', 1700000000000, 1700000000000, ?1)",
                    params![count as i64],
                )
                .unwrap();
                let mut stmt = tx
                    .prepare(
                        "INSERT INTO messages (seq, thread_id, id, message, created_at)
                         VALUES (?1, 'perf-thread', ?2, ?3, ?4)",
                    )
                    .unwrap();
                for i in 1..=count {
                    let text = if i == count / 2 {
                        "我们最终决定复用 agent_threads.sqlite3 并用 FTS5 trigram 做原话检索，涉及 vector_store.rs 权限校验"
                    } else if i % 100 == 0 {
                        "排查 src-tauri/src/agent/threads.rs 的 SQLite 事务与高水位同步逻辑"
                    } else {
                        "普通日常开发讨论消息，包含 Rust、Tauri、前端状态同步以及测试用例验证步骤"
                    };
                    let msg_json = serde_json::to_string(&user_msg(text)).unwrap();
                    stmt.execute(params![
                        i as i64,
                        format!("msg_perf-thread_{i}"),
                        msg_json,
                        1700000000000i64 + (i as i64) * 1000
                    ])
                    .unwrap();
                }
                drop(stmt);
                tx.commit().unwrap();
            }
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .unwrap();
            let size_before = std::fs::metadata(&db).unwrap().len();
            drop(conn);

            let t0 = std::time::Instant::now();
            let stats = rebuild_all(&db).unwrap();
            let build_ms = t0.elapsed().as_secs_f64() * 1000.0;

            {
                let c = Connection::open(&db).unwrap();
                c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);").unwrap();
            }
            let size_after = std::fs::metadata(&db).unwrap().len();

            // 1. FTS5 中文长句搜索延迟
            let t1 = std::time::Instant::now();
            let r_cn = search_history(
                &db,
                &HistoryQuery {
                    query: "FTS5 trigram 原话检索".into(),
                    project_id: Some("astra".into()),
                    limit: 5,
                    context_window: 1,
                    ..Default::default()
                },
            )
            .unwrap();
            let fts_cn_ms = t1.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(r_cn.hits.len(), 1);

            // 2. FTS5 代码文件名搜索延迟
            let t2 = std::time::Instant::now();
            let r_code = search_history(
                &db,
                &HistoryQuery {
                    query: "vector_store.rs".into(),
                    project_id: Some("astra".into()),
                    limit: 5,
                    context_window: 1,
                    ..Default::default()
                },
            )
            .unwrap();
            let fts_code_ms = t2.elapsed().as_secs_f64() * 1000.0;
            assert_eq!(r_code.hits.len(), 1);

            // 3. 2 字短词有限扫描（5000 上限）延迟
            let t3 = std::time::Instant::now();
            let r_short = search_history(
                &db,
                &HistoryQuery {
                    query: "权限".into(),
                    project_id: Some("astra".into()),
                    limit: 5,
                    context_window: 0,
                    ..Default::default()
                },
            )
            .unwrap();
            let short_ms = t3.elapsed().as_secs_f64() * 1000.0;

            let delta_mb = (size_after.saturating_sub(size_before)) as f64 / (1024.0 * 1024.0);
            println!(
                "[PERF {count} msgs] indexed={}, build={build_ms:.1}ms, fts_cn={fts_cn_ms:.2}ms, fts_code={fts_code_ms:.2}ms, short_scan={short_ms:.2}ms (capped={}, scanned={}), db_before={:.2}MB, db_after={:.2}MB, delta=+{delta_mb:.2}MB",
                stats.indexed_messages,
                r_short.scan_capped,
                r_short.scanned_count,
                size_before as f64 / (1024.0 * 1024.0),
                size_after as f64 / (1024.0 * 1024.0),
            );

            let _ = std::fs::remove_dir_all(db.parent().unwrap());
        }
    }
}
