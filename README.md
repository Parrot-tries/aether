# Aether

**Landing site:** <https://parrot-tries.github.io/aether/>

**Local-first codebase intelligence for senior engineers and consultants.**

Aether indexes your local Git repositories into a private, queryable knowledge graph and semantic index. It understands structure (symbols, imports, calls, inheritance) and meaning (local embeddings), across the languages you actually use. Core indexing and keyword search work fully offline; later phases follow the same local-first rule.

> **Project status: Phase 1 — indexing and keyword search.**
> This build adds repository discovery, incremental indexing of Rust, TypeScript/TSX, and Python, transactional SQLite writes, basic keyword search, and a local 90-day trial that starts only after the first successful index. `config`, `index`, `search`, `status`, and `trial status` work with human and `--json` output. Embeddings, semantic search, reports, and the desktop app are later phases. See [docs/phase-1-plan.md](docs/phase-1-plan.md) for verification and known limits.

## Why Aether

Senior engineers and consultants lose hours re-discovering how their own systems work. Aether answers questions such as:

- Where have we implemented rate limiting, retries, circuit breaking, caching, or auth middleware, and how do the approaches differ?
- Which services carry the same technical debt, and where do conventions diverge across languages?
- What is the real architecture of these fourteen repositories, in a form a new engineer can read?
- Where did I solve this problem two or three years ago, and why did I forget about it?
- What is a concrete, file-level path from a legacy Ruby/Python service to TypeScript or Rust?

Aether answers from your index and shows the evidence. It does not invent findings that are not grounded in indexed files.

## Pricing and trial

| | |
|---|---|
| **Trial** | Full access, free for **90 days** |
| **To start** | No account, no email, no credit card, no payment method |
| **Trial clock** | Starts at the **first successful index commit** |
| **After trial** | **$5.99/month** for commercial features; cancel easily |
| **Free forever** | Open-source core: indexing, search, and basic reports |

The trial is fully local. Aether never phones home during the trial. The only permitted network operation in the trial is an optional update check that the user starts. No network code exists in the workspace yet.

Only `aether index` can start the trial, and only after the repository transaction commits. A failed index, `status`, `trial status`, `config`, and `search` never start it. Later indexes never reset an active, expired, or invalid trial token.

The token design, clock rules, edge cases, and subscription plan are in [docs/trial.md](docs/trial.md).

## What works in this build

| Area | Phase 1 state |
|---|---|
| Configuration discovery and layered TOML | Works: global + project files, strict validation, actionable errors |
| `aether config init / show / validate` | Works, with human and `--json` output |
| `aether index` | Works: discovers Git repositories under roots (or given paths), optional plain folders, walks ignore rules, reads/hashes/extracts Rust/TSX/Python in parallel, writes SQLite transactionally, skips unchanged files, removes deleted files, reports warnings, and starts the trial after the first committed index |
| `aether search` | Works: FTS5 keyword search over symbol names, qualified names, signatures, and docs; filters by language, repository name/id, symbol kind, and limit; deterministic ranking with relative scores (BM25 for selective queries, bounded rowid-order fast path for high-cardinality common terms) |
| `aether status` and `aether trial status` | Work; open/migrate storage as needed; never start a trial |
| SQLite schema v1 and migration | Works: WAL, foreign keys, FTS5 symbol index, transactional writes, `index_runs` heartbeat and stale-run recovery |
| Offline trial token and feature gate | Library is complete and tested; CLI starts it only after the first successful index commit |
| Extractors | Rust, TypeScript/TSX, and Python extractors built on tree-sitter; parse trees with syntax errors are rejected instead of publishing partial symbols |
| JavaScript, Ruby, Lua, Go extraction | Not implemented in Phase 1; detected files are counted as unsupported with a warning |
| Incremental indexing | Works: `(size, mtime)` fast path, SHA-256 confirmation, per-file re-extraction, soft deletion, and `--force` full rebuild |
| Embeddings, semantic/hybrid search, reports, desktop, subscription | Planned for later phases |

### How indexing behaves

- A root that is a Git repository is indexed directly. Otherwise Aether scans below the root for Git repositories and stops at each repository boundary. A plain folder is indexed only when `index.include_non_git = true` and no Git repository was found under that root. Positional paths to `aether index` replace configured roots.
- Files matching `.gitignore` (when `respect_gitignore` is on), `.aetherignore` (when `respect_aetherignore` is on), hidden files (unless `include_hidden` is on), `.git` internals, and nested repository directories are skipped.
- A changed file is extracted in full. Files that are binary, larger than `max_file_size_kb`, invalid UTF-8, or fail parsing are counted and warned about; they leave no active index rows, so search never returns stale symbols from a file that cannot currently be extracted. Missing files and files that become unextractable are soft-deleted in the next committed run.
- One repository is committed in one `BEGIN IMMEDIATE` transaction. A failed commit rolls back all writes for that repository; the previous committed snapshot stays searchable. File-level extraction failures do not abort other files.
- Changed files are read, hashed, and extracted in parallel using `index.workers` worker threads (`0` selects available parallelism). Results are merged in path order and database writes for a repository stay on one thread in one transaction. `watch` and `debounce_ms` remain accepted but unused.
- Git commit/remote/branch metadata and `file_git_meta` history are not populated yet.

## Quick start

Requirements: Rust 1.88 or newer (MSVC or GNU toolchain on Windows).

```bash
cargo build --release
./target/release/aether config init --root ~/src
./target/release/aether config validate
./target/release/aether index
./target/release/aether search "rate limiting" --language rust
./target/release/aether status
```

On Windows the binary is `target\release\aether.exe`. You can also run through Cargo:

```bash
cargo run -p aether-cli -- config init --root ~/src
cargo run -p aether-cli -- index --json
cargo run -p aether-cli -- search RateLimiter --kind class --json
```

`config init` writes `~/.config/aether/config.toml` with comments for every key. `AETHER_CONFIG_DIR` and `AETHER_DATA_DIR` move the configuration and data directories; `--config-dir` and `--data-dir` override the environment for one command.

All structured commands accept `--json`. JSON goes to stdout, logs, progress, and warnings go to stderr:

```json
{"ok":true,"data":{"build_phase":"phase_1_indexing_and_search","trial":{"state":"active"}}}
```

Exit codes: `0` success, `1` runtime failure, `2` usage, configuration, or search-input error.

Search examples:

```bash
aether search "rate limiter" --json
aether search RateLimiter --language rust --kind struct
aether search "retry policy" --repo payments --limit 5
aether index path/to/repo --force
```

## Architecture at a glance

```mermaid
flowchart TB
    subgraph Clients["Clients"]
        CLI["aether CLI (Rust)"]
        Desktop["Aether Desktop: Tauri 2 + TypeScript (Phase 3)"]
    end

    subgraph Core["Open-source core: one Rust library, no network"]
        Config["Configuration and paths"]
        Indexer["Incremental indexer and discovery (Phase 1)"]
        Extractors["Tree-sitter extractors: Rust, TypeScript, Python (Phase 1)"]
        Query["Keyword search (Phase 1); structural and hybrid later"]
        Reports["Basic Markdown and JSON reports (Phase 2)"]
        Storage[("SQLite: relational + FTS5 + vectors")]
        Gate["Trial token and feature gate"]
    end

    subgraph Commercial["Commercial tier: full access during the 90-day trial"]
        Analysis["Debt and consistency analysis"]
        Premium["Grounded docs, onboarding, roadmaps, templates"]
    end

    Worker["Local Python embedding worker: NDJSON over stdio (Phase 2)"]

    CLI --> Config
    CLI --> Gate
    CLI --> Indexer
    CLI --> Query
    CLI --> Reports
    Desktop --> Config
    Desktop --> Gate
    Desktop --> Indexer
    Desktop --> Query
    Desktop --> Analysis
    Desktop --> Premium
    Indexer --> Extractors
    Indexer --> Storage
    Query --> Storage
    Indexer -. "embed batches" .-> Worker
    Worker -. "vectors" .-> Indexer
    Analysis --> Storage
    Reports --> Storage
    Premium --> Storage
```

Key design decisions:

- **Core is an in-process Rust library.** The CLI and the Tauri desktop shell share the same engine. No localhost HTTP port is opened.
- **SQLite in WAL mode with one transaction per repository.** A crash rolls back to the previous good index. Readers keep the last committed snapshot while a writer builds the next one.
- **Python is optional and local.** Phase 2 adds a managed worker process that speaks newline-delimited JSON over stdin/stdout pipes. Core search still works without Python.
- **Commercial code depends on open-source crates, never the reverse.** Core crates contain no commercial feature logic and no network code.

Full details, including the recommended final workspace tree and the justification for every crate and module, are in [docs/architecture.md](docs/architecture.md).

## Repository layout

```text
.
├── Cargo.toml                  Workspace manifest, shared lints, release profile
├── crates/
│   ├── aether-core/            Config, paths, discovery, index engine, search, SQLite storage
│   ├── aether-extractors/      Tree-sitter Rust/TypeScript/Python extractors, IR, registry
│   ├── aether-license/         Offline trial token, clock rules, feature gate
│   └── aether-cli/             `aether` binary and integration tests
├── docs/                       Architecture, schema, configuration, trial, Phase 0/1 plans
├── site/                       Static landing site (deployed with GitHub Pages)
├── .github/workflows/
│   ├── ci.yml                  fmt, clippy, tests on Linux, macOS, Windows
│   └── pages.yml               Deploys site/ to GitHub Pages
├── LICENSE                     Apache-2.0
└── README.md
```

| Crate | License | Responsibility | Phase 1 status |
|---|---|---|---|
| `aether-core` | Apache-2.0 | Configuration, path resolution, repository discovery, incremental indexing, keyword search, SQLite schema and writes | Implemented and fixture-tested |
| `aether-extractors` | Apache-2.0 | Language detection, IR, extractor trait, registry, Rust/TypeScript/Python tree-sitter extractors | Implemented and tested |
| `aether-license` | Apache-2.0 | Local trial token, clock checks, feature catalog and gate | Implemented; paid-token verifier lands with subscription flow |
| `aether-cli` | Apache-2.0 | CLI parsing, logging, JSON output, command handlers | `config`, `index`, `search`, `status`, `trial status` work |

Planned crates and directories are listed in [docs/architecture.md](docs/architecture.md). Commercial-only code will live outside these open-source crates and depend on them.

## Open-core boundary

| Permanently free and open source | Commercial tier — full access during the 90-day trial, then $5.99/month |
|---|---|
| Repository discovery and full/incremental indexing | Polished desktop application |
| Tier 1 and Tier 2 language extraction | Interactive architecture and relationship diagrams |
| Hybrid search with language, repository, kind, and date filters | Advanced technical debt and cross-language consistency analysis |
| Basic "find similar" and Git-aware context | Grounded documentation, onboarding packs, and migration roadmaps |
| Basic Markdown and JSON reports | Custom report templates |
| Configuration, CLI, and docs | Team/multi-seat support and priority update channel |

The current repository contains only open-source code. Trial enforcement primitives live in `aether-license` because the open-source CLI must be able to run the free core and display calm trial messages. They contain no vendor private keys and no network logic.

## Documentation

- [Architecture](docs/architecture.md) — components, full workspace plan, IPC choices, concurrency, performance approach, open-core boundary
- [Schema v1](docs/schema-v1.md) — every table, index, invariant, transaction protocol, and the complete DDL
- [Configuration](docs/configuration.md) — every TOML key, defaults, ranges, precedence, path rules, validation
- [Trial token design](docs/trial.md) — generation, storage, verification, clock handling, edge cases, subscription plan
- [Phase 1 plan and status](docs/phase-1-plan.md) — implemented scope, verification, and known limits
- [Phase 0 plan](docs/phase-0-plan.md) — historical foundation plan and acceptance criteria

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace --all-targets
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
```

CI runs formatting, linting, and tests on Ubuntu, macOS, and Windows. Tests cover configuration layering and errors, schema migration and constraints, FTS5 synchronization, corrupt and newer databases, trial lifecycle and tamper detection, clock rollback, feature gates, CLI JSON envelopes and exit codes, extractor fixtures, repository discovery, incremental indexing, deletes, filters, stale-run recovery, and first-run guidance.

A release-profile Criterion run on 2026-12-26 is recorded in [docs/architecture.md](docs/architecture.md#7-performance-approach-and-benchmarks). On a generated 1,998,332-line target-scale corpus, cold indexing measured mean 54.09 s (under the 90 s target); common-keyword search measured 586 µs without a filter, 62.56 ms with a Rust filter, and 714 µs with a Python filter and limit 50; unique-symbol search measured 693 µs (all under the 80 ms target). On a 70,000-line corpus, incremental re-index measured mean 62.65 ms with no changes and 88.52 ms with one changed file (under the 3 s target). These are measurements on one Windows machine, not guaranteed performance. The pre-optimization 2,000,000-line CLI baseline (165.8 s cold index, about 360–650 ms common search) remains in the document for comparison.

## Assumptions and current limits

- Phase 1 indexes Rust (`.rs`), TypeScript/TSX (`.ts`, `.tsx`, `.mts`, `.cts`), and Python (`.py`, `.pyi`). JavaScript, Ruby, Lua, and Go are recognised by language detection but have no extractor yet; detected files are counted as unsupported. Unknown extensions are ignored.
- File reading, hashing, and extraction run on a bounded worker pool (`index.workers`; `0` selects available parallelism), while database writes stay on one thread. Changed extracted files are held in memory until their repository transaction commits. `watch` and `debounce_ms` are accepted by configuration validation but do not change behavior yet.
- Git context (remote, branch, HEAD commit, per-file history/blame) is not collected yet; those columns stay null/empty.
- Search is keyword-only over symbol metadata and documentation. Selective queries use BM25 ranking; queries with more than 1,024 matches stream exact matches in rowid order until the limit is met. Search does not yet traverse relationship edges, perform exact-qualified-name structural queries, or use embeddings.
- A file with syntax errors, invalid UTF-8, or binary content is not indexed. If it was indexed before, its active rows are soft-deleted on the next successful repository commit, and a warning is reported. Files larger than the configured limit are skipped without a per-file warning (the count is reported).
- If the index commits but starting the trial fails (for example, the data directory is unwritable), the index remains valid. The command reports `trial_error` in JSON or a warning in human output, and the next successful index retries.
- Token validity is local and tamper-evident, not tamper-proof against an owner who deletes all local state. This is an inherent trade-off of a zero-phone-home trial; see [docs/trial.md](docs/trial.md).
- The workspace uses predictable dot-directories (`~/.config/aether`, `~/.local/share/aether`) on every operating system instead of per-OS application-data paths. This keeps docs and support simple and can be overridden with environment variables or flags.

## License

Apache-2.0. See [LICENSE](LICENSE).
