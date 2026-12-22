//! Agent UI 会话的 SQLite 持久化层。
//!
//! 复用 `agent_threads.sqlite3`（与 Thread/Checkpoint/Artifact 同库，独立 `ui_sessions` 表），
//! 支持按需单条读写与仅查元数据，启动/首次访问时自动将旧版 `agent_sessions.json` 幂等迁移入库。

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

use super::sessions::AgentSession;

const SESSIONS_DB_NAME: &str = "agent_threads.sqlite3";
const LEGACY_SESSIONS_JSON: &str = "agent_sessions.json";

/// 会话元数据摘要（不读取 `entries_json`，供移动端列表等轻量场景使用）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionMeta {
    pub id: String,
    pub title: String,
    pub project_name: String,
    pub project_path: String,
    pub created_at: u64,
    pub updated_at: u64,
    pub archived: bool,
}

/// 秒级 Unix 时间戳。
pub fn unix_timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn open_db_in_dir(data_dir: &Path) -> Result<Connection, String> {
    fs::create_dir_all(data_dir).map_err(|e| format!("创建配置目录失败: {}", e))?;
    let db_path = data_dir.join(SESSIONS_DB_NAME);
    let conn = Connection::open(&db_path).map_err(|e| format!("打开会话数据库失败: {}", e))?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA busy_timeout = 5000;

        CREATE TABLE IF NOT EXISTS ui_sessions (
            id TEXT PRIMARY KEY,
            project_path TEXT NOT NULL,
            project_name TEXT NOT NULL,
            title TEXT NOT NULL,
            entries_json TEXT NOT NULL,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            archived INTEGER NOT NULL DEFAULT 0
        );
        CREATE INDEX IF NOT EXISTS idx_ui_sessions_updated
            ON ui_sessions(updated_at DESC);
        ",
    )
    .map_err(|e| format!("初始化会话表失败: {}", e))?;

    migrate_legacy_json_if_needed(&conn, data_dir);
    Ok(conn)
}

/// 首次检测到旧版 `agent_sessions.json` 且 `ui_sessions` 为空时，幂等迁移入库并改名备份。
fn migrate_legacy_json_if_needed(conn: &Connection, data_dir: &Path) {
    let legacy_path = data_dir.join(LEGACY_SESSIONS_JSON);
    if !legacy_path.exists() {
        return;
    }
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM ui_sessions", [], |r| r.get(0))
        .unwrap_or(0);
    if count > 0 {
        return;
    }
    let raw = match fs::read_to_string(&legacy_path) {
        Ok(s) => s,
        Err(e) => {
            app_log!(
                warn,
                "sessions",
                "read legacy agent_sessions.json failed: {}",
                e
            );
            return;
        }
    };
    let sessions: Vec<AgentSession> = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            app_log!(
                warn,
                "sessions",
                "parse legacy agent_sessions.json failed: {}",
                e
            );
            return;
        }
    };
    let tx = match conn.unchecked_transaction() {
        Ok(tx) => tx,
        Err(e) => {
            app_log!(warn, "sessions", "begin migration tx failed: {}", e);
            return;
        }
    };
    for s in &sessions {
        let entries_json = serde_json::to_string(&s.entries).unwrap_or_else(|_| "[]".to_string());
        if let Err(e) = tx.execute(
            "INSERT OR IGNORE INTO ui_sessions
                (id, project_path, project_name, title, entries_json, created_at, updated_at, archived)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                s.id,
                s.project_path,
                s.project_name,
                s.title,
                entries_json,
                s.created_at as i64,
                s.updated_at as i64,
                if s.archived { 1i64 } else { 0i64 },
            ],
        ) {
            app_log!(warn, "sessions", "migrate session {} failed: {}", s.id, e);
        }
    }
    if let Err(e) = tx.commit() {
        app_log!(warn, "sessions", "commit migration tx failed: {}", e);
        return;
    }
    let migrated = data_dir.join("agent_sessions.json.migrated");
    if let Err(e) = fs::rename(&legacy_path, &migrated) {
        app_log!(
            warn,
            "sessions",
            "rename migrated agent_sessions.json failed: {}",
            e
        );
    } else {
        app_log!(
            info,
            "sessions",
            "migrated {} sessions from agent_sessions.json to sqlite",
            sessions.len()
        );
    }
}

fn parse_entries(raw: &str) -> serde_json::Value {
    serde_json::from_str(raw).unwrap_or_else(|_| serde_json::Value::Array(Vec::new()))
}

fn row_to_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<AgentSession> {
    let entries_raw: String = row.get(4)?;
    Ok(AgentSession {
        id: row.get(0)?,
        project_path: row.get(1)?,
        project_name: row.get(2)?,
        title: row.get(3)?,
        entries: parse_entries(&entries_raw),
        created_at: row.get::<_, i64>(5)?.max(0) as u64,
        updated_at: row.get::<_, i64>(6)?.max(0) as u64,
        archived: row.get::<_, i64>(7)? != 0,
    })
}

/// 列出全部会话（按更新时间倒序）。
pub fn list_sessions(data_dir: &Path) -> Result<Vec<AgentSession>, String> {
    let conn = open_db_in_dir(data_dir)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, project_path, project_name, title, entries_json, created_at, updated_at, archived
             FROM ui_sessions
             ORDER BY updated_at DESC",
        )
        .map_err(|e| format!("查询会话列表失败: {}", e))?;
    let rows = stmt
        .query_map([], row_to_session)
        .map_err(|e| format!("读取会话列表失败: {}", e))?;
    let mut sessions = Vec::new();
    for s in rows.flatten() {
        sessions.push(s);
    }
    Ok(sessions)
}

/// 仅列出全部会话元数据（不反序列化 `entries_json`，按更新时间倒序）。
pub fn list_session_metas(data_dir: &Path) -> Result<Vec<SessionMeta>, String> {
    let conn = open_db_in_dir(data_dir)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, title, project_name, project_path, created_at, updated_at, archived
             FROM ui_sessions
             ORDER BY updated_at DESC",
        )
        .map_err(|e| format!("查询会话元数据失败: {}", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok(SessionMeta {
                id: row.get(0)?,
                title: row.get(1)?,
                project_name: row.get(2)?,
                project_path: row.get(3)?,
                created_at: row.get::<_, i64>(4)?.max(0) as u64,
                updated_at: row.get::<_, i64>(5)?.max(0) as u64,
                archived: row.get::<_, i64>(6)? != 0,
            })
        })
        .map_err(|e| format!("读取会话元数据失败: {}", e))?;
    let mut metas = Vec::new();
    for m in rows.flatten() {
        metas.push(m);
    }
    Ok(metas)
}

/// 按 id 读取单条完整会话。
pub fn get_session(data_dir: &Path, id: &str) -> Result<Option<AgentSession>, String> {
    let conn = open_db_in_dir(data_dir)?;
    conn.query_row(
        "SELECT id, project_path, project_name, title, entries_json, created_at, updated_at, archived
         FROM ui_sessions
         WHERE id = ?1",
        params![id],
        row_to_session,
    )
    .optional()
    .map_err(|e| format!("读取会话详情失败: {}", e))
}

/// 按 id 仅查 `project_path`（供变更追踪回退查询，无需读取 entries）。
pub fn get_session_project_path(data_dir: &Path, id: &str) -> Result<Option<String>, String> {
    let conn = open_db_in_dir(data_dir)?;
    conn.query_row(
        "SELECT project_path FROM ui_sessions WHERE id = ?1",
        params![id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .map_err(|e| format!("查询会话项目路径失败: {}", e))
}

/// 按 id 新增或更新单条会话；内容未变时不刷新 `updated_at`。
pub fn upsert_session(
    data_dir: &Path,
    id: String,
    project_path: String,
    project_name: String,
    title: String,
    entries: serde_json::Value,
) -> Result<AgentSession, String> {
    let conn = open_db_in_dir(data_dir)?;
    let now = unix_timestamp();
    let entries_json =
        serde_json::to_string(&entries).map_err(|e| format!("序列化会话记录失败: {}", e))?;

    let existing: Option<(String, String, String, String, i64, i64, i64)> = conn
        .query_row(
            "SELECT project_path, project_name, title, entries_json, created_at, updated_at, archived
             FROM ui_sessions
             WHERE id = ?1",
            params![&id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            },
        )
        .optional()
        .map_err(|e| format!("查询已有会话失败: {}", e))?;

    if let Some((
        old_project_path,
        old_project_name,
        old_title,
        old_entries_json,
        created_at,
        updated_at,
        archived,
    )) = existing
    {
        let entries_same = old_entries_json == entries_json
            || serde_json::from_str::<serde_json::Value>(&old_entries_json)
                .ok()
                .as_ref()
                == Some(&entries);
        if old_project_path == project_path
            && old_project_name == project_name
            && old_title == title
            && entries_same
        {
            return Ok(AgentSession {
                id,
                project_path: old_project_path,
                project_name: old_project_name,
                title: old_title,
                entries,
                created_at: created_at.max(0) as u64,
                updated_at: updated_at.max(0) as u64,
                archived: archived != 0,
            });
        }

        conn.execute(
            "UPDATE ui_sessions
             SET project_path = ?2, project_name = ?3, title = ?4, entries_json = ?5, updated_at = ?6
             WHERE id = ?1",
            params![
                &id,
                &project_path,
                &project_name,
                &title,
                &entries_json,
                now as i64
            ],
        )
        .map_err(|e| format!("更新会话记录失败: {}", e))?;

        return Ok(AgentSession {
            id,
            project_path,
            project_name,
            title,
            entries,
            created_at: created_at.max(0) as u64,
            updated_at: now,
            archived: archived != 0,
        });
    }

    conn.execute(
        "INSERT INTO ui_sessions
            (id, project_path, project_name, title, entries_json, created_at, updated_at, archived)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
        params![
            &id,
            &project_path,
            &project_name,
            &title,
            &entries_json,
            now as i64,
            now as i64
        ],
    )
    .map_err(|e| format!("写入会话记录失败: {}", e))?;

    Ok(AgentSession {
        id,
        project_path,
        project_name,
        title,
        entries,
        created_at: now,
        updated_at: now,
        archived: false,
    })
}

/// 更新单条会话的归档状态。
pub fn set_session_archived(data_dir: &Path, id: &str, archived: bool) -> Result<(), String> {
    let conn = open_db_in_dir(data_dir)?;
    let affected = conn
        .execute(
            "UPDATE ui_sessions SET archived = ?2 WHERE id = ?1",
            params![id, if archived { 1i64 } else { 0i64 }],
        )
        .map_err(|e| format!("更新会话归档状态失败: {}", e))?;
    if affected == 0 {
        return Err(format!("会话不存在：{id}"));
    }
    Ok(())
}

/// 删除单条会话。
pub fn delete_session(data_dir: &Path, id: &str) -> Result<(), String> {
    let conn = open_db_in_dir(data_dir)?;
    conn.execute("DELETE FROM ui_sessions WHERE id = ?1", params![id])
        .map_err(|e| format!("删除会话记录失败: {}", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_dir() -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("astra_ss_test_{}_{}", std::process::id(), id));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sqlite_session_crud_roundtrip() {
        let dir = temp_dir();

        // 初始为空
        assert!(list_sessions(&dir).unwrap().is_empty());

        // 新增
        let s1 = upsert_session(
            &dir,
            "s1".into(),
            "/proj".into(),
            "proj".into(),
            "first".into(),
            serde_json::json!([{"kind": "user", "text": "hi"}]),
        )
        .unwrap();
        assert_eq!(s1.id, "s1");
        assert!(!s1.archived);

        // 内容未变时不刷新 updated_at
        let s1_same = upsert_session(
            &dir,
            "s1".into(),
            "/proj".into(),
            "proj".into(),
            "first".into(),
            serde_json::json!([{"kind": "user", "text": "hi"}]),
        )
        .unwrap();
        assert_eq!(s1_same.updated_at, s1.updated_at);

        // 归档与元数据查询
        set_session_archived(&dir, "s1", true).unwrap();
        let metas = list_session_metas(&dir).unwrap();
        assert_eq!(metas.len(), 1);
        assert!(metas[0].archived);
        assert_eq!(
            get_session_project_path(&dir, "s1").unwrap().as_deref(),
            Some("/proj")
        );

        // 删除
        delete_session(&dir, "s1").unwrap();
        assert!(get_session(&dir, "s1").unwrap().is_none());

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn migrates_legacy_json_once_and_renames() {
        let dir = temp_dir();
        let legacy = vec![AgentSession {
            id: "legacy-1".into(),
            project_path: "/work".into(),
            project_name: "work".into(),
            title: "old title".into(),
            entries: serde_json::json!([{"kind": "user", "text": "hello"}]),
            created_at: 100,
            updated_at: 200,
            archived: true,
        }];
        fs::write(
            dir.join(LEGACY_SESSIONS_JSON),
            serde_json::to_string_pretty(&legacy).unwrap(),
        )
        .unwrap();

        let loaded = list_sessions(&dir).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "legacy-1");
        assert_eq!(loaded[0].created_at, 100);
        assert_eq!(loaded[0].updated_at, 200);
        assert!(loaded[0].archived);
        assert!(!dir.join(LEGACY_SESSIONS_JSON).exists());
        assert!(dir.join("agent_sessions.json.migrated").exists());

        fs::remove_dir_all(&dir).ok();
    }
}
