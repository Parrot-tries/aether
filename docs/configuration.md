# Configuration Reference

**Current phase:** Phase 1 — Indexing and keyword search.
**Goal of this document:** specify every configuration key, its default, allowed values, precedence, path rules, validation behavior, and command-line controls. This document matches the parser in `crates/aether-core/src/config.rs`.

Configuration is TOML. Aether validates all keys at startup and rejects unknown keys, so a typo never silently changes behavior. Phase 1 activates root discovery, ignore/symlink/hidden/size settings, plain-folder inclusion, and search limits. Some keys still configure later phases (worker parallelism, watcher, Git history, embeddings); they are accepted and validated now so configuration files do not need to change when those features land.

## 1. Files and precedence

| Layer | Location | Required |
|---|---|---|
| Built-in defaults | Compiled into the binary | Always present |
| Global file | `~/.config/aether/config.toml` | No |
| Project file | Nearest `.aether/config.toml`, starting in the current directory and walking up to the filesystem root | No |

Later layers override earlier layers:

- **Tables merge key by key.** Setting `search.default_limit` in a project file does not erase `search.max_limit` from the global file.
- **Arrays replace completely.** A project `index.roots` array replaces the global `index.roots` array; values are not appended.
- **Scalars replace.** A project scalar replaces the inherited scalar.
- `schema_version` may be present in any file. If present it must be `1`. If absent, version 1 is assumed.

Project discovery uses the nearest existing project file at the moment the command starts. Commands do not walk upward from each configured root; they start from the current working directory.

### Directory overrides

| Setting | Environment variable | CLI flag | Default |
|---|---|---|---|
| Configuration directory | `AETHER_CONFIG_DIR` | `--config-dir <DIR>` | `~/.config/aether` |
| Data directory | `AETHER_DATA_DIR` | `--data-dir <DIR>` | `~/.local/share/aether` |

CLI flags override environment variables. Relative override directories resolve against the current working directory. The global configuration file is always `<config-dir>/config.toml`. The default database is `<data-dir>/aether.db`, and trial state is under `<data-dir>/license/`.

Home is resolved from `HOME`, then `USERPROFILE`, then `HOMEDRIVE` + `HOMEPATH` on Windows. On every operating system Aether uses the same dot-directory layout, as required by the product definition.

### Path rules inside TOML

These rules apply only to keys marked **path** below: `index.roots[]` and `storage.database`.

1. A leading `~`, `~/`, or `~\` expands to the home directory. `~other-user` is rejected with a message to use an absolute path or `~/...`.
2. Absolute paths are used as written, after lexical cleanup of `.` and `..`.
3. Relative paths resolve against the **directory containing the file that sets the value**. For the global file that is `~/.config/aether/`; for a project file `.aether/config.toml` that is `<project>/.aether/`.
4. Environment variables are not expanded inside TOML. Only the directory overrides above affect paths.
5. Paths are stored and used as absolute paths after loading.

Example: in `<project>/.aether/config.toml`, `roots = [".."]` means `<project>`, and `roots = ["../.."]` means the parent of `<project>`.

## 2. Complete annotated example

This is the file written by `aether config init` (with one root path supplied). It is valid TOML and every key is shown.

```toml
# Aether configuration (schema version 1).
# Full reference: docs/configuration.md
# Precedence: defaults < this file < nearest .aether/config.toml

schema_version = 1

[index]
# Directories scanned for Git repositories. Add one or more absolute paths.
roots = ["/home/ada/src"]
respect_gitignore = true
respect_aetherignore = true
follow_symlinks = false
include_hidden = false
include_non_git = false
max_file_size_kb = 1024
# 0 selects available parallelism; indexing is sequential and does not use this yet.
workers = 0
watch = false
debounce_ms = 500

[storage]
# Default: ~/.local/share/aether/aether.db (AETHER_DATA_DIR moves the default).
# Aether rejects a database inside any indexed root.
# database = "~/.local/share/aether/aether.db"
busy_timeout_ms = 5000

[search]
default_limit = 20
max_limit = 200

[git]
history = true
history_depth = 2000

[embeddings]
enabled = true
# Only `local` is accepted. Code and vectors never leave this machine.
provider = "local"
model = "all-MiniLM-L6-v2"
dimension = 384
batch_size = 32

[logging]
level = "info"
format = "pretty"
color = "auto"
```

## 3. Key reference

### Top level

| Key | Type | Default | Allowed values | Used from |
|---|---|---|---|---|
| `schema_version` | integer | `1` | Must be `1` in this build | Phase 0 |

### `[index]`

| Key | Type | Default | Allowed values and validation | Used from |
|---|---|---|---|---|
| `roots` | array of paths | `[]` | Each path must exist, be a directory, and be readable. Duplicate roots after symlink resolution are rejected. Arrays replace inherited arrays. | Phase 1 (active) |
| `respect_gitignore` | boolean | `true` | `true` or `false`. Skip files matched by `.gitignore` rules. | Phase 1 (active) |
| `respect_aetherignore` | boolean | `true` | `true` or `false`. Skip files matched by `.aetherignore` rules. | Phase 1 (active) |
| `follow_symlinks` | boolean | `false` | `true` or `false`. Following links can create cycles and can escape a root; enable deliberately. | Phase 1 (active) |
| `include_hidden` | boolean | `false` | `true` or `false`. Include hidden files/directories. `.git` is always excluded. | Phase 1 (active) |
| `include_non_git` | boolean | `false` | `true` or `false`. Index a root that is not inside a Git repository as a plain-folder repository when no Git repository was found under that root. | Phase 1 (active) |
| `max_file_size_kb` | integer | `1024` | `1..=1048576` kibibytes (1 KiB to 1 GiB). Larger files are skipped and counted. | Phase 1 (active) |
| `workers` | integer | `0` | `0..=256`. `0` means use available parallelism. Accepted and validated; Phase 1 indexing is sequential and does not use this setting yet. | Phase 1 validation; worker pool later |
| `watch` | boolean | `false` | `true` or `false`. Enable near-real-time incremental updates in daemon/watch mode. | Phase 4 |
| `debounce_ms` | integer | `500` | `0..=60000` milliseconds. Quiet period before a watcher batch starts. | Phase 4 |

An empty `roots` array is **valid** and produces a warning, not an error. This lets first-run `aether status` guide the user. `aether index` requires either at least one configured root or one or more positional paths; otherwise it exits with code 2 and starts no trial.

### `[storage]`

| Key | Type | Default | Allowed values and validation | Used from |
|---|---|---|---|---|
| `database` | path | `<data-dir>/aether.db` | Must have a file name. Must not be an existing directory. Its nearest existing ancestor must be a directory. After merging, the resolved database must not be inside any indexed root. | Phase 0 |
| `busy_timeout_ms` | integer | `5000` | `1..=600000` milliseconds. How long a writer waits for a SQLite lock before failing. | Phase 0 (schema open), Phase 1 |

Default database path details:

- Default data directory is `~/.local/share/aether`, so the default database is `~/.local/share/aether/aether.db`.
- If `AETHER_DATA_DIR` or `--data-dir` is set, the default database moves with it.
- If `database` is set explicitly, `AETHER_DATA_DIR` does not move it; the explicit path wins.
- The "database inside a root" check uses canonical paths, so symlinks and `..` cannot hide self-indexing. The error names `storage.database` and the offending `index.roots[i]`.

### `[search]`

| Key | Type | Default | Allowed values and validation | Used from |
|---|---|---|---|---|
| `default_limit` | integer | `20` | `1..=1000`. Used when `--limit` is omitted. | Phase 1 (active) |
| `max_limit` | integer | `200` | `1..=1000`. Largest accepted limit. Must be greater than or equal to `default_limit`, including across layers. | Phase 1 (active) |

Example conflict: global `max_limit = 10` and project `default_limit = 20` fails with `search.default_limit` named. A `--limit` of `0` or above `max_limit` is rejected with exit code 2. Ranking weights are not configurable; keyword search uses BM25 with fixed column weights.

### `[git]`

| Key | Type | Default | Allowed values and validation | Used from |
|---|---|---|---|---|
| `history` | boolean | `true` | `true` or `false`. Collect local Git history context (`file_git_meta`) during indexing. | Phase 2 |
| `history_depth` | integer | `2000` | `0..=1000000`. Most recent commits per repository inspected for file history context. | Phase 2 |

Git context is local only. Remote URLs are sanitized before storage: credentials or userinfo in a URL are removed. Aether does not fetch, push, or contact remotes during indexing.

### `[embeddings]`

| Key | Type | Default | Allowed values and validation | Used from |
|---|---|---|---|---|
| `enabled` | boolean | `true` | `true` or `false`. Enables semantic vectors when the Phase 2 pipeline is available. | Phase 2 |
| `provider` | string | `"local"` | Must be exactly `"local"`. Any other provider is rejected because code and vectors must not leave the machine. | Phase 2 |
| `model` | string | `"all-MiniLM-L6-v2"` | Non-empty after trimming whitespace. A local model identifier or path understood by the Python worker. Aether never downloads a model implicitly. | Phase 2 |
| `dimension` | integer | `384` | `1..=8192`. Must match the vector length produced by the model. | Phase 2 |
| `batch_size` | integer | `32` | `1..=1024`. Inputs per embedding request to the local worker. | Phase 2 |

Until Phase 2 exists, these values are validated but no embedding work is performed. Search in Phase 1 is keyword-only.

### `[logging]`

| Key | Type | Default | Allowed values | Used from |
|---|---|---|---|---|
| `level` | string | `"info"` | `trace`, `debug`, `info`, `warn`, `error` | Phase 0 |
| `format` | string | `"pretty"` | `pretty`, `compact`, `json` | Phase 0 |
| `color` | string | `"auto"` | `auto`, `always`, `never` | Phase 0 |

Logs are written to **stderr** in every format so stdout remains clean for results and JSON. `color = "auto"` enables ANSI color only when stderr is a terminal and `NO_COLOR` is not set. The log filter uses the configured level directly; `RUST_LOG` does not override it.

## 4. Keys that are intentionally absent

- **Telemetry keys.** This build has no telemetry and no network code. Adding a telemetry key before a reviewed, anonymous, opt-in implementation would promise behavior that does not exist.
- **Network or update keys.** The trial never phones home. An optional user-initiated update check will add its own explicit configuration when implemented, with no effect on the trial.
- **Trial or license keys.** Trial length, grace periods, and feature gates are code constants and signed tokens, not user-editable configuration. Editing TOML must never unlock features.
- **Analysis thresholds.** Advanced analytics rules belong to the commercial tier. Their parameters will live in versioned rule configuration when those rules exist, so a stale config key cannot silently disable a required grounding check.
- **Search ranking weights.** They arrive with the hybrid ranking engine in Phase 2 if user tuning is justified by evidence.

## 5. Validation and errors

Validation happens after merging and before command handlers run, so no command opens storage or writes files with an invalid effective configuration. All errors are typed and mapped to exit code `2` by the CLI.

| Situation | Behavior |
|---|---|
| Unknown key, wrong TOML type, malformed TOML | File is reported with the TOML parser's line and column. Unknown keys are never ignored. |
| `schema_version` missing | Treated as `1`. |
| `schema_version` not `1` | Error names the file and `schema_version`. |
| Root missing, not a directory, not readable | Error names the file and `index.roots[i]` with the OS reason and a next step. |
| Duplicate roots | Error names the duplicate indexed key. Canonical paths are compared. |
| Value outside its range | Error names the file and exact dotted key, with the accepted range. |
| `default_limit > max_limit` | Error names `search.default_limit`; this may involve values from different files. |
| Database inside an indexed root | Error names `storage.database` and the offending root. |
| Database path is a directory or has no file name | Error names `storage.database` (or file path for an explicit value). |
| Unknown logging level/format/color | Error names the file and exact `logging.*` key. |
| Unknown embedding provider | Error names `embeddings.provider` and states that only `local` is allowed. |

Effective default failures that do not come from one file (for example, a default database that is inside the only root, or limits conflicting across layers) are reported as `invalid effective configuration at <key>`.

Example error text:

```text
error: invalid config `C:\Users\ada\.config\aether\config.toml` at `index.roots[0]`: root `C:\Users\ada\src` is not accessible: The system cannot find the file specified. (os error 2); create it or update the path
```

## 6. Related CLI commands

```text
aether config init [--root <PATH>]... [--force]
aether config show
aether config validate
aether status
```

### `config init`

- Writes the commented starter template to `<config-dir>/config.toml`.
- `--root <PATH>` may be repeated. Each path is expanded, resolved from the current working directory, and must exist as a readable directory. Duplicate roots are rejected.
- Without `--force`, an existing file is never replaced. With `--force`, the replacement is written atomically.
- `--json` data: `{ "config_path", "roots", "next_steps" }`.

### `config show`

- Prints the effective configuration as TOML.
- Human output is valid TOML: source files, database path, trial directory, and warnings are appended as comments.
- `--json` data: `{ "config", "sources", "warnings", "paths" }`. `sources` is ordered from lowest to highest precedence; each entry has `{ "scope": "global" | "project", "path" }`.

### `config validate`

- Exits `0` when the configuration is valid, even if there are warnings (for example, no roots).
- `--json` data: `{ "valid": true, "sources", "warnings" }`.
- An invalid configuration exits `2` and prints an error envelope in JSON mode.

### `status`

- Opens or creates the database (applying schema v1), reads counts, and inspects trial state without writing trial files.
- No roots configured -> `warnings[0].key == "index.roots"` and `next_steps` contains the `config init --root` guidance.
- With roots configured but no indexed repository, `next_steps` points to `aether index`. With an indexed repository, `next_steps` is empty.
- Phase 1 reports `build_phase = "phase_1_indexing_and_search"`, `capabilities.indexing = true`, `capabilities.search = true`, and `capabilities.reports = false`.

### `index`

- `aether index [PATH ...] [--force] [--json]` indexes configured roots, or the positional paths instead of configured roots. Relative paths resolve from the current directory and must be readable directories.
- Progress and warnings go to stderr. Human output summarizes each repository (mode, files written/unchanged/removed/failed, skipped counts, symbols, relationships) and the trial state. JSON data contains `report` (repository reports, top-level warnings, duration) plus `trial` and, only when trial start failed after a committed index, `trial_error`.
- No roots/paths or no discovered repositories exits `2` (`index_error`) and does not start the trial.

### `search`

- `aether search QUERY [--limit N] [--language LANGUAGE] [--repo REPO] [--kind KIND] [--json]` runs FTS5 keyword search over indexed symbols.
- JSON data: `{ "query", "limit", "results" }`. Human output lists ranked symbols with kind, path, line range, score, language, repository, signature, and documentation snippet.
- Unknown language or kind, a limit outside `1..=max_limit`, or a query with no alphanumeric tokens exits `2` (`search_error`). Searching before any index succeeds with an empty result list and starts no trial.

### Exit codes

| Code | Meaning |
|---|---|
| `0` | Success |
| `1` | Runtime failure: storage/commit failure, I/O, logging, license-state access |
| `2` | Invalid configuration, invalid CLI value, no roots/repositories for index, or invalid search query/filter/limit |

## 7. Security notes

- Do not put secrets in configuration. Aether needs none.
- `embeddings.provider` is restricted to `local`; configuration cannot turn on a remote model.
- Trial and license state never live in configuration and cannot be unlocked from TOML.
- The project-local file affects only commands run from that project tree. It is read-only input; Aether never edits it automatically.
- `config init` writes only the global file. It does not create project files or modify repositories.

## 8. Trade-offs

- **Strict unknown keys** can make upgrades noisier when a key is removed, but it prevents silent misconfiguration. Removed keys will produce a clear parser error naming the key.
- **Nearest project file only** keeps precedence predictable. Nested project files are not cascaded; the nearest one is the project layer.
- **Arrays replace rather than append** makes overriding deterministic; a project that wants a different root set must restate it.
- **Uniform dot-directories** simplify documentation and support across operating systems, at the cost of not matching native platform conventions by default.
- **Later-phase keys** (`[git]`, `[embeddings]`, watcher keys, and `index.workers`) are accepted and validated now so configuration files are forward-compatible. `status` states clearly which capabilities exist in the current build.
