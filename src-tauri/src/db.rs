use chrono::Utc;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;
use thiserror::Error;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum DbError {
    #[error("Error SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("Error de bloqueo interno en base de datos")]
    Lock,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub id: String,
    pub pair_id: String,
    pub pair_name: String,
    /// uploaded | downloaded | deleted | renamed | conflict | error | info | restored
    pub action: String,
    pub file_path: String,
    pub size_bytes: i64,
    pub status: String,
    pub message: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConflictRecord {
    pub id: String,
    pub pair_id: String,
    pub pair_name: String,
    pub original_rel_path: String,
    pub conflict_rel_path: String,
    pub local_path: String,
    pub conflict_path: String,
    pub detected_at: String,
    pub resolved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrashItem {
    pub id: String,
    pub pair_id: String,
    pub pair_name: String,
    pub original_local_path: String,
    pub backup_path: String,
    pub size_bytes: i64,
    pub moved_at: String,
    pub restored: bool,
}

pub struct HistoryDb {
    conn: Mutex<Connection>,
}

impl HistoryDb {
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.pragma_update(None, "cache_size", -2000)?;
        conn.pragma_update(None, "journal_size_limit", 4_194_304)?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS activity_log (
                id TEXT PRIMARY KEY,
                pair_id TEXT NOT NULL,
                pair_name TEXT NOT NULL,
                action TEXT NOT NULL,
                file_path TEXT NOT NULL,
                size_bytes INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL DEFAULT 'ok',
                message TEXT,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_activity_created ON activity_log(created_at DESC);
            CREATE INDEX IF NOT EXISTS idx_activity_pair ON activity_log(pair_id);
            CREATE INDEX IF NOT EXISTS idx_activity_action_created ON activity_log(action, created_at DESC);

            CREATE TABLE IF NOT EXISTS conflicts (
                id TEXT PRIMARY KEY,
                pair_id TEXT NOT NULL,
                pair_name TEXT NOT NULL,
                original_rel_path TEXT NOT NULL,
                conflict_rel_path TEXT NOT NULL,
                local_path TEXT NOT NULL,
                conflict_path TEXT NOT NULL,
                detected_at TEXT NOT NULL,
                resolved INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_conflicts_resolved ON conflicts(resolved, pair_id, conflict_path);

            CREATE TABLE IF NOT EXISTS trash_items (
                id TEXT PRIMARY KEY,
                pair_id TEXT NOT NULL,
                pair_name TEXT NOT NULL,
                original_local_path TEXT NOT NULL,
                backup_path TEXT NOT NULL,
                size_bytes INTEGER NOT NULL DEFAULT 0,
                moved_at TEXT NOT NULL,
                restored INTEGER NOT NULL DEFAULT 0
            );
            CREATE INDEX IF NOT EXISTS idx_trash_moved ON trash_items(moved_at DESC);
            ",
        )?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn record_activity(
        &self,
        pair_id: &str,
        pair_name: &str,
        action: &str,
        file_path: &str,
        size_bytes: i64,
        status: &str,
        message: Option<&str>,
    ) -> Result<ActivityEntry, DbError> {
        let entry = ActivityEntry {
            id: Uuid::new_v4().to_string(),
            pair_id: pair_id.to_string(),
            pair_name: pair_name.to_string(),
            action: action.to_string(),
            file_path: file_path.to_string(),
            size_bytes,
            status: status.to_string(),
            message: message.map(|s| s.to_string()),
            created_at: Utc::now().to_rfc3339(),
        };
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute(
            "INSERT INTO activity_log (id, pair_id, pair_name, action, file_path, size_bytes, status, message, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                entry.id,
                entry.pair_id,
                entry.pair_name,
                entry.action,
                entry.file_path,
                entry.size_bytes,
                entry.status,
                entry.message,
                entry.created_at
            ],
        )?;
        Ok(entry)
    }

    /// Inserta un lote de eventos de actividad en una única transacción SQLite
    /// (evita 1 `fdatasync` por archivo en sincronizaciones masivas).
    pub fn record_activities_batch(&self, entries: &[ActivityEntry]) -> Result<(), DbError> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO activity_log (id, pair_id, pair_name, action, file_path, size_bytes, status, message, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for entry in entries {
                stmt.execute(params![
                    entry.id,
                    entry.pair_id,
                    entry.pair_name,
                    entry.action,
                    entry.file_path,
                    entry.size_bytes,
                    entry.status,
                    entry.message,
                    entry.created_at
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_activity(
        &self,
        limit: usize,
        action_filter: Option<&str>,
        query: Option<&str>,
    ) -> Result<Vec<ActivityEntry>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut sql = String::from(
            "SELECT id, pair_id, pair_name, action, file_path, size_bytes, status, message, created_at
             FROM activity_log WHERE 1=1",
        );
        let mut bind_vals: Vec<String> = Vec::new();
        if let Some(act) = action_filter {
            if !act.is_empty() && act != "all" {
                sql.push_str(" AND action = ?");
                bind_vals.push(act.to_string());
            }
        }
        if let Some(q) = query {
            if !q.trim().is_empty() {
                sql.push_str(" AND (file_path LIKE ? OR pair_name LIKE ? OR COALESCE(message, '') LIKE ?)");
                let pattern = format!("%{}%", q.trim());
                bind_vals.push(pattern.clone());
                bind_vals.push(pattern.clone());
                bind_vals.push(pattern);
            }
        }
        sql.push_str(&format!(" ORDER BY created_at DESC LIMIT {}", limit.min(500)));

        let mut stmt = conn.prepare(&sql)?;
        let params_refs: Vec<&dyn rusqlite::ToSql> =
            bind_vals.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
        let rows = stmt.query_map(params_refs.as_slice(), |row| {
            Ok(ActivityEntry {
                id: row.get(0)?,
                pair_id: row.get(1)?,
                pair_name: row.get(2)?,
                action: row.get(3)?,
                file_path: row.get(4)?,
                size_bytes: row.get(5)?,
                status: row.get(6)?,
                message: row.get(7)?,
                created_at: row.get(8)?,
            })
        })?;

        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Registra un conflicto y devuelve `(record, inserted)` donde `inserted == true`
    /// solo cuando es un conflicto genuinamente nuevo (evita spam de notificaciones repetidas).
    pub fn record_conflict(
        &self,
        pair_id: &str,
        pair_name: &str,
        original_rel_path: &str,
        conflict_rel_path: &str,
        local_path: &str,
        conflict_path: &str,
    ) -> Result<(ConflictRecord, bool), DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        // Evitar duplicados sin resolver para el mismo archivo conflictivo
        let existing: Option<(String, String)> = conn
            .query_row(
                "SELECT id, detected_at FROM conflicts WHERE pair_id = ?1 AND conflict_path = ?2 AND resolved = 0 LIMIT 1",
                params![pair_id, conflict_path],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();

        if let Some((id, detected_at)) = existing {
            return Ok((
                ConflictRecord {
                    id,
                    pair_id: pair_id.to_string(),
                    pair_name: pair_name.to_string(),
                    original_rel_path: original_rel_path.to_string(),
                    conflict_rel_path: conflict_rel_path.to_string(),
                    local_path: local_path.to_string(),
                    conflict_path: conflict_path.to_string(),
                    detected_at,
                    resolved: false,
                },
                false,
            ));
        }

        let rec = ConflictRecord {
            id: Uuid::new_v4().to_string(),
            pair_id: pair_id.to_string(),
            pair_name: pair_name.to_string(),
            original_rel_path: original_rel_path.to_string(),
            conflict_rel_path: conflict_rel_path.to_string(),
            local_path: local_path.to_string(),
            conflict_path: conflict_path.to_string(),
            detected_at: Utc::now().to_rfc3339(),
            resolved: false,
        };
        conn.execute(
            "INSERT INTO conflicts (id, pair_id, pair_name, original_rel_path, conflict_rel_path, local_path, conflict_path, detected_at, resolved)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0)",
            params![
                rec.id,
                rec.pair_id,
                rec.pair_name,
                rec.original_rel_path,
                rec.conflict_rel_path,
                rec.local_path,
                rec.conflict_path,
                rec.detected_at
            ],
        )?;
        Ok((rec, true))
    }

    pub fn list_unresolved_conflicts(&self) -> Result<Vec<ConflictRecord>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT id, pair_id, pair_name, original_rel_path, conflict_rel_path, local_path, conflict_path, detected_at, resolved
             FROM conflicts WHERE resolved = 0 ORDER BY detected_at DESC",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ConflictRecord {
                id: row.get(0)?,
                pair_id: row.get(1)?,
                pair_name: row.get(2)?,
                original_rel_path: row.get(3)?,
                conflict_rel_path: row.get(4)?,
                local_path: row.get(5)?,
                conflict_path: row.get(6)?,
                detected_at: row.get(7)?,
                resolved: row.get::<_, i32>(8)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_conflict(&self, id: &str) -> Result<Option<ConflictRecord>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let res = conn.query_row(
            "SELECT id, pair_id, pair_name, original_rel_path, conflict_rel_path, local_path, conflict_path, detected_at, resolved
             FROM conflicts WHERE id = ?1",
            params![id],
            |row| {
                Ok(ConflictRecord {
                    id: row.get(0)?,
                    pair_id: row.get(1)?,
                    pair_name: row.get(2)?,
                    original_rel_path: row.get(3)?,
                    conflict_rel_path: row.get(4)?,
                    local_path: row.get(5)?,
                    conflict_path: row.get(6)?,
                    detected_at: row.get(7)?,
                    resolved: row.get::<_, i32>(8)? != 0,
                })
            },
        );
        match res {
            Ok(r) => Ok(Some(r)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(DbError::Sqlite(e)),
        }
    }

    pub fn mark_conflict_resolved(&self, id: &str) -> Result<(), DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute("UPDATE conflicts SET resolved = 1 WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn resolve_conflicts_for_pair(&self, pair_id: &str) -> Result<usize, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let updated = conn.execute(
            "UPDATE conflicts SET resolved = 1 WHERE pair_id = ?1 AND resolved = 0",
            params![pair_id],
        )?;
        Ok(updated)
    }

    pub fn count_unresolved_conflicts(&self) -> Result<usize, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM conflicts WHERE resolved = 0",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    /// Inserta un lote de elementos de Papelera de Recuperación en una única transacción SQLite.
    pub fn record_trash_items_batch(&self, items: &[TrashItem]) -> Result<usize, DbError> {
        if items.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO trash_items (id, pair_id, pair_name, original_local_path, backup_path, size_bytes, moved_at, restored)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
            )?;
            for item in items {
                stmt.execute(params![
                    item.id,
                    item.pair_id,
                    item.pair_name,
                    item.original_local_path,
                    item.backup_path,
                    item.size_bytes,
                    item.moved_at
                ])?;
            }
        }
        tx.commit()?;
        Ok(items.len())
    }

    pub fn record_trash_item(
        &self,
        pair_id: &str,
        pair_name: &str,
        original_local_path: &str,
        backup_path: &str,
        size_bytes: i64,
    ) -> Result<TrashItem, DbError> {
        let item = TrashItem {
            id: Uuid::new_v4().to_string(),
            pair_id: pair_id.to_string(),
            pair_name: pair_name.to_string(),
            original_local_path: original_local_path.to_string(),
            backup_path: backup_path.to_string(),
            size_bytes,
            moved_at: Utc::now().to_rfc3339(),
            restored: false,
        };
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute(
            "INSERT INTO trash_items (id, pair_id, pair_name, original_local_path, backup_path, size_bytes, moved_at, restored)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
            params![
                item.id,
                item.pair_id,
                item.pair_name,
                item.original_local_path,
                item.backup_path,
                item.size_bytes,
                item.moved_at
            ],
        )?;
        Ok(item)
    }

    pub fn list_trash_items(&self, limit: usize) -> Result<Vec<TrashItem>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(&format!(
            "SELECT id, pair_id, pair_name, original_local_path, backup_path, size_bytes, moved_at, restored
             FROM trash_items WHERE restored = 0 ORDER BY moved_at DESC LIMIT {}",
            limit.min(300)
        ))?;
        let rows = stmt.query_map([], |row| {
            Ok(TrashItem {
                id: row.get(0)?,
                pair_id: row.get(1)?,
                pair_name: row.get(2)?,
                original_local_path: row.get(3)?,
                backup_path: row.get(4)?,
                size_bytes: row.get(5)?,
                moved_at: row.get(6)?,
                restored: row.get::<_, i32>(7)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_trash_item(&self, id: &str) -> Result<Option<TrashItem>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let res = conn.query_row(
            "SELECT id, pair_id, pair_name, original_local_path, backup_path, size_bytes, moved_at, restored
             FROM trash_items WHERE id = ?1",
            params![id],
            |row| {
                Ok(TrashItem {
                    id: row.get(0)?,
                    pair_id: row.get(1)?,
                    pair_name: row.get(2)?,
                    original_local_path: row.get(3)?,
                    backup_path: row.get(4)?,
                    size_bytes: row.get(5)?,
                    moved_at: row.get(6)?,
                    restored: row.get::<_, i32>(7)? != 0,
                })
            },
        );
        match res {
            Ok(r) => Ok(Some(r)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(DbError::Sqlite(e)),
        }
    }

    pub fn mark_trash_restored(&self, id: &str) -> Result<(), DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute("UPDATE trash_items SET restored = 1 WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn delete_trash_record(&self, id: &str) -> Result<(), DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        conn.execute("DELETE FROM trash_items WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn list_expired_trash_items(&self, cutoff_iso: &str) -> Result<Vec<TrashItem>, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let mut stmt = conn.prepare(
            "SELECT id, pair_id, pair_name, original_local_path, backup_path, size_bytes, moved_at, restored
             FROM trash_items WHERE moved_at < ?1 ORDER BY moved_at ASC LIMIT 500",
        )?;
        let rows = stmt.query_map(params![cutoff_iso], |row| {
            Ok(TrashItem {
                id: row.get(0)?,
                pair_id: row.get(1)?,
                pair_name: row.get(2)?,
                original_local_path: row.get(3)?,
                backup_path: row.get(4)?,
                size_bytes: row.get(5)?,
                moved_at: row.get(6)?,
                restored: row.get::<_, i32>(7)? != 0,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    /// Mantiene a lo sumo `keep_latest` filas más recientes en `activity_log`
    /// aprovechando el índice `idx_activity_created`.
    pub fn prune_activity_log(&self, keep_latest: usize) -> Result<usize, DbError> {
        let conn = self.conn.lock().map_err(|_| DbError::Lock)?;
        let cutoff: Option<String> = conn
            .query_row(
                "SELECT created_at FROM activity_log ORDER BY created_at DESC LIMIT 1 OFFSET ?1",
                params![keep_latest as i64],
                |row| row.get(0),
            )
            .ok();
        let Some(cutoff_ts) = cutoff else {
            return Ok(0);
        };
        let deleted = conn.execute(
            "DELETE FROM activity_log WHERE created_at <= ?1",
            params![cutoff_ts],
        )?;
        Ok(deleted)
    }

    /// Trunca el archivo WAL y optimiza estadísticas de índices tras mantenimiento periódico.
    pub fn maintenance_checkpoint(&self) {
        if let Ok(conn) = self.conn.lock() {
            let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn activity_conflicts_and_trash_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let db = HistoryDb::open(&tmp.path().join("history.db")).unwrap();

        db.record_activity("p1", "Docs", "uploaded", "a.txt", 123, "ok", None)
            .unwrap();
        let items = db.list_activity(10, Some("uploaded"), Some("a.txt")).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].size_bytes, 123);

        let (c, inserted1) = db
            .record_conflict("p1", "Docs", "a.txt", "a.conflict-2026.txt", "/tmp/a.txt", "/tmp/a.conflict-2026.txt")
            .unwrap();
        assert!(inserted1);
        let (_, inserted2) = db
            .record_conflict("p1", "Docs", "a.txt", "a.conflict-2026.txt", "/tmp/a.txt", "/tmp/a.conflict-2026.txt")
            .unwrap();
        assert!(!inserted2, "no debe duplicar ni volver a reportar como nuevo");
        assert_eq!(db.list_unresolved_conflicts().unwrap().len(), 1);
        db.mark_conflict_resolved(&c.id).unwrap();
        assert_eq!(db.list_unresolved_conflicts().unwrap().len(), 0);

        let t = db
            .record_trash_item("p1", "Docs", "/tmp/a.txt", "/tmp/trash/a.txt", 42)
            .unwrap();
        assert_eq!(db.list_trash_items(10).unwrap().len(), 1);
        db.mark_trash_restored(&t.id).unwrap();
        assert_eq!(db.list_trash_items(10).unwrap().len(), 0);
    }
}
