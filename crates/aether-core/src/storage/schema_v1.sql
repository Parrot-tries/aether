-- Aether SQLite schema, version 1.
--
-- Conventions:
--   * All tables are STRICT; every column has a declared type.
--   * Timestamps are signed seconds since the Unix epoch (UTC).
--   * Byte/line positions are zero-based bytes/columns and one-based lines.
--   * Soft deletion uses deleted_at; garbage collection hard-deletes rows.
--   * IDs: repositories use a stable text ID; files and symbols use integer
--     surrogate keys that are preserved by upsert while their identity is stable.
--   * No trigger or table writes outside the database. This schema is local-only.

-- Small key/value table for non-structural metadata. The authoritative schema
-- version is PRAGMA user_version; schema_version is mirrored here for tools.
CREATE TABLE meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;

-- One row per indexed Git repository or plain folder.
CREATE TABLE repositories (
    id                  TEXT PRIMARY KEY,
    kind                TEXT NOT NULL CHECK (kind IN ('git', 'folder')),
    path                TEXT NOT NULL UNIQUE,
    name                TEXT NOT NULL CHECK (length(name) > 0),
    git_remote          TEXT,              -- sanitized URL: userinfo/credentials removed
    git_branch          TEXT,
    head_commit         TEXT,              -- commit SHA at the last successful index
    language_stats_json TEXT NOT NULL DEFAULT '{}'
                             CHECK (json_valid(language_stats_json)),
    index_status        TEXT NOT NULL DEFAULT 'pending'
                             CHECK (index_status IN ('pending', 'indexing', 'ready', 'failed')),
    last_error          TEXT,
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    last_indexed_at     INTEGER,
    deleted_at          INTEGER
) STRICT;

CREATE INDEX idx_repositories_status
    ON repositories(index_status) WHERE deleted_at IS NULL;

-- Append-only history of index attempts. One run may cover one repository.
-- A running row is committed before extraction so an interrupted run is
-- visible for diagnostics. heartbeat_at is refreshed in a short separate
-- transaction while extraction is active; a run with a stale heartbeat is
-- marked failed by recovery. The searchable repository rows are never changed
-- until the main index transaction commits.
CREATE TABLE index_runs (
    id             TEXT PRIMARY KEY,
    repo_id        TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    mode           TEXT NOT NULL CHECK (mode IN ('full', 'incremental')),
    status         TEXT NOT NULL
                        CHECK (status IN ('running', 'completed', 'failed', 'cancelled')),
    owner_pid      INTEGER,                -- process id of the indexer, for diagnostics
    started_at     INTEGER NOT NULL,
    heartbeat_at   INTEGER NOT NULL,       -- last liveness update while status = 'running'
    finished_at    INTEGER,
    files_seen     INTEGER NOT NULL DEFAULT 0 CHECK (files_seen >= 0),
    files_indexed  INTEGER NOT NULL DEFAULT 0 CHECK (files_indexed >= 0),
    files_skipped  INTEGER NOT NULL DEFAULT 0 CHECK (files_skipped >= 0),
    files_removed  INTEGER NOT NULL DEFAULT 0 CHECK (files_removed >= 0),
    error          TEXT,
    tool_version   TEXT NOT NULL,
    CHECK (heartbeat_at >= started_at),
    CHECK (finished_at IS NULL OR finished_at >= started_at)
) STRICT;

CREATE INDEX idx_index_runs_repo_started ON index_runs(repo_id, started_at DESC);
CREATE INDEX idx_index_runs_running ON index_runs(heartbeat_at) WHERE status = 'running';

-- One row per non-binary, supported source file that was indexed.
-- path is repository-relative and uses '/' as the separator on every platform.
CREATE TABLE files (
    id           INTEGER PRIMARY KEY,
    repo_id      TEXT NOT NULL REFERENCES repositories(id) ON DELETE CASCADE,
    path         TEXT NOT NULL,
    language     TEXT NOT NULL,
    content_hash TEXT NOT NULL CHECK (length(content_hash) = 64), -- SHA-256 hex
    size_bytes   INTEGER NOT NULL CHECK (size_bytes >= 0),
    mtime_ns     INTEGER NOT NULL, -- modification time, Unix epoch nanoseconds
    line_count   INTEGER NOT NULL DEFAULT 0 CHECK (line_count >= 0),
    is_generated INTEGER NOT NULL DEFAULT 0 CHECK (is_generated IN (0, 1)),
    indexed_at   INTEGER NOT NULL,
    deleted_at   INTEGER,
    UNIQUE (repo_id, path)
) STRICT;

CREATE INDEX idx_files_repo_language
    ON files(repo_id, language) WHERE deleted_at IS NULL;
CREATE INDEX idx_files_hash
    ON files(content_hash) WHERE deleted_at IS NULL;
CREATE INDEX idx_files_deleted
    ON files(deleted_at) WHERE deleted_at IS NOT NULL;

-- Functions, types, modules, and other named declarations.
-- symbol_key is stable within a file for an extractor version. It combines
-- lexical scope, kind, name, and a disambiguating ordinal. Re-indexing a file
-- with a changed body preserves the integer id while the key is unchanged.
CREATE TABLE symbols (
    id             INTEGER PRIMARY KEY,
    file_id        INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    symbol_key     TEXT NOT NULL,
    name           TEXT NOT NULL,
    qualified_name TEXT NOT NULL,
    kind           TEXT NOT NULL CHECK (kind IN (
                       'function', 'method', 'class', 'struct', 'enum', 'trait',
                       'interface', 'type_alias', 'module', 'namespace',
                       'constant', 'static', 'variable', 'macro', 'union',
                       'protocol', 'field', 'property', 'constructor', 'other'
                   )),
    language       TEXT NOT NULL,
    start_line     INTEGER NOT NULL CHECK (start_line >= 1),
    start_column   INTEGER NOT NULL CHECK (start_column >= 0),
    end_line       INTEGER NOT NULL CHECK (end_line >= start_line),
    end_column     INTEGER NOT NULL CHECK (end_column >= 0),
    start_byte     INTEGER NOT NULL CHECK (start_byte >= 0),
    end_byte       INTEGER NOT NULL CHECK (end_byte >= start_byte),
    signature      TEXT,
    documentation  TEXT,
    visibility     TEXT CHECK (
                       visibility IS NULL
                       OR visibility IN ('public', 'protected', 'private', 'internal')
                   ),
    is_exported    INTEGER NOT NULL DEFAULT 0 CHECK (is_exported IN (0, 1)),
    complexity     INTEGER NOT NULL DEFAULT 0 CHECK (complexity >= 0),
    updated_at     INTEGER NOT NULL,
    deleted_at     INTEGER,
    UNIQUE (file_id, symbol_key)
) STRICT;

CREATE INDEX idx_symbols_name
    ON symbols(name) WHERE deleted_at IS NULL;
CREATE INDEX idx_symbols_qualified_name
    ON symbols(qualified_name) WHERE deleted_at IS NULL;
CREATE INDEX idx_symbols_language_kind
    ON symbols(language, kind) WHERE deleted_at IS NULL;
CREATE INDEX idx_symbols_deleted
    ON symbols(deleted_at) WHERE deleted_at IS NOT NULL;

-- Full-text keyword index over symbol metadata. It is an external-content FTS5
-- table kept in sync by the triggers below. Soft-deleted symbols are filtered
-- by joins on symbols.deleted_at; hard deletes are handled by the delete trigger.
-- tokenchars '_' keeps snake_case identifiers as single tokens.
CREATE VIRTUAL TABLE symbols_fts USING fts5(
    name,
    qualified_name,
    signature,
    documentation,
    content = 'symbols',
    content_rowid = 'id',
    tokenize = 'unicode61 tokenchars ''_'' remove_diacritics 2'
);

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
END;

-- Directed edges between symbols, or from a file when the source is file-level
-- (for example an import). Unresolved targets keep target_name so later passes
-- can resolve them without losing evidence.
CREATE TABLE relationships (
    id               INTEGER PRIMARY KEY,
    source_file_id   INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    source_symbol_id INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
    target_file_id   INTEGER REFERENCES files(id) ON DELETE CASCADE,
    target_symbol_id INTEGER REFERENCES symbols(id) ON DELETE SET NULL,
    kind             TEXT NOT NULL CHECK (kind IN (
                         'contains', 'calls', 'imports', 'exports', 'inherits',
                         'implements', 'uses', 'references', 'overrides', 'declares'
                     )),
    target_name      TEXT,
    source_line      INTEGER CHECK (source_line IS NULL OR source_line >= 1),
    confidence       REAL NOT NULL DEFAULT 1.0 CHECK (confidence >= 0.0 AND confidence <= 1.0),
    evidence         TEXT,
    created_at       INTEGER NOT NULL,
    CHECK (source_symbol_id IS NOT NULL OR kind IN ('imports', 'exports', 'contains')),
    CHECK (target_symbol_id IS NOT NULL OR target_file_id IS NOT NULL OR target_name IS NOT NULL)
) STRICT;

CREATE INDEX idx_relationships_source_symbol ON relationships(source_symbol_id, kind);
CREATE INDEX idx_relationships_source_file ON relationships(source_file_id, kind);
CREATE INDEX idx_relationships_target_symbol ON relationships(target_symbol_id, kind);
CREATE INDEX idx_relationships_target_file ON relationships(target_file_id, kind);
CREATE INDEX idx_relationships_target_name ON relationships(target_name)
    WHERE target_symbol_id IS NULL;

-- NULLs compare as distinct in a plain UNIQUE constraint, so the identity
-- columns are coalesced in an expression index. Rewriting one file deletes its
-- outgoing edges before inserting fresh rows.
CREATE UNIQUE INDEX idx_relationships_identity ON relationships (
    source_file_id,
    IFNULL(source_symbol_id, 0),
    kind,
    IFNULL(target_symbol_id, 0),
    IFNULL(target_file_id, 0),
    IFNULL(target_name, ''),
    IFNULL(source_line, 0)
);

-- Embeddings are stored as packed little-endian f32 values: 4 * dimension bytes.
-- Exactly one of symbol_id or file_id is set. There is no foreign key on a
-- polymorphic owner because the two owner columns are explicit.
-- Phase 2 searches this table by exact cosine similarity after filtering by
-- model; sqlite-vec can be added later without changing the owning columns.
CREATE TABLE embeddings (
    id           INTEGER PRIMARY KEY,
    symbol_id    INTEGER REFERENCES symbols(id) ON DELETE CASCADE,
    file_id      INTEGER REFERENCES files(id) ON DELETE CASCADE,
    model        TEXT NOT NULL CHECK (length(model) > 0),
    model_version TEXT NOT NULL CHECK (length(model_version) > 0),
    dimension    INTEGER NOT NULL CHECK (dimension BETWEEN 1 AND 8192),
    vector       BLOB NOT NULL,
    content_hash TEXT NOT NULL CHECK (length(content_hash) = 64),
    created_at   INTEGER NOT NULL,
    CHECK ((symbol_id IS NOT NULL) + (file_id IS NOT NULL) = 1),
    CHECK (length(vector) = dimension * 4)
) STRICT;

CREATE UNIQUE INDEX idx_embeddings_symbol_model
    ON embeddings(symbol_id, model, model_version) WHERE symbol_id IS NOT NULL;
CREATE UNIQUE INDEX idx_embeddings_file_model
    ON embeddings(file_id, model, model_version) WHERE file_id IS NOT NULL;
CREATE INDEX idx_embeddings_model
    ON embeddings(model, model_version, dimension);

-- One analysis execution. scope_json records the repository set and options so
-- reports can state exactly what was analysed.
CREATE TABLE analysis_runs (
    id            TEXT PRIMARY KEY,
    started_at    INTEGER NOT NULL,
    finished_at   INTEGER,
    status        TEXT NOT NULL
                      CHECK (status IN ('running', 'completed', 'failed', 'cancelled')),
    scope_json    TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(scope_json)),
    tool_version  TEXT NOT NULL,
    config_hash   TEXT NOT NULL CHECK (length(config_hash) = 64),
    summary_json  TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(summary_json)),
    error         TEXT
) STRICT;

CREATE INDEX idx_analysis_runs_started ON analysis_runs(started_at DESC);

-- Grounded findings. Every finding references a run and carries the rule and
-- evidence that produced it. finding_key is deterministic for the same rule,
-- location, and evidence, so history across runs can be compared. Rows are
-- immutable within a run and are never generated without index evidence.
CREATE TABLE analysis_findings (
    id            INTEGER PRIMARY KEY,
    run_id        TEXT NOT NULL REFERENCES analysis_runs(id) ON DELETE CASCADE,
    finding_key   TEXT NOT NULL,
    rule_id       TEXT NOT NULL,
    kind          TEXT NOT NULL CHECK (kind IN (
                      'technical_debt', 'inconsistency', 'architecture',
                      'migration', 'onboarding', 'other'
                  )),
    severity      TEXT NOT NULL CHECK (severity IN ('info', 'low', 'medium', 'high', 'critical')),
    repo_id       TEXT REFERENCES repositories(id) ON DELETE CASCADE,
    file_id       INTEGER REFERENCES files(id) ON DELETE SET NULL,
    symbol_id     INTEGER REFERENCES symbols(id) ON DELETE SET NULL,
    start_line    INTEGER CHECK (start_line IS NULL OR start_line >= 1),
    end_line      INTEGER CHECK (end_line IS NULL OR end_line >= start_line),
    title         TEXT NOT NULL,
    message       TEXT NOT NULL,
    evidence_json TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(evidence_json)),
    created_at    INTEGER NOT NULL,
    deleted_at    INTEGER,
    UNIQUE (run_id, finding_key)
) STRICT;

CREATE INDEX idx_findings_run_severity ON analysis_findings(run_id, severity);
CREATE INDEX idx_findings_repo ON analysis_findings(repo_id, kind) WHERE deleted_at IS NULL;
CREATE INDEX idx_findings_key ON analysis_findings(finding_key);

-- Git context per file. Personal author data stays in the local database only
-- and is never included in reports unless a report template explicitly asks.
-- history_* fields describe the configured history window at computed_at.
CREATE TABLE file_git_meta (
    file_id              INTEGER PRIMARY KEY REFERENCES files(id) ON DELETE CASCADE,
    last_commit_sha      TEXT,
    last_author_name     TEXT,
    last_author_email    TEXT,
    last_committed_at    INTEGER,
    history_changes      INTEGER NOT NULL DEFAULT 0 CHECK (history_changes >= 0),
    history_contributors INTEGER NOT NULL DEFAULT 0 CHECK (history_contributors >= 0),
    computed_at          INTEGER NOT NULL
) STRICT;
