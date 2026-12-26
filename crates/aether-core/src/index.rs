//! Incremental repository indexing.
//!
//! One repository is indexed under one short-lived `running` row, followed by
//! extraction and hashing outside the main transaction, then one immediate
//! transaction that upserts the repository, its changed files, symbols, and
//! relationships, soft-deletes files that disappeared, and completes the run.
//! The searchable state changes only when that transaction commits.
//!
//! File-level failures (syntax errors, unreadable files, binary files, files
//! above the size limit) are reported as warnings and leave no active rows for
//! that file, so search never serves stale symbols from a file that could not
//! be extracted. A failure of the main transaction rolls back every write.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use aether_extractors::{
    ExtractInput, ExtractedFile, ExtractedRelationship, ExtractorRegistry, Language,
    builtin_registry, detect_language,
};
use ignore::WalkBuilder;
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, params, params_from_iter,
    types::Value,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::config::Config;
use crate::discovery::{DiscoveredRepository, RepositoryKind, discover_repositories};
use crate::storage::{Database, StorageError};

/// A run whose heartbeat is older than this is treated as abandoned.
pub const STALE_RUN_SECONDS: i64 = 120;

const MAX_WARNINGS_PER_REPOSITORY: usize = 200;
const MAX_LISTED_RELATIONSHIPS: usize = 20_000;
const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");
const BULK_FTS_MIN_SYMBOLS: usize = 512;
const SYMBOL_INSERT_BATCH: usize = 100;

const DROP_FTS_TRIGGERS_SQL: &str = "
DROP TRIGGER IF EXISTS symbols_fts_after_insert;
DROP TRIGGER IF EXISTS symbols_fts_after_delete;
DROP TRIGGER IF EXISTS symbols_fts_after_update;";

const CREATE_FTS_TRIGGERS_SQL: &str = "
CREATE TRIGGER symbols_fts_after_insert AFTER INSERT ON symbols BEGIN
    INSERT INTO symbols_fts(rowid, name, qualified_name, signature, documentation)
    VALUES (new.id, new.name, new.qualified_name, new.signature, new.documentation);
END;
CREATE TRIGGER symbols_fts_after_delete AFTER DELETE ON symbols BEGIN
    INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified_name, signature, documentation)
    VALUES ('delete', old.id, old.name, old.qualified_name, old.signature, old.documentation);
END;
CREATE TRIGGER symbols_fts_after_update
AFTER UPDATE OF name, qualified_name, signature, documentation ON symbols BEGIN
    INSERT INTO symbols_fts(symbols_fts, rowid, name, qualified_name, signature, documentation)
    VALUES ('delete', old.id, old.name, old.qualified_name, old.signature, old.documentation);
    INSERT INTO symbols_fts(rowid, name, qualified_name, signature, documentation)
    VALUES (new.id, new.name, new.qualified_name, new.signature, new.documentation);
END;";

static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Options for one index invocation.
#[derive(Debug, Clone, Default)]
pub struct IndexOptions {
    /// Repository roots to scan. An empty list is rejected with [`IndexError::NoRoots`].
    pub roots: Vec<PathBuf>,
    /// Re-extract every supported file even when stat and hash appear unchanged.
    pub force: bool,
}

/// Progress events for long-running index operations.
#[derive(Debug, Clone)]
pub enum IndexProgress {
    /// A repository is about to be indexed.
    RepositoryStarted {
        /// Repository name.
        name: String,
        /// One-based position in this invocation.
        index: usize,
        /// Number of repositories in this invocation.
        total: usize,
    },
    /// A repository committed successfully.
    RepositoryFinished {
        /// Repository name.
        name: String,
        /// Number of files extracted and written for this repository.
        files_indexed: u64,
    },
}

/// Result for one repository.
#[derive(Debug, Clone, Serialize)]
pub struct RepositoryIndexReport {
    /// Stable repository ID.
    pub repo_id: String,
    /// Repository name.
    pub name: String,
    /// Canonical repository root.
    pub path: PathBuf,
    /// Git repository or plain folder.
    pub kind: RepositoryKind,
    /// `full` or `incremental`.
    pub mode: String,
    /// Supported files seen in the walk (registered language, regardless of size/parse result).
    pub files_seen: u64,
    /// Files extracted and written.
    pub files_indexed: u64,
    /// Unchanged files skipped by stat or content hash.
    pub files_skipped: u64,
    /// Previously active files soft-deleted because they disappeared or could no longer be extracted.
    pub files_removed: u64,
    /// Files that could not be read, decoded, or extracted; also reported in warnings.
    pub files_failed: u64,
    /// Files in a detected language with no registered extractor.
    pub files_unsupported: u64,
    /// Files skipped for exceeding `index.max_file_size_kb`.
    pub files_too_large: u64,
    /// Files skipped because they contain NUL bytes.
    pub files_binary: u64,
    /// Symbols written (inserted or updated).
    pub symbols_written: u64,
    /// Relationships written (inserted or updated).
    pub relationships_written: u64,
    /// Non-fatal issues. Warnings are explicit; file-level failures leave no active rows.
    pub warnings: Vec<String>,
}

/// Result of an index invocation.
#[derive(Debug, Clone, Serialize)]
pub struct IndexReport {
    /// One report per successfully committed repository, in discovery order.
    pub repositories: Vec<RepositoryIndexReport>,
    /// Non-fatal discovery or recovery warnings.
    pub warnings: Vec<String>,
    /// Wall-clock duration of the invocation in milliseconds.
    pub duration_ms: u64,
}

impl IndexReport {
    /// Number of repositories committed in this invocation.
    pub fn repositories_indexed(&self) -> usize {
        self.repositories.len()
    }

    /// Total files extracted and written across all repositories.
    pub fn total_files_indexed(&self) -> u64 {
        self.repositories
            .iter()
            .map(|repository| repository.files_indexed)
            .sum()
    }
}

/// Errors from indexing.
#[derive(Debug, Error)]
pub enum IndexError {
    /// No repository roots were supplied.
    #[error(
        "no repository roots are configured; run `aether config init --root <PATH>` or pass paths to `aether index`"
    )]
    NoRoots,

    /// Discovery found no Git repositories (or plain folders, when enabled).
    #[error("no repositories found under: {roots}")]
    NoRepositories {
        /// Comma-separated roots that were scanned.
        roots: String,
    },

    /// A repository failed before or while committing its index.
    #[error("indexing failed for repository `{repository}`: {message}")]
    Repository {
        /// Repository name.
        repository: String,
        /// Actionable failure detail.
        message: String,
    },

    /// Local storage failed outside a repository-specific step.
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// Index repositories under `options.roots` using the built-in extractors.
pub fn index_repositories<F>(
    db: &mut Database,
    config: &Config,
    options: &IndexOptions,
    on_progress: F,
) -> Result<IndexReport, IndexError>
where
    F: FnMut(IndexProgress),
{
    let registry = builtin_registry();
    index_repositories_with_registry(db, config, options, &registry, on_progress)
}

/// Index repositories using a caller-supplied extractor registry.
///
/// The trial is deliberately not touched here. Callers such as the CLI start
/// the trial only after this function returns a report with at least one
/// committed repository.
pub fn index_repositories_with_registry<F>(
    db: &mut Database,
    config: &Config,
    options: &IndexOptions,
    registry: &ExtractorRegistry,
    mut on_progress: F,
) -> Result<IndexReport, IndexError>
where
    F: FnMut(IndexProgress),
{
    let started = Instant::now();
    if options.roots.is_empty() {
        return Err(IndexError::NoRoots);
    }

    let mut top_warnings = Vec::new();
    let now = unix_now_secs();
    let recovered = recover_stale_runs(db, now)?;
    if recovered > 0 {
        top_warnings.push(format!(
            "recovered {recovered} interrupted index run(s) from a previous session"
        ));
    }

    let (repositories, discovery_warnings) = discover_repositories(
        &options.roots,
        config.index.include_non_git,
        config.index.follow_symlinks,
    );
    top_warnings.extend(discovery_warnings);
    if repositories.is_empty() {
        return Err(IndexError::NoRepositories {
            roots: options
                .roots
                .iter()
                .map(|root| root.display().to_string())
                .collect::<Vec<_>>()
                .join(", "),
        });
    }

    let total = repositories.len();
    let mut reports = Vec::with_capacity(total);
    for (position, repository) in repositories.iter().enumerate() {
        on_progress(IndexProgress::RepositoryStarted {
            name: repository.name.clone(),
            index: position + 1,
            total,
        });
        let report = index_one_repository(db, config, registry, repository, options.force)?;
        on_progress(IndexProgress::RepositoryFinished {
            name: report.name.clone(),
            files_indexed: report.files_indexed,
        });
        reports.push(report);
    }

    let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(IndexReport {
        repositories: reports,
        warnings: top_warnings,
        duration_ms,
    })
}

/// Mark running index runs with a stale heartbeat as failed.
///
/// Runs before indexing starts. A run is stale when `heartbeat_at` is older
/// than [`STALE_RUN_SECONDS`] relative to `now`. Repositories with a previous
/// successful index return to `ready`; others become `failed`.
pub fn recover_stale_runs(db: &mut Database, now: i64) -> Result<usize, IndexError> {
    let db_path = db.path().to_path_buf();
    let cutoff = now.saturating_sub(STALE_RUN_SECONDS);
    let transaction = db
        .connection_mut()
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| sqlite_error(&db_path, source))?;

    let stale: Vec<(String, String)> = {
        let mut statement = transaction
            .prepare(
                "SELECT id, repo_id FROM index_runs
                 WHERE status = 'running' AND heartbeat_at < ?1",
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
        let rows = statement
            .query_map(params![cutoff], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|source| sqlite_error(&db_path, source))?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(|source| sqlite_error(&db_path, source))?);
        }
        ids
    };

    for (run_id, repo_id) in &stale {
        transaction
            .execute(
                "UPDATE index_runs
                 SET status = 'failed',
                     finished_at = MAX(started_at, ?1),
                     heartbeat_at = MAX(started_at, ?1),
                     error = 'index run was interrupted before completion (stale heartbeat)'
                 WHERE id = ?2 AND status = 'running'",
                params![now, run_id],
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
        transaction
            .execute(
                "UPDATE repositories
                 SET index_status = CASE WHEN last_indexed_at IS NULL THEN 'failed' ELSE 'ready' END,
                     last_error = COALESCE(last_error, 'the previous index run was interrupted or its heartbeat expired'),
                     updated_at = ?1
                 WHERE id = ?2 AND index_status = 'indexing'",
                params![now, repo_id],
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
    }

    transaction
        .commit()
        .map_err(|source| sqlite_error(&db_path, source))?;
    Ok(stale.len())
}

#[derive(Debug, Clone)]
struct ExistingFile {
    id: i64,
    content_hash: String,
    size_bytes: u64,
    mtime_ns: i64,
    active: bool,
}

struct MetadataUpdate {
    file_id: i64,
    size_bytes: u64,
    mtime_ns: i64,
    indexed_at: i64,
}

struct ScanOutcome {
    changed_files: Vec<ExtractedFile>,
    new_files: HashSet<String>,
    metadata_updates: Vec<MetadataUpdate>,
    removed_file_ids: Vec<i64>,
    files_seen: u64,
    files_indexed: u64,
    files_skipped: u64,
    files_removed: u64,
    files_failed: u64,
    files_unsupported: u64,
    files_too_large: u64,
    files_binary: u64,
    warnings: Vec<String>,
    warnings_omitted: u64,
}

struct ScanTask {
    relative: String,
    absolute: PathBuf,
    language: Language,
    size_bytes: u64,
    mtime_ns: i64,
    existing: Option<ExistingFile>,
}

enum TaskResult {
    Indexed(ExtractedFile),
    MetadataUpdated(MetadataUpdate),
    Binary,
    Failed(String),
}

struct ApplyResult {
    symbols_written: u64,
    relationships_written: u64,
    warnings: Vec<String>,
}

fn index_one_repository(
    db: &mut Database,
    config: &Config,
    registry: &ExtractorRegistry,
    repository: &DiscoveredRepository,
    force: bool,
) -> Result<RepositoryIndexReport, IndexError> {
    let started_at = unix_now_secs();
    let db_path = db.path().to_path_buf();
    let run_id = make_run_id(&repository.id, started_at);

    let mode = {
        let transaction = db
            .connection_mut()
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|source| sqlite_error(&db_path, source))?;
        let root_text = repository.root.to_string_lossy().into_owned();
        transaction
            .execute(
                "INSERT INTO repositories (id, kind, path, name, created_at, updated_at, index_status)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?5, 'pending')
                 ON CONFLICT(id) DO UPDATE SET
                     kind = excluded.kind,
                     path = excluded.path,
                     name = excluded.name,
                     updated_at = excluded.updated_at,
                     deleted_at = NULL",
                params![
                    &repository.id,
                    repository.kind.as_str(),
                    root_text,
                    &repository.name,
                    started_at
                ],
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
        let last_indexed_at: Option<Option<i64>> = transaction
            .query_row(
                "SELECT last_indexed_at FROM repositories WHERE id = ?1",
                params![&repository.id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|source| sqlite_error(&db_path, source))?;
        let already_indexed = matches!(last_indexed_at, Some(Some(_)));
        let mode = if force || !already_indexed {
            "full"
        } else {
            "incremental"
        };
        transaction
            .execute(
                "INSERT INTO index_runs
                     (id, repo_id, mode, status, owner_pid, started_at, heartbeat_at, tool_version)
                 VALUES (?1, ?2, ?3, 'running', ?4, ?5, ?5, ?6)",
                params![
                    &run_id,
                    &repository.id,
                    mode,
                    i64::from(std::process::id()),
                    started_at,
                    TOOL_VERSION
                ],
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
        transaction
            .execute(
                "UPDATE repositories SET index_status = 'indexing', updated_at = ?1 WHERE id = ?2",
                params![started_at, &repository.id],
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
        transaction
            .commit()
            .map_err(|source| sqlite_error(&db_path, source))?;
        mode
    };

    let scan = match scan_repository(db, config, registry, repository, &run_id, started_at, force) {
        Ok(outcome) => outcome,
        Err(error) => {
            let message = record_failure(db, &run_id, &repository.id, &error, started_at);
            return Err(as_repository_error(repository, error, message));
        }
    };

    let apply = match apply_transaction(db, repository, &run_id, &scan, started_at) {
        Ok(result) => result,
        Err(error) => {
            let message = record_failure(db, &run_id, &repository.id, &error, started_at);
            return Err(as_repository_error(repository, error, message));
        }
    };

    let mut warnings = scan.warnings;
    warnings.extend(apply.warnings);
    if scan.warnings_omitted > 0 {
        warnings.push(format!(
            "{} additional warning(s) were omitted; fix the listed files or rerun with --force",
            scan.warnings_omitted
        ));
    }

    Ok(RepositoryIndexReport {
        repo_id: repository.id.clone(),
        name: repository.name.clone(),
        path: repository.root.clone(),
        kind: repository.kind,
        mode: mode.to_owned(),
        files_seen: scan.files_seen,
        files_indexed: scan.files_indexed,
        files_skipped: scan.files_skipped,
        files_removed: scan.files_removed,
        files_failed: scan.files_failed,
        files_unsupported: scan.files_unsupported,
        files_too_large: scan.files_too_large,
        files_binary: scan.files_binary,
        symbols_written: apply.symbols_written,
        relationships_written: apply.relationships_written,
        warnings,
    })
}

fn as_repository_error(
    repository: &DiscoveredRepository,
    error: IndexError,
    failure_record: Option<String>,
) -> IndexError {
    let add_record_note = |message: String| match &failure_record {
        Some(note) => format!("{message}; also {note}"),
        None => message,
    };
    match error {
        IndexError::Repository {
            repository: name,
            message,
        } => IndexError::Repository {
            repository: name,
            message: add_record_note(message),
        },
        other => IndexError::Repository {
            repository: repository.name.clone(),
            message: add_record_note(other.to_string()),
        },
    }
}

fn record_failure(
    db: &mut Database,
    run_id: &str,
    repo_id: &str,
    error: &IndexError,
    started_at: i64,
) -> Option<String> {
    let now = unix_now_secs().max(started_at);
    let message = truncate_text(&error.to_string(), 1_500);
    match mark_run_failed(db, run_id, repo_id, &message, now) {
        Ok(()) => None,
        Err(mark_error) => Some(format!("could not record the failed run: {mark_error}")),
    }
}

fn mark_run_failed(
    db: &mut Database,
    run_id: &str,
    repo_id: &str,
    message: &str,
    now: i64,
) -> Result<(), IndexError> {
    let db_path = db.path().to_path_buf();
    let transaction = db
        .connection_mut()
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| sqlite_error(&db_path, source))?;
    transaction
        .execute(
            "UPDATE index_runs
             SET status = 'failed',
                 error = ?1,
                 finished_at = MAX(started_at, ?2),
                 heartbeat_at = MAX(started_at, ?2)
             WHERE id = ?3 AND status = 'running'",
            params![message, now, run_id],
        )
        .map_err(|source| sqlite_error(&db_path, source))?;
    transaction
        .execute(
            "UPDATE repositories
             SET index_status = CASE WHEN last_indexed_at IS NULL THEN 'failed' ELSE 'ready' END,
                 last_error = ?1,
                 updated_at = ?2
             WHERE id = ?3 AND index_status = 'indexing'",
            params![message, now, repo_id],
        )
        .map_err(|source| sqlite_error(&db_path, source))?;
    transaction
        .commit()
        .map_err(|source| sqlite_error(&db_path, source))?;
    Ok(())
}

fn scan_repository(
    db: &mut Database,
    config: &Config,
    registry: &ExtractorRegistry,
    repository: &DiscoveredRepository,
    run_id: &str,
    started_at: i64,
    force: bool,
) -> Result<ScanOutcome, IndexError> {
    let db_path = db.path().to_path_buf();
    let existing = {
        let connection = db.connection();
        load_existing_files(connection, &repository.id)
            .map_err(|source| sqlite_error(&db_path, source))?
    };
    let mut metadata_updates: Vec<MetadataUpdate> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();
    let mut tasks: Vec<ScanTask> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut warnings_omitted = 0_u64;
    let mut unsupported_languages: HashSet<Language> = HashSet::new();
    let candidates =
        collect_candidate_files(repository, config, &mut warnings, &mut warnings_omitted);

    let max_file_bytes = config.index.max_file_size_kb.saturating_mul(1024);
    let mut files_seen = 0_u64;
    let mut files_indexed = 0_u64;
    let mut files_skipped = 0_u64;
    let mut files_failed = 0_u64;
    let mut files_unsupported = 0_u64;
    let mut files_too_large = 0_u64;
    let mut files_binary = 0_u64;
    let mut last_heartbeat = Instant::now();

    for (relative, absolute) in candidates {
        let Some(language) = detect_language(&absolute) else {
            continue;
        };
        if registry.get(language).is_none() {
            files_unsupported += 1;
            if unsupported_languages.insert(language) {
                push_warning(
                    &mut warnings,
                    &mut warnings_omitted,
                    format!(
                        "skipped {language} files in `{}`: no extractor is registered for {language} in this build",
                        repository.name
                    ),
                );
            }
            continue;
        };
        files_seen += 1;

        let metadata = match fs::metadata(&absolute) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => {
                files_failed += 1;
                push_warning(
                    &mut warnings,
                    &mut warnings_omitted,
                    format!("could not stat `{relative}`: {error}"),
                );
                continue;
            }
        };
        if !metadata.is_file() {
            continue;
        }
        let size_bytes = metadata.len();
        if size_bytes > max_file_bytes {
            files_too_large += 1;
            continue;
        }
        let mtime_ns = mtime_ns(&metadata);
        let existing_file = existing.get(&relative);

        if !force
            && existing_file.is_some_and(|file| {
                file.active && file.size_bytes == size_bytes && file.mtime_ns == mtime_ns
            })
        {
            files_skipped += 1;
            seen_paths.insert(relative);
            continue;
        }

        tasks.push(ScanTask {
            relative,
            absolute,
            language,
            size_bytes,
            mtime_ns,
            existing: existing_file.cloned(),
        });

        if last_heartbeat.elapsed().as_secs() >= 5 {
            heartbeat(db, run_id, &repository.name, started_at)?;
            last_heartbeat = Instant::now();
        }
    }

    let worker_count = scan_worker_count(config.index.workers, tasks.len());
    let outcomes = if worker_count <= 1 {
        let mut outcomes = Vec::with_capacity(tasks.len());
        for task in &tasks {
            outcomes.push(Some(process_scan_task(task, registry, force, started_at)));
            if last_heartbeat.elapsed().as_secs() >= 5 {
                heartbeat(db, run_id, &repository.name, started_at)?;
                last_heartbeat = Instant::now();
            }
        }
        outcomes
    } else {
        let next = AtomicUsize::new(0);
        let (sender, receiver) = mpsc::sync_channel::<(usize, TaskResult)>(worker_count * 2);
        std::thread::scope(|scope| -> Result<Vec<Option<TaskResult>>, IndexError> {
            let mut handles = Vec::with_capacity(worker_count);
            for worker_index in 0..worker_count {
                let sender = sender.clone();
                let tasks = &tasks;
                let next = &next;
                let handle = std::thread::Builder::new()
                    .name(format!("aether-index-{worker_index}"))
                    .spawn_scoped(scope, move || {
                        loop {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            if index >= tasks.len() {
                                break;
                            }
                            let result =
                                process_scan_task(&tasks[index], registry, force, started_at);
                            if sender.send((index, result)).is_err() {
                                break;
                            }
                        }
                    })
                    .map_err(|error| IndexError::Repository {
                        repository: repository.name.clone(),
                        message: format!("could not start indexing worker: {error}"),
                    })?;
                handles.push(handle);
            }
            drop(sender);

            let mut outcomes: Vec<Option<TaskResult>> = (0..tasks.len()).map(|_| None).collect();
            let mut received = 0_usize;
            while received < tasks.len() {
                let Ok((index, result)) = receiver.recv() else {
                    break;
                };
                if outcomes[index].replace(result).is_none() {
                    received += 1;
                }
                if last_heartbeat.elapsed().as_secs() >= 5 {
                    heartbeat(db, run_id, &repository.name, started_at)?;
                    last_heartbeat = Instant::now();
                }
            }
            drop(receiver);
            for handle in handles {
                if handle.join().is_err() {
                    return Err(IndexError::Repository {
                        repository: repository.name.clone(),
                        message: "an indexing worker stopped unexpectedly".to_owned(),
                    });
                }
            }
            if received != tasks.len() {
                return Err(IndexError::Repository {
                    repository: repository.name.clone(),
                    message: format!(
                        "indexing workers returned {received} of {} file results",
                        tasks.len()
                    ),
                });
            }
            Ok(outcomes)
        })?
    };

    let mut changed_files: Vec<ExtractedFile> = Vec::new();
    let mut new_files: HashSet<String> = HashSet::new();
    for (task, outcome) in tasks.iter().zip(outcomes) {
        match outcome {
            Some(TaskResult::Indexed(extracted)) => {
                files_indexed += 1;
                seen_paths.insert(task.relative.clone());
                if task.existing.is_none() {
                    new_files.insert(task.relative.clone());
                }
                changed_files.push(extracted);
            }
            Some(TaskResult::MetadataUpdated(update)) => {
                metadata_updates.push(update);
                files_skipped += 1;
                seen_paths.insert(task.relative.clone());
            }
            Some(TaskResult::Binary) => {
                files_binary += 1;
            }
            Some(TaskResult::Failed(message)) => {
                files_failed += 1;
                push_warning(&mut warnings, &mut warnings_omitted, message);
            }
            None => {
                return Err(IndexError::Repository {
                    repository: repository.name.clone(),
                    message: format!("indexing returned no result for `{}`", task.relative),
                });
            }
        }
    }

    let removed_file_ids: Vec<i64> = existing
        .iter()
        .filter(|(path, file)| file.active && !seen_paths.contains(*path))
        .map(|(_, file)| file.id)
        .collect();
    let files_removed = u64::try_from(removed_file_ids.len()).unwrap_or(u64::MAX);

    Ok(ScanOutcome {
        changed_files,
        new_files,
        metadata_updates,
        removed_file_ids,
        files_seen,
        files_indexed,
        files_skipped,
        files_removed,
        files_failed,
        files_unsupported,
        files_too_large,
        files_binary,
        warnings,
        warnings_omitted,
    })
}

fn scan_worker_count(configured: u16, task_count: usize) -> usize {
    if task_count == 0 {
        return 1;
    }
    let requested = if configured == 0 {
        std::thread::available_parallelism()
            .map(|value| value.get())
            .unwrap_or(1)
    } else {
        usize::from(configured)
    };
    requested.clamp(1, task_count)
}

fn process_scan_task(
    task: &ScanTask,
    registry: &ExtractorRegistry,
    force: bool,
    started_at: i64,
) -> TaskResult {
    let Some(extractor) = registry.get(task.language) else {
        return TaskResult::Failed(format!(
            "skipped `{}`: no extractor is registered for {} in this build",
            task.relative, task.language
        ));
    };
    let bytes = match fs::read(&task.absolute) {
        Ok(bytes) => bytes,
        Err(error) => {
            return TaskResult::Failed(format!("could not read `{}`: {error}", task.relative));
        }
    };
    if bytes.iter().take(8_192).any(|byte| *byte == 0) {
        return TaskResult::Binary;
    }
    let source = match std::str::from_utf8(&bytes) {
        Ok(source) => source,
        Err(error) => {
            return TaskResult::Failed(format!(
                "skipped `{}`: not valid UTF-8 ({error})",
                task.relative
            ));
        }
    };

    let content_hash = hex::encode(Sha256::digest(&bytes));
    if !force
        && let Some(file) = &task.existing
        && file.active
        && file.content_hash == content_hash
    {
        return TaskResult::MetadataUpdated(MetadataUpdate {
            file_id: file.id,
            size_bytes: task.size_bytes,
            mtime_ns: task.mtime_ns,
            indexed_at: unix_now_secs().max(started_at),
        });
    }

    let relative_path = Path::new(&task.relative);
    let line_count = u32::try_from(count_lines(source)).unwrap_or(u32::MAX);
    let is_generated = is_generated_source(&task.relative, source);
    let input = ExtractInput {
        relative_path,
        language: task.language,
        source,
        content_hash: &content_hash,
        size_bytes: task.size_bytes,
        mtime_ns: task.mtime_ns,
        line_count,
        is_generated,
    };
    match extractor.extract(&input) {
        Ok(extracted) => TaskResult::Indexed(extracted),
        Err(error) => TaskResult::Failed(error.to_string()),
    }
}

fn heartbeat(
    db: &Database,
    run_id: &str,
    repository_name: &str,
    started_at: i64,
) -> Result<(), IndexError> {
    let db_path = db.path().to_path_buf();
    let now = unix_now_secs().max(started_at);
    let changed = db
        .connection()
        .execute(
            "UPDATE index_runs SET heartbeat_at = MAX(heartbeat_at, ?1)
             WHERE id = ?2 AND status = 'running'",
            params![now, run_id],
        )
        .map_err(|source| sqlite_error(&db_path, source))?;
    if changed == 0 {
        return Err(IndexError::Repository {
            repository: repository_name.to_owned(),
            message: "the index run was marked stale or cancelled by another process".to_owned(),
        });
    }
    Ok(())
}

fn count_lines(source: &str) -> usize {
    let bytes = source.as_bytes();
    if bytes.is_empty() {
        return 0;
    }
    let newlines = bytes.iter().filter(|byte| **byte == b'\n').count();
    newlines + usize::from(!bytes.ends_with(b"\n"))
}

fn collect_candidate_files(
    repository: &DiscoveredRepository,
    config: &Config,
    warnings: &mut Vec<String>,
    warnings_omitted: &mut u64,
) -> Vec<(String, PathBuf)> {
    let mut builder = WalkBuilder::new(&repository.root);
    builder
        .hidden(!config.index.include_hidden)
        .parents(false)
        .ignore(false)
        .git_ignore(config.index.respect_gitignore)
        .git_global(config.index.respect_gitignore)
        .git_exclude(config.index.respect_gitignore)
        .require_git(false)
        .follow_links(config.index.follow_symlinks);
    if config.index.respect_aetherignore {
        builder.add_custom_ignore_filename(".aetherignore");
    }
    builder.filter_entry(|entry| {
        if entry.file_name() == ".git" {
            return false;
        }
        if entry.depth() > 0
            && entry
                .file_type()
                .is_some_and(|file_type| file_type.is_dir())
            && entry.path().join(".git").exists()
        {
            return false;
        }
        true
    });

    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in builder.build() {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                push_warning(
                    warnings,
                    warnings_omitted,
                    format!("walk warning in `{}`: {error}", repository.root.display()),
                );
                continue;
            }
        };
        let is_file = entry
            .file_type()
            .is_some_and(|file_type| file_type.is_file());
        if !is_file {
            continue;
        }
        let Some(relative) = relative_path_string(&repository.root, entry.path()) else {
            continue;
        };
        if seen.insert(relative.clone()) {
            candidates.push((relative, entry.into_path()));
        }
    }
    candidates.sort_by(|left, right| left.0.cmp(&right.0));
    candidates
}

fn relative_path_string(root: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_str()?.to_owned()),
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn load_existing_files(
    connection: &Connection,
    repo_id: &str,
) -> Result<HashMap<String, ExistingFile>, rusqlite::Error> {
    let mut statement = connection.prepare(
        "SELECT id, path, content_hash, size_bytes, mtime_ns, deleted_at IS NULL
         FROM files WHERE repo_id = ?1",
    )?;
    let rows = statement.query_map(params![repo_id], |row| {
        let size: i64 = row.get(3)?;
        let active: i64 = row.get(5)?;
        Ok((
            row.get::<_, String>(1)?,
            ExistingFile {
                id: row.get(0)?,
                content_hash: row.get(2)?,
                size_bytes: u64::try_from(size).unwrap_or(0),
                mtime_ns: row.get(4)?,
                active: active != 0,
            },
        ))
    })?;
    let mut files = HashMap::new();
    for row in rows {
        let (path, file) = row?;
        files.insert(path, file);
    }
    Ok(files)
}

fn apply_transaction(
    db: &mut Database,
    repository: &DiscoveredRepository,
    run_id: &str,
    scan: &ScanOutcome,
    started_at: i64,
) -> Result<ApplyResult, IndexError> {
    let db_path = db.path().to_path_buf();
    let finished_at = unix_now_secs().max(started_at);
    let connection = db.connection_mut();
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|source| sqlite_error(&db_path, source))?;

    let run_changed = transaction
        .execute(
            "UPDATE index_runs SET heartbeat_at = MAX(heartbeat_at, ?1)
             WHERE id = ?2 AND status = 'running'",
            params![finished_at, run_id],
        )
        .map_err(|source| sqlite_error(&db_path, source))?;
    if run_changed == 0 {
        return Err(IndexError::Repository {
            repository: repository.name.clone(),
            message: "the index run was marked stale or cancelled by another process".to_owned(),
        });
    }

    let mut symbols_written = 0_u64;
    let mut relationships_written = 0_u64;
    let mut extra_warnings: Vec<String> = Vec::new();
    let mut listed_relationships = 0_usize;
    let changed_symbols: usize = scan
        .changed_files
        .iter()
        .map(|file| file.symbols.len())
        .sum();
    let bulk_fts = changed_symbols >= BULK_FTS_MIN_SYMBOLS;
    if bulk_fts {
        transaction
            .execute_batch(DROP_FTS_TRIGGERS_SQL)
            .map_err(|source| sqlite_error(&db_path, source))?;
    }

    for extracted in &scan.changed_files {
        let relative =
            path_to_forward_slashes(&extracted.path).ok_or_else(|| IndexError::Repository {
                repository: repository.name.clone(),
                message: format!(
                    "extractor returned a non-UTF-8 path: {}",
                    extracted.path.display()
                ),
            })?;

        let mut keys = HashSet::with_capacity(extracted.symbols.len());
        for symbol in &extracted.symbols {
            if !keys.insert(symbol.symbol_key.as_str()) {
                return Err(IndexError::Repository {
                    repository: repository.name.clone(),
                    message: format!(
                        "extractor produced duplicate symbol key `{}` for `{relative}`",
                        symbol.symbol_key
                    ),
                });
            }
        }

        let mut write_state = FileWriteState {
            warnings: &mut extra_warnings,
            listed_relationships: &mut listed_relationships,
        };
        let (file_symbols, file_relationships) = write_file(
            &transaction,
            &repository.id,
            extracted,
            &relative,
            scan.new_files.contains(&relative),
            finished_at,
            &mut write_state,
        )
        .map_err(|source| sqlite_error(&db_path, source))?;
        symbols_written = symbols_written.saturating_add(file_symbols);
        relationships_written = relationships_written.saturating_add(file_relationships);
    }

    if bulk_fts {
        transaction
            .execute_batch(CREATE_FTS_TRIGGERS_SQL)
            .map_err(|source| sqlite_error(&db_path, source))?;
        transaction
            .execute("INSERT INTO symbols_fts(symbols_fts) VALUES('rebuild')", [])
            .map_err(|source| sqlite_error(&db_path, source))?;
    }

    if !scan.metadata_updates.is_empty() {
        let mut update_file = transaction
            .prepare_cached(
                "UPDATE files
                 SET size_bytes = ?1, mtime_ns = ?2, indexed_at = ?3
                 WHERE id = ?4 AND deleted_at IS NULL",
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
        for update in &scan.metadata_updates {
            let size = i64::try_from(update.size_bytes).unwrap_or(i64::MAX);
            update_file
                .execute(params![
                    size,
                    update.mtime_ns,
                    update.indexed_at,
                    update.file_id
                ])
                .map_err(|source| sqlite_error(&db_path, source))?;
        }
    }

    if !scan.removed_file_ids.is_empty() {
        let mut delete_embeddings = transaction
            .prepare_cached(
                "DELETE FROM embeddings
                 WHERE file_id = ?1 OR symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)",
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
        let mut delete_symbols = transaction
            .prepare_cached(
                "UPDATE symbols SET deleted_at = ?1 WHERE file_id = ?2 AND deleted_at IS NULL",
            )
            .map_err(|source| sqlite_error(&db_path, source))?;
        let mut delete_file = transaction
            .prepare_cached("UPDATE files SET deleted_at = ?1 WHERE id = ?2 AND deleted_at IS NULL")
            .map_err(|source| sqlite_error(&db_path, source))?;
        for file_id in &scan.removed_file_ids {
            delete_embeddings
                .execute(params![file_id])
                .map_err(|source| sqlite_error(&db_path, source))?;
            delete_symbols
                .execute(params![finished_at, file_id])
                .map_err(|source| sqlite_error(&db_path, source))?;
            delete_file
                .execute(params![finished_at, file_id])
                .map_err(|source| sqlite_error(&db_path, source))?;
        }
    }

    let language_stats = language_stats_json(&transaction, &repository.id)
        .map_err(|source| sqlite_error(&db_path, source))?;
    let root_text = repository.root.to_string_lossy().into_owned();
    transaction
        .execute(
            "UPDATE repositories
             SET kind = ?1,
                 path = ?2,
                 name = ?3,
                 language_stats_json = ?4,
                 index_status = 'ready',
                 last_error = NULL,
                 last_indexed_at = ?5,
                 updated_at = ?5,
                 deleted_at = NULL
             WHERE id = ?6",
            params![
                repository.kind.as_str(),
                root_text,
                &repository.name,
                language_stats,
                finished_at,
                &repository.id
            ],
        )
        .map_err(|source| sqlite_error(&db_path, source))?;

    let run_updated = transaction
        .execute(
            "UPDATE index_runs
             SET status = 'completed',
                 heartbeat_at = ?1,
                 finished_at = ?1,
                 files_seen = ?2,
                 files_indexed = ?3,
                 files_skipped = ?4,
                 files_removed = ?5
             WHERE id = ?6 AND status = 'running'",
            params![
                finished_at,
                count_to_i64(scan.files_seen),
                count_to_i64(scan.files_indexed),
                count_to_i64(scan.files_skipped),
                count_to_i64(scan.files_removed),
                run_id
            ],
        )
        .map_err(|source| sqlite_error(&db_path, source))?;
    if run_updated == 0 {
        return Err(IndexError::Repository {
            repository: repository.name.clone(),
            message: "the index run was marked stale or cancelled by another process".to_owned(),
        });
    }

    transaction
        .commit()
        .map_err(|source| sqlite_error(&db_path, source))?;

    Ok(ApplyResult {
        symbols_written,
        relationships_written,
        warnings: extra_warnings,
    })
}

struct FileWriteState<'a> {
    warnings: &'a mut Vec<String>,
    listed_relationships: &'a mut usize,
}

fn write_file(
    transaction: &Transaction<'_>,
    repo_id: &str,
    extracted: &ExtractedFile,
    relative: &str,
    is_new_file: bool,
    finished_at: i64,
    state: &mut FileWriteState<'_>,
) -> Result<(u64, u64), rusqlite::Error> {
    let warnings = &mut *state.warnings;
    let listed_relationships = &mut *state.listed_relationships;
    let size_bytes = i64::try_from(extracted.size_bytes).unwrap_or(i64::MAX);
    let line_count = i64::from(extracted.line_count);
    let is_generated = if extracted.is_generated { 1_i64 } else { 0_i64 };
    let file_id: i64 = {
        let mut insert_file = transaction.prepare_cached(
            "INSERT INTO files
                 (repo_id, path, language, content_hash, size_bytes, mtime_ns,
                  line_count, is_generated, indexed_at, deleted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, NULL)
             ON CONFLICT(repo_id, path) DO UPDATE SET
                 language = excluded.language,
                 content_hash = excluded.content_hash,
                 size_bytes = excluded.size_bytes,
                 mtime_ns = excluded.mtime_ns,
                 line_count = excluded.line_count,
                 is_generated = excluded.is_generated,
                 indexed_at = excluded.indexed_at,
                 deleted_at = NULL
             RETURNING id",
        )?;
        insert_file.query_row(
            params![
                repo_id,
                relative,
                extracted.language.as_str(),
                &extracted.content_hash,
                size_bytes,
                extracted.mtime_ns,
                line_count,
                is_generated,
                finished_at
            ],
            |row| row.get(0),
        )?
    };

    if !is_new_file {
        let mut delete_embeddings = transaction.prepare_cached(
            "DELETE FROM embeddings
             WHERE file_id = ?1 OR symbol_id IN (SELECT id FROM symbols WHERE file_id = ?1)",
        )?;
        delete_embeddings.execute(params![file_id])?;
        let mut delete_relationships =
            transaction.prepare_cached("DELETE FROM relationships WHERE source_file_id = ?1")?;
        delete_relationships.execute(params![file_id])?;
        let mut delete_symbols = transaction.prepare_cached(
            "UPDATE symbols SET deleted_at = ?1 WHERE file_id = ?2 AND deleted_at IS NULL",
        )?;
        delete_symbols.execute(params![finished_at, file_id])?;
    }

    let mut symbols_by_key: HashMap<String, (i64, String)> =
        HashMap::with_capacity(extracted.symbols.len());
    for chunk in extracted.symbols.chunks(SYMBOL_INSERT_BATCH) {
        let row_placeholder = format!("({},NULL)", vec!["?"; 18].join(","));
        let placeholders = (0..chunk.len())
            .map(|_| row_placeholder.as_str())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "INSERT INTO symbols
                 (file_id, symbol_key, name, qualified_name, kind, language,
                  start_line, start_column, end_line, end_column, start_byte, end_byte,
                  signature, documentation, visibility, is_exported, complexity,
                  updated_at, deleted_at)
             VALUES {placeholders}
             ON CONFLICT(file_id, symbol_key) DO UPDATE SET
                 name = excluded.name,
                 qualified_name = excluded.qualified_name,
                 kind = excluded.kind,
                 language = excluded.language,
                 start_line = excluded.start_line,
                 start_column = excluded.start_column,
                 end_line = excluded.end_line,
                 end_column = excluded.end_column,
                 start_byte = excluded.start_byte,
                 end_byte = excluded.end_byte,
                 signature = excluded.signature,
                 documentation = excluded.documentation,
                 visibility = excluded.visibility,
                 is_exported = excluded.is_exported,
                 complexity = excluded.complexity,
                 updated_at = excluded.updated_at,
                 deleted_at = NULL
             RETURNING id, symbol_key, name"
        );
        let mut statement = transaction.prepare(&sql)?;
        let mut values: Vec<Value> = Vec::with_capacity(chunk.len() * 18);
        for symbol in chunk {
            values.push(Value::Integer(file_id));
            values.push(Value::Text(symbol.symbol_key.clone()));
            values.push(Value::Text(symbol.name.clone()));
            values.push(Value::Text(symbol.qualified_name.clone()));
            values.push(Value::Text(symbol.kind.as_str().to_owned()));
            values.push(Value::Text(extracted.language.as_str().to_owned()));
            values.push(Value::Integer(i64::from(symbol.start_line)));
            values.push(Value::Integer(i64::from(symbol.start_column)));
            values.push(Value::Integer(i64::from(symbol.end_line)));
            values.push(Value::Integer(i64::from(symbol.end_column)));
            values.push(Value::Integer(
                i64::try_from(symbol.start_byte).unwrap_or(i64::MAX),
            ));
            values.push(Value::Integer(
                i64::try_from(symbol.end_byte).unwrap_or(i64::MAX),
            ));
            values.push(
                symbol
                    .signature
                    .as_ref()
                    .map(|value| Value::Text(value.clone()))
                    .unwrap_or(Value::Null),
            );
            values.push(
                symbol
                    .documentation
                    .as_ref()
                    .map(|value| Value::Text(value.clone()))
                    .unwrap_or(Value::Null),
            );
            values.push(
                symbol
                    .visibility
                    .map(|visibility| Value::Text(visibility.as_str().to_owned()))
                    .unwrap_or(Value::Null),
            );
            values.push(Value::Integer(if symbol.is_exported { 1 } else { 0 }));
            values.push(Value::Integer(i64::from(symbol.complexity)));
            values.push(Value::Integer(finished_at));
        }
        let mut rows = statement.query(params_from_iter(values))?;
        while let Some(row) = rows.next()? {
            let symbol_id: i64 = row.get(0)?;
            let symbol_key: String = row.get(1)?;
            let symbol_name: String = row.get(2)?;
            symbols_by_key.insert(symbol_key, (symbol_id, symbol_name));
        }
    }

    let mut relationships_written = 0_u64;
    for relationship in &extracted.relationships {
        if *listed_relationships >= MAX_LISTED_RELATIONSHIPS {
            warnings.push(format!(
                "relationship limit of {MAX_LISTED_RELATIONSHIPS} reached; remaining relationships in `{relative}` were not written"
            ));
            break;
        }
        if write_relationship(
            transaction,
            file_id,
            relative,
            relationship,
            &symbols_by_key,
            finished_at,
            warnings,
        )? {
            relationships_written += 1;
            *listed_relationships += 1;
        }
    }

    Ok((extracted.symbols.len() as u64, relationships_written))
}

fn write_relationship(
    transaction: &Transaction<'_>,
    file_id: i64,
    relative: &str,
    relationship: &ExtractedRelationship,
    symbols_by_key: &HashMap<String, (i64, String)>,
    finished_at: i64,
    warnings: &mut Vec<String>,
) -> Result<bool, rusqlite::Error> {
    let source_symbol_id: Option<i64> = match &relationship.source_symbol_key {
        Some(key) => match symbols_by_key.get(key.as_str()) {
            Some((id, _)) => Some(*id),
            None => {
                warnings.push(format!(
                    "skipped a {} relationship from unknown source symbol `{key}` in `{relative}`",
                    relationship.kind.as_str()
                ));
                return Ok(false);
            }
        },
        None => None,
    };
    if source_symbol_id.is_none()
        && !matches!(
            relationship.kind,
            aether_extractors::RelationshipKind::Imports
                | aether_extractors::RelationshipKind::Exports
                | aether_extractors::RelationshipKind::Contains
        )
    {
        warnings.push(format!(
            "skipped a {} relationship without a source symbol in `{relative}`",
            relationship.kind.as_str()
        ));
        return Ok(false);
    }

    let (target_symbol_id, target_file_id, target_name): (
        Option<i64>,
        Option<i64>,
        Option<String>,
    ) = if let Some(target_key) = &relationship.target_symbol_key {
        match symbols_by_key.get(target_key.as_str()) {
            Some((target_id, target_name)) => {
                let name = if relationship.target_name.trim().is_empty() {
                    target_name.clone()
                } else {
                    relationship.target_name.clone()
                };
                (Some(*target_id), Some(file_id), Some(name))
            }
            None => {
                let name = relationship.target_name.trim();
                if name.is_empty() {
                    warnings.push(format!(
                            "skipped a {} relationship to unknown symbol key `{target_key}` in `{relative}`",
                            relationship.kind.as_str()
                        ));
                    return Ok(false);
                }
                (None, None, Some(name.to_owned()))
            }
        }
    } else {
        let name = relationship.target_name.trim();
        if name.is_empty() {
            warnings.push(format!(
                "skipped a {} relationship with an empty target name in `{relative}`",
                relationship.kind.as_str()
            ));
            return Ok(false);
        }
        (None, None, Some(name.to_owned()))
    };

    let source_line = relationship.source_line.map(i64::from);
    let confidence = f64::from(relationship.confidence.clamp(0.0, 1.0));
    let mut insert_relationship = transaction.prepare_cached(
        "INSERT OR IGNORE INTO relationships
             (source_file_id, source_symbol_id, target_file_id, target_symbol_id,
              kind, target_name, source_line, confidence, evidence, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;
    let changed = insert_relationship.execute(params![
        file_id,
        source_symbol_id,
        target_file_id,
        target_symbol_id,
        relationship.kind.as_str(),
        target_name,
        source_line,
        confidence,
        relationship.evidence.as_deref(),
        finished_at
    ])?;
    Ok(changed > 0)
}

fn language_stats_json(
    transaction: &Transaction<'_>,
    repo_id: &str,
) -> Result<String, rusqlite::Error> {
    let mut statement = transaction.prepare(
        "SELECT language, COUNT(*), COALESCE(SUM(line_count), 0)
         FROM files
         WHERE repo_id = ?1 AND deleted_at IS NULL
         GROUP BY language
         ORDER BY language",
    )?;
    let rows = statement.query_map(params![repo_id], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut stats: BTreeMap<String, LanguageStat> = BTreeMap::new();
    for row in rows {
        let (language, files, lines) = row?;
        stats.insert(language, LanguageStat { files, lines });
    }
    serde_json::to_string(&stats)
        .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))
}

#[derive(Serialize)]
struct LanguageStat {
    files: i64,
    lines: i64,
}

fn path_to_forward_slashes(path: &Path) -> Option<String> {
    let raw = path.to_str()?;
    let value = raw.replace('\\', "/");
    if value.is_empty() { None } else { Some(value) }
}

fn is_generated_source(relative: &str, source: &str) -> bool {
    let lower_path = relative.to_ascii_lowercase();
    let name = lower_path.rsplit('/').next().unwrap_or(&lower_path);
    if name.starts_with("min.")
        || name.contains(".min.")
        || name.contains(".generated.")
        || name.contains("_generated.")
        || name.ends_with(".g.ts")
        || name.ends_with(".g.rs")
    {
        return true;
    }
    let limit = source.len().min(2_048);
    let Some(head) = source.get(..limit) else {
        return false;
    };
    let lower = head.to_ascii_lowercase();
    lower.contains("@generated")
        || (lower.contains("code generated") && lower.contains("do not edit"))
}

fn mtime_ns(metadata: &fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| i64::try_from(duration.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn make_run_id(repo_id: &str, started_at: i64) -> String {
    let counter = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(repo_id.as_bytes());
    hasher.update(started_at.to_le_bytes());
    hasher.update(std::process::id().to_le_bytes());
    hasher.update(counter.to_le_bytes());
    hasher.update(nanos.to_le_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("run_{}", &digest[..24])
}

fn push_warning(warnings: &mut Vec<String>, omitted: &mut u64, message: String) {
    if warnings.len() < MAX_WARNINGS_PER_REPOSITORY {
        warnings.push(message);
    } else {
        *omitted = omitted.saturating_add(1);
    }
}

fn sqlite_error(path: &Path, source: rusqlite::Error) -> IndexError {
    IndexError::Storage(StorageError::Sqlite {
        path: path.to_path_buf(),
        source,
    })
}

fn count_to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn truncate_text(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_owned()
    } else {
        let mut result: String = value.chars().take(max_chars).collect();
        result.push('…');
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    #[test]
    fn generated_source_heuristic_uses_path_and_header_markers() {
        assert!(is_generated_source(
            "src/api.generated.ts",
            "export const x = 1;"
        ));
        assert!(is_generated_source("src/api.min.js", "var a=1;"));
        assert!(is_generated_source("src/model.g.rs", "pub struct X;"));
        assert!(is_generated_source(
            "src/lib.rs",
            "// @generated by tool\npub fn x() {}"
        ));
        assert!(is_generated_source(
            "src/lib.rs",
            "// Code generated by tool. DO NOT EDIT.\npub fn x() {}"
        ));
        assert!(!is_generated_source(
            "src/rate_limit.rs",
            "/// Limits requests per client.\npub fn rate_limit() {}"
        ));
    }

    #[test]
    fn stale_runs_are_marked_failed_while_fresh_runs_continue() {
        let mut db = Database::open_in_memory(5_000).expect("memory db");
        let now = 1_800_000_000_i64;
        {
            let connection = db.connection_mut();
            connection
                .execute(
                    "INSERT INTO repositories
                         (id, kind, path, name, created_at, updated_at, last_indexed_at, index_status)
                     VALUES ('repo_a', 'git', '/tmp/a', 'a', ?1, ?1, NULL, 'indexing'),
                            ('repo_b', 'git', '/tmp/b', 'b', ?1, ?1, ?2, 'indexing')",
                    params![now - 500, now - 400],
                )
                .expect("insert repositories");
            connection
                .execute(
                    "INSERT INTO index_runs
                         (id, repo_id, mode, status, started_at, heartbeat_at, tool_version)
                     VALUES ('run_stale', 'repo_a', 'full', 'running', ?1, ?1, '0.1.0'),
                            ('run_fresh', 'repo_b', 'full', 'running', ?1, ?2, '0.1.0')",
                    params![now - 500, now - 10],
                )
                .expect("insert runs");
        }

        let recovered = recover_stale_runs(&mut db, now).expect("recover stale runs");
        assert_eq!(recovered, 1);

        let stale_status: String = db
            .connection()
            .query_row(
                "SELECT status FROM index_runs WHERE id = 'run_stale'",
                [],
                |row| row.get(0),
            )
            .expect("stale run status");
        let fresh_status: String = db
            .connection()
            .query_row(
                "SELECT status FROM index_runs WHERE id = 'run_fresh'",
                [],
                |row| row.get(0),
            )
            .expect("fresh run status");
        let repo_a_status: String = db
            .connection()
            .query_row(
                "SELECT index_status FROM repositories WHERE id = 'repo_a'",
                [],
                |row| row.get(0),
            )
            .expect("repo_a status");
        let repo_b_status: String = db
            .connection()
            .query_row(
                "SELECT index_status FROM repositories WHERE id = 'repo_b'",
                [],
                |row| row.get(0),
            )
            .expect("repo_b status");
        assert_eq!(stale_status, "failed");
        assert_eq!(fresh_status, "running");
        assert_eq!(repo_a_status, "failed");
        assert_eq!(repo_b_status, "indexing");
    }
}
