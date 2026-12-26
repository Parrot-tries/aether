# SQLite Schema v1

**Current phase:** Phase 1 — Indexing and keyword search.
**Goal of this document:** define schema version 1 completely: tables, columns, constraints, indexes, identity rules, write transactions, recovery, and the exact DDL. The canonical DDL is `crates/aether-core/src/storage/schema_v1.sql`, embedded into `aether-core` at compile time. Section 10 reproduces it verbatim.

Implementation: `crates/aether-core/src/storage/` owns opening/migration; Phase 1 index writes and transactions live in `crates/aether-core/src/index.rs`, and keyword queries live in `crates/aether-core/src/search.rs`. The schema itself is unchanged from Phase 0.

## 1. Why SQLite

- **One local file, no service.** The index is private, portable, and easy to back up or delete. There is no daemon or database server to secure.
- **Real transactions and joins.** Files, symbols, relationships, embeddings, and findings have many-to-one and many-to-many relationships. Partial indexes and foreign-key cascades keep integrity enforceable by the database.
- **WAL snapshots.** Readers use the last committed snapshot while one writer builds the next repository batch. Search stays responsive during indexing and never sees half a repository.
- **FTS5 and JSON1 in the bundled build.** Keyword search does not need an external engine. JSON validity checks protect evidence blobs. `rusqlite` is built with bundled SQLite, so users do not install a system library.
- **Why not redb in v1.** redb is a good embedded key-value store, but it would require hand-building secondary indexes, foreign-key behavior, full-text search, and SQL tooling for support. SQLite covers all of these now. Switching would only be justified by measured write-concurrency limits outside the single-user target, and would happen behind storage APIs, not in the schema.

Connection setup in `Database::open`:

| Pragma | Value | Reason |
|---|---|---|
| `journal_mode` | `WAL` | Snapshot readers; crash-safe write-ahead log; in-memory DBs report `memory` |
| `synchronous` | `NORMAL` | Consistent across application and OS crashes; only an OS/power write-cache loss can lose the last transaction, never corrupt the database |
| `foreign_keys` | `ON` | Cascades and orphan rejection are enforced |
| `busy_timeout` | `storage.busy_timeout_ms` (default 5000) | Second process waits for a writer instead of failing immediately |
| `temp_store` | `MEMORY` | Small temporary B-trees stay off disk |
| `mmap_size` | 268,435,456 bytes | Faster reads for larger indexes on 64-bit systems; advisory |

`Database::open` sets only the connection-local busy timeout and foreign-key enforcement before checking `PRAGMA user_version`. It enables WAL and the other persistent settings only after the version is known to be supported, so a database written by a newer build is rejected without modifying its file.

`PRAGMA user_version` is the authoritative schema version. `meta.schema_version` mirrors it for tools.

## 2. Conventions

- Every ordinary table is `STRICT`; every column has one of SQLite's strict types. Invalid types are rejected instead of silently coerced.
- Timestamps (`*_at`) are signed seconds since the Unix epoch, UTC.
- File modification times (`mtime_ns`) are signed nanoseconds since the Unix epoch. They fit in signed 64-bit integers until 2262.
- Line numbers are one-based. Columns and byte offsets are zero-based. `end_*` positions are inclusive for lines/columns and one-past-last for `end_byte`.
- File paths in `files.path` are repository-relative and use `/` on every platform. Repository paths are absolute and stored as the platform path string.
- JSON columns are `TEXT` with `CHECK (json_valid(column))` and defaults of `'{}'`. They hold evidence and summaries, never substitute for queryable columns.
- `deleted_at IS NULL` means active. Soft-deleted rows remain for history until garbage collection.
- Integer primary keys are internal row handles, not public identifiers. Hard-deleted IDs may be reused after garbage collection.

## 3. Identity and soft deletion

| Entity | Identity | Stability rule |
|---|---|---|
| Repository | Text `repositories.id`, planned as `repo_` + first 32 hex characters of SHA-256 of the canonical repository path | Stable while the repository stays at the same canonical path. A moved repository is a new repository in v1. |
| File | Integer `files.id` plus natural key `(repo_id, path)` | Phase 1 upserts by natural key, preserving `id` while the path exists in the repository. A rename creates a new row; move detection is not in v1. |
| Symbol | Integer `symbols.id` plus natural key `(file_id, symbol_key)` | `symbol_key` is built from lexical scope, kind, name, and a disambiguating ordinal. Upsert preserves `id` across body edits and across extraction of other symbols. A symbol that disappears is soft-deleted; if it reappears before garbage collection, the same row is revived. |
| Relationship | Expression index over source, kind, target, and source line | Edges are rebuilt per source file in the same transaction; they are not durable identities. |
| Embedding | `(symbol_id, model, model_version)` or `(file_id, model, model_version)` | Replaced when content changes. Derived data, never authoritative. |
| Analysis run | Text `analysis_runs.id` | One run is immutable after completion. |
| Finding | Integer `id`, plus `(run_id, finding_key)` | `finding_key` is deterministic from rule, location, and evidence. The same finding in a later run keeps its key but is a new row in the new run. |

## 4. Tables

### `meta`

Small key/value metadata. Not for hot data. Seeded with `schema_version = '1'` during migration.

### `repositories`

One row per indexed Git repository or plain folder.

| Column | Meaning |
|---|---|
| `id`, `kind`, `path`, `name` | Identity and display. `path` is unique. `kind` is `git` or `folder`. |
| `git_remote` | Sanitized remote URL (credentials and userinfo removed before storage). Never fetched by Aether. |
| `git_branch`, `head_commit` | Branch and commit SHA observed at the last successful index. |
| `language_stats_json` | Per-language file/line counts for status and reports. |
| `index_status` | `pending`, `indexing`, `ready`, or `failed`. |
| `last_error` | Last indexing error, cleared on success. |
| `created_at`, `updated_at`, `last_indexed_at`, `deleted_at` | Lifecycle timestamps. |

Index: `idx_repositories_status` on active rows by status.

### `index_runs`

Append-only attempt history. One row per repository index run.

| Column | Meaning |
|---|---|
| `id`, `repo_id`, `mode`, `status` | Run key, repository, `full`/`incremental`, and `running`/`completed`/`failed`/`cancelled`. |
| `owner_pid` | Process ID for diagnostics. Not used as a lock. |
| `started_at`, `heartbeat_at`, `finished_at` | Liveness and duration. A running run refreshes `heartbeat_at`; recovery marks stale runs failed. |
| `files_seen`, `files_indexed`, `files_skipped`, `files_removed` | Run counters. |
| `error`, `tool_version` | Failure text and producing version. |

Indexes: `idx_index_runs_repo_started (repo_id, started_at DESC)` for history; partial `idx_index_runs_running (heartbeat_at) WHERE status = 'running'` for recovery. Constraints require `heartbeat_at >= started_at` and `finished_at >= started_at` when finished.

### `files`

One row per indexed, non-binary, supported source file that is or was in the index.

| Column | Meaning |
|---|---|
| `repo_id`, `path`, `language` | Owner, repository-relative POSIX path, lowercase language name. |
| `content_hash` | SHA-256 hex (64 chars) of the exact bytes parsed. |
| `size_bytes`, `mtime_ns`, `line_count` | Stat and size metadata. |
| `is_generated` | Extractor/indexer classification for generated files. |
| `indexed_at`, `deleted_at` | Last successful index and soft-delete time. |

Natural key: `UNIQUE (repo_id, path)`. Indexes: `(repo_id, language)` active rows for language/repository facets; partial `content_hash` for duplicate lookup; partial `deleted_at` for garbage collection.

### `symbols`

Named declarations: functions, methods, types, modules, fields, and related kinds.

| Column | Meaning |
|---|---|
| `file_id`, `symbol_key` | Owner and stable-per-file key. Unique together. |
| `name`, `qualified_name` | Unqualified and display-qualified names. |
| `kind` | One of: `function`, `method`, `class`, `struct`, `enum`, `trait`, `interface`, `type_alias`, `module`, `namespace`, `constant`, `static`, `variable`, `macro`, `union`, `protocol`, `field`, `property`, `constructor`, `other`. |
| `language` | Denormalized for filtering without a join to `files`. |
| `start_line`, `start_column`, `end_line`, `end_column` | Source range. |
| `start_byte`, `end_byte` | Byte range, used to slice exact evidence. |
| `signature`, `documentation` | Declaration signature without body; doc text with comment markers removed. |
| `visibility` | `public`, `protected`, `private`, `internal`, or null when not expressed. |
| `is_exported` | Whether the symbol is exported from its module/package. |
| `complexity` | Extractor complexity proxy; `0` means not measured. |
| `updated_at`, `deleted_at` | Lifecycle. |

Indexes: partial active-row indexes on `name`, `qualified_name`, and `(language, kind)`; partial index on `deleted_at` for garbage collection. The unique `(file_id, symbol_key)` index covers joins from a file to its symbols.

### `symbols_fts` (FTS5 virtual table)

External-content full-text table over `symbols.name`, `symbols.qualified_name`, `symbols.signature`, and `symbols.documentation`, keyed by `content_rowid = 'id'`.

- Tokenizer: `unicode61 tokenchars '_' remove_diacritics 2`. Underscore is a token character, so `rate_limit` is indexed as one token.
- Three triggers keep it synchronized: `AFTER INSERT`, `AFTER DELETE`, and `AFTER UPDATE OF name, qualified_name, signature, documentation`. Updates to other columns (for example `deleted_at`) do not rewrite FTS rows.
- **Search contract:** every query using `symbols_fts` must join `symbols` and `files` and require both `deleted_at IS NULL`. Soft-deleted rows can remain in the FTS index until garbage collection; they must never appear in results.
- Do not use `INSERT OR REPLACE` on `symbols`: replace does not fire delete triggers and would orphan FTS entries. Use `INSERT ... ON CONFLICT DO UPDATE` (which fires the update trigger for changed indexed columns).
- FTS query strings are built from user input as quoted tokens/prefix queries by the query layer, never concatenated raw into `MATCH`, to avoid FTS syntax errors and unintended operators.

### `relationships`

Directed edges. `source_file_id` is always present. `source_symbol_id` is optional for file-level edges (`imports`, `exports`, `contains` at file level).

| Column | Meaning |
|---|---|
| `source_file_id`, `source_symbol_id` | Originating file and optional symbol. |
| `target_file_id`, `target_symbol_id` | Resolved target, when known. |
| `kind` | `contains`, `calls`, `imports`, `exports`, `inherits`, `implements`, `uses`, `references`, `overrides`, `declares`. |
| `target_name` | Name as written, kept for unresolved or later resolution. |
| `source_line` | One-based line of the reference. |
| `confidence` | `0.0..=1.0`; syntactic certainty, lowered for heuristic resolution. |
| `evidence` | Short source snippet or resolution note. |
| `created_at` | Insert time. |

Checks: a null `source_symbol_id` is allowed only for `imports`, `exports`, or `contains`; every edge must identify a target symbol, target file, or target name. Foreign keys: source file/symbol cascade on delete; target file cascades on delete; target symbol sets null if that symbol is hard-deleted. Soft-deleted targets remain referenced until garbage collection; queries must filter both endpoints for active results.

Indexes: `(source_symbol_id, kind)`, `(source_file_id, kind)`, `(target_symbol_id, kind)`, `(target_file_id, kind)`, and partial `(target_name)` where `target_symbol_id IS NULL` for later resolution. A unique expression index prevents duplicate edges while treating nulls consistently:

```sql
CREATE UNIQUE INDEX idx_relationships_identity ON relationships (
    source_file_id, IFNULL(source_symbol_id, 0), kind,
    IFNULL(target_symbol_id, 0), IFNULL(target_file_id, 0),
    IFNULL(target_name, ''), IFNULL(source_line, 0)
);
```

The indexer deletes outgoing edges for a re-indexed source file and inserts fresh rows in the same transaction, so count-only duplicate checks are insufficient for resolution passes that add resolved targets later.

### `embeddings`

Vector storage with explicit owner columns instead of a polymorphic owner id.

| Column | Meaning |
|---|---|
| `symbol_id`, `file_id` | Exactly one is non-null (`CHECK ((symbol_id IS NOT NULL) + (file_id IS NOT NULL) = 1)`). |
| `model`, `model_version` | Which model produced the vector. Version is exact, not just a display name. |
| `dimension` | `1..=8192`. |
| `vector` | Packed little-endian `f32` values, exactly `dimension * 4` bytes. Enforced by `CHECK (length(vector) = dimension * 4)`. |
| `content_hash` | SHA-256 of the exact text that was embedded. Prevents reusing a vector after content changes. |
| `created_at` | Write time. |

Unique partial indexes on `(symbol_id, model, model_version)` and `(file_id, model, model_version)` guarantee one vector per owner/model/version. `idx_embeddings_model (model, model_version, dimension)` narrows scans.

Search baseline: filter by model/version and active owner rows, read vectors, compute cosine similarity in Rust. A vector without a current `content_hash` is stale and must not contribute to ranking. ANN acceleration (for example `sqlite-vec`) would be an additive migration; the owning columns and blob encoding do not need to change.

### `analysis_runs`

One row per analysis execution. `scope_json` records selected repositories and options; `summary_json` stores counts/severity summaries; `config_hash` is a 64-character SHA-256 hex digest of the effective analysis configuration so a report can state exactly what produced it. Status values match `index_runs`. Index on `started_at DESC` for recent-run lookup.

### `analysis_findings`

Grounded findings produced by a run.

| Column | Meaning |
|---|---|
| `run_id`, `finding_key` | Owner run and deterministic finding identity. Unique together. |
| `rule_id` | Stable rule identifier, for example `debt.unbounded_retry_loop`. |
| `kind` | `technical_debt`, `inconsistency`, `architecture`, `migration`, `onboarding`, `other`. |
| `severity` | `info`, `low`, `medium`, `high`, `critical`. |
| `repo_id`, `file_id`, `symbol_id` | Optional anchors. Repository cascades; file/symbol set null if hard-deleted. |
| `start_line`, `end_line` | Optional evidence range; `end_line >= start_line`. |
| `title`, `message` | Human-facing finding. |
| `evidence_json` | Exact measured values, matched snippets, related locations, or rule parameters. |
| `created_at`, `deleted_at` | Lifecycle. |

Indexes: `(run_id, severity)` for report assembly, partial `(repo_id, kind)` for active repository views, and `(finding_key)` for tracking a finding across runs. Phase 0 creates no findings. Every future finding must carry non-empty evidence and must never be produced without its rule having read indexed rows.

### `file_git_meta`

Per-file Git context, collected only from local repositories when `git.history` is enabled (Phase 2).

| Column | Meaning |
|---|---|
| `file_id` | Primary key and owner. |
| `last_commit_sha`, `last_author_name`, `last_author_email`, `last_committed_at` | Most recent commit touching the file. Author data remains local and is omitted from reports unless a template explicitly includes it. |
| `history_changes` | Number of changes to the file within the inspected history depth. |
| `history_contributors` | Number of distinct authors within that history. |
| `computed_at` | When the values were computed. `history_*` fields describe the configured depth/window at that time. |

## 5. Transaction and recovery protocols

### 5.1 Repository index run (Phase 1)

The atomic unit for searchable state is one repository's main transaction. Extraction happens outside any write transaction.

1. **Prepare the repository row** (short transaction, committed): insert a new repository as `pending` if it does not exist. Create an `index_runs` row with `status = 'running'`, `started_at`, `heartbeat_at = started_at`, and `owner_pid`. Set the repository to `index_status = 'indexing'`. Previous files and symbols are untouched.
2. **Discover** candidate files, skip unchanged `(size, mtime)` entries, then read, hash, and extract remaining files in parallel using `index.workers` worker threads (`0` selects available parallelism). Results merge in deterministic path order and database writes stay on one thread. While the scan processes files, `index_runs.heartbeat_at` is refreshed by a short separate statement at most every 5 seconds. A run whose heartbeat is older than the stale threshold (120 seconds, `STALE_RUN_SECONDS`) is recoverable by `recover_stale_runs`, which runs at the start of the next index invocation. Progress is reported through callbacks/logs; it is not written to the database.
3. **Main transaction: `BEGIN IMMEDIATE`.**
   - Upsert the repository: status `ready`, `last_indexed_at`, `language_stats_json`, cleared `last_error`. Git metadata fields (`head_commit`, `git_branch`, `git_remote`) are not populated in Phase 1 and stay as stored (null for new rows).
   - For each changed file: upsert by `(repo_id, path)` and preserve its integer id. Soft-delete the file's active symbols, then upsert extracted symbols by `(file_id, symbol_key)`: update fields, clear `deleted_at` (reviving the row and preserving its id). Replace the file's outgoing relationships (delete then insert). Delete any embeddings owned by the rewritten file or its symbols; unchanged files keep their rows.
   - Apply metadata-only updates for files whose hash matched but size/mtime changed.
   - For files that disappeared or could not be read/decoded/extracted in this pass: set `files.deleted_at` and soft-delete their symbols, then delete their embeddings. Their incoming edges from other files remain and are filtered by active-row joins. File-level extraction failures are warnings and do not roll back other files; the previous active rows for a file that now fails are removed so search does not serve stale symbols.
   - Mark the `index_runs` row `completed` with counters and `finished_at = heartbeat_at`.
   - `COMMIT`.
4. **After commit:** the CLI calls `LicenseManager::start_if_needed(now)` only when at least one repository committed. Existing tokens (active, expired, or invalid) are never overwritten. If starting the trial fails after the commit, the index stays committed; JSON reports `trial_error`, human output warns, and the next successful index retries. Embedding catch-up (Section 5.2) is Phase 2; the table exists but Phase 1 writes no embeddings.
5. **On failure:** roll back the main transaction. Previous committed files, symbols, edges, and embeddings remain intact and searchable. In a short transaction mark the run `failed` with `error` and clamped `finished_at`; set the repository back to `ready` if `last_indexed_at` exists, otherwise `failed`, and record `last_error`.
6. **On process crash:** the main transaction is rolled back by SQLite. The initial `indexing` status and `running` run row may remain. Recovery (`recover_stale_runs`, at the start of the next index operation) marks runs with `status = 'running'` and `heartbeat_at < now - STALE_RUN_SECONDS` as `failed` with an interruption message, then sets each affected repository to `ready` when `last_indexed_at` is not null, otherwise `failed`. It never touches files or symbols. Another live indexer is protected by its fresh heartbeat.

Readers always use the last committed files/symbols. A repository with `index_status = 'indexing'` can still serve its previous snapshot; if it has never been indexed it has no rows to return.

### 5.2 Embedding catch-up (Phase 2)

For each symbol or file selected for embedding:

1. Compute or read the embedding outside a transaction (worker call or existing vector).
2. In a short transaction, verify that the owner still exists, is not soft-deleted, and still has the same `content_hash`.
3. Upsert into `embeddings` by the unique owner/model/version key. If verification fails, discard the vector; the catch-up job will revisit it.
4. Commit per batch (`embedding.batch_size`). A crash loses only the uncommitted batch.

A vector is valid only if `embeddings.content_hash` equals the owner's current content hash and `model`/`model_version` match the configured model. Search computes a freshness flag per result set.

### 5.3 Analysis runs (Phase 2+)

1. Insert `analysis_runs` with `status = 'running'`, scope, tool version, and config hash; commit.
2. Read a consistent index snapshot, run rules, and write findings for that `run_id`. Findings are immutable within the run.
3. Commit findings and mark the run `completed` with `summary_json` in one transaction. On failure, roll back findings and mark the run `failed` with the error. A crashed run leaves no findings and is marked failed by the same stale-running recovery rule (analysis runs use their own bounded execution and cleanup).

### 5.4 Soft deletion and garbage collection

- Soft-delete on file removal and repository removal; findings can be soft-deleted when superseded in a later view.
- Garbage collection (planned; not in current Phase 1 scope; default retention 30 days when added) runs in small transactions:
  - hard-delete `files` rows with `deleted_at` older than retention (cascades symbols, relationships, embeddings, git metadata; FTS delete triggers fire);
  - hard-delete `repositories` rows with `deleted_at` older than retention (cascades files and runs);
  - hard-delete `symbols` rows soft-deleted earlier than retention (cascades their outgoing edges; FTS delete triggers fire);
  - delete `analysis_runs` beyond a history limit only if their findings are no longer needed; default is to keep.
- `DELETE` of rows must not be done with `PRAGMA foreign_keys = OFF`. Cascades are the integrity mechanism.
- Soft-deleted rows are never returned by queries. This is enforced in SQL with active-row joins, not only in Rust filters.

## 6. Query patterns and index rationale

Expected Phase 1/2 queries and their access paths:

| Query | Access path |
|---|---|
| Exact symbol name | `idx_symbols_name`, then active-file join |
| Qualified name / prefix | `idx_symbols_qualified_name` or FTS prefix query |
| Keyword over name/docs | `symbols_fts MATCH`, rowid join to `symbols`, active filters |
| Symbols in a repository or language | `files(repo_id)` / `idx_files_repo_language`, join `symbols` by unique `(file_id, symbol_key)` |
| Repository facets | `repositories.path` unique, `idx_files_repo_language` |
| Callers of a symbol | `idx_relationships_target_symbol` plus active source joins |
| Callees of a symbol | `idx_relationships_source_symbol` |
| Unresolved targets | partial `idx_relationships_target_name` |
| Stale embeddings for a file | unique `(symbol_id, model, model_version)` and `files.id` join |
| Latest findings for a run | `idx_findings_run_severity` |
| Finding history | `idx_findings_key` |
| Soft-delete cleanup | partial `deleted_at` indexes |

Index policy: partial indexes on active rows keep the hot indexes smaller when history accumulates. Every foreign-key child lookup used by cascades is indexed by its parent key or a leading prefix (for example `(file_id, symbol_key)` covers `file_id`). Denormalized `symbols.language` avoids a file join for facet counts.

## 7. Migration policy

- The current build supports schema versions `0` (empty file) and `1`. A file with `user_version > 1` is rejected with a message to upgrade Aether before any persistent pragma changes it; it is never opened for writing.
- `0 -> 1` runs inside one `BEGIN IMMEDIATE` transaction: execute `schema_v1.sql`, insert `meta.schema_version`, set `PRAGMA user_version = 1`. Any error rolls back the whole migration, leaving no partial tables and `user_version = 0`.
- Reopening a version 1 database performs no DDL.
- Future migrations are numbered, forward-only, and run in ascending order inside transactions. Before any migration above 1, take an online backup snapshot (SQLite backup API or `VACUUM INTO`) into the data directory, so a failed upgrade has a recoverable copy. Destructive changes require a migration step that copies data before dropping columns/tables.
- Schema changes must keep the open-source query layer compatible with the new version and add migration tests from every prior version fixture.
- `schema_v1.sql` is immutable after release. Changes ship as version 2 migrations, never as edits to v1.

## 8. Verification

Phase 0 storage tests in `aether-core/src/storage` cover:

- opening a nested path creates directories and schema v1; reopening is idempotent and preserves `meta.schema_version`;
- FTS5 insert, update, and delete trigger synchronization;
- foreign-key rejection of orphan symbols and cascading deletion from repository to files and symbols;
- embedding vector-length check, exactly-one-owner check, and finding uniqueness per `(run_id, finding_key)`;
- corrupt database file returns a named error;
- newer `user_version` is rejected and the file bytes are unchanged (still version 99, journal mode not switched);
- a database path that is a directory is rejected.

Phase 1 adds:

- unit test for stale-run recovery (`recover_stale_runs`) with a stale run and a fresh run, including repository status transitions;
- fixture-repository CLI tests exercising the full index protocol: initial `running` run, heartbeat, main transaction commit, symbol/file upserts, soft deletion on removal and failed extraction, outgoing relationship replacement, run counters, and trial start after commit;
- discovery and generated-file unit tests.

Not yet exercised: full main-transaction rollback under an injected mid-transaction failure, embedding catch-up, garbage collection, and Git metadata population.

## 9. Assumptions and trade-offs

- **Single-writer model.** One indexing writer at a time is sufficient for a single-user tool. WAL readers stay fast while the writer works.
- **Repository-level atomicity.** A very large repository makes one large transaction. This is chosen over partial searchable state. Derived embeddings are intentionally outside that transaction and are eventually consistent.
- **Heartbeat recovery depends on the system clock.** On one machine, all processes share the same clock. A large backwards clock jump can delay stale-run detection; it cannot corrupt data, and an explicit maintenance recovery can clear it.
- **Soft-deleted rows cost disk and index space** until garbage collection. Partial indexes keep hot query paths small, and a retention window avoids premature loss of provenance.
- **Exact vector scan is the baseline.** It avoids native ANN dependencies in v1. If measured latency exceeds the search budget, an ANN layer is added without changing ownership columns.
- **No cross-machine sync in the schema.** Team features, if built, will layer sync metadata in commercial crates or additive migrations; core remains a local database.

## 10. Complete DDL (verbatim)

The block below is copied from `crates/aether-core/src/storage/schema_v1.sql`, which is the source of truth.

```sql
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
```
