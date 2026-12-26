# Phase 1 — Indexing and Basic Search: Status and Verification

**Current phase:** Phase 1 — Indexing and keyword search.
**Status:** complete for the scope below. Phase 0 remains complete; its historical plan is in [phase-0-plan.md](phase-0-plan.md).

## 1. Implemented scope

### Repository discovery and walking

- `aether-core::discovery` finds Git repositories (`.git` directory or gitfile) under configured roots or CLI paths, stops at each repository root, deduplicates canonical paths, and returns sorted results with warnings for unreadable directories or roots with no Git repositories.
- A plain folder is indexed only when `index.include_non_git = true` and the root itself did not yield a Git repository.
- The walker uses the `ignore` crate: `.gitignore` (when `respect_gitignore` is on), `.aetherignore` (when `respect_aetherignore` is on), hidden-file policy, symlink policy, and `.git` / nested-repository exclusion. `require_git` is off so `.gitignore` also applies to plain folder repositories.
- The file-size limit is configurable from 1 KiB to 1 GiB through `max_file_size_kb`; files above the limit are counted and skipped. Binary files are detected by NUL bytes in the first 8 KiB. Invalid UTF-8 and parse failures are counted, warned about, and leave no active index rows.

### Extractors

- `aether-extractors` ships tree-sitter extractors for Rust, TypeScript/TSX, and Python through `builtin_registry()`.
- Every extractor rejects a parse tree with syntax errors or missing nodes (`root.has_error()`) instead of returning partial symbols.
- Symbols include stable `symbol_key` values (`scope:kind:name:ordinal`), `qualified_name`, ranges, signatures, documentation, visibility, export flag, and a complexity proxy. Relationships include imports, calls, lexical containment, inheritance, and implementation where the language exposes them.
- JavaScript is detected but has no Phase 1 extractor; detected JavaScript files are counted as unsupported with a warning. Ruby, Lua, and Go are likewise detected and skipped with a warning. Unknown extensions are ignored.
- There are no regex-only extractors.

### Incremental index engine

- Indexing logic lives in `aether-core::index` (`crates/aether-core/src/index.rs`).
- For each repository, a short transaction creates or updates the repository row, inserts a `running` `index_runs` row with `owner_pid`, and sets `index_status = 'indexing'`.
- Files are walked and processed one at a time. A file whose active row has the same `(size_bytes, mtime_ns)` is skipped without reading. Otherwise the file is read and SHA-256 hashed; an equal hash only updates `mtime_ns`/`size_bytes`/`indexed_at`. A changed or missing row is re-extracted.
- Extraction happens outside the main write transaction. `index_runs.heartbeat_at` is refreshed in a short statement at most every 5 seconds while files are being processed. `recover_stale_runs` marks runs with heartbeats older than 120 seconds as failed and restores/updates repository status.
- One `BEGIN IMMEDIATE` transaction per repository:
  - upserts changed files by `(repo_id, path)` and preserves integer IDs;
  - soft-deletes symbols no longer emitted, then upserts new symbols by `(file_id, symbol_key)` (reviving soft-deleted rows with the same key);
  - deletes embeddings for a rewritten file and its symbols;
  - replaces all outgoing relationships for the file;
  - applies metadata-only updates for hash-equal files;
  - soft-deletes files that disappeared or failed to extract, together with their symbols and embeddings;
  - writes `language_stats_json`, marks the repository `ready`, and completes the run with counters;
  - commits.
- On a transaction/storage failure, the main transaction rolls back and a separate short transaction marks the run and repository failed. File-level extraction failures do not roll back other files; they are warnings and leave that file's active rows removed.
- Relationships with an unknown source symbol key (an extractor defect) are skipped with an explicit warning. Duplicate symbol keys from an extractor abort the repository commit as an error.
- The same physical repository is never cloned into multiple repository rows. Git history metadata (`head_commit`, `git_branch`, `git_remote`, `file_git_meta`) is not collected in Phase 1.

### Search

- `aether-core::search` exposes `search_symbols`, `SearchFilters`, `SearchResult`, and `SearchResults`.
- User input is reduced to lowercase alphanumeric/underscore tokens (bounded to 12 terms of 64 characters). FTS syntax characters never reach `MATCH`. Terms become quoted prefix queries joined with `OR`.
- Filters: language, symbol kind, repository name or stable ID, and limit (default `search.default_limit`, bounded by `search.max_limit`). Invalid kind, language, limit, or an empty-token query returns a typed error with exit code 2.
- Results join `symbols_fts`, `symbols`, `files`, and `repositories`, and require `deleted_at IS NULL` on all three owning tables.
- Ordering is BM25 descending with deterministic tie-breaks (`repo_id`, path, start line, symbol id). Scores are scaled relative to the best hit so the top result is `1.0`.
- Search does not yet traverse relationship edges, do exact qualified-name structural lookup, or use embeddings.

### CLI and trial gate

- `aether index [PATH ...] [--force] [--json]` discovers and indexes configured roots, or the given positional paths. Progress goes to stderr; the final report goes to stdout. `--force` re-extracts every active supported file and records mode `full`.
- `aether search QUERY [--limit N] [--language LANGUAGE] [--repo REPO] [--kind KIND] [--json]` prints ranked results or a calm no-results/hint message.
- `aether status` reports the Phase 1 build (`phase_1_indexing_and_search`), indexing/search capabilities, storage counts, and next steps.
- The trial starts only after `index_repositories` returns a report with at least one committed repository. No discovery failure, transaction failure, or `search`/`status`/`config` command starts the trial.
- If the index commits but trial start fails, the index result is still returned with a `trial_error` field in JSON (or a warning in human output); the next successful index retries. Later indexes never overwrite an existing active, expired, or invalid token.
- Exit codes: `0` success, `1` runtime/storage/commit failure, `2` configuration, argument, no-root/no-repository, or invalid search input. Exit code 3 (`not_implemented`) was removed in Phase 1.

## 2. Verification summary

Verified on the development machine (Windows, Rust 1.100.1, `x86_64-pc-windows-gnu`, bundled SQLite) after the Phase 1 changes:

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | Pass |
| `cargo test --workspace --all-targets` | Pass: 87 tests, 0 failed |
| `cargo build --release -p aether-cli` | Pass |
| `cargo doc --workspace --no-deps` with `RUSTDOCFLAGS="-D warnings"` | Pass |
| Fixture-repository CLI tests | Pass: all three Phase 1 integration tests |

Test distribution: CLI unit 11, CLI Phase 0 integration 14, CLI Phase 1 integration 3, core 35, extractors unit 4, extractor integration 7, license 13.

The Phase 1 fixture tests create Git repositories and a plain folder in temporary directories and cover:

- Rust, TypeScript, and Python extraction into searchable symbols;
- `.gitignore`, `.aetherignore`, hidden files, nested `.git` directories, and plain folder enablement;
- binary, oversized, unsupported-language, and syntax-broken files with warnings/counts and absence from search;
- first index mode `full`, second index mode `incremental` with zero writes, and SHA-256 confirmation after edits;
- single-file updates, deleting a file, corrupting a previously indexed file (stale rows removed), repairing it, and `--force`;
- filters by language, kind, repository name, and stable repo ID, plus invalid filter/limit/query errors;
- trial not started before index, not started on discovery failure, active exactly after the first successful index, not reset by later indexes, and never overwritten when the token is corrupted;
- human output, JSON envelopes, and stderr progress.

Unit coverage added for repository discovery, safe FTS tokenization, generated-file heuristic, stale-run recovery, and extractor failure on syntax errors.

CI on GitHub-hosted Ubuntu, macOS, and Windows runners passed on `main` after the repository was pushed to GitHub. The workflow runs the test matrix on all three systems plus a documentation build job.

Not verified or not implemented in Phase 1:

- MSVC linking on this machine (no Visual Studio linker installed); the GNU toolchain was used.
- Performance targets: the Criterion harness in `crates/aether-core/benches/` (`cargo bench -p aether-core`) measures the main indexing and keyword-search paths. A release-profile run on 2026-12-26 met the targets on the measured corpora: on a 1,998,332-line target-scale corpus, cold index mean 54.09 s (< 90 s), common-keyword search 586 µs unfiltered / 62.56 ms Rust-filtered / 714 µs Python-filtered with limit 50, and unique-symbol search 693 µs (all < 80 ms). On a 70,000-line corpus, incremental re-index means were 62.65 ms unchanged and 88.52 ms for one changed file (< 3 s). Incremental indexing was not rerun at target scale. The earlier pre-optimization 2M-line CLI baseline (165.8 s cold index and 359.8–646.9 ms common search) remains in [architecture.md](architecture.md#7-performance-approach-and-benchmarks) for comparison. These are single-machine measurements, not guaranteed performance.
- Full index-transaction rollback under an injected mid-transaction failure (rollback behavior relies on SQLite transactions; stale-run recovery and failed initial-run status are tested).
- Embeddings, semantic/hybrid ranking, structural relationship traversal, reports, watcher/daemon, Git history metadata, the desktop app, and subscription verification.

## 3. Deliberate Phase 1 non-goals

- Streaming commits for repositories whose changed-file set does not fit in memory; changed extracted files are held until the repository commit.
- Garbage collection of soft-deleted rows (rows remain for history; no purge command yet).
- Cross-file relationship resolution (edges keep `target_name` when the target is not in the same file).
- JavaScript/Ruby/Lua/Go extractors; these are detected as unsupported.
- Static analysis, reports, embeddings, and all commercial features.
