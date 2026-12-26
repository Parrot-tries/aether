//! Transactional SQLite storage.
//!
//! The database is a single local file in WAL mode. Schema changes and future
//! index writes run in explicit transactions, so a crash rolls back to the last
//! committed state. [`Database::open`] creates missing parent directories,
//! configures the connection, and applies schema migrations exactly once.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, TransactionBehavior, params};
use serde::Serialize;
use thiserror::Error;

/// Schema version understood by this build.
pub const SCHEMA_VERSION: u32 = 1;

/// SQL for schema version 1, kept beside the migration code for review.
pub const SCHEMA_V1_SQL: &str = include_str!("schema_v1.sql");

/// Errors from opening or migrating local storage.
#[derive(Debug, Error)]
pub enum StorageError {
    /// The database directory could not be created.
    #[error("could not create storage directory `{path}`: {source}")]
    CreateDirectory {
        /// Directory that could not be created.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// The configured database path is a directory.
    #[error("storage path `{path}` is a directory, not a database file")]
    PathIsDirectory {
        /// Offending path.
        path: PathBuf,
    },

    /// SQLite could not open the database file.
    #[error("could not open database `{path}`: {source}")]
    Open {
        /// Database path.
        path: PathBuf,
        /// Underlying SQLite error (for example, a corrupt or locked file).
        #[source]
        source: rusqlite::Error,
    },

    /// A statement, pragma, or migration step failed.
    #[error("database operation on `{path}` failed: {source}")]
    Sqlite {
        /// Database path.
        path: PathBuf,
        /// Underlying SQLite error.
        #[source]
        source: rusqlite::Error,
    },

    /// The file was written by a newer version of Aether.
    #[error(
        "database `{path}` uses schema version {found}, but this build supports version {supported}; upgrade Aether before opening it"
    )]
    UnsupportedSchema {
        /// Database path.
        path: PathBuf,
        /// Version stored in `PRAGMA user_version`.
        found: i64,
        /// Highest version supported by this build.
        supported: u32,
    },
}

/// Counts returned by [`Database::stats`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StorageStats {
    /// Schema version reported by the open database.
    pub schema_version: u32,
    /// Active (not soft-deleted) repositories.
    pub repositories: i64,
    /// Active files.
    pub files: i64,
    /// Active symbols.
    pub symbols: i64,
    /// Stored embeddings.
    pub embeddings: i64,
    /// Active analysis findings.
    pub findings: i64,
}

/// An open, migrated Aether database.
#[derive(Debug)]
pub struct Database {
    conn: Connection,
    path: PathBuf,
}

impl Database {
    /// Open or create the database at `path`, then migrate it to the current schema.
    ///
    /// `busy_timeout_ms` bounds how long a writer waits for another connection.
    /// A corrupt file, an unwritable directory, or a newer schema returns an
    /// actionable error and never modifies the file.
    pub fn open(path: impl AsRef<Path>, busy_timeout_ms: u64) -> Result<Self, StorageError> {
        let path = path.as_ref().to_path_buf();

        if path.is_dir() {
            return Err(StorageError::PathIsDirectory { path });
        }
        if let Some(parent) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| StorageError::CreateDirectory {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let mut conn = Connection::open(&path).map_err(|source| StorageError::Open {
            path: path.clone(),
            source,
        })?;
        configure(&conn, &path, busy_timeout_ms)?;
        migrate(&mut conn, &path)?;

        Ok(Self { conn, path })
    }

    /// Open a private in-memory database with the current schema.
    ///
    /// This is intended for tests and short-lived tools. It is not used for
    /// user data because it disappears when the value is dropped.
    pub fn open_in_memory(busy_timeout_ms: u64) -> Result<Self, StorageError> {
        let path = PathBuf::from(":memory:");
        let mut conn = Connection::open_in_memory().map_err(|source| StorageError::Open {
            path: path.clone(),
            source,
        })?;
        configure(&conn, &path, busy_timeout_ms)?;
        migrate(&mut conn, &path)?;
        Ok(Self { conn, path })
    }

    /// Path this database was opened from.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Crate-internal read access for index and search modules.
    pub(crate) fn connection(&self) -> &Connection {
        &self.conn
    }

    /// Crate-internal write access for transactions in the index module.
    pub(crate) fn connection_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    /// Schema version currently stored in the database.
    pub fn schema_version(&self) -> Result<u32, StorageError> {
        let version: i64 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(|source| self.sqlite_error(source))?;
        u32::try_from(version).map_err(|_| StorageError::UnsupportedSchema {
            path: self.path.clone(),
            found: version,
            supported: SCHEMA_VERSION,
        })
    }

    /// Read row counts for status output from one consistent snapshot.
    pub fn stats(&self) -> Result<StorageStats, StorageError> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|source| self.sqlite_error(source))?;
        let count = |sql: &str| -> Result<i64, StorageError> {
            tx.query_row(sql, [], |row| row.get(0))
                .map_err(|source| self.sqlite_error(source))
        };

        let stats = StorageStats {
            schema_version: self.schema_version()?,
            repositories: count("SELECT COUNT(*) FROM repositories WHERE deleted_at IS NULL")?,
            files: count("SELECT COUNT(*) FROM files WHERE deleted_at IS NULL")?,
            symbols: count("SELECT COUNT(*) FROM symbols WHERE deleted_at IS NULL")?,
            embeddings: count("SELECT COUNT(*) FROM embeddings")?,
            findings: count("SELECT COUNT(*) FROM analysis_findings WHERE deleted_at IS NULL")?,
        };
        tx.finish().map_err(|source| self.sqlite_error(source))?;
        Ok(stats)
    }

    fn sqlite_error(&self, source: rusqlite::Error) -> StorageError {
        StorageError::Sqlite {
            path: self.path.clone(),
            source,
        }
    }
}

fn configure(conn: &Connection, path: &Path, busy_timeout_ms: u64) -> Result<(), StorageError> {
    let sqlite = |source| StorageError::Sqlite {
        path: path.to_path_buf(),
        source,
    };

    conn.busy_timeout(Duration::from_millis(busy_timeout_ms))
        .map_err(sqlite)?;
    conn.pragma_update(None, "foreign_keys", "ON")
        .map_err(sqlite)?;

    // Check compatibility before changing persistent settings such as
    // journal_mode. A database written by a newer build must stay untouched.
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(sqlite)?;
    if version < 0 || version > i64::from(SCHEMA_VERSION) {
        return Err(StorageError::UnsupportedSchema {
            path: path.to_path_buf(),
            found: version,
            supported: SCHEMA_VERSION,
        });
    }

    // WAL lets readers use the last committed snapshot while a writer builds
    // the next one. In-memory databases report "memory" instead of "wal".
    let _journal_mode: String = conn
        .query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))
        .map_err(sqlite)?;
    // NORMAL is durable across process crashes and keeps the database
    // consistent across power loss; a committed transaction can be lost only
    // when the operating system also loses its write cache.
    conn.pragma_update(None, "synchronous", "NORMAL")
        .map_err(sqlite)?;
    conn.pragma_update(None, "temp_store", "MEMORY")
        .map_err(sqlite)?;
    conn.execute_batch("PRAGMA cache_size = -65536")
        .map_err(sqlite)?;
    conn.pragma_update(None, "mmap_size", 268_435_456_i64)
        .map_err(sqlite)?;
    Ok(())
}

fn migrate(conn: &mut Connection, path: &Path) -> Result<(), StorageError> {
    let sqlite = |source| StorageError::Sqlite {
        path: path.to_path_buf(),
        source,
    };

    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sqlite)?;
    let current: i64 = tx
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(sqlite)?;

    if current < 0 {
        return Err(StorageError::UnsupportedSchema {
            path: path.to_path_buf(),
            found: current,
            supported: SCHEMA_VERSION,
        });
    }
    let current = current as u32;

    if current > SCHEMA_VERSION {
        return Err(StorageError::UnsupportedSchema {
            path: path.to_path_buf(),
            found: i64::from(current),
            supported: SCHEMA_VERSION,
        });
    }

    if current == 0 {
        tx.execute_batch(SCHEMA_V1_SQL).map_err(sqlite)?;
        tx.execute(
            "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)",
            params![SCHEMA_VERSION.to_string()],
        )
        .map_err(sqlite)?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(sqlite)?;
    }

    tx.commit().map_err(sqlite)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn now() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_secs() as i64)
            .unwrap_or(0)
    }

    fn insert_sample(conn: &Connection) -> (i64, i64) {
        let ts = now();
        conn.execute(
            "INSERT INTO repositories (id, kind, path, name, created_at, updated_at)
             VALUES ('repo_1', 'git', '/tmp/repo', 'repo', ?1, ?1)",
            params![ts],
        )
        .expect("insert repository");
        conn.execute(
            "INSERT INTO files (repo_id, path, language, content_hash, size_bytes, mtime_ns, indexed_at)
             VALUES ('repo_1', 'src/lib.rs', 'rust', ?1, 10, 0, ?2)",
            params!["0".repeat(64), ts],
        )
        .expect("insert file");
        let file_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO symbols (file_id, symbol_key, name, qualified_name, kind, language,
                                  start_line, start_column, end_line, end_column,
                                  start_byte, end_byte, signature, documentation, updated_at)
             VALUES (?1, 'fn:rate_limit:0', 'rate_limit', 'rate_limit', 'function', 'rust',
                     1, 0, 3, 1, 0, 42, 'pub fn rate_limit()', 'Limits request rate.', ?2)",
            params![file_id, ts],
        )
        .expect("insert symbol");
        (file_id, conn.last_insert_rowid())
    }

    #[test]
    fn creates_schema_v1_and_is_idempotent() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("nested").join("aether.db");

        let first = Database::open(&path, 5_000).expect("first open");
        assert_eq!(first.schema_version().expect("version"), SCHEMA_VERSION);
        assert_eq!(first.stats().expect("stats").repositories, 0);
        drop(first);

        let second = Database::open(&path, 5_000).expect("second open");
        assert_eq!(second.schema_version().expect("version"), SCHEMA_VERSION);
        let version: String = second
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .expect("meta version");
        assert_eq!(version, "1");
    }

    #[test]
    fn index_run_timestamps_and_heartbeat_are_constrained() {
        let db = Database::open_in_memory(5_000).expect("memory db");
        let ts = now();
        db.conn
            .execute(
                "INSERT INTO repositories (id, kind, path, name, created_at, updated_at)
                 VALUES ('repo_1', 'git', '/tmp/repo', 'repo', ?1, ?1)",
                params![ts],
            )
            .expect("insert repository");

        let bad_heartbeat = db.conn.execute(
            "INSERT INTO index_runs (id, repo_id, mode, status, started_at, heartbeat_at, tool_version)
             VALUES ('run_bad_heartbeat', 'repo_1', 'full', 'running', ?1, ?2, '0.1.0')",
            params![ts + 10, ts],
        );
        assert!(bad_heartbeat.is_err(), "heartbeat cannot precede start");

        db.conn
            .execute(
                "INSERT INTO index_runs (id, repo_id, mode, status, owner_pid, started_at, heartbeat_at, tool_version)
                 VALUES ('run_ok', 'repo_1', 'full', 'running', 4242, ?1, ?1, '0.1.0')",
                params![ts],
            )
            .expect("insert running run");

        let bad_finish = db.conn.execute(
            "INSERT INTO index_runs (id, repo_id, mode, status, started_at, heartbeat_at, finished_at, tool_version)
             VALUES ('run_bad_finish', 'repo_1', 'full', 'completed', ?1, ?1, ?2, '0.1.0')",
            params![ts + 10, ts],
        );
        assert!(bad_finish.is_err(), "finish cannot precede start");

        db.conn
            .execute(
                "UPDATE index_runs SET status = 'completed', heartbeat_at = ?1, finished_at = ?1
                 WHERE id = 'run_ok'",
                params![ts + 5],
            )
            .expect("complete run");
    }

    #[test]
    fn fts_index_tracks_insert_update_and_delete() {
        let db = Database::open_in_memory(5_000).expect("memory db");
        let (_, symbol_id) = insert_sample(&db.conn);

        let hits: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM symbols_fts WHERE symbols_fts MATCH 'rate_limit'",
                [],
                |row| row.get(0),
            )
            .expect("fts insert query");
        assert_eq!(hits, 1);

        db.conn
            .execute(
                "UPDATE symbols SET documentation = 'Token bucket limiter.' WHERE id = ?1",
                params![symbol_id],
            )
            .expect("update symbol");
        let old_hits: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM symbols_fts WHERE symbols_fts MATCH 'Limits'",
                [],
                |row| row.get(0),
            )
            .expect("fts old query");
        let new_hits: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM symbols_fts WHERE symbols_fts MATCH 'bucket'",
                [],
                |row| row.get(0),
            )
            .expect("fts new query");
        assert_eq!(old_hits, 0);
        assert_eq!(new_hits, 1);

        db.conn
            .execute("DELETE FROM symbols WHERE id = ?1", params![symbol_id])
            .expect("delete symbol");
        let after_delete: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM symbols_fts WHERE symbols_fts MATCH 'bucket'",
                [],
                |row| row.get(0),
            )
            .expect("fts delete query");
        assert_eq!(after_delete, 0);
    }

    #[test]
    fn foreign_keys_cascade_and_reject_orphans() {
        let db = Database::open_in_memory(5_000).expect("memory db");
        let (file_id, _) = insert_sample(&db.conn);

        let orphan = db.conn.execute(
            "INSERT INTO symbols (file_id, symbol_key, name, qualified_name, kind, language,
                                  start_line, start_column, end_line, end_column,
                                  start_byte, end_byte, updated_at)
             VALUES (9999, 'k', 'n', 'n', 'function', 'rust', 1, 0, 1, 0, 0, 0, 0)",
            [],
        );
        assert!(orphan.is_err(), "foreign key must reject an unknown file");

        db.conn
            .execute(
                "UPDATE files SET deleted_at = 1 WHERE id = ?1",
                params![file_id],
            )
            .expect("soft delete file");
        db.conn
            .execute("DELETE FROM repositories WHERE id = 'repo_1'", [])
            .expect("hard delete repository");
        let files: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM files", [], |row| row.get(0))
            .expect("count files");
        let symbols: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM symbols", [], |row| row.get(0))
            .expect("count symbols");
        assert_eq!(files, 0);
        assert_eq!(symbols, 0);
    }

    #[test]
    fn schema_constraints_hold_for_embeddings_and_findings() {
        let db = Database::open_in_memory(5_000).expect("memory db");
        let (file_id, symbol_id) = insert_sample(&db.conn);
        let ts = now();

        let valid: i64 = db
            .conn
            .query_row(
                "INSERT INTO embeddings (symbol_id, model, model_version, dimension, vector, content_hash, created_at)
                 VALUES (?1, 'mini', '1', 2, X'0000803F00000040', ?2, ?3) RETURNING id",
                params![symbol_id, "a".repeat(64), ts],
                |row| row.get(0),
            )
            .expect("valid embedding");
        assert!(valid > 0);

        let wrong_size = db.conn.execute(
            "INSERT INTO embeddings (file_id, model, model_version, dimension, vector, content_hash, created_at)
             VALUES (?1, 'mini', '1', 2, X'00', ?2, ?3)",
            params![file_id, "a".repeat(64), ts],
        );
        assert!(
            wrong_size.is_err(),
            "vector length is checked against dimension"
        );

        let both_owners = db.conn.execute(
            "INSERT INTO embeddings (symbol_id, file_id, model, model_version, dimension, vector, content_hash, created_at)
             VALUES (?1, ?2, 'mini', '1', 2, X'0000803F00000040', ?3, ?4)",
            params![symbol_id, file_id, "a".repeat(64), ts],
        );
        assert!(both_owners.is_err(), "an embedding has exactly one owner");

        db.conn
            .execute(
                "INSERT INTO analysis_runs (id, started_at, status, tool_version, config_hash)
                 VALUES ('run_1', ?1, 'completed', '0.1.0', ?2)",
                params![ts, "b".repeat(64)],
            )
            .expect("insert run");
        db.conn
            .execute(
                "INSERT INTO analysis_findings (run_id, finding_key, rule_id, kind, severity, title, message, created_at)
                 VALUES ('run_1', 'key_1', 'rule', 'technical_debt', 'medium', 'Title', 'Message', ?1)",
                params![ts],
            )
            .expect("insert finding");
        let duplicate = db.conn.execute(
            "INSERT INTO analysis_findings (run_id, finding_key, rule_id, kind, severity, title, message, created_at)
             VALUES ('run_1', 'key_1', 'rule', 'technical_debt', 'medium', 'Title', 'Message', ?1)",
            params![ts],
        );
        assert!(duplicate.is_err(), "finding_key is unique within a run");
    }

    #[test]
    fn corrupt_file_returns_an_error() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("not-a-database.db");
        fs::write(
            &path,
            b"this is not a sqlite database and it is long enough to be a bad header",
        )
        .expect("write junk");

        let error = Database::open(&path, 5_000).expect_err("corrupt file must fail");
        let message = error.to_string();
        assert!(
            message.contains("not-a-database.db"),
            "message names the file"
        );
        assert!(
            message.contains("could not open") || message.contains("database operation"),
            "message explains the failure: {message}"
        );
    }

    #[test]
    fn newer_schema_is_rejected_without_changes() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("aether.db");
        {
            let conn = Connection::open(&path).expect("raw open");
            conn.pragma_update(None, "user_version", 99)
                .expect("set version");
        }

        let bytes_before = fs::read(&path).expect("read file before open");
        let error = Database::open(&path, 5_000).expect_err("newer schema must fail");
        match error {
            StorageError::UnsupportedSchema {
                found, supported, ..
            } => {
                assert_eq!(found, 99);
                assert_eq!(supported, SCHEMA_VERSION);
            }
            other => panic!("unexpected error: {other}"),
        }
        assert_eq!(
            fs::read(&path).expect("read file after open"),
            bytes_before,
            "the rejected file must not be modified"
        );

        let conn = Connection::open(&path).expect("reopen raw");
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read version");
        assert_eq!(version, 99);
    }

    #[test]
    fn database_path_that_is_a_directory_is_rejected() {
        let temp = tempfile::tempdir().expect("temp dir");
        let error = Database::open(temp.path(), 5_000).expect_err("directory must fail");
        assert!(matches!(error, StorageError::PathIsDirectory { .. }));
    }
}
