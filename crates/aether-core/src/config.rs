//! Configuration loading, merging, and validation.
//!
//! Precedence is: built-in defaults, then the global file
//! (`~/.config/aether/config.toml`), then the nearest project file
//! (`.aether/config.toml`). Tables merge key by key; arrays replace the
//! previous value. Path values are expanded (`~`) and resolved against the
//! directory of the file that sets them.
//!
//! Every key is validated. Unknown keys are rejected so a typo never silently
//! changes indexing behavior. Errors include the file and key whenever the
//! offending value came from one file.

use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::paths::{ConfigPaths, expand_tilde, make_absolute, normalize_lexical, write_atomic};

/// Configuration format version understood by this build.
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// Built-in worker count meaning "choose from available parallelism".
pub const AUTO_WORKERS: u16 = 0;

/// Configuration warning that does not block startup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigWarning {
    /// Dotted configuration key.
    pub key: String,
    /// Human-readable explanation and next step.
    pub message: String,
}

/// Which configuration file a source refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConfigScope {
    /// `~/.config/aether/config.toml`.
    Global,
    /// Nearest `.aether/config.toml`.
    Project,
}

impl ConfigScope {
    /// Lowercase name used in configuration output and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

/// A configuration file that contributed to the effective configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConfigSource {
    /// Global or project scope.
    pub scope: ConfigScope,
    /// File that was loaded.
    pub path: PathBuf,
}

/// Effective configuration and the files that produced it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedConfig {
    /// Fully merged and validated configuration.
    pub config: Config,
    /// Files that were read, in precedence order (lowest first).
    pub sources: Vec<ConfigSource>,
    /// Non-fatal validation messages.
    pub warnings: Vec<ConfigWarning>,
}

/// Errors from loading, parsing, or validating configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// A configuration file could not be read.
    #[error("could not read config `{path}`: {source}")]
    Read {
        /// File path.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// A configuration file is not valid TOML for this schema.
    #[error("invalid TOML in config `{path}`: {source}")]
    Parse {
        /// File path.
        path: PathBuf,
        /// TOML parser error with line and column details.
        /// Boxed to keep `Result<_, ConfigError>` small on all call paths.
        #[source]
        source: Box<toml::de::Error>,
    },

    /// A value in one configuration file is outside its allowed domain.
    #[error("invalid config `{path}` at `{key}`: {message}")]
    Invalid {
        /// File that contains the value.
        path: PathBuf,
        /// Dotted key or indexed key (for example `index.roots[0]`).
        key: String,
        /// What is wrong and what is accepted.
        message: String,
    },

    /// A combination of valid values from one or more files is inconsistent.
    #[error("invalid effective configuration at `{key}`: {message}")]
    InvalidEffective {
        /// Dotted key.
        key: String,
        /// What conflicts.
        message: String,
    },

    /// A configuration file already exists and replacement was not requested.
    #[error("config `{path}` already exists; pass `--force` to replace it")]
    AlreadyExists {
        /// Existing file.
        path: PathBuf,
    },

    /// A configuration file could not be written.
    #[error("could not write config `{path}`: {source}")]
    Write {
        /// Destination file.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
}

/// Logging verbosity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    /// Most verbose.
    Trace,
    /// Developer diagnostics.
    Debug,
    /// Normal operational messages.
    Info,
    /// Recoverable problems.
    Warn,
    /// Failures.
    Error,
}

impl LogLevel {
    /// Lowercase name used in configuration and filters.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Trace => "trace",
            Self::Debug => "debug",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for LogLevel {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "trace" => Ok(Self::Trace),
            "debug" => Ok(Self::Debug),
            "info" => Ok(Self::Info),
            "warn" => Ok(Self::Warn),
            "error" => Ok(Self::Error),
            other => Err(format!(
                "unknown level `{other}`; expected one of: trace, debug, info, warn, error"
            )),
        }
    }
}

/// Structured log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// Multi-line, human-oriented output.
    Pretty,
    /// Single-line, compact human output.
    Compact,
    /// Newline-delimited JSON objects.
    Json,
}

impl LogFormat {
    /// Lowercase name used in configuration.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pretty => "pretty",
            Self::Compact => "compact",
            Self::Json => "json",
        }
    }
}

impl fmt::Display for LogFormat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for LogFormat {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pretty" => Ok(Self::Pretty),
            "compact" => Ok(Self::Compact),
            "json" => Ok(Self::Json),
            other => Err(format!(
                "unknown format `{other}`; expected one of: pretty, compact, json"
            )),
        }
    }
}

/// When to emit ANSI color in log output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ColorChoice {
    /// Color only when stderr is a terminal and `NO_COLOR` is not set.
    Auto,
    /// Always emit ANSI color.
    Always,
    /// Never emit ANSI color.
    Never,
}

impl ColorChoice {
    /// Lowercase name used in configuration.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Always => "always",
            Self::Never => "never",
        }
    }
}

impl fmt::Display for ColorChoice {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl FromStr for ColorChoice {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "auto" => Ok(Self::Auto),
            "always" => Ok(Self::Always),
            "never" => Ok(Self::Never),
            other => Err(format!(
                "unknown color mode `{other}`; expected one of: auto, always, never"
            )),
        }
    }
}

/// Repository discovery and indexing settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IndexConfig {
    /// Directories scanned for Git repositories and (optionally) plain folders.
    pub roots: Vec<PathBuf>,
    /// Skip files matched by each repository's `.gitignore` rules.
    pub respect_gitignore: bool,
    /// Skip files matched by `.aetherignore` files.
    pub respect_aetherignore: bool,
    /// Follow symbolic links while walking. Off by default to avoid cycles and escapes.
    pub follow_symlinks: bool,
    /// Include hidden files and directories (except `.git`).
    pub include_hidden: bool,
    /// Index a root that is not a Git repository as a plain folder repository.
    pub include_non_git: bool,
    /// Largest file to read, in kibibytes (1024 bytes).
    pub max_file_size_kb: u64,
    /// Worker threads. `0` selects available parallelism.
    pub workers: u16,
    /// Watch roots for changes (daemon mode).
    pub watch: bool,
    /// Quiet period before a watcher batch is indexed, in milliseconds.
    pub debounce_ms: u64,
}

/// Local database settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StorageConfig {
    /// SQLite database file. Relative values resolve against the setting file's directory.
    pub database: PathBuf,
    /// How long a writer waits for a lock, in milliseconds.
    pub busy_timeout_ms: u64,
}

/// Result-size limits for search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchConfig {
    /// Results returned when `--limit` is not given.
    pub default_limit: usize,
    /// Largest accepted `--limit`.
    pub max_limit: usize,
}

/// Git history context settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GitConfig {
    /// Collect file history metadata during indexing.
    pub history: bool,
    /// Most recent commits per repository inspected for file history context.
    pub history_depth: u32,
}

/// Local embedding pipeline settings. Remote providers are not supported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmbeddingsConfig {
    /// Enable semantic vectors when the Phase 2 embedding pipeline is present.
    pub enabled: bool,
    /// Embedding provider. Only `local` is valid.
    pub provider: String,
    /// Local model identifier or path. Aether never downloads models implicitly.
    pub model: String,
    /// Vector length produced by the model.
    pub dimension: u32,
    /// Inputs per embedding batch.
    pub batch_size: u32,
}

/// Logging settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LoggingConfig {
    /// Minimum level written to stderr.
    pub level: LogLevel,
    /// Human or JSON output.
    pub format: LogFormat,
    /// ANSI color policy.
    pub color: ColorChoice,
}

/// Complete effective configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Config {
    /// Configuration format version.
    pub schema_version: u32,
    /// Indexing settings.
    pub index: IndexConfig,
    /// Storage settings.
    pub storage: StorageConfig,
    /// Search settings.
    pub search: SearchConfig,
    /// Git context settings.
    pub git: GitConfig,
    /// Embedding settings.
    pub embeddings: EmbeddingsConfig,
    /// Logging settings.
    pub logging: LoggingConfig,
}

impl Config {
    fn defaults(data_dir: &Path) -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            index: IndexConfig {
                roots: Vec::new(),
                respect_gitignore: true,
                respect_aetherignore: true,
                follow_symlinks: false,
                include_hidden: false,
                include_non_git: false,
                max_file_size_kb: 1024,
                workers: AUTO_WORKERS,
                watch: false,
                debounce_ms: 500,
            },
            storage: StorageConfig {
                database: data_dir.join("aether.db"),
                busy_timeout_ms: 5_000,
            },
            search: SearchConfig {
                default_limit: 20,
                max_limit: 200,
            },
            git: GitConfig {
                history: true,
                history_depth: 2_000,
            },
            embeddings: EmbeddingsConfig {
                enabled: true,
                provider: "local".to_owned(),
                model: "all-MiniLM-L6-v2".to_owned(),
                dimension: 384,
                batch_size: 32,
            },
            logging: LoggingConfig {
                level: LogLevel::Info,
                format: LogFormat::Pretty,
                color: ColorChoice::Auto,
            },
        }
    }
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Layer {
    schema_version: Option<u32>,
    index: Option<IndexLayer>,
    storage: Option<StorageLayer>,
    search: Option<SearchLayer>,
    git: Option<GitLayer>,
    embeddings: Option<EmbeddingsLayer>,
    logging: Option<LoggingLayer>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct IndexLayer {
    roots: Option<Vec<PathBuf>>,
    respect_gitignore: Option<bool>,
    respect_aetherignore: Option<bool>,
    follow_symlinks: Option<bool>,
    include_hidden: Option<bool>,
    include_non_git: Option<bool>,
    max_file_size_kb: Option<u64>,
    workers: Option<u64>,
    watch: Option<bool>,
    debounce_ms: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct StorageLayer {
    database: Option<PathBuf>,
    busy_timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct SearchLayer {
    default_limit: Option<u64>,
    max_limit: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct GitLayer {
    history: Option<bool>,
    history_depth: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct EmbeddingsLayer {
    enabled: Option<bool>,
    provider: Option<String>,
    model: Option<String>,
    dimension: Option<u64>,
    batch_size: Option<u64>,
}

#[derive(Debug, Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LoggingLayer {
    level: Option<String>,
    format: Option<String>,
    color: Option<String>,
}

fn invalid(path: &Path, key: impl Into<String>, message: impl Into<String>) -> ConfigError {
    ConfigError::Invalid {
        path: path.to_path_buf(),
        key: key.into(),
        message: message.into(),
    }
}

impl Layer {
    fn apply(
        self,
        config: &mut Config,
        file: &Path,
        paths: &ConfigPaths,
    ) -> Result<(), ConfigError> {
        let base = file.parent().unwrap_or_else(|| Path::new("."));

        if let Some(version) = self.schema_version
            && version != CONFIG_SCHEMA_VERSION
        {
            return Err(invalid(
                file,
                "schema_version",
                format!(
                    "unsupported version {version}; this build supports version {CONFIG_SCHEMA_VERSION}"
                ),
            ));
        }

        if let Some(layer) = self.index {
            layer.apply(&mut config.index, file, base, paths)?;
        }
        if let Some(layer) = self.storage {
            layer.apply(&mut config.storage, file, base, paths)?;
        }
        if let Some(layer) = self.search {
            layer.apply(&mut config.search, file)?;
        }
        if let Some(layer) = self.git {
            layer.apply(&mut config.git, file)?;
        }
        if let Some(layer) = self.embeddings {
            layer.apply(&mut config.embeddings, file)?;
        }
        if let Some(layer) = self.logging {
            layer.apply(&mut config.logging, file)?;
        }
        Ok(())
    }
}

impl IndexLayer {
    fn apply(
        self,
        target: &mut IndexConfig,
        file: &Path,
        base: &Path,
        paths: &ConfigPaths,
    ) -> Result<(), ConfigError> {
        if let Some(roots) = self.roots {
            let mut resolved = Vec::with_capacity(roots.len());
            let mut seen = HashSet::new();
            for (index, raw) in roots.into_iter().enumerate() {
                let key = format!("index.roots[{index}]");
                let root = resolve_root(&raw, base, &paths.home_dir)
                    .map_err(|message| invalid(file, &key, message))?;
                let canonical = fs::canonicalize(&root).map_err(|source| {
                    invalid(
                        file,
                        &key,
                        format!("root `{}` could not be resolved: {source}", root.display()),
                    )
                })?;
                if !seen.insert(canonical) {
                    return Err(invalid(
                        file,
                        &key,
                        format!("root `{}` is listed more than once", root.display()),
                    ));
                }
                resolved.push(root);
            }
            target.roots = resolved;
        }

        if let Some(value) = self.respect_gitignore {
            target.respect_gitignore = value;
        }
        if let Some(value) = self.respect_aetherignore {
            target.respect_aetherignore = value;
        }
        if let Some(value) = self.follow_symlinks {
            target.follow_symlinks = value;
        }
        if let Some(value) = self.include_hidden {
            target.include_hidden = value;
        }
        if let Some(value) = self.include_non_git {
            target.include_non_git = value;
        }
        if let Some(value) = self.watch {
            target.watch = value;
        }
        if let Some(value) = self.max_file_size_kb {
            if !(1..=1_048_576).contains(&value) {
                return Err(invalid(
                    file,
                    "index.max_file_size_kb",
                    format!("value {value} is outside the accepted range 1..=1048576"),
                ));
            }
            target.max_file_size_kb = value;
        }
        if let Some(value) = self.workers {
            if value > 256 {
                return Err(invalid(
                    file,
                    "index.workers",
                    format!("value {value} is outside the accepted range 0..=256 (0 means auto)"),
                ));
            }
            target.workers = value as u16;
        }
        if let Some(value) = self.debounce_ms {
            if value > 60_000 {
                return Err(invalid(
                    file,
                    "index.debounce_ms",
                    format!("value {value} is outside the accepted range 0..=60000"),
                ));
            }
            target.debounce_ms = value;
        }
        Ok(())
    }
}

impl StorageLayer {
    fn apply(
        self,
        target: &mut StorageConfig,
        file: &Path,
        base: &Path,
        paths: &ConfigPaths,
    ) -> Result<(), ConfigError> {
        if let Some(raw) = self.database {
            let expanded = expand_tilde(&raw, &paths.home_dir)
                .map_err(|message| invalid(file, "storage.database", message))?;
            let database = normalize_lexical(&make_absolute(&expanded, base));
            validate_database_path(&database)
                .map_err(|message| invalid(file, "storage.database", message))?;
            target.database = database;
        }
        if let Some(value) = self.busy_timeout_ms {
            if !(1..=600_000).contains(&value) {
                return Err(invalid(
                    file,
                    "storage.busy_timeout_ms",
                    format!("value {value} is outside the accepted range 1..=600000"),
                ));
            }
            target.busy_timeout_ms = value;
        }
        Ok(())
    }
}

impl SearchLayer {
    fn apply(self, target: &mut SearchConfig, file: &Path) -> Result<(), ConfigError> {
        if let Some(value) = self.default_limit {
            if !(1..=1_000).contains(&value) {
                return Err(invalid(
                    file,
                    "search.default_limit",
                    format!("value {value} is outside the accepted range 1..=1000"),
                ));
            }
            target.default_limit = value as usize;
        }
        if let Some(value) = self.max_limit {
            if !(1..=1_000).contains(&value) {
                return Err(invalid(
                    file,
                    "search.max_limit",
                    format!("value {value} is outside the accepted range 1..=1000"),
                ));
            }
            target.max_limit = value as usize;
        }
        Ok(())
    }
}

impl GitLayer {
    fn apply(self, target: &mut GitConfig, file: &Path) -> Result<(), ConfigError> {
        if let Some(value) = self.history {
            target.history = value;
        }
        if let Some(value) = self.history_depth {
            if value > 1_000_000 {
                return Err(invalid(
                    file,
                    "git.history_depth",
                    format!("value {value} is outside the accepted range 0..=1000000"),
                ));
            }
            target.history_depth = value as u32;
        }
        Ok(())
    }
}

impl EmbeddingsLayer {
    fn apply(self, target: &mut EmbeddingsConfig, file: &Path) -> Result<(), ConfigError> {
        if let Some(value) = self.enabled {
            target.enabled = value;
        }
        if let Some(value) = self.provider {
            if value != "local" {
                return Err(invalid(
                    file,
                    "embeddings.provider",
                    format!(
                        "provider `{value}` is not supported; only `local` is allowed because code and vectors must not leave this machine"
                    ),
                ));
            }
            target.provider = value;
        }
        if let Some(value) = self.model {
            if value.trim().is_empty() {
                return Err(invalid(
                    file,
                    "embeddings.model",
                    "model must not be empty; use a local model name or path",
                ));
            }
            target.model = value;
        }
        if let Some(value) = self.dimension {
            if !(1..=8_192).contains(&value) {
                return Err(invalid(
                    file,
                    "embeddings.dimension",
                    format!("value {value} is outside the accepted range 1..=8192"),
                ));
            }
            target.dimension = value as u32;
        }
        if let Some(value) = self.batch_size {
            if !(1..=1_024).contains(&value) {
                return Err(invalid(
                    file,
                    "embeddings.batch_size",
                    format!("value {value} is outside the accepted range 1..=1024"),
                ));
            }
            target.batch_size = value as u32;
        }
        Ok(())
    }
}

impl LoggingLayer {
    fn apply(self, target: &mut LoggingConfig, file: &Path) -> Result<(), ConfigError> {
        if let Some(value) = self.level {
            target.level = LogLevel::from_str(&value)
                .map_err(|message| invalid(file, "logging.level", message))?;
        }
        if let Some(value) = self.format {
            target.format = LogFormat::from_str(&value)
                .map_err(|message| invalid(file, "logging.format", message))?;
        }
        if let Some(value) = self.color {
            target.color = ColorChoice::from_str(&value)
                .map_err(|message| invalid(file, "logging.color", message))?;
        }
        Ok(())
    }
}

/// Load the effective configuration for `paths`.
///
/// Missing configuration files are normal and leave defaults in effect.
/// Invalid files, unknown keys, missing roots, and inconsistent combinations
/// return an error that names the file and key where possible.
pub fn load(paths: &ConfigPaths) -> Result<LoadedConfig, ConfigError> {
    let mut config = Config::defaults(&paths.data_dir);
    let mut sources = Vec::new();

    let candidates = [
        (ConfigScope::Global, Some(paths.global_config.clone())),
        (ConfigScope::Project, paths.project_config.clone()),
    ];

    for (scope, candidate) in candidates {
        let Some(path) = candidate else {
            continue;
        };
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => continue,
            Err(source) => return Err(ConfigError::Read { path, source }),
        };
        let layer: Layer = toml::from_str(&text).map_err(|source| ConfigError::Parse {
            path: path.clone(),
            source: Box::new(source),
        })?;
        layer.apply(&mut config, &path, paths)?;
        sources.push(ConfigSource { scope, path });
    }

    let warnings = validate_effective(&config)?;
    Ok(LoadedConfig {
        config,
        sources,
        warnings,
    })
}

fn validate_effective(config: &Config) -> Result<Vec<ConfigWarning>, ConfigError> {
    if config.search.default_limit > config.search.max_limit {
        return Err(ConfigError::InvalidEffective {
            key: "search.default_limit".to_owned(),
            message: format!(
                "default limit {} must not exceed max_limit {}",
                config.search.default_limit, config.search.max_limit
            ),
        });
    }

    validate_database_path(&config.storage.database).map_err(|message| {
        ConfigError::InvalidEffective {
            key: "storage.database".to_owned(),
            message,
        }
    })?;

    if let Some(database) = canonical_with_missing(&config.storage.database) {
        for (index, root) in config.index.roots.iter().enumerate() {
            let Ok(canonical_root) = fs::canonicalize(root) else {
                continue;
            };
            if database.starts_with(&canonical_root) {
                return Err(ConfigError::InvalidEffective {
                    key: "storage.database".to_owned(),
                    message: format!(
                        "database `{}` is inside indexed root `{}` (index.roots[{index}]); move it outside indexed roots to prevent self-indexing",
                        config.storage.database.display(),
                        root.display()
                    ),
                });
            }
        }
    }

    let mut warnings = Vec::new();
    if config.index.roots.is_empty() {
        warnings.push(ConfigWarning {
            key: "index.roots".to_owned(),
            message: "no repository roots are configured; run `aether config init --root <PATH>` and then `aether index`".to_owned(),
        });
    }
    Ok(warnings)
}

/// Resolve and validate one repository root.
///
/// `raw` may start with `~`; relative paths resolve against `base`. The path
/// must exist, be a directory, and be readable. The returned path is absolute
/// and lexically normalized, but symbolic links are not resolved.
pub fn resolve_root(raw: &Path, base: &Path, home: &Path) -> Result<PathBuf, String> {
    if raw.as_os_str().is_empty() {
        return Err("path must not be empty".to_owned());
    }
    let expanded = expand_tilde(raw, home)?;
    let absolute = normalize_lexical(&make_absolute(&expanded, base));

    let metadata = fs::metadata(&absolute).map_err(|source| {
        format!(
            "root `{}` is not accessible: {source}; create it or update the path",
            absolute.display()
        )
    })?;
    if !metadata.is_dir() {
        return Err(format!("root `{}` is not a directory", absolute.display()));
    }
    fs::read_dir(&absolute).map_err(|source| {
        format!(
            "root `{}` is not readable: {source}; check directory permissions",
            absolute.display()
        )
    })?;
    Ok(absolute)
}

fn validate_database_path(database: &Path) -> Result<(), String> {
    if database.file_name().is_none() {
        return Err(format!(
            "database path `{}` has no file name",
            database.display()
        ));
    }
    if database.exists() && database.is_dir() {
        return Err(format!(
            "database path `{}` is a directory; choose a file path",
            database.display()
        ));
    }

    let mut ancestor = database.parent();
    while let Some(dir) = ancestor {
        if dir.exists() {
            if !dir.is_dir() {
                return Err(format!(
                    "database parent `{}` is not a directory; choose another storage.database",
                    dir.display()
                ));
            }
            break;
        }
        ancestor = dir.parent();
    }
    Ok(())
}

/// Canonicalize the longest existing prefix and append the missing suffix.
fn canonical_with_missing(path: &Path) -> Option<PathBuf> {
    let mut suffix = Vec::new();
    let mut cursor = path.to_path_buf();
    loop {
        if let Ok(mut base) = fs::canonicalize(&cursor) {
            for part in suffix.iter().rev() {
                base.push(part);
            }
            return Some(base);
        }
        let name = cursor.file_name()?.to_os_string();
        suffix.push(name);
        if !cursor.pop() {
            return None;
        }
    }
}

fn toml_quote(value: &str) -> String {
    // JSON string syntax is valid TOML basic string syntax for these escapes.
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned())
}

/// Build the commented starter configuration written by `aether config init`.
///
/// The text is valid TOML and parses with the current schema.
pub fn starter_template(roots: &[PathBuf]) -> String {
    let roots_list = roots
        .iter()
        .map(|root| toml_quote(&root.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        r#"# Aether configuration (schema version 1).
# Full reference: docs/configuration.md
# Precedence: defaults < this file < nearest .aether/config.toml

schema_version = 1

[index]
# Directories scanned for Git repositories. Add one or more absolute paths.
roots = [{roots_list}]
respect_gitignore = true
respect_aetherignore = true
follow_symlinks = false
include_hidden = false
include_non_git = false
max_file_size_kb = 1024
# 0 selects available parallelism; values bound file read/hash/extract worker threads.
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
"#
    )
}

/// Write a starter configuration to `path`.
///
/// Without `force`, an existing file is never replaced. With `force`, the file
/// is replaced atomically. `roots` must already be resolved with [`resolve_root`].
pub fn write_starter_config(
    path: &Path,
    roots: &[PathBuf],
    force: bool,
) -> Result<(), ConfigError> {
    if path.exists() && !force {
        return Err(ConfigError::AlreadyExists {
            path: path.to_path_buf(),
        });
    }
    let text = starter_template(roots);
    write_atomic(path, text.as_bytes()).map_err(|source| ConfigError::Write {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    struct Fixture {
        _temp: tempfile::TempDir,
        paths: ConfigPaths,
        home: PathBuf,
        work: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let temp = tempfile::tempdir().expect("temp dir");
            let home = temp.path().join("home");
            let work = temp.path().join("work");
            fs::create_dir_all(&home).expect("home");
            fs::create_dir_all(&work).expect("work");
            let home_for_env = home.clone();
            let paths = ConfigPaths::discover_with(&work, move |key| match key {
                "HOME" => Some(OsString::from(&home_for_env)),
                _ => None,
            });
            Self {
                _temp: temp,
                paths,
                home,
                work,
            }
        }

        fn root(&self, name: &str) -> PathBuf {
            let root = self.work.join(name);
            fs::create_dir_all(&root).expect("root dir");
            root
        }

        fn write_global(&self, text: &str) {
            fs::create_dir_all(&self.paths.config_dir).expect("global config dir");
            fs::write(&self.paths.global_config, text).expect("write global config");
        }

        fn write_project(&self, text: &str) -> PathBuf {
            let path = self.work.join(".aether").join("config.toml");
            fs::create_dir_all(path.parent().expect("project config dir"))
                .expect("project config dir");
            fs::write(&path, text).expect("write project config");
            path
        }

        /// Rediscover paths so a project file written by the test is visible.
        fn load(&self) -> Result<LoadedConfig, ConfigError> {
            let home = self.home.clone();
            let paths = ConfigPaths::discover_with(&self.work, move |key| match key {
                "HOME" => Some(OsString::from(&home)),
                _ => None,
            });
            load(&paths)
        }
    }

    #[test]
    fn missing_files_yield_valid_defaults_with_onboarding_warning() {
        let fixture = Fixture::new();
        let loaded = fixture.load().expect("defaults load");
        assert!(loaded.sources.is_empty());
        assert_eq!(loaded.config.schema_version, CONFIG_SCHEMA_VERSION);
        assert!(
            loaded.config.storage.database.ends_with(
                Path::new(".local")
                    .join("share")
                    .join("aether")
                    .join("aether.db")
            )
        );
        assert_eq!(loaded.config.index.workers, AUTO_WORKERS);
        assert_eq!(loaded.config.logging.level, LogLevel::Info);
        assert_eq!(loaded.warnings.len(), 1);
        assert_eq!(loaded.warnings[0].key, "index.roots");
    }

    #[test]
    fn global_then_project_layers_merge_and_arrays_replace() {
        let fixture = Fixture::new();
        let root_a = fixture.root("repo-a");
        let root_b = fixture.root("repo-b");
        let global = format!(
            r#"
schema_version = 1
[index]
roots = [{}]
workers = 2
[logging]
level = "debug"
[search]
max_limit = 50
"#,
            toml_quote(root_a.to_str().expect("utf8 root"))
        );
        fixture.write_global(&global);
        fixture.write_project(
            r#"
[index]
roots = ["../repo-b"]
[search]
default_limit = 10
"#,
        );

        let loaded = fixture.load().expect("layered load");
        assert_eq!(loaded.config.index.roots, vec![root_b.clone()]);
        assert_eq!(loaded.config.index.workers, 2, "global scalar survives");
        assert_eq!(loaded.config.search.max_limit, 50, "global scalar survives");
        assert_eq!(loaded.config.search.default_limit, 10, "project overrides");
        assert_eq!(loaded.config.logging.level, LogLevel::Debug);
        assert_eq!(loaded.sources.len(), 2);
        assert_eq!(loaded.sources[0].scope, ConfigScope::Global);
        assert_eq!(loaded.sources[1].scope, ConfigScope::Project);
        assert!(loaded.warnings.is_empty());
    }

    #[test]
    fn relative_paths_resolve_from_setting_file_and_tilde_expands() {
        let fixture = Fixture::new();
        let project_root = fixture.root("repo");
        let database = fixture.home.join("custom").join("aether.db");
        fixture.write_project(
            r#"
[index]
roots = ["../repo"]
[storage]
database = "~/custom/aether.db"
"#,
        );

        let loaded = fixture.load().expect("relative paths load");
        assert_eq!(loaded.config.index.roots, vec![project_root]);
        assert_eq!(loaded.config.storage.database, database);
    }

    #[test]
    fn unknown_key_is_rejected_with_file_information() {
        let fixture = Fixture::new();
        fixture.write_global("[index]\nrootz = []\n");
        let error = fixture.load().expect_err("unknown key must fail");
        let message = error.to_string();
        assert!(matches!(error, ConfigError::Parse { .. }));
        assert!(message.contains("rootz"), "message: {message}");
        assert!(
            message.contains("config.toml"),
            "message names the file: {message}"
        );
    }

    #[test]
    fn missing_root_names_file_and_indexed_key() {
        let fixture = Fixture::new();
        let missing = fixture.work.join("does-not-exist");
        let global = format!(
            "[index]\nroots = [{}]\n",
            toml_quote(missing.to_str().expect("utf8 path"))
        );
        fixture.write_global(&global);

        let error = fixture.load().expect_err("missing root must fail");
        match &error {
            ConfigError::Invalid { path, key, .. } => {
                assert_eq!(path, &fixture.paths.global_config);
                assert_eq!(key, "index.roots[0]");
            }
            other => panic!("unexpected error: {other}"),
        }
        assert!(error.to_string().contains("not accessible"));
    }

    #[test]
    fn root_that_is_a_file_is_rejected() {
        let fixture = Fixture::new();
        let file = fixture.work.join("file.txt");
        fs::write(&file, "not a directory").expect("write file");
        let global = format!(
            "[index]\nroots = [{}]\n",
            toml_quote(file.to_str().expect("utf8 path"))
        );
        fixture.write_global(&global);

        let error = fixture.load().expect_err("file root must fail");
        assert!(error.to_string().contains("not a directory"), "{error}");
    }

    #[test]
    fn duplicate_roots_are_rejected() {
        let fixture = Fixture::new();
        fixture.root("repo");
        // Both project-relative spellings resolve to the same directory.
        fixture.write_project("[index]\nroots = [\"../repo\", \"../repo/.\"]\n");

        let error = fixture.load().expect_err("duplicate root must fail");
        let message = error.to_string();
        assert!(message.contains("index.roots[1]"), "{message}");
        assert!(message.contains("more than once"), "{message}");
    }

    #[test]
    fn database_inside_indexed_root_is_rejected() {
        let fixture = Fixture::new();
        fixture.root("repo");
        fixture.write_project(
            r#"
[index]
roots = ["../repo"]
[storage]
database = "../repo/.aether/aether.db"
"#,
        );

        let error = fixture.load().expect_err("self-indexing must fail");
        match &error {
            ConfigError::InvalidEffective { key, .. } => assert_eq!(key, "storage.database"),
            other => panic!("unexpected error: {other}"),
        }
        assert!(error.to_string().contains("inside indexed root"), "{error}");
    }

    #[test]
    fn out_of_range_values_name_exact_keys() {
        let fixture = Fixture::new();
        fixture.write_global("[index]\nmax_file_size_kb = 0\n");
        let error = fixture.load().expect_err("zero size must fail");
        match &error {
            ConfigError::Invalid { key, .. } => assert_eq!(key, "index.max_file_size_kb"),
            other => panic!("unexpected error: {other}"),
        }

        fixture.write_global("[logging]\nlevel = \"verbose\"\n");
        let error = fixture.load().expect_err("unknown level must fail");
        match &error {
            ConfigError::Invalid { key, .. } => assert_eq!(key, "logging.level"),
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn constraints_across_layers_are_checked() {
        let fixture = Fixture::new();
        fixture.write_global("[search]\nmax_limit = 10\n");
        fixture.write_project("[search]\ndefault_limit = 20\n");

        let error = fixture.load().expect_err("limit conflict must fail");
        match &error {
            ConfigError::InvalidEffective { key, .. } => assert_eq!(key, "search.default_limit"),
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn remote_embedding_provider_is_rejected() {
        let fixture = Fixture::new();
        fixture.write_global("[embeddings]\nprovider = \"openai\"\n");
        let error = fixture.load().expect_err("remote provider must fail");
        match &error {
            ConfigError::Invalid { key, .. } => assert_eq!(key, "embeddings.provider"),
            other => panic!("unexpected error: {other}"),
        }
        assert!(error.to_string().contains("only `local`"), "{error}");
    }

    #[test]
    fn unsupported_schema_version_is_rejected() {
        let fixture = Fixture::new();
        fixture.write_global("schema_version = 2\n");
        let error = fixture.load().expect_err("future schema must fail");
        match &error {
            ConfigError::Invalid { key, .. } => assert_eq!(key, "schema_version"),
            other => panic!("unexpected error: {other}"),
        }
    }

    #[test]
    fn starter_template_round_trips_and_refuses_overwrite() {
        let fixture = Fixture::new();
        let root = fixture.root("repo");
        write_starter_config(
            &fixture.paths.global_config,
            std::slice::from_ref(&root),
            false,
        )
        .expect("write starter");
        let loaded = fixture.load().expect("starter loads");
        assert_eq!(loaded.config.index.roots, vec![root.clone()]);
        assert_eq!(loaded.sources.len(), 1);
        assert!(loaded.warnings.is_empty());
        assert_eq!(loaded.config.search.default_limit, 20);
        assert_eq!(loaded.config.embeddings.provider, "local");
        assert_eq!(loaded.config.logging.color, ColorChoice::Auto);

        let error = write_starter_config(&fixture.paths.global_config, &[root], false)
            .expect_err("existing config must not be overwritten");
        assert!(matches!(error, ConfigError::AlreadyExists { .. }));

        write_starter_config(&fixture.paths.global_config, &[], true).expect("force replace");
        let loaded = fixture.load().expect("forced template loads");
        assert!(loaded.config.index.roots.is_empty());
        assert_eq!(loaded.warnings.len(), 1);
    }

    #[test]
    fn tilde_other_user_is_rejected() {
        let fixture = Fixture::new();
        fixture.write_project("[storage]\ndatabase = \"~someone/aether.db\"\n");
        let error = fixture.load().expect_err("unsupported tilde must fail");
        match &error {
            ConfigError::Invalid { key, .. } => assert_eq!(key, "storage.database"),
            other => panic!("unexpected error: {other}"),
        }
    }
}
