# Phase 0 — Foundation: Tasks, Acceptance Criteria, and Status

> **Historical document.** Phase 0 is complete. Phase 1 indexing and keyword search are implemented and verified; current status is in [phase-1-plan.md](phase-1-plan.md).

**Historical phase:** Phase 0 — Foundation.
**Goal:** create a compiling, tested, professionally documented foundation with a clear open-core boundary. Phase 0 does not index code or serve search results.

**Phase status:** complete. All tasks below are implemented and verified locally. Section 1 lists what was verified and what was not.

## 1. Verification summary

Verified on the development machine (Windows, Rust 1.100.1, `x86_64-pc-windows-gnu` toolchain, bundled SQLite):

| Check | Result |
|---|---|
| `cargo fmt --all -- --check` | Pass |
| `cargo clippy --workspace --all-targets -- -D warnings` | Pass |
| `cargo test --workspace --all-targets` | Pass at Phase 0 completion: 70 tests, 0 failed (the current workspace has more tests; see [phase-1-plan.md](phase-1-plan.md)) |
| `cargo build --release -p aether-cli` | Pass |
| CLI smoke: `config init --root`, `validate`, `show`, `status`, `trial status`, `index`, `search`, JSON and human modes | Automated integration tests pass; manual release-binary smoke check passed |

Not verified:

- CI on GitHub-hosted Ubuntu, macOS, and Windows runners. The workflow is defined in `.github/workflows/ci.yml`, but it has not run yet because this workspace is not a pushed repository.
- MSVC linking on this machine (no Visual Studio linker installed). MSVC-specific code paths are limited to standard library calls and are covered by the CI matrix when run.
- Performance targets and benchmarks. No indexing code exists yet, so there is nothing to measure. Phase 4 hardening owns final measurements.
- Desktop application, embeddings, analysis, reports, and subscription flows, which belong to later phases.

## 2. Ordered tasks and acceptance criteria

### 0.1 — Cargo workspace baseline

**Work:** Create a workspace with `aether-core`, `aether-extractors`, `aether-license`, and `aether-cli`; edition 2024; MSRV 1.88; shared dependency versions; shared lints (`unsafe_code = "forbid"`, Clippy `all` warns and CI raises to errors); release profile with thin LTO, one codegen unit, stripped symbols; lockfile.

**Acceptance criteria**

- [x] `cargo metadata` resolves exactly the four members.
- [x] `cargo check --workspace --all-targets` succeeds with no warnings.
- [x] No crate uses `unsafe`; the workspace forbids it.
- [x] `Cargo.lock` is present so binary builds are reproducible.

### 0.2 — License and open-core boundary

**Work:** Add Apache-2.0 `LICENSE`; document the free/commercial boundary in the README and architecture document; keep trial primitives in open source with no vendor private key; keep commercial directories out of this repository until Phase 2+.

**Acceptance criteria**

- [x] Every crate declares `license = "Apache-2.0"`.
- [x] README states what is free forever and what is commercial.
- [x] `aether-core`, `aether-extractors`, and `aether-cli` contain no commercial analysis or premium-report logic.
- [x] No code in the repository contains network clients, payment logic, or a signing private key.

### 0.3 — Paths, environment, and atomic file writes

**Work:** Implement `ConfigPaths`, environment and flag overrides, nearest project-config discovery, tilde expansion, relative-path resolution, lexical normalization, atomic file writes, and tests.

**Acceptance criteria**

- [x] Defaults are `~/.config/aether` and `~/.local/share/aether` on every platform.
- [x] `AETHER_CONFIG_DIR`, `AETHER_DATA_DIR`, `--config-dir`, and `--data-dir` are supported; flags win over environment.
- [x] `.aether/config.toml` is found from the nearest ancestor of the current directory.
- [x] `~` and `~/...` expand; `~other` returns an actionable error.
- [x] Atomic write leaves no temp file after success and never exposes partial content.
- [x] Unit tests cover defaults, overrides, project discovery, tilde handling, normalization, and atomic replacement.

### 0.4 — Configuration schema, layered loading, and validation

**Work:** Implement the full config v1 schema with `serde` + `toml`, strict unknown-key rejection, global/project merging, per-key validation, effective cross-field checks, starter template generation, and `config init` support functions.

**Acceptance criteria**

- [x] Every key in `docs/configuration.md` parses, merges, and validates as documented.
- [x] Unknown keys, wrong types, and unsupported schema versions are rejected.
- [x] A missing, non-directory, or unreadable root names the file and `index.roots[i]`.
- [x] Duplicate roots (including different spellings of the same directory) are rejected.
- [x] A database inside any indexed root is rejected with `storage.database` and the offending root named.
- [x] Numeric ranges and allowed enum strings are enforced with exact key names.
- [x] `embeddings.provider` accepts only `"local"`.
- [x] Empty roots produce a warning, not an error.
- [x] The starter template parses back into an equivalent effective configuration; without `--force` an existing file is not replaced.
- [x] Unit tests cover merging, array replacement, relative paths, tilde paths, missing roots, duplicate roots, self-indexing, range errors, cross-layer limits, unknown key, schema version, and template round-trip.

### 0.5 — SQLite schema v1 and migration

**Work:** Design and implement schema v1 in `schema_v1.sql`; open databases with WAL, foreign keys, synchronous NORMAL, busy timeout, memory temp store, and mmap; run migrations in an immediate transaction keyed by `PRAGMA user_version`; add status counts.

**Acceptance criteria**

- [x] `Database::open` creates missing parent directories and applies schema v1 exactly once.
- [x] Reopening a v1 database does not re-run migrations and preserves rows.
- [x] Tables: `meta`, `repositories`, `index_runs`, `files`, `symbols`, `symbols_fts`, `relationships`, `embeddings`, `analysis_runs`, `analysis_findings`, `file_git_meta`.
- [x] FTS5 insert, update, and delete triggers stay synchronized with `symbols`.
- [x] Foreign keys cascade on repository/file deletion and reject orphan rows.
- [x] Check constraints reject bad embedding vector sizes, dual owners, and duplicate findings within a run.
- [x] A corrupt database file returns a named error, never a panic.
- [x] A database with a newer `user_version` is rejected without modification.
- [x] A database path that is a directory is rejected.
- [x] In-memory test databases support the same schema and tests.
- [x] Tests cover idempotent migration, FTS triggers, cascades, constraints, corrupt file, newer schema, and directory path.

### 0.6 — Extractor contract and language detection

**Work:** Define `Language`, `SymbolKind`, `RelationshipKind`, `Visibility`, `ExtractInput`, `ExtractedSymbol`, `ExtractedRelationship`, `ExtractedFile`, `ExtractError`, the `Extractor` trait, and `ExtractorRegistry`; implement extension-based detection for Tier 1 and Tier 2 languages.

**Acceptance criteria**

- [x] Detection covers Rust, TypeScript (`.ts/.tsx/.mts/.cts`), JavaScript (`.js/.jsx/.mjs/.cjs`), Python, Ruby (including `Gemfile`, `Rakefile`, `Guardfile`, `Vagrantfile`), Lua, and Go; unknown files return `None`.
- [x] Kind string values match the SQLite `CHECK` lists.
- [x] Registry rejects duplicate languages and reports sorted languages.
- [x] The Phase 0 registry is empty; no regex-only or partial extractor is shipped.
- [x] Unit tests cover detection cases, registry behavior, the extraction contract, and kind mapping.

### 0.7 — Local trial token and feature gate

**Work:** Implement `LicenseManager`, local Ed25519 install identity, signed token envelope, verification, 90-day expiry, clock-rollback handling, atomic storage, centralized `Feature` catalog, and `FeatureGate`.

**Acceptance criteria**

- [x] `inspect` never creates files; missing token returns `NotStarted`.
- [x] `start_if_needed` creates a local identity and a 90-day token only when called; it never resets an expired or invalid token.
- [x] Expiry is exact to the second: active at `expires_at - 1`, expired at `expires_at`.
- [x] Token from another install is rejected.
- [x] Payload tampering is detected by Ed25519 verification; malformed JSON and corrupt identity return `Invalid`.
- [x] `check_and_touch` persists `last_seen_at` at most once per hour while active, and persists the expiry marker `last_seen_at = expires_at` once at or after expiry.
- [x] Clock rollback beyond 300 seconds does not extend remaining days; drift within tolerance is accepted; displayed days never exceed 90.
- [x] Invalid timestamps and overflow are rejected.
- [x] On Unix, license directories are `0700` and secret/token files are `0600`.
- [x] Core features are always allowed; commercial features are allowed for `NotStarted`/`Active` and locked for `Expired`/`Invalid`.
- [x] The binary contains only an optional vendor public key slot; no trial signing key is embedded.
- [x] Unit tests cover every item above.

### 0.8 — CLI surface, help, output, and logging

**Work:** Implement clap grammar for `config init|show|validate`, `status`, `index`, `search`, and `trial status`; global `--json`, `--config-dir`, `--data-dir`; help text with examples; JSON success/error envelopes; exit-code mapping; stderr logging with pretty/compact/JSON formats and color policy; honest Phase 0 `index`/`search` errors.

**Acceptance criteria**

- [x] Every command and subcommand has `--help`; examples are present on commands with arguments; root help states positioning and trial terms.
- [x] `--json` works before and after the subcommand and prints exactly one JSON object on stdout.
- [x] Logs and human errors go to stderr; JSON errors go to stdout in JSON mode.
- [x] Exit codes: 0 success, 1 runtime, 2 config/usage, 3 later-phase command.
- [x] `index` and `search` return `not_implemented`, exit 3, read no source files, open no database, and write no license state.
- [x] Broken stdout pipes are treated as success.
- [x] Unit tests cover clap validity, flag placement, filters, repeated roots, exit codes, timestamp formatting, and log filter construction.

### 0.9 — Configuration commands and first-run experience

**Work:** Implement `config init` (with repeated `--root`, duplicate rejection, `--force`), `config show` (human TOML with comment metadata, JSON), `config validate`, and `status` (config, storage counts, trial, capabilities, next steps).

**Acceptance criteria**

- [x] First run with no files: `status` succeeds, creates schema v1, warns about empty roots, and shows a `config init --root` next step.
- [x] `config init --root` writes a commented template, validates the root, and the resulting configuration passes `config validate`.
- [x] Re-running `config init` without `--force` exits 2 with an `--force` hint; `--force` replaces atomically.
- [x] `config show` human output is valid TOML when parsed.
- [x] Invalid config in any config-consuming command exits 2 and names the file and key where the value came from.
- [x] `trial status` is read-only and reports `NotStarted` on a fresh install.
- [x] All first-run and lifecycle flows are covered by integration tests against the compiled binary.

### 0.10 — Tests and CI on three platforms

**Work:** Add unit and integration tests across all crates; add `.github/workflows/ci.yml` with a Linux/macOS/Windows matrix running `fmt`, `clippy -D warnings`, and tests, plus a documentation build and presence job.

**Acceptance criteria**

- [x] 70 tests passed locally at Phase 0 completion (CLI 11, CLI integration 14, core 28, extractors 4, license 13). Phase 1 adds 17 more; see [phase-1-plan.md](phase-1-plan.md).
- [x] Tests cover happy paths, empty state, corrupt state, invalid inputs, tamper detection, rollback, atomic replacement, and schema constraints.
- [x] CI workflow defines all three operating systems and fails on formatting, lint, or test failure.
- [x] Clippy runs with `-D warnings` in CI; formatting and tests are separate required steps.
- [ ] Workflow has run successfully on GitHub-hosted runners (pending first push; outside Phase 0's local scope).

### 0.11 — Documentation and repository presentation

**Work:** Write README and the architecture, schema, configuration, trial, and phase plan documents; ensure docs match code and state Phase 0 limits plainly.

**Acceptance criteria**

- [x] README covers positioning, trial terms, what works, quick start, architecture, layout, open-core boundary, docs, development, limits, and license.
- [x] Architecture document gives the complete recommended workspace and justifies every crate and module.
- [x] Schema document contains every table, index, invariant, transaction protocol, and the verbatim DDL.
- [x] Configuration document lists every key with default, range, and phase.
- [x] Trial document specifies generation, storage, verification, clock handling, edge cases, and subscription design.
- [x] This plan lists ordered tasks, acceptance criteria, and verification evidence.
- [x] No document claims that Phase 1–4 features already work.

## 3. Phase 0 exit criteria

Phase 0 is complete when:

- a new contributor can build and run `fmt`, `clippy -D warnings`, and the full test suite;
- `config init --root`, `config validate`, `config show`, `status`, and `trial status` work end to end;
- the database can be created, migrated, and inspected with no data loss on reopen;
- trial tokens pass the lifecycle, tamper, and rollback tests;
- `index` and `search` are explicit, non-destructive skeletons with clear help;
- architecture, schema, configuration, trial, and plan documents match the code.

All exit criteria are met locally. The only unchecked item is the first run of the hosted CI workflow.

## 4. Deliberate non-goals for Phase 0

- No tree-sitter dependencies and no language extractors.
- No repository discovery, ignore filtering, hashing, incremental updates, or watcher.
- No keyword, structural, or semantic search.
- No embedding worker, Python environment, or model downloads.
- No analysis rules, reports, or diagram data.
- No Tauri project or TypeScript frontend.
- No subscription verification, payment flow, or update check.
- No telemetry.
- No benchmarks or performance claims.

## 5. Phase 1 preview — Indexing and basic search

Phase 1 has since been implemented and verified; see [phase-1-plan.md](phase-1-plan.md) for actual behavior and limits. The original ordered tasks were:

1. **Storage query layer and IDs.** Add repository ID derivation (`repo_` + first 32 hex of SHA-256 of canonical path), typed upserts, soft-delete and GC helpers. Acceptance: stable file/symbol IDs across re-index; crash rollback leaves previous index intact.
2. **Discovery and walker.** Find Git repositories and optional plain folders; apply ignore and size rules; skip binary and unsupported files. Acceptance: fixture collection yields exact expected repository/file sets on all three OSes.
3. **Rust extractor (Tier 1).** Tree-sitter Rust extraction with fixtures and error policy. Acceptance: snapshot tests for symbols, signatures, visibility, imports, traits/impls, calls; parse-error fixtures never emit partial declarations.
4. **TypeScript/JavaScript extractor (Tier 1).** Same criteria for TS, TSX, JS, JSX; tests for classes, interfaces, type aliases, exports, imports, arrow function bindings.
5. **Python extractor (Tier 1).** Same criteria for functions, classes, decorators, imports, calls, docstrings.
6. **Index pipeline and transactions.** Parallel extraction, per-repository main transaction, `index_runs` crash recovery, progress callbacks, trial start after commit. Acceptance: failure injection at each stage leaves old searchable state; trial starts once and only after commit.
7. **Incremental updates.** Stat fast path, hash confirmation, changed-file re-extraction, removal soft-delete. Acceptance: unchanged second run reads zero file contents; changing one file re-extracts only that file.
8. **Keyword and structural search.** FTS5 + filters + exact lookups + `--json` results with freshness metadata. Acceptance: latency and correctness fixtures; every hit resolves to an existing active file/symbol.
9. **CLI integration.** Replace `index`/`search` skeletons; progress on stderr; `--json` stays one object; integration tests for real fixture repositories.
10. **Fixtures, edge cases, and initial benchmarks.** Empty repo, binary file, huge file, permission-denied file, concurrent edit, corrupt database, missing extractor, trial integration. Add first Criterion benchmark harness.

Phase 1 must preserve every Phase 0 guarantee: strict configuration, atomic/transactional writes, typed errors, no network, calm trial behavior, and honest output.
