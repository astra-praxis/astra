//! Encrypted SQLite persistence for CME (feature = "sqlite").
//!
//! Privacy boundary: plaintext columns hold only non-semantic
//! index fields (id / kind / thread / project / timestamps / validity /
//! superseded_by / keyed content_hash). All sensitive text — memory content,
//! session summary, open items, decisions — lives in one AEAD-encrypted
//! payload blob per row (`crypto::PayloadCipher`, XChaCha20-Poly1305,
//! per-row random nonce). Wrong key fails loudly on first decrypt; the
//! database never contains plaintext bodies.
//!
//! There is deliberately NO FTS5 table: ciphertext cannot be full-text
//! indexed, and a plaintext index would defeat the at-rest privacy boundary.
//! `search_text` uses the documented simplified path — structured filter to
//! shrink the candidate set, decrypt, in-memory token match — same shape as
//! other stores. A future opt-in plaintext index replaces only this method,
//! not the pipeline.
//!
//! `commit_summary` is atomic: cursor CAS check, summary write and cursor
//! advance happen in one `BEGIN IMMEDIATE` transaction. A CAS conflict
//! returns `MemoryError::CursorConflict` with no partial write.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use async_trait::async_trait;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use super::model::{
    Memory, MemoryCandidate, MemoryId, MemoryKind, MemoryRelation, RelationKind, SessionSummary,
};
use super::store::{token_overlap, MemoryError, MemoryStore, Result};
use crate::crypto::PayloadCipher;

/// SQLite `BEGIN IMMEDIATE` write-lock wait timeout (milliseconds).
const SQLITE_BUSY_TIMEOUT_MS: u64 = 5_000;

/// `cme_memories` row projection for atomic evidence append.
type MemoryStateRow = (String, String, f64, Option<i64>, Option<String>);

/// Atomic version-evolution commit outcome, distinguishing success, idempotent
/// replay, concurrent conflict, and missing target.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvolutionCommitResult {
    /// Evolved atomically in a single transaction; carries the new memory id.
    Evolved(String),
    /// Idempotent replay: same normalized content or overlapping evidence already committed.
    IdempotentNoop,
    /// Concurrent conflict: a different evolution already superseded the old memory.
    ConcurrentConflict,
    /// Target old memory does not exist.
    NotFound,
}

/// Atomic evidence-append outcome.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceAppendResult {
    /// At least one new verified user message id was appended.
    Appended,
    /// All submitted message ids were already present; row and confidence untouched.
    IdempotentNoop,
    /// Target memory was already superseded by another version.
    ConcurrentConflict,
    /// Target memory does not exist.
    NotFound,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS cme_session_summaries (
    thread_id     TEXT PRIMARY KEY,
    project_id    TEXT,
    payload_enc   BLOB NOT NULL,
    payload_nonce BLOB NOT NULL,
    covered_until TEXT,
    updated_at    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS cme_memories (
    id                  TEXT PRIMARY KEY,
    kind                TEXT NOT NULL,
    source_thread_id    TEXT NOT NULL,
    source_message_ids  TEXT NOT NULL DEFAULT '[]',
    project_id          TEXT,
    content_enc         BLOB NOT NULL,
    content_nonce       BLOB NOT NULL,
    content_hash        TEXT NOT NULL,
    confidence          REAL NOT NULL,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    valid_from          INTEGER,
    valid_until         INTEGER,
    superseded_by       TEXT REFERENCES cme_memories(id),
    norm_hash           TEXT
);

CREATE INDEX IF NOT EXISTS idx_cme_memories_kind
    ON cme_memories(kind);
CREATE INDEX IF NOT EXISTS idx_cme_memories_project
    ON cme_memories(project_id);
CREATE INDEX IF NOT EXISTS idx_cme_memories_hash
    ON cme_memories(content_hash);
-- NOTE: the norm_hash index is NOT created here. Existing DBs from before
-- the norm_hash migration have a cme_memories table without that column,
-- so a CREATE INDEX on it would fail inside execute_batch(SCHEMA) before
-- the ALTER migration in open() ever runs. The index is created
-- unconditionally (IF NOT EXISTS) after that migration instead.
CREATE INDEX IF NOT EXISTS idx_cme_memories_thread
    ON cme_memories(source_thread_id);
CREATE INDEX IF NOT EXISTS idx_cme_memories_validity
    ON cme_memories(valid_until, updated_at);

CREATE TABLE IF NOT EXISTS cme_memory_relations (
    source_id  TEXT NOT NULL REFERENCES cme_memories(id) ON DELETE CASCADE,
    target_id  TEXT NOT NULL REFERENCES cme_memories(id) ON DELETE CASCADE,
    kind       TEXT NOT NULL,
    confidence REAL NOT NULL,
    PRIMARY KEY (source_id, target_id, kind)
);

CREATE TABLE IF NOT EXISTS cme_memory_aliases (
    alias     TEXT PRIMARY KEY,
    canonical TEXT NOT NULL
);
"#;

fn db_err(e: rusqlite::Error) -> MemoryError {
    MemoryError::Storage(format!("sqlite: {e}"))
}

fn crypto_err(e: crate::error::MemoryError) -> MemoryError {
    match e {
        crate::error::MemoryError::Crypto(msg) => MemoryError::Crypto(msg),
        other => MemoryError::Storage(other.to_string()),
    }
}

/// Encrypted part of a summary row.
#[derive(serde::Serialize, serde::Deserialize)]
struct SummaryPayload {
    summary: String,
    open_items: Vec<String>,
    decisions: Vec<String>,
}

/// Encrypted, durable [`MemoryStore`] over a local SQLite file (or `:memory:`).
pub struct CmeSqliteStore {
    conn: Mutex<Connection>,
    cipher: PayloadCipher,
}

impl CmeSqliteStore {
    /// Open (creating schema if needed) with a master key. `path` may be
    /// `:memory:` for tests.
    pub fn open(path: impl AsRef<Path>, master_key: &[u8]) -> Result<Self> {
        let cipher = PayloadCipher::new(master_key).map_err(crypto_err)?;
        let conn =
            Connection::open(path).map_err(|e| MemoryError::Storage(format!("open db: {e}")))?;
        conn.busy_timeout(Duration::from_millis(SQLITE_BUSY_TIMEOUT_MS))
            .map_err(db_err)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(db_err)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(db_err)?;
        conn.execute_batch(SCHEMA).map_err(db_err)?;
        // Additive migration: existing DBs created before the
        // norm_hash column get it via ALTER; CREATE TABLE IF NOT EXISTS alone
        // would silently skip the column on reopen.
        let has_norm_hash: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('cme_memories') WHERE name = 'norm_hash'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .map(|n| n > 0)
            .map_err(db_err)?;
        if !has_norm_hash {
            conn.execute_batch("ALTER TABLE cme_memories ADD COLUMN norm_hash TEXT;")
                .map_err(db_err)?;
        }
        // Fresh DBs already have the column (SCHEMA), migrated DBs just got
        // it (ALTER) — the index is safe to create unconditionally here.
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_cme_memories_norm_hash
                 ON cme_memories(norm_hash);",
        )
        .map_err(db_err)?;
        Ok(Self {
            conn: Mutex::new(conn),
            cipher,
        })
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn seal(&self, plaintext: &[u8]) -> Result<(Vec<u8>, Vec<u8>)> {
        self.cipher.encrypt(plaintext).map_err(crypto_err)
    }

    fn unseal(&self, nonce: &[u8], ciphertext: &[u8]) -> Result<Vec<u8>> {
        self.cipher.decrypt(nonce, ciphertext).map_err(crypto_err)
    }

    fn row_to_memory(&self, row: &rusqlite::Row<'_>) -> Result<Memory> {
        let get = |idx: &str| -> Result<String> { row.get(idx).map_err(db_err) };
        let content_enc: Vec<u8> = row.get("content_enc").map_err(db_err)?;
        let content_nonce: Vec<u8> = row.get("content_nonce").map_err(db_err)?;
        let content_pt = self.unseal(&content_nonce, &content_enc)?;
        let content = String::from_utf8(content_pt)
            .map_err(|e| MemoryError::Crypto(format!("content utf8: {e}")))?;
        let source_message_ids_json: String = get("source_message_ids")?;
        Ok(Memory {
            id: get("id")?,
            content,
            kind: serde_json::from_str(&format!("\"{}\"", get("kind")?))
                .map_err(|e| MemoryError::Storage(format!("kind decode: {e}")))?,
            source_thread_id: get("source_thread_id")?,
            source_message_ids: serde_json::from_str(&source_message_ids_json)
                .map_err(|e| MemoryError::Storage(format!("source ids decode: {e}")))?,
            project_id: row.get("project_id").map_err(db_err)?,
            confidence: row.get("confidence").map_err(db_err)?,
            created_at: row.get("created_at").map_err(db_err)?,
            updated_at: row.get("updated_at").map_err(db_err)?,
            valid_from: row.get("valid_from").map_err(db_err)?,
            valid_until: row.get("valid_until").map_err(db_err)?,
            superseded_by: row.get("superseded_by").map_err(db_err)?,
        })
    }

    fn insert_memory_tx(
        tx: &rusqlite::Transaction<'_>,
        cipher: &PayloadCipher,
        m: &Memory,
    ) -> Result<()> {
        let (nonce, enc) = cipher.encrypt(m.content.as_bytes()).map_err(crypto_err)?;
        tx.execute(
            "INSERT OR REPLACE INTO cme_memories
             (id, kind, source_thread_id, source_message_ids, project_id,
              content_enc, content_nonce, content_hash, norm_hash, confidence,
              created_at, updated_at, valid_from, valid_until, superseded_by)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                m.id,
                serde_json::to_string(&m.kind)
                    .unwrap_or_default()
                    .trim_matches('"'),
                m.source_thread_id,
                serde_json::to_string(&m.source_message_ids).unwrap_or_default(),
                m.project_id,
                enc,
                nonce,
                cipher.content_hash(&m.content),
                cipher.norm_hash(&m.content),
                m.confidence,
                m.created_at,
                m.updated_at,
                m.valid_from,
                m.valid_until,
                m.superseded_by,
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// Atomically append verified `source_message_ids` inside one
    /// `BEGIN IMMEDIATE` transaction. Duplicate evidence returns
    /// `IdempotentNoop` without touching the row or raising confidence.
    pub fn append_evidence_atomic(
        &self,
        memory_id: &str,
        message_ids: &[String],
        confidence_floor: Option<f32>,
        now_ms: i64,
        task_ttl_ms: Option<i64>,
    ) -> Result<EvidenceAppendResult> {
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;

        let row: Option<MemoryStateRow> = tx
            .query_row(
                "SELECT kind, source_message_ids, confidence, valid_until, superseded_by
                 FROM cme_memories WHERE id = ?1",
                params![memory_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .map_err(db_err)?;

        let Some((kind_str, raw_ids, current_conf, current_valid_until, superseded_by)) = row
        else {
            return Ok(EvidenceAppendResult::NotFound);
        };
        if superseded_by.is_some() {
            return Ok(EvidenceAppendResult::ConcurrentConflict);
        }

        let mut existing_ids: Vec<String> = serde_json::from_str(&raw_ids).unwrap_or_default();
        let mut added = 0usize;
        for mid in message_ids {
            let trimmed = mid.trim();
            if !trimmed.is_empty() && !existing_ids.iter().any(|x| x == trimmed) {
                existing_ids.push(trimmed.to_owned());
                added += 1;
            }
        }
        if added == 0 {
            return Ok(EvidenceAppendResult::IdempotentNoop);
        }

        let next_conf = match confidence_floor {
            Some(floor) => (current_conf as f32).max(floor.clamp(0.0, 1.0)) as f64,
            None => current_conf,
        };
        let next_valid_until = if kind_str == "task" {
            task_ttl_ms.map(|ttl| now_ms + ttl)
        } else {
            current_valid_until
        };
        let serialized_ids = serde_json::to_string(&existing_ids)
            .map_err(|e| MemoryError::Storage(format!("serialize source_message_ids: {e}")))?;

        let updated = tx
            .execute(
                "UPDATE cme_memories
                 SET source_message_ids = ?1, confidence = ?2, valid_until = ?3, updated_at = ?4
                 WHERE id = ?5 AND superseded_by IS NULL",
                params![serialized_ids, next_conf, next_valid_until, now_ms, memory_id],
            )
            .map_err(db_err)?;

        if updated != 1 {
            return Ok(EvidenceAppendResult::ConcurrentConflict);
        }

        tx.commit().map_err(db_err)?;
        Ok(EvidenceAppendResult::Appended)
    }

    /// Atomically evolve `old_memory_id` into `new_id` in one `BEGIN IMMEDIATE`
    /// transaction: checks target state (distinguishing `IdempotentNoop` vs
    /// `ConcurrentConflict`), inserts the encrypted new row, CAS-updates the
    /// old row (`WHERE id = ? AND superseded_by IS NULL`), and writes the
    /// `supersedes` relation edge. Any failure rolls back the entire transaction.
    pub fn evolve_memory_atomic(
        &self,
        old_memory_id: &str,
        new_id: String,
        candidate: MemoryCandidate,
        now_ms: i64,
        task_ttl_ms: Option<i64>,
    ) -> Result<EvolutionCommitResult> {
        if candidate.content.trim().is_empty() {
            return Err(MemoryError::Invalid("empty evolved memory content".into()));
        }

        let mut dedup_ids: Vec<String> = Vec::new();
        for id in &candidate.source_message_ids {
            let trimmed = id.trim();
            if !trimmed.is_empty() && !dedup_ids.iter().any(|x| x == trimmed) {
                dedup_ids.push(trimmed.to_owned());
            }
        }

        let cand_norm_hash = self.cipher.norm_hash(&candidate.content);
        let cand_content_hash = self.cipher.content_hash(&candidate.content);

        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_err)?;

        let old_row: Option<(Option<String>, Option<i64>, Option<String>)> = tx
            .query_row(
                "SELECT project_id, valid_until, superseded_by FROM cme_memories WHERE id = ?1",
                params![old_memory_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(db_err)?;

        let Some((old_project_id, _old_valid_until, old_superseded_by)) = old_row else {
            return Ok(EvolutionCommitResult::NotFound);
        };

        if let Some(existing_new_id) = old_superseded_by {
            let existing_target: Option<(Option<String>, String)> = tx
                .query_row(
                    "SELECT norm_hash, source_message_ids FROM cme_memories WHERE id = ?1",
                    params![existing_new_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db_err)?;

            if let Some((existing_norm, existing_raw_ids)) = existing_target {
                let same_content = existing_norm.as_deref() == Some(cand_norm_hash.as_str());
                let existing_ids: Vec<String> =
                    serde_json::from_str(&existing_raw_ids).unwrap_or_default();
                let overlapping_evidence = !dedup_ids.is_empty()
                    && dedup_ids
                        .iter()
                        .any(|id| existing_ids.iter().any(|e| e == id));
                if same_content || overlapping_evidence {
                    return Ok(EvolutionCommitResult::IdempotentNoop);
                }
            }
            return Ok(EvolutionCommitResult::ConcurrentConflict);
        }

        let (nonce, content_enc) = self.seal(candidate.content.as_bytes())?;
        let kind_str = serde_json::to_string(&candidate.kind)
            .unwrap_or_else(|_| "\"fact\"".into())
            .trim_matches('"')
            .to_owned();
        let source_ids_json = serde_json::to_string(&dedup_ids)
            .map_err(|e| MemoryError::Storage(format!("serialize source_message_ids: {e}")))?;
        let project_id = candidate.project_id.or(old_project_id);
        let confidence = candidate.confidence.clamp(0.0, 1.0) as f64;
        let new_valid_until = if candidate.kind == MemoryKind::Task {
            task_ttl_ms.map(|ttl| now_ms + ttl)
        } else {
            None
        };

        tx.execute(
            "INSERT INTO cme_memories (
                id, kind, source_thread_id, source_message_ids, project_id,
                content_enc, content_nonce, content_hash, confidence,
                created_at, updated_at, valid_from, valid_until, superseded_by, norm_hash
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                new_id,
                kind_str,
                candidate.source_thread_id,
                source_ids_json,
                project_id,
                content_enc,
                nonce,
                cand_content_hash,
                confidence,
                now_ms,
                now_ms,
                Some(now_ms),
                new_valid_until,
                Option::<String>::None,
                cand_norm_hash,
            ],
        )
        .map_err(db_err)?;

        let cas_rows = tx
            .execute(
                "UPDATE cme_memories
                 SET valid_until = CASE
                         WHEN valid_until IS NOT NULL AND valid_until < ?1 THEN valid_until
                         ELSE ?1
                     END,
                     superseded_by = ?2,
                     updated_at = ?1
                 WHERE id = ?3 AND superseded_by IS NULL",
                params![now_ms, new_id, old_memory_id],
            )
            .map_err(db_err)?;

        if cas_rows != 1 {
            return Ok(EvolutionCommitResult::ConcurrentConflict);
        }

        let rel_kind = serde_json::to_string(&RelationKind::Supersedes)
            .unwrap_or_else(|_| "\"supersedes\"".into())
            .trim_matches('"')
            .to_owned();
        tx.execute(
            "INSERT OR IGNORE INTO cme_memory_relations (source_id, target_id, kind, confidence)
             VALUES (?1, ?2, ?3, ?4)",
            params![old_memory_id, new_id, rel_kind, confidence],
        )
        .map_err(db_err)?;

        tx.commit().map_err(db_err)?;
        Ok(EvolutionCommitResult::Evolved(new_id))
    }
}

#[async_trait]
impl MemoryStore for CmeSqliteStore {
    async fn load_summary(&self, thread_id: &str) -> Result<Option<SessionSummary>> {
        let conn = self.lock();
        let row = conn
            .query_row(
                "SELECT project_id, payload_enc, payload_nonce, covered_until, updated_at
                 FROM cme_session_summaries WHERE thread_id = ?1",
                params![thread_id],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>("project_id")?,
                        r.get::<_, Vec<u8>>("payload_enc")?,
                        r.get::<_, Vec<u8>>("payload_nonce")?,
                        r.get::<_, Option<String>>("covered_until")?,
                        r.get::<_, i64>("updated_at")?,
                    ))
                },
            )
            .optional()
            .map_err(db_err)?;
        let Some((project_id, enc, nonce, covered_until, updated_at)) = row else {
            return Ok(None);
        };
        let pt = self.unseal(&nonce, &enc)?;
        let payload: SummaryPayload = serde_json::from_slice(&pt)
            .map_err(|e| MemoryError::Crypto(format!("summary decode: {e}")))?;
        Ok(Some(SessionSummary {
            thread_id: thread_id.to_string(),
            summary: payload.summary,
            open_items: payload.open_items,
            decisions: payload.decisions,
            covered_until,
            project_id,
            updated_at,
        }))
    }

    async fn commit_summary(
        &self,
        summary: &SessionSummary,
        expected_cursor: &Option<String>,
    ) -> Result<()> {
        let payload = SummaryPayload {
            summary: summary.summary.clone(),
            open_items: summary.open_items.clone(),
            decisions: summary.decisions.clone(),
        };
        let pt = serde_json::to_vec(&payload)
            .map_err(|e| MemoryError::Crypto(format!("summary encode: {e}")))?;
        let (nonce, enc) = self.seal(&pt)?;

        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;

        let current: Option<Option<String>> = tx
            .query_row(
                "SELECT covered_until FROM cme_session_summaries WHERE thread_id = ?1",
                params![summary.thread_id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;

        // CAS: row absent ↔ expected None; row present ↔ cursor equality.
        let expected = expected_cursor.as_deref();
        let matches = match &current {
            None => expected.is_none(),
            Some(cur) => cur.as_deref() == expected,
        };
        if !matches {
            return Err(MemoryError::CursorConflict {
                thread_id: summary.thread_id.clone(),
                expected: expected_cursor.clone(),
            });
        }

        tx.execute(
            "INSERT INTO cme_session_summaries
             (thread_id, project_id, payload_enc, payload_nonce, covered_until, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(thread_id) DO UPDATE SET
               project_id = excluded.project_id,
               payload_enc = excluded.payload_enc,
               payload_nonce = excluded.payload_nonce,
               covered_until = excluded.covered_until,
               updated_at = excluded.updated_at",
            params![
                summary.thread_id,
                summary.project_id,
                enc,
                nonce,
                summary.covered_until,
                summary.updated_at,
            ],
        )
        .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(())
    }

    async fn upsert_memory(&self, memory: &Memory) -> Result<MemoryId> {
        if memory.id.is_empty() {
            return Err(MemoryError::Invalid("memory id is empty".into()));
        }
        if memory.content.trim().is_empty() {
            return Err(MemoryError::Invalid("memory content is empty".into()));
        }
        let mut conn = self.lock();
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(db_err)?;
        Self::insert_memory_tx(&tx, &self.cipher, memory)?;
        tx.commit().map_err(db_err)?;
        Ok(memory.id.clone())
    }

    async fn find_by_content(
        &self,
        content: &str,
        project_id: Option<&str>,
    ) -> Result<Vec<Memory>> {
        if content.trim().is_empty() {
            return Ok(Vec::new());
        }
        // Keyed-hash index lookup: content_hash for exact match,
        // norm_hash for case/whitespace-collapsed match. Both columns are
        // indexed; unlike search_text this never decrypt-scans the table.
        // Scope clause mirrors search_text: Some(p) → global + p, None → global.
        // Superseded rows are returned on purpose — callers filter.
        //
        // Two single-column probes instead of one `content_hash = ? OR
        // norm_hash = ?` query: without ANALYZE stats the planner picked
        // idx_cme_memories_project for `project_id IS NULL` and scanned 50k
        // rows (the 100k baseline showed 22ms/lookup); each equality probe
        // deterministically uses its own hash index. Duplicates (a row that
        // matches both hashes — the exact-match case) are merged by id.
        let (scope_clause, scope_param) = match project_id {
            Some(p) => (
                " AND (project_id IS NULL OR project_id = ?2)".to_string(),
                Some(p.to_string()),
            ),
            None => (" AND project_id IS NULL".to_string(), None),
        };
        let sql = |col: &str| format!("SELECT * FROM cme_memories WHERE {col} = ?1{scope_clause}");
        let content_hash = self.cipher.content_hash(content);
        let norm_hash = self.cipher.norm_hash(content);
        let conn = self.lock();
        let mut out: Vec<Memory> = Vec::new();
        for (col, hash) in [("content_hash", &content_hash), ("norm_hash", &norm_hash)] {
            let mut stmt = conn.prepare(&sql(col)).map_err(db_err)?;
            let mut rows = match &scope_param {
                Some(p) => stmt.query(params![hash, p]).map_err(db_err)?,
                None => stmt.query(params![hash]).map_err(db_err)?,
            };
            while let Some(row) = rows.next().map_err(db_err)? {
                let m = self.row_to_memory(row)?;
                if col == "norm_hash" && out.iter().any(|x| x.id == m.id) {
                    continue; // already found via content_hash (exact match)
                }
                out.push(m);
            }
        }
        Ok(out)
    }

    async fn add_relation(&self, relation: &MemoryRelation) -> Result<()> {
        let conn = self.lock();
        let known = |id: &str| -> Result<bool> {
            conn.query_row(
                "SELECT 1 FROM cme_memories WHERE id = ?1",
                params![id],
                |_| Ok(()),
            )
            .optional()
            .map(|o| o.is_some())
            .map_err(db_err)
        };
        if !known(&relation.source_id)? || !known(&relation.target_id)? {
            return Err(MemoryError::Invalid(format!(
                "relation references unknown memory: {} -> {}",
                relation.source_id, relation.target_id
            )));
        }
        conn.execute(
            "INSERT OR IGNORE INTO cme_memory_relations (source_id, target_id, kind, confidence)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                relation.source_id,
                relation.target_id,
                serde_json::to_string(&relation.kind)
                    .unwrap_or_default()
                    .trim_matches('"'),
                relation.confidence,
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    async fn search_text(
        &self,
        query: &str,
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Memory>> {
        if query.trim().is_empty() {
            return Ok(Vec::new());
        }
        // Simplified path: structured filter shrinks the set,
        // decrypt, in-memory token match. No FTS5 over ciphertext.
        // Scope clause: Some(p) → global + p; None → global only.
        let (scope_clause, scope_param) = match project_id {
            Some(p) => (
                " AND (project_id IS NULL OR project_id = ?1)",
                Some(p.to_string()),
            ),
            None => (" AND project_id IS NULL", None),
        };
        let sql = format!(
            "SELECT * FROM cme_memories WHERE superseded_by IS NULL{scope_clause}
             ORDER BY updated_at DESC"
        );
        let conn = self.lock();
        let mut stmt = conn.prepare(&sql).map_err(db_err)?;
        let mut rows = match scope_param {
            Some(p) => stmt.query(params![p]).map_err(db_err)?,
            None => stmt.query([]).map_err(db_err)?,
        };
        let mut hits: Vec<Memory> = Vec::new();
        while let Some(row) = rows.next().map_err(db_err)? {
            let m = self.row_to_memory(row)?;
            if token_overlap(query, &m.content) {
                hits.push(m);
                if hits.len() >= limit * 8 {
                    break; // bound decryption work on large corpora
                }
            }
        }
        hits.sort_by(|a, b| b.confidence.total_cmp(&a.confidence));
        hits.truncate(limit);
        Ok(hits)
    }

    async fn load_related(
        &self,
        ids: &[MemoryId],
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Memory>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let (scope_clause, scope_param) = match project_id {
            Some(p) => (
                " AND (m.project_id IS NULL OR m.project_id = ?2)",
                Some(p.to_string()),
            ),
            None => (" AND m.project_id IS NULL", None),
        };
        let sql = format!(
            "SELECT m.* FROM cme_memory_relations r
             JOIN cme_memories m
               ON m.id = CASE WHEN r.source_id = ?1 THEN r.target_id
                              WHEN r.target_id = ?1 THEN r.source_id END
             WHERE m.superseded_by IS NULL{scope_clause}"
        );
        let conn = self.lock();
        let mut related: Vec<Memory> = Vec::new();
        for id in ids {
            let mut stmt = conn.prepare(&sql).map_err(db_err)?;
            let mut rows = match &scope_param {
                Some(p) => stmt.query(params![id, p]).map_err(db_err)?,
                None => stmt.query(params![id]).map_err(db_err)?,
            };
            while let Some(row) = rows.next().map_err(db_err)? {
                let m = self.row_to_memory(row)?;
                if !ids.contains(&m.id) && !related.iter().any(|x| x.id == m.id) {
                    related.push(m);
                }
                if related.len() >= limit {
                    return Ok(related);
                }
            }
        }
        Ok(related)
    }

    async fn load_memories(&self, ids: &[MemoryId]) -> Result<Vec<Memory>> {
        let conn = self.lock();
        let mut out = Vec::new();
        for id in ids {
            let mut stmt = conn
                .prepare("SELECT * FROM cme_memories WHERE id = ?1")
                .map_err(db_err)?;
            let mut rows = stmt.query(params![id]).map_err(db_err)?;
            if let Some(row) = rows.next().map_err(db_err)? {
                out.push(self.row_to_memory(row)?);
            }
        }
        Ok(out)
    }

    async fn forget_memory(&self, id: &MemoryId) -> Result<bool> {
        let conn = self.lock();
        let tx = conn.unchecked_transaction().map_err(db_err)?;
        // A version chain may point at the victim (superseded_by has no
        // ON DELETE action); clear those references first so the FK holds.
        tx.execute(
            "UPDATE cme_memories SET superseded_by = NULL WHERE superseded_by = ?1",
            params![id],
        )
        .map_err(db_err)?;
        // Relations reference the victim in both directions (CASCADE would
        // cover them, but explicit deletion keeps the intent obvious).
        tx.execute(
            "DELETE FROM cme_memory_relations WHERE source_id = ?1 OR target_id = ?1",
            params![id],
        )
        .map_err(db_err)?;
        let deleted = tx
            .execute("DELETE FROM cme_memories WHERE id = ?1", params![id])
            .map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(deleted > 0)
    }

    async fn set_alias(&self, alias: &str, canonical: &str) -> Result<()> {
        if alias.trim().is_empty() || canonical.trim().is_empty() {
            return Err(MemoryError::Invalid("alias must be non-empty".into()));
        }
        self.lock()
            .execute(
                "INSERT OR IGNORE INTO cme_memory_aliases (alias, canonical) VALUES (?1, ?2)",
                params![alias, canonical],
            )
            .map_err(db_err)?;
        Ok(())
    }

    async fn list_aliases(&self) -> Result<Vec<(String, String)>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT alias, canonical FROM cme_memory_aliases ORDER BY alias")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(db_err)?);
        }
        Ok(out)
    }
}

// RelationKind is used by callers via the model; re-exported here for the
// kind-encoding helper's test.
#[cfg(test)]
mod tests {
    use super::super::model::{MemoryKind, RelationKind, SessionSummary};
    use super::*;

    const KEY: &[u8; 32] = &[11u8; 32];

    fn memory(id: &str, content: &str) -> Memory {
        Memory {
            id: id.into(),
            content: content.into(),
            kind: MemoryKind::Experience,
            source_thread_id: "t1".into(),
            source_message_ids: vec!["m1".into()],
            project_id: None,
            confidence: 0.8,
            created_at: 1,
            updated_at: 1,
            valid_from: None,
            valid_until: None,
            superseded_by: None,
        }
    }

    #[tokio::test]
    async fn roundtrip_and_encryption_at_rest() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cme.db");
        {
            let store = CmeSqliteStore::open(&db, KEY).unwrap();
            store
                .upsert_memory(&memory("a", "GUI PATH differs from terminal"))
                .await
                .unwrap();
            let s = SessionSummary {
                thread_id: "t1".into(),
                project_id: None,
                summary: "decided incremental compression".into(),
                open_items: vec!["db schema".into()],
                decisions: vec!["决定：先做增量压缩".into()],
                covered_until: Some("m5".into()),
                updated_at: 1,
            };
            store.commit_summary(&s, &None).await.unwrap();
        }
        // At rest: no plaintext bodies on disk.
        let raw = std::fs::read(&db).unwrap();
        let raw_str = String::from_utf8_lossy(&raw);
        assert!(!raw_str.contains("GUI PATH"));
        assert!(!raw_str.contains("增量压缩"));

        let store = CmeSqliteStore::open(&db, KEY).unwrap();
        let hits = store.search_text("gui path", None, 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].content, "GUI PATH differs from terminal");

        let s = store.load_summary("t1").await.unwrap().unwrap();
        assert_eq!(s.summary, "decided incremental compression");
        assert_eq!(s.open_items, vec!["db schema".to_string()]);
        assert_eq!(s.covered_until.as_deref(), Some("m5"));
    }

    #[tokio::test]
    async fn wrong_key_fails_loudly_never_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cme.db");
        let store = CmeSqliteStore::open(&db, KEY).unwrap();
        store
            .upsert_memory(&memory("a", "secret preference"))
            .await
            .unwrap();
        drop(store);

        let reopened = CmeSqliteStore::open(&db, &[12u8; 32]).unwrap();
        let err = reopened.search_text("secret", None, 10).await.unwrap_err();
        assert!(matches!(err, MemoryError::Crypto(_)));
    }

    /// Regression: a DB created before the norm_hash migration has a
    /// cme_memories table without that column. SCHEMA's CREATE TABLE IF
    /// NOT EXISTS is a no-op for it, so creating the norm_hash index
    /// inside SCHEMA failed with "no such column" — the host then
    /// silently disabled memory on startup. The index must be created
    /// only after the ALTER migration, and open must succeed on such
    /// DBs (the exact on-disk state that broke the desktop app).
    #[tokio::test]
    async fn open_migrates_db_without_norm_hash_column() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("pre-migration.db");

        // Pre-migration schema: same table shape as before norm_hash was
        // introduced.
        {
            let conn = Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE cme_memories (
                     id                  TEXT PRIMARY KEY,
                     kind                TEXT NOT NULL,
                     source_thread_id    TEXT NOT NULL,
                     source_message_ids  TEXT NOT NULL DEFAULT '[]',
                     project_id          TEXT,
                     content_enc         BLOB NOT NULL,
                     content_nonce       BLOB NOT NULL,
                     content_hash        TEXT NOT NULL,
                     confidence          REAL NOT NULL,
                     created_at          INTEGER NOT NULL,
                     updated_at          INTEGER NOT NULL,
                     valid_from          INTEGER,
                     valid_until         INTEGER,
                     superseded_by       TEXT REFERENCES cme_memories(id)
                 );",
            )
            .unwrap();
        }

        // open must not fail, and must leave the column + index in place.
        {
            let store = CmeSqliteStore::open(&db, KEY).unwrap();
            let migrated: i64 = {
                let conn = store.lock();
                conn.query_row(
                    "SELECT COUNT(*) FROM pragma_table_info('cme_memories')
                      WHERE name = 'norm_hash'
                      AND (SELECT COUNT(*) FROM sqlite_master
                           WHERE type = 'index'
                             AND name = 'idx_cme_memories_norm_hash') = 1",
                    [],
                    |r| r.get(0),
                )
                .unwrap()
            };
            assert_eq!(migrated, 1);
            // Existing row is untouched and the store is fully usable.
            let inserted = store
                .upsert_memory(&memory("new", "fresh memory after migration"))
                .await
                .unwrap();
            assert_eq!(inserted, "new");
            let hits = store.search_text("fresh memory", None, 10).await.unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].id, "new");
        }

        // Reopening a migrated DB is idempotent (no second ALTER, no error).
        let reopened = CmeSqliteStore::open(&db, KEY).unwrap();
        let hits = reopened
            .search_text("fresh memory", None, 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
    }

    /// Host restart: project-scoped memory and its scope isolation survive a
    /// reopen (the "close app and reopen" acceptance scenario).
    #[tokio::test]
    async fn restart_preserves_memories_and_project_isolation() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("cme.db");
        {
            let store = CmeSqliteStore::open(&db, KEY).unwrap();
            let mut global = memory("g1", "user prefers concise answers");
            global.project_id = None;
            store.upsert_memory(&global).await.unwrap();
            let mut astra = memory("p1", "astra uses tauri v2 on desktop");
            astra.project_id = Some("astra".into());
            store.upsert_memory(&astra).await.unwrap();
            let mut campus = memory("p2", "campus ai uses rust gateway");
            campus.project_id = Some("campus".into());
            store.upsert_memory(&campus).await.unwrap();
        }

        let store = CmeSqliteStore::open(&db, KEY).unwrap();
        // Global + bound project are visible after restart...
        let hits = store.search_text("tauri", Some("astra"), 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "p1");
        let hits = store
            .search_text("concise", Some("astra"), 10)
            .await
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "g1");
        // ...the other project's memory is not...
        let hits = store
            .search_text("gateway", Some("astra"), 10)
            .await
            .unwrap();
        assert!(hits.is_empty());
        // ...and an unscoped query still stays global-only.
        let hits = store.search_text("tauri", None, 10).await.unwrap();
        assert!(hits.is_empty());
    }

    #[tokio::test]
    async fn commit_summary_is_cas_and_never_partial() {
        let store = CmeSqliteStore::open(":memory:", KEY).unwrap();
        let s1 = SessionSummary {
            thread_id: "t1".into(),
            project_id: None,
            summary: "first".into(),
            open_items: vec![],
            decisions: vec![],
            covered_until: Some("m10".into()),
            updated_at: 1,
        };
        store.commit_summary(&s1, &None).await.unwrap();

        let stale = SessionSummary {
            covered_until: Some("m05".into()),
            ..s1.clone()
        };
        let err = store.commit_summary(&stale, &None).await.unwrap_err();
        assert!(matches!(err, MemoryError::CursorConflict { .. }));
        // No partial write: summary text unchanged after conflict.
        let current = store.load_summary("t1").await.unwrap().unwrap();
        assert_eq!(current.summary, "first");
        assert_eq!(current.covered_until.as_deref(), Some("m10"));

        let fresh = SessionSummary {
            summary: "second".into(),
            covered_until: Some("m20".into()),
            ..s1
        };
        store
            .commit_summary(&fresh, &Some("m10".into()))
            .await
            .unwrap();
        assert_eq!(
            store.load_summary("t1").await.unwrap().unwrap().summary,
            "second"
        );
    }

    #[tokio::test]
    async fn relations_one_hop_and_validity() {
        let store = CmeSqliteStore::open(":memory:", KEY).unwrap();
        for (id, content) in [
            ("a", "PATH problem"),
            ("b", "launchctl fix"),
            ("c", "other"),
        ] {
            store.upsert_memory(&memory(id, content)).await.unwrap();
        }
        store
            .add_relation(&MemoryRelation {
                source_id: "a".into(),
                target_id: "b".into(),
                kind: RelationKind::SolvedBy,
                confidence: 0.9,
            })
            .await
            .unwrap();
        let related = store.load_related(&["a".into()], None, 10).await.unwrap();
        assert_eq!(related.len(), 1);
        assert_eq!(related[0].id, "b");

        // Relation to unknown memory rejected.
        let err = store
            .add_relation(&MemoryRelation {
                source_id: "a".into(),
                target_id: "ghost".into(),
                kind: RelationKind::RelatedTo,
                confidence: 0.5,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, MemoryError::Invalid(_)));

        // Superseded memory: excluded from search, kept for history.
        let mut old = memory("old", "old tool path");
        old.superseded_by = Some("a".into());
        store.upsert_memory(&old).await.unwrap();
        assert!(store
            .search_text("tool", None, 10) // unique token, only in the superseded row
            .await
            .unwrap()
            .is_empty());
        let history = store.load_memories(&["old".into()]).await.unwrap();
        assert_eq!(history[0].superseded_by.as_deref(), Some("a"));
    }

    ///  acceptance: 100k-memory performance baseline. Ignored by
    /// default — run explicitly with `cargo test --features sqlite --lib
    /// cme::store_sqlite::tests::baseline_100k -- --ignored --nocapture`.
    /// Outputs p95 latencies that feed the W4 (HMAC token index) decision:
    /// if search_text miss p95 is acceptable at 100k, W4 stays deferred.
    #[tokio::test]
    #[ignore]
    async fn baseline_100k() {
        use std::time::Instant;

        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("bench.db");
        let store = CmeSqliteStore::open(&db, KEY).unwrap();

        const N: usize = 100_000;
        const ENTITIES: &[&str] = &[
            "pandoc",
            "redis",
            "launchctl",
            "tauri",
            "sqlite",
            "postgres",
            "nginx",
            "kafka",
            "docker",
            "ffmpeg",
            "openssl",
            "grpc",
        ];
        let content = |i: usize| {
            format!(
                "经验 {}：{} 部署在模块 mod-{}，验证路径 /opt/bin/{}-{}，失效时重新探测",
                i,
                ENTITIES[i % ENTITIES.len()],
                i,
                ENTITIES[i % ENTITIES.len()],
                i
            )
        };
        let kinds = [
            MemoryKind::Fact,
            MemoryKind::Preference,
            MemoryKind::Decision,
            MemoryKind::Experience,
            MemoryKind::Task,
        ];

        let seed_start = Instant::now();
        for i in 0..N {
            let mut m = memory(&format!("mem-{i}"), &content(i));
            m.kind = kinds[i % kinds.len()];
            // 50% global, 25% proj-a, 25% proj-b.
            m.project_id = match i % 4 {
                0 => None,
                1 | 2 => Some("proj-a".into()),
                _ => Some("proj-b".into()),
            };
            store.upsert_memory(&m).await.unwrap();
        }
        eprintln!("seed {} memories in {:?}", N, seed_start.elapsed());

        // Diagnostic: verify the hash probes use their own indexes, not a
        // table/project scan (W4 decision depends on honest numbers).
        {
            let plan: String = {
                let conn = store.lock();
                let mut stmt = conn
                    .prepare(
                        "EXPLAIN QUERY PLAN SELECT * FROM cme_memories
                          WHERE norm_hash = ?1 AND project_id IS NULL",
                    )
                    .unwrap();
                let rows = stmt
                    .query_map(rusqlite::params!["x"], |r| r.get::<_, String>(3))
                    .unwrap();
                rows.map(|r| r.unwrap()).collect::<Vec<_>>().join("\n")
            };
            eprintln!("norm_hash probe plan:\n{plan}");
        }

        let p95 = |mut samples: Vec<u128>| {
            samples.sort_unstable();
            samples[samples.len() * 95 / 100]
        };

        // search_text hit (common token, early-exits at limit*8 decodes).
        let mut hit_times = Vec::new();
        for _ in 0..30 {
            let t = Instant::now();
            let hits = store.search_text("pandoc", None, 10).await.unwrap();
            hit_times.push(t.elapsed().as_micros());
            assert!(!hits.is_empty());
        }
        eprintln!(
            "search_text hit  p95 = {} ms",
            p95(hit_times) as f64 / 1000.0
        );

        // search_text miss (unique token → full decrypt scan; THE W4 number).
        let mut miss_times = Vec::new();
        for i in 0..30 {
            let t = Instant::now();
            let hits = store
                .search_text(&format!("zzz-not-present-{i}"), None, 10)
                .await
                .unwrap();
            miss_times.push(t.elapsed().as_micros());
            assert!(hits.is_empty());
        }
        eprintln!(
            "search_text miss p95 = {} ms",
            p95(miss_times) as f64 / 1000.0
        );

        // find_by_content (keyed-hash index; the M1 dedup path). i*4 keeps
        // the seeded row global (i%4==0), matching the unscoped probe.
        let mut idx_times = Vec::new();
        for i in 0..30 {
            let t = Instant::now();
            let hits = store.find_by_content(&content(i * 4), None).await.unwrap();
            idx_times.push(t.elapsed().as_micros());
            assert_eq!(hits.len(), 1);
        }
        eprintln!(
            "find_by_content  p95 = {} ms",
            p95(idx_times) as f64 / 1000.0
        );

        // Consolidate 1000 duplicate writes: must reinforce via the index,
        // never fork duplicates.
        let gen = crate::cme::model::IdGen::default();
        let candidates: Vec<_> = (0..1000)
            .map(|i| {
                // i*4 keeps the seeded row global (i%4==0) and the seeded
                // kind is kinds[(i*4)%5] == kinds[i%5] — candidate matches
                // both, so every write must reinforce, never fork.
                crate::cme::model::MemoryCandidate {
                    content: content(i * 4),
                    kind: kinds[i % kinds.len()],
                    source_thread_id: "t-bench".into(),
                    source_message_ids: vec!["m-bench".into()],
                    project_id: None,
                    confidence: 0.8,
                    relations: Vec::new(),
                    supersedes_entity: None,
                }
            })
            .collect();
        let dup_start = Instant::now();
        let report = crate::cme::consolidate::consolidate(&store, &candidates, &gen, 9_999_999)
            .await
            .unwrap();
        eprintln!(
            "consolidate 1000 duplicates in {:?} (created {}, reinforced {})",
            dup_start.elapsed(),
            report.created,
            report.reinforced
        );
        assert_eq!(report.created, 0);
        assert_eq!(report.reinforced, 1000);
    }
}
