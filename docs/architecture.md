# Aether Architecture

**Current phase:** Phase 1 — Indexing and keyword search (Phase 0 foundation complete).
**Goal of this document:** define the complete target workspace, explain every crate and module, fix the major technical decisions, and state which parts exist now and which are planned.

## 1. Product constraints that shape the design

1. **Local-first and private.** Indexing, storage, extraction, search, analysis, and reports run on the user's machine. No core code opens a network connection. No source text, repository name, path, or embedding leaves the machine unless the user enables a future opt-in feature and confirms it. No such feature exists in this build.
2. **Offline trial.** The trial starts locally at the first successful index commit. There is no account service and no phone-home check during the trial.
3. **Never corrupt the index.** Schema changes and searchable index writes use SQLite transactions. Derived artifacts that cannot fit in one transaction (embeddings) are written in idempotent batches after the structural commit.
4. **Fast enough to feel invisible.** Targets: cold index of 2 million lines under 90 s, incremental re-index under 3 s, common search under 80 ms, resident indexer/daemon under 1.5 GB.
5. **Understandable years later.** Open-source code uses ordinary Rust, SQLite, TOML, and Markdown. The commercial tier adds separate crates; it does not fork the core.
6. **Grounded output.** Analysis and reports cite indexed rows (file, symbol, line, rule, evidence). A missing extractor or stale embedding is reported as missing, never as an empty successful result.

## 2. System context

```mermaid
flowchart LR
    User["User"] --> CLI["aether CLI"]
    User --> Desktop["Aether Desktop (Phase 3)"]
    CLI --> Engine["aether-core library"]
    Desktop --> Engine
    Engine --> DB[("aether.db (SQLite)")]
    Engine --> Git["Local Git repositories (metadata via libgit2 planned)"]
    Engine --> Worker["Python embedding worker (Phase 2)"]
    Engine --> FS["Configured roots + .gitignore/.aetherignore"]
    Commercial["Commercial crates (Phase 2+)"]
    Desktop --> Commercial
    CLI -. "trial gate only" .-> Commercial
    Commercial --> Engine
    Commercial --> DB
```

Only two client families exist: the command-line tool and the desktop application. Both call the same Rust library. There is no daemon required for normal CLI use. A long-running watcher/daemon can be added for near-real-time updates; it uses the same database with WAL concurrency and one writer at a time.

## 3. Recommended final workspace and directory structure

The tree below is the complete target. Entries marked **now** or described as Phase 1 implemented exist in this build; other phase entries are planned and are not present as stubs unless stated. Phase 1 kept several planned split modules together in single files; see the note after the tree.

```text
aether/
├── Cargo.toml                         # Workspace members, shared dependency versions, MSRV, lints, release profile
├── Cargo.lock                         # Reproducible binaries
├── rustfmt.toml                       # Formatting contract
├── LICENSE                            # Apache-2.0 for open-source crates
├── README.md                          # Product overview, quick start, status, open-core boundary
├── .github/workflows/
│   ├── ci.yml                         # now: fmt, clippy, tests on Linux/macOS/Windows, doc presence
│   └── release.yml                    # Phase 4: cross-platform binaries, checksums, signing, Homebrew, WinGet
├── .cargo/config.toml                 # Phase 4: optional target-specific linker settings for release builds
├── docs/
│   ├── architecture.md                # now: this document
│   ├── schema-v1.md                   # now: schema, invariants, transactions, full DDL
│   ├── configuration.md               # now: every key and path rule
│   ├── trial.md                       # now: token format, lifecycle, edge cases, subscription design
│   ├── phase-0-plan.md                # now: historical foundation tasks and acceptance criteria
│   ├── phase-1-plan.md                # now: Phase 1 scope, verification, and known limits
│   └── adr/                           # Phase 1+: short decision records for later architecture changes
├── crates/
│   ├── aether-core/                   # now: open-source engine primitives and, from Phase 1, indexing/query logic
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                 # now: public API surface and re-exports
│   │       ├── config.rs              # now: layered TOML loading, validation, starter template
│   │       ├── paths.rs               # now: OS layout, tilde/relative resolution, atomic file writes
│   │       ├── storage/
│   │       │   ├── mod.rs             # now: connection setup, WAL pragmas, migration runner, status counts
│   │       │   └── schema_v1.sql      # now: canonical schema v1 DDL (tables, indexes, FTS5 triggers)
│   │       ├── storage/queries.rs     # Phase 1: typed upserts/reads for repositories, files, symbols, edges
│   │       ├── storage/gc.rs          # Phase 1: batched purge of soft-deleted rows
│   │       ├── model.rs               # Phase 1: domain IDs and conversion between extractor IR and storage rows
│   │       ├── index/
│   │       │   ├── mod.rs             # Phase 1: indexing coordinator and public IndexReport
│   │       │   ├── discovery.rs       # Phase 1: find Git repositories and optional plain folders under roots
│   │       │   ├── walker.rs          # Phase 1: ignore rules, hidden files, size limits, binary detection
│   │       │   ├── pipeline.rs        # Phase 1: parallel extraction, per-repository transaction, progress events
│   │       │   ├── incremental.rs     # Phase 1: mtime/size fast path, SHA-256 confirmation, removal handling
│   │       │   ├── git.rs             # Phase 1/2: libgit2 metadata, sanitized remote, head commit, blame/history
│   │       │   └── watcher.rs         # Phase 4: optional filesystem watcher with debounce and coalescing
│   │       ├── query/
│   │       │   ├── mod.rs             # Phase 1: query API, filters, result types, freshness metadata
│   │       │   ├── keyword.rs         # Phase 1: FTS5 symbol search and literal fallback
│   │       │   ├── structural.rs      # Phase 1: filters and relationship traversal
│   │       │   ├── semantic.rs        # Phase 2: exact vector scan and similarity results
│   │       │   └── rank.rs            # Phase 2: hybrid scoring, deduplication, deterministic tie-breaks
│   │       ├── embed/
│   │       │   ├── mod.rs             # Phase 2: embedding job planning and batched, idempotent writes
│   │       │   └── worker.rs          # Phase 2: Python child process, NDJSON handshake, timeouts, restart
│   │       ├── analysis/
│   │       │   └── mod.rs             # Phase 1: open analysis contracts (finding types, evidence); no advanced rules
│   │       └── report/
│   │           └── mod.rs             # Phase 2: stable data model passed to the reports crate
│   ├── aether-extractors/             # now: open-source extractor contract; Phase 1: real parsers
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                 # now: Language, IR structs, Extractor trait, registry, extension detection
│   │       ├── ir.rs                  # Phase 1: split IR out if lib.rs grows; no semantic change
│   │       ├── tree_sitter.rs         # Phase 1: shared parser pool, UTF-8/byte offset helpers, error policy
│   │       ├── rust.rs                # Phase 1 (Tier 1): symbols, impl methods, imports, calls, traits
│   │       ├── typescript.rs          # Phase 1 (Tier 1): TS/TSX symbols, classes, interfaces, imports, calls
│   │       ├── python.rs              # Phase 1 (Tier 1): functions, classes, decorators, imports, calls
│   │       ├── ruby.rs                # Phase 3 (Tier 2): modules, classes, methods, require, inheritance
│   │       ├── lua.rs                 # Phase 3 (Tier 2): functions, tables/modules, require
│   │       ├── go.rs                  # Phase 4 (Tier 2): packages, functions, methods, structs, interfaces
│   │       └── tests/fixtures/        # Phase 1+: small source files with expected symbol/edge snapshots
│   ├── aether-license/                # now: open-source trial and feature-gate primitives
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                 # now: public exports, compile-time vendor public key slot
│   │       ├── error.rs               # now: license state errors
│   │       ├── feature.rs             # now: centralized Feature catalog and FeatureGate
│   │       ├── trial.rs               # now: install identity, Ed25519 trial token, clock rules, atomic storage
│   │       └── subscription.rs        # Phase 3: vendor-signed subscription verifier, offline grace, renewals
│   ├── aether-reports/                # Phase 2: open-source basic report generator
│   │   ├── Cargo.toml
│   │   └── src/
│   │       ├── lib.rs                 # ReportData in, rendered bytes out; evidence references required
│   │       ├── markdown.rs            # Basic Markdown reports
│   │       └── json.rs                # Versioned JSON report schema
│   ├── aether-cli/                    # now: command-line client
│   │   ├── Cargo.toml
│   │   ├── src/
│   │   │   ├── main.rs                # now: process entry, module wiring, exit code
│   │   │   ├── app.rs                 # now: config discovery, logging init, dispatch, error code mapping
│   │   │   ├── cli.rs                 # now: clap grammar, help text, examples, parse tests
│   │   │   ├── logging.rs             # now: tracing subscriber (pretty/compact/JSON) to stderr
│   │   │   ├── output.rs              # now: JSON envelopes, calm error reporting, UTC formatting, broken-pipe handling
│   │   │   └── commands/
│   │   │       ├── mod.rs             # now: CommandContext and shared path view
│   │   │       ├── config.rs          # now: init/show/validate
│   │   │       ├── status.rs          # now: setup, storage, and trial overview
│   │   │       ├── trial.rs           # now: trial status and shared rendering
│   │   │       ├── index.rs           # now: real index command and post-commit trial start
│   │   │       ├── search.rs          # now: real keyword search command
│   │   │       ├── similar.rs         # Phase 1/2: find similar symbols/files
│   │   │       ├── analyze.rs         # Phase 2: debt and consistency analysis (commercial gate)
│   │   │       ├── report.rs          # Phase 2: Markdown/JSON reports (premium templates when gated)
│   │   │       └── daemon.rs          # Phase 4: foreground watch/index service
│   │   └── tests/
│   │       ├── cli.rs                 # now: end-to-end binary tests (Phase 0 setup/status/search-before-index)
│   │       └── phase1.rs              # now: fixture-repository indexing, search, incremental, and trial tests
├── python/
│   └── aether-intelligence/           # Phase 2: open-source local embedding worker
│       ├── pyproject.toml             # uv-managed package, pinned dependencies and lockfile
│       ├── src/aether_intelligence/
│       │   ├── __main__.py            # NDJSON loop over stdin/stdout; logs only to stderr
│       │   ├── protocol.py            # request/response schema, protocol version, errors
│       │   ├── embedder.py            # model loading in memory, batching, deterministic vector encoding
│       │   └── models.py              # local model paths and allowed-model validation; no implicit downloads
│       └── tests/                     # protocol fixtures, batching, error responses
├── commercial/                        # Phase 2+: separately licensed; never imported by open-source crates
│   ├── aether-analysis/               # Advanced rules: debt, cross-language consistency, hotspots
│   │   ├── src/rules/                 # one module per rule family, each rule emits rule_id + evidence
│   │   └── tests/fixtures/            # multi-repository polyglot fixtures with expected findings
│   ├── aether-premium-reports/        # Grounded docs, onboarding packs, migration roadmaps, custom templates
│   │   └── src/templates/             # user-selectable templates; all claims reference index evidence
│   ├── aether-team/                   # Team seats, optional sync/enrollment; opt-in only, never core-required
│   └── aether-desktop/                # Tauri 2 shell + TypeScript frontend
│       ├── src-tauri/
│       │   ├── Cargo.toml             # Links aether-core, aether-license, commercial analysis/reports crates
│       │   ├── tauri.conf.json        # Window, CSP, bundle, updater settings
│       │   ├── capabilities/          # Tauri allowlist: only the commands the UI needs
│       │   └── src/
│       │       ├── main.rs            # Tauri bootstrap, state, command registration
│       │       ├── commands.rs        # Thin wrappers over core APIs; DTOs only, no core logic
│       │       ├── jobs.rs            # Long-running indexing/analysis jobs, cancellation, progress events
│       │       └── graph.rs           # Architecture/symbol graph projection for the frontend
│       └── src/
│           ├── main.ts                # Bootstrap, router, global keyboard map
│           ├── api.ts                 # Typed Tauri invoke wrappers and event subscriptions
│           ├── state.ts               # Small observable store; no heavy framework requirement
│           ├── views/                 # Search, repository, symbol, trial, report, settings views
│           ├── components/            # Dense tables, filter bars, command palette, progress views
│           ├── graph/                 # Canvas/WebGL relationship graph renderer for large graphs
│           └── styles/                # Dark-first tokens, spacing, focus states
└── packaging/                         # Phase 4
    ├── homebrew/aether.rb             # Formula for aether CLI
    ├── winget/                        # Windows package manifests
    └── systemd/aetherd.service        # Optional Linux user service for watch mode
```

**Phase 1 actual layout note.** `aether-core/src` currently contains `lib.rs`, `config.rs`, `paths.rs`, `discovery.rs`, `index.rs`, `search.rs`, and `storage/{mod.rs,schema_v1.sql}`. Repository discovery, the walker, incremental scan, heartbeat, main transaction, and stale-run recovery live in `discovery.rs` and `index.rs`; keyword search lives in `search.rs`. The planned `storage/queries.rs`, `storage/gc.rs`, `model.rs`, and split `index/*` / `query/*` modules are not created yet. `aether-extractors/src` contains `lib.rs`, `support.rs`, `rust.rs`, `typescript.rs`, and `python.rs`; extractor tests are in `tests/extractors.rs` rather than fixture snapshot files. JavaScript, Ruby, Lua, and Go extractors are not present. The tree remains the target organization for later phases.

### Why each crate exists

| Crate | Why it is separate | Dependency direction |
|---|---|---|
| `aether-core` | The engine must be usable by the CLI, desktop shell, tests, and commercial crates without depending on any frontend. It owns configuration, storage, indexing, and query logic. | Depends on `aether-extractors` only. It does not depend on `aether-license` because core APIs never consult the trial gate. |
| `aether-extractors` | Parsers change often and carry heavy parser dependencies. Keeping them behind a narrow trait lets parsers evolve, be fixture-tested, and be added without touching storage or CLI code. | Depends on no Aether crate. Core depends on it, never the reverse. |
| `aether-license` | Trial/subscription logic and the feature catalog must be the single decision point for gating. It is small, auditable, and has no database, CLI, or network dependency. | Depends on no Aether crate. CLI, core orchestration, and commercial crates may depend on it. |
| `aether-reports` | Basic report rendering is open source and useful without the CLI. Separating it from premium templates keeps the open-core boundary explicit. | Depends on core report data types. Commercial premium reports may depend on it. |
| `aether-cli` | The binary is a thin adapter: parse arguments, call core, format output, map errors to exit codes. It contains no indexing, query, or analysis logic. | Depends on open-source crates only. |
| `python/aether-intelligence` | Embedding stacks and model runtimes change faster than Rust APIs. A managed local worker isolates Python dependencies, keeps them out of the global environment, and can be absent while core features still work. | Spoken to over stdio; no import of Aether Rust crates. |
| `commercial/aether-analysis` | Advanced rules are the commercial product surface. Keeping them out of core makes the open-core boundary enforceable at the dependency graph level. | Depends on core, extractors, license. |
| `commercial/aether-premium-reports` | Grounded docs, onboarding packs, roadmaps, and custom templates are commercial. | Depends on core, reports, license, analysis. |
| `commercial/aether-team` | Multi-seat and optional sync can never become a core requirement. | Depends on license and core read APIs only when explicitly enabled. |
| `commercial/aether-desktop` | Tauri plus frontend build tooling should not slow down core or CLI builds. It is a client of the library, not a source of engine logic. | Depends on core, license, and commercial crates. Open-source crates never depend on it. |

There is deliberately no `aether-engine` crate. The indexing and query modules in `aether-core` are cohesive with storage and configuration; splitting them into a fourth core crate would add version and visibility friction without a current benefit. If compile times or a future public plugin API justify a split, `index/` and `query/` can move behind an unchanged public API.

### Why modules are split this way

- **`config.rs` vs `paths.rs`.** Paths are OS and environment facts (home directory, overrides, project discovery, atomic writes). Configuration is a schema and merge policy over those paths. Both are unit-tested independently.
- **Storage SQL in `.sql` files.** Reviewing DDL is easier as SQL than as string literals. The migration runner embeds the file at compile time, so the binary remains self-contained.
- **Commands per file.** Each command has different inputs, output shapes, and future dependencies. `mod.rs` holds only shared context and path views.
- **`output.rs` vs command code.** JSON envelopes, broken-pipe handling, error reporting, and timestamp formatting stay consistent across commands when they live in one place.
- **IR in `aether-extractors`.** The extractor crate defines the exchange format so it does not depend on storage. Core maps IR rows into SQLite and resolves edges across files.

## 4. Open-source versus commercial boundary

Rules enforced in review and CI:

1. Open-source crates (`crates/*` and `python/aether-intelligence`) must not depend on anything under `commercial/`.
2. Open-source crates must not contain network clients, telemetry, analytics, account code, or payment code. The core path is offline.
3. Commercial crates depend on open-source crates and call the centralized `FeatureGate`. Gating decisions use `Feature`, never ad-hoc strings.
4. Core features never consult the trial gate: `CoreIndex`, `CoreSearch`, and `CoreReports` are always allowed.
5. Advanced analysis rules and premium templates never move into core to simplify a build. If an open-source contributor needs a hook, add a neutral data/API hook in core, not a rule.
6. The trial token library stays in the open-source tree because it runs locally, contains no vendor private key, and is needed for calm trial behavior. The paid-license **public** verification key is injected at release build time.

## 5. Component responsibilities and flows

### 5.1 Configuration Manager (Phase 0)

- Loads defaults, the global file, then the nearest project file.
- Resolves `~` and relative paths against the file that sets them.
- Validates every key before any storage is opened, except commands that must report invalid input (they still fail before writing).
- Rejects a database inside any indexed root, preventing self-indexing loops.
- Exposes structured warnings for missing roots. Missing roots are not fatal, so first-run `status` can guide the user; `aether index` applies the same validation and requires either configured roots or positional paths.

Details: [configuration.md](configuration.md).

### 5.2 Repository discovery and indexer (Phase 1; watcher later)

- Scans each configured root (or positional path) for directories containing `.git` (repository boundaries). Discovery stops at a repository root, so nested repositories are not indexed from a parent root. With `include_non_git = true`, a root that yielded no Git repository becomes one plain-folder repository.
- Walking respects `.gitignore` (when enabled), `.aetherignore`, `.git` exclusion, nested-repository exclusion, hidden-file policy, symlink policy, and `max_file_size_kb`. `require_git` is disabled so `.gitignore` also applies to plain folder repositories.
- Binary detection reads the first 8 KiB and checks for NUL bytes; binary files are skipped and counted, never decoded as source. Files that are invalid UTF-8 or exceed the size limit are also counted and leave no active rows.
- Files with an unknown extension are ignored. Files in a detected language with no registered extractor are counted as unsupported with one warning per language per repository.
- Incremental pass (Phase 1):
  1. Compare `(size_bytes, mtime_ns)` with the active stored row. Equal -> skip without reading content.
  2. Otherwise read the bytes and compute SHA-256. If an active row has the same hash, update size/mtime/indexed_at only and skip extraction.
  3. If the hash differs or no active row exists, re-extract. Extractors reject syntax-error trees; any failure is warned and the file leaves no active rows, so search never serves stale symbols from a file that cannot currently be extracted.
  4. Soft-deleted rows are revived if their path and symbol keys reappear. Files no longer present, or files that can no longer be extracted, are soft-deleted together with their symbols in the main transaction. Relationships are rebuilt per rewritten source file.
- Concurrency: files whose `(size_bytes, mtime_ns)` matches an active row are skipped on the main thread. Remaining files are read, SHA-256 hashed, and re-extracted in parallel by `index.workers` scoped worker threads (`0` selects available parallelism), with a bounded result channel; results are merged in deterministic path order. Database writes stay on the main thread and one repository batch is applied in a single transaction. Changed extracted files are held in memory until that repository transaction commits.

### 5.3 Extractors (Rust, TypeScript/TSX, Python implemented in Phase 1)

- The trait in `aether-extractors` takes immutable input (relative path, language, UTF-8 source, hash, size, mtime, line count, generated flag) and returns symbols, relationships, and the copied metadata.
- Extractors are pure: no filesystem writes, no network, no database access. They return an error instead of guessed or partial data.
- Phase 1 uses tree-sitter grammars for Rust, TypeScript (including TSX), and Python. Any parse tree with error or missing nodes is rejected as a whole with `ExtractError::ExtractionFailed`; no partial symbols are published. JavaScript, Ruby, Lua, and Go are detected but have no extractor.
- Symbol identity: `symbol_key = scope_path + ":" + kind + ":" + name + ":" + ordinal`. It is stable while the symbol's lexical identity is unchanged, so integer row IDs survive body edits. `qualified_name` is for display and search; `symbol_key` is for identity.
- Relationship targets use names and optional same-file keys in the IR. Core resolves `contains` targets and file-level imports/exports against the same file's symbol map. Calls, inheritance, and implementation targets outside the same file keep `target_name`; cross-file resolution is planned. A relationship with an unprovable source key is skipped with an explicit warning, and duplicate symbol keys abort the repository commit as an error.
- No regex-only extractor ships for a language unless it is demonstrated to be exact for the specific construct and tests prove it. Until then the language is Tier 2 or unsupported.

### 5.4 Index storage (schema Phase 0, writes Phase 1)

Details: [schema-v1.md](schema-v1.md). Key guarantees:

- SQLite WAL, `foreign_keys = ON`, synchronous `NORMAL`, configurable busy timeout.
- Each repository's searchable state is replaced in one `BEGIN IMMEDIATE` transaction. A crash leaves the previous committed rows intact.
- Index writes reuse prepared statements, insert symbols in 100-row batches, and set a 64 MiB SQLite page cache. When a batch changes at least 512 symbols, FTS triggers are dropped for the transaction, rows are inserted, the FTS index is rebuilt, and triggers are recreated before commit. Smaller batches rely on triggers.
- A lightweight `index_runs` row is committed before extraction so an interrupted run is visible for diagnostics, and its heartbeat is refreshed in a short statement while scanning. The repository data itself changes only in the main transaction. Stale runs (heartbeat older than 120 seconds) are marked `failed` by `recover_stale_runs` at the start of the next index invocation.
- Embeddings are derived data, committed in idempotent batches after the structural transaction. Each batch verifies that the owner still exists and has the same content hash. A crash leaves structural data valid and some embeddings missing; a catch-up job fills gaps.
- Soft deletion uses `deleted_at`. Garbage collection hard-deletes after a retention window (planned default: 30 days) in batches. Cascades and FTS triggers remove dependent rows.
- Atomic file writes (temporary sibling, `sync_all`, rename) are used for configuration and license state. SQLite handles database atomicity itself.

### 5.5 Query engine (Phase 1 keyword implemented; structural and hybrid planned)

**Phase 1 implementation:** `aether-core::search::search_symbols` runs FTS5 keyword search over symbol `name`, `qualified_name`, `signature`, and `documentation` with quoted prefix terms, active-row joins, deterministic BM25 tie-breaks, and language, repository (name or ID), symbol-kind, and limit filters. Selective queries (at most 1,024 matches) keep BM25 ranking. Common-keyword queries use a bounded exact/prefix probe and then stream matching active rows in rowid order with a stable score until the limit is met, which trades BM25 ordering for those very common terms for bounded latency. Scores are scaled relative to the best hit. `--json` returns `query`, effective `limit`, and result rows with repository, path, kind, signature, documentation snippet, visibility, export flag, complexity, and line/column ranges. Relationship traversal, exact structural lookup, path/date/exported filters, semantic search, and hybrid ranking below are target behavior for later phases.

Target query pipeline:

1. Parse filters: language, repository, symbol kind, path prefix, date range, exported/visibility, limit.
2. Run three candidate generators within those filters:
   - **Keyword:** FTS5 `MATCH` against symbol name, qualified name, signature, documentation; prefix queries for identifier typing.
   - **Structural:** exact/qualified name lookups, kind/import/call edge expansion, repository/language facets.
   - **Semantic:** embed the query with the local worker, then exact cosine similarity over eligible vectors (packed f32 BLOB).
3. Merge by canonical result key, compute weighted score, apply deterministic tie-breaks, cut to `limit`.
4. Return rich results: repository, file, symbol, kind, location, signature, matched evidence, per-signal scores, and freshness metadata (whether embeddings are present and current for each hit).

Target hybrid ranking weights are keyword 0.45, structural 0.35, semantic 0.20; config keys will be added only when hybrid ranking lands, or weights will remain internal if user tuning proves unnecessary. No inert weight keys exist now.

Vector baseline: exact cosine scan in Rust over filtered rows. For a laptop collection in the target range this is expected to fit the 80 ms budget for typical candidate sets, but this must be measured. If filtered scans exceed budget, add an ANN index or `sqlite-vec` as an additive migration; the owning columns and blob format remain valid.

### 5.6 Analysis engines (commercial, Phase 2+)

- Advanced rules live in `commercial/aether-analysis`. Each rule has a stable `rule_id`, declares required evidence, and emits zero or more findings with `evidence_json` and exact locations.
- Technical debt detectors use measurable signals already in the schema: complexity proxies, file length, duplication of embeddings/high similarity clusters, unresolved edge ratios, outdated patterns defined by explicit rules, and Git churn where history is enabled.
- Cross-language consistency rules compare capability patterns (for example rate limiting, retry, auth middleware) detected by rule-specific extractor hooks or queries. They report differences with file and line references.
- Findings are stored per analysis run. Reruns create a new run; `(run_id, finding_key)` is unique. `finding_key` is deterministic from rule, location, and evidence so trends can be compared.
- Architecture extraction reads repositories, symbols, and resolved relationships to produce graph data for diagrams. It does not parse source again unless a rule requires additional syntax the index lacks.
- Migration roadmaps are generated by a rule set that maps legacy constructs to target-language equivalents and lists concrete files/symbols. Every item cites indexed evidence; unindexed or unsupported files are listed as gaps.

### 5.7 Report generator (basic Phase 2 open source; premium commercial)

- `aether-reports` renders basic Markdown and JSON from `ReportData` produced by core queries. JSON report documents carry a schema version and tool version.
- Premium reports and custom templates live in `commercial/aether-premium-reports`. They may render richer formats, but they consume the same grounded data model.
- Grounding rule: a report section that summarizes code must carry explicit references (repository, file, symbol, line range, rule/evidence ids). If data is missing or stale, the report says so.

### 5.8 CLI (Phase 1 surface)

- Every command has `--help` with examples. Structured commands support `--json` globally, before or after the subcommand.
- JSON envelope: `{"ok":true,"data":...}` or `{"ok":false,"error":{"code","message","hint?"}}`.
- Exit codes: 0 success, 1 runtime/storage/commit failure, 2 usage/config, no-root/no-repository, or invalid search input. Exit code 3 (`not_implemented`) was removed in Phase 1 once `index` and `search` became real commands.
- Logs go to stderr; only results go to stdout. Broken stdout pipes are treated as success.
- Human output is calm and plain. Color is used only by the logging layer, only when enabled, and respects `NO_COLOR`.
- `aether index` prints start/finish progress and warnings on stderr and sends progress events through a library callback. `--json` output remains one final object on stdout; progress never writes to stdout. The trial starts only after at least one repository commits successfully. If the trial write fails after a successful commit, the index stays valid and JSON carries `trial_error` (human output prints a warning); the next successful index retries.

### 5.9 Desktop shell (commercial, Phase 3)

**Communication choice: in-process shared Rust library plus Tauri IPC.** The Tauri Rust backend links `aether-core`, `aether-license`, and commercial crates directly. The TypeScript frontend calls typed Tauri commands with `invoke` and receives progress through Tauri events.

Why this choice:

- No localhost TCP listener, no CORS policy, no bearer token to leak, and no extra attack surface.
- One binary bundle and one set of DTOs. There is no protocol drift between a sidecar API and the core.
- Long jobs run on Tauri's blocking worker pool; progress events use channels/events. The UI never blocks its main thread on indexing.
- The desktop and CLI use identical transactions, feature gates, and error types.

Trade-off: the desktop links the engine, so a CLI-only update does not update the desktop engine unless the app or a shared engine artifact is updated. Phase 4 packaging can optionally ship a small `aetherd` using the same library over named pipes if watch-mode sharing across processes becomes important. It is not required for Phase 3.

Frontend choice: TypeScript with a small reactive store and direct DOM rendering, no heavy SPA framework. Dense tables and a command palette are simpler to keep fast and keyboard-accessible. A graph renderer (Canvas/WebGL) is loaded only in graph views to keep startup light. Dark mode is the default; focus rings, shortcuts, and a keyboard command palette are first-class.

### 5.10 Python embedding worker (open source, Phase 2)

**IPC choice: newline-delimited JSON (NDJSON) over stdin/stdout pipes to a child process managed by Rust.**

- Rust spawns `python -m aether_intelligence` from a `uv`-managed environment under the Aether data directory. Global Python is never modified or required by other code.
- One request per line with an integer `id`, a `method`, and `params`. One response per line with the same `id`, `ok`, and `result` or `error`. Logs go to stderr.
- `embed` requests carry a model id and a batch of texts. Vectors return as base64 of packed little-endian f32 bytes. Batch size comes from `embeddings.batch_size`.
- A handshake reports protocol version, worker version, model names, and dimensions. Mismatches fail with a clear error; the worker is restarted on crash or timeout with bounded retries.
- The worker never downloads a model implicitly and makes no network calls. Model files must already exist locally; a missing model disables semantic features with a clear message while keyword and structural search continue.
- Why stdio pipes instead of a Unix socket or named pipe: identical code on Linux, macOS, and Windows; no filesystem socket permissions or stale socket cleanup; lifetime is bound to the parent process. Throughput is adequate because requests are batched and model inference dominates; base64 adds about 33% to vector payload size, which is small compared with embedding compute for 384–768 dimensions. If profiling later shows IPC as a bottleneck for large batches, switch vector payloads to length-prefixed binary frames behind the same protocol version.

Dependency isolation: `python/aether-intelligence/pyproject.toml` plus a lockfile, installed with `uv sync --frozen` into a dedicated environment. Aether never runs `pip install` against a global interpreter.

## 6. Concurrency and reliability model

- **Writers:** one SQLite write transaction at a time; `BEGIN IMMEDIATE` avoids upgrade deadlocks. `busy_timeout_ms` handles a second process (CLI plus desktop or daemon). Within a process, a single writer queue serializes repository commits.
- **Readers:** WAL snapshot readers do not block the writer and see the last committed index. A search during indexing sees either the old repository state or the new one, never a mix.
- **Parallelism:** Phase 1 reads, hashes, and extracts changed files in parallel on a bounded `index.workers` thread pool (`0` selects available parallelism); database writes stay on one thread. Embedding inference will run in the Python worker while Rust continues extracting other repositories.
- **Crash recovery:** at the start of the next index invocation, `index_runs` rows left in `running` with a heartbeat older than 120 seconds are marked `failed` with an interruption message, and affected repositories return to `ready` (or become `failed` if never indexed). Repository rows and all searchable child rows are only changed in the main transaction, so the previous good index is intact. License and configuration writes use atomic rename. SQLite handles WAL recovery on open.
- **Errors:** library errors are typed with `thiserror`; user-facing messages name the path and key or operation and say what to do next. No `unwrap` or `expect` on user-controlled or fallible paths. Integer parsing, I/O, crypto, and external input all return errors.
- **Concurrent modification:** the hash and size stored for a file come from the bytes actually read; the stored mtime comes from the stat taken before reading. If a file changes between stat and read, the next incremental pass sees a stat mismatch, reads the file, and either re-extracts it or reconciles size/mtime when the hash already matches.
- **Permission and lock errors:** a root or file that cannot be read produces a per-path warning/skip with the OS error; if a root itself is unusable at startup, configuration validation or the run report fails clearly. Database open failures are fatal for commands that need storage and are never reported as an empty index.

## 7. Performance approach and benchmarks

| Target | Planned mechanism | Phase |
|---|---|---|
| Cold index of 2M lines < 90 s | Parallel file read/hash/extraction, single transaction per repository, prepared statements, 100-row symbol inserts, bulk FTS trigger drop/rebuild above 512 changed symbols, larger SQLite page cache, no embeddings inside the structural transaction | 1 (implementation), 4 (tuning) |
| Incremental re-index < 3 s | `(size, mtime)` fast path, per-repo change detection, only changed files parsed, FTS/trigger cost limited to changed symbols | 1 |
| Common search < 80 ms | FTS5 + covering filters, partial indexes for active rows, bound limits, no full scans for keyword/structural; selective queries keep BM25, high-cardinality queries stream exact matches in rowid order until the limit is met; vector scan measured separately and filtered before distance computation | 1–2 |
| Resident indexer/daemon < 1.5 GB | Bounded file batches, no whole-repository AST retention, embeddings stored to SQLite in batches, bounded channel between extractors and writer | 1–4 |
| Responsive desktop UI | Engine work off the UI thread, progress events throttled, paginated result lists, graph data projected and streamed, heavy graph renderer loaded only when needed | 3 |

Criterion benchmarks live in `crates/aether-core/benches/`. `cargo bench -p aether-core` runs two targets: `indexing` (cold index of an empty database, incremental index with no file changes, incremental index after one file changes) and `search` (unique-symbol lookup, common-keyword search, and common-keyword search with language and limit filters). Each target generates a temporary Git repository with Rust, TypeScript, and Python files, indexes it, and leaves the corpus out of version control. The default corpus is 6 files per language with 16 functions per file. Set `AETHER_BENCH_FILES_PER_LANGUAGE` and `AETHER_BENCH_FUNCTIONS_PER_FILE` to scale it, for example to track the 2M-line target on a release build. Criterion reports timing distributions per benchmark; compare them over time against the targets in the table above.

Still planned: separate per-language extraction and structural query benchmarks, hybrid ranking overhead, and incremental embedding catch-up. No committed benchmark corpus exists. The generated corpus is small by default, so its absolute times do not equal the release-CLI measurement below. Performance claims report hardware, repository size in lines/files, and cold/warm cache conditions.

### Criterion release measurement (2026-12-26)

A Criterion run measured the optimized indexing and keyword-search paths on a 70,000-line corpus and on the ~2M-line target corpus. It is not a regression gate.

- **Machine:** Windows 11 Home (10.0.26300), 12th Gen Intel Core i5-12450HX (8 cores, 12 logical processors), 16 GB RAM (16,890,322,944 bytes), `x86_64-pc-windows-gnu`, `rustc 1.100.1`.
- **Commands:** `AETHER_BENCH_FILES_PER_LANGUAGE=50 AETHER_BENCH_FUNCTIONS_PER_FILE=100 cargo bench --profile release -p aether-core` for the 70,000-line corpus. For the target-scale corpus: `AETHER_BENCH_FILES_PER_LANGUAGE=667 AETHER_BENCH_FUNCTIONS_PER_FILE=214 cargo bench --profile release -p aether-core --bench indexing -- index/cold`, then the same environment with `--bench search`. The release profile was selected with `--profile release` because `cargo bench` on this toolchain rejects `--release`.
- **Generated corpora:** 70,000-line corpus: 150 files (50 Rust, 50 TypeScript, 50 Python), 15,000 functions, and 70,000 lines. Target-scale corpus: 2,001 files (667 per language), 428,214 functions, and 1,998,332 lines (99.9% of the 2M-line target). Both corpora are generated just before each run, so the OS file cache is warm. Each cold sample used a fresh empty database; each incremental sample pre-indexed a fresh database outside the measured routine; the target-scale search benchmark indexed the corpus once outside the measured routines.
- **Method:** Criterion `iter_batched`; indexing sample size 10, search sample size 30; 95% confidence intervals. Results are the Criterion mean [95% CI]. Cold indexing was measured at target scale; incremental indexing was measured on the 70,000-line corpus. Both targets exited 0.

| Workload (70,000-line corpus) | Criterion result | Target | Result |
|---|---|---|---|
| Cold index, empty database | mean 1.446 s [1.378, 1.529] | < 90 s at 2M lines | Not at target scale; see the target-scale row below |
| Incremental re-index, no file changes | mean 62.65 ms [58.03, 67.83] | < 3 s | Pass |
| Incremental re-index, one changed file | mean 88.52 ms [84.90, 92.90] | < 3 s | Pass |
| Search: unique symbol | mean 638 µs [607, 676] | < 80 ms | Pass |
| Search: `rate limiting`, no filter | mean 582 µs [555, 615] | < 80 ms | Pass |
| Search: `rate limiting`, Rust filter, default limit | mean 5.78 ms [4.44, 7.32] | < 80 ms | Pass |
| Search: `rate limiting`, Python filter, limit 50 | mean 700 µs [686, 720] | < 80 ms | Pass |

| Workload (1,998,332-line target-scale corpus) | Criterion result | Target | Result |
|---|---|---|---|
| Cold index, empty database | mean 54.09 s [50.33, 57.44] | < 90 s | Pass |
| Search: unique symbol | mean 693 µs [652, 750] | < 80 ms | Pass |
| Search: `rate limiting`, no filter | mean 586 µs [557, 617] | < 80 ms | Pass |
| Search: `rate limiting`, Rust filter, default limit | mean 62.56 ms [61.36, 63.87] | < 80 ms | Pass |
| Search: `rate limiting`, Python filter, limit 50 | mean 714 µs [676, 760] | < 80 ms | Pass |

The optimized build meets the cold-index target at the ~2M-line corpus and all keyword-search targets at both corpus sizes on this machine. Incremental indexing was not rerun at target scale after the optimization; the earlier 2M-line CLI baseline below remains the only target-scale incremental measurement. The daemon memory target is still unmeasured because no daemon exists.

### Pre-optimization Phase 1 CLI baseline (2026-12-25)

This is a one-off release-CLI baseline against a generated repository. It records current behavior. It is not a regression gate or a Criterion benchmark.

- **Machine:** Windows 11 Home (10.0.26300), 12th Gen Intel Core i5-12450HX (8 cores, 12 logical processors), 16 GB RAM (16,890,322,944 bytes), `x86_64-pc-windows-gnu`, `rustc 1.100.1`. The binary was built with `cargo build --release -p aether-cli`.
- **Generated corpus:** one Git repository, 2,000 files and exactly 2,000,000 lines. It contains 700 Rust files (700,000 lines), 650 TypeScript files (650,000 lines), and 650 Python files (650,000 lines). Every file has 1,000 lines of small functions. The corpus was generated immediately before indexing and is not committed.
- **Index result:** 2,000 files indexed, 0 skipped, 0 failed; 163,700 symbols and 20,000 relationships written. The 20,000-relationship write limit was reached, so remaining relationships were not written and warnings were reported for them.
- **Cache state:** the OS file cache was warm because the corpus had just been generated. The SQLite index was empty at the start of the cold run.
- **Timing method:** wall-clock time around each release CLI process, including process startup, configuration load, storage open, and JSON output. The `aether --version` baseline was median 19.0 ms (16.3–28.5 ms, 10 runs). Incremental no-change time is 3 runs. Search time is 12 runs after one warm-up. The cold index is one run.

| Workload | Measured | Target | Result |
|---|---|---|---|
| Cold index (empty index, 2M lines) | 165.8 s (one run, exit 0) | < 90 s | Miss |
| Incremental re-index, no file changes | median 266.5 ms (236.3–277.4 ms, 3 runs); 2,000 files skipped, 0 written | < 3 s | Pass |
| Incremental re-index, one changed file | 529.5 ms (one run); 1 file indexed, 1,999 skipped, 77 symbols written | < 3 s | Pass |
| Search: unique symbol (`compute_rust_0350_042`), default limit 20 | median 37.2 ms (24.6–71.8 ms, 12 runs); 1 result | < 80 ms | Pass |
| Search: `rate limiting`, Rust filter, default limit 20 | median 380.1 ms (257.4–429.9 ms, 12 runs); 20 results | < 80 ms | Miss |
| Search: `rate limiting`, no filter, default limit 20 | median 646.9 ms (587.7–742.2 ms, 12 runs); 20 results | < 80 ms | Miss |
| Search: `rate limiting`, Python filter, limit 50 | median 398.0 ms (314.0–448.2 ms, 12 runs); 50 results | < 80 ms | Miss |
| Search: `compute`, Rust filter, default limit 20 | median 359.8 ms (305.5–441.6 ms, 12 runs); 20 results | < 80 ms | Miss |
| Search: `compute`, no filter, default limit 20 | median 630.8 ms (336.3–784.5 ms, 12 runs); 20 results | < 80 ms | Miss |

These were the pre-optimization baseline measurements: the cold-index and common-keyword search targets were not met, indexing was sequential, and the corpus hit the 20,000-relationship write limit. The incremental targets and unique-symbol search target were met. The optimized Criterion measurements above supersede these numbers for the cold-index and keyword-search targets. The < 1.5 GB daemon target was not measured because no daemon exists.

## 8. Distribution

- **CLI:** `cargo build --release` produces one binary. `rusqlite` uses bundled SQLite, so no system SQLite is required. Tree-sitter grammars are statically linked. `ring`/OpenSSL are not used; Ed25519 is pure Rust. The result is nearly static and has no Python or Node runtime requirement for the open-source core.
- **Targets:** Linux x86_64 and aarch64, macOS x86_64 and Apple Silicon, Windows x86_64. Phase 4 adds release artifacts, checksums, and package manager manifests.
- **Desktop:** Tauri 2 uses the operating system webview, so the bundle stays much smaller than an Electron app and shares the Rust engine.
- **Python:** only needed for semantic embeddings. Shipped or installed separately into the Aether data directory; never a global dependency.

## 9. Explicit assumptions and trade-offs

1. **SQLite is sufficient for the target scale.** WAL plus one writer fits a single-user/consultant collection of repositories and keeps deployment trivial. If write concurrency or vector indexing outgrows it, redb or an ANN sidecar can be evaluated behind storage traits; no migration is planned yet because there is no evidence it is needed.
2. **Exact vector search is the Phase 2 baseline.** It avoids native ANN dependencies and keeps the database self-contained. Latency must be measured before deciding whether an ANN index is needed.
3. **One transaction per repository is the atomic unit.** Very large monorepos make that transaction large, but WAL readers stay available and the previous snapshot remains valid on rollback. Chunking inside a repository would expose partial state and is rejected unless a future repository size proves the transaction unmanageable.
4. **Embeddings are eventually consistent with structural data.** This is the price of not holding a write lock during model inference. Results expose embedding freshness so semantic gaps are visible, not silent.
5. **Local trial tokens cannot stop a determined owner from resetting state.** The design detects casual tampering and prevents isolated file edits; stopping full local-state resets would require a server, which violates the no-phone-home trial rule.
6. **The desktop uses Tauri IPC, not a local HTTP API.** This reduces attack surface and glue code at the cost of coupling the UI release to the bundled engine.
7. **The core stays synchronous internally.** Tokio is added only where I/O-bound concurrency clearly benefits (for example a future daemon with many watchers or a refreshable update check). Indexing is CPU-bound and uses a bounded standard thread pool; async syntax would add complexity without throughput.
8. **No telemetry in this build.** If crash/usage telemetry is ever added, it will be off by default, anonymous, and limited to crash metadata and feature counters. It will never include file names, repository names, paths, code, or vectors.
9. **The dot-directory layout is uniform across operating systems.** `~/.config/aether` and `~/.local/share/aether` are used everywhere, as specified by the product brief, rather than `%APPDATA%` and `~/Library/Application Support`. Environment variables and flags exist for users who want different locations.
