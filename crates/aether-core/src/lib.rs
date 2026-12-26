//! Core, open-source building blocks for Aether.
//!
//! This crate owns configuration discovery, path resolution, repository
//! discovery, incremental indexing, keyword search, and transactional SQLite
//! storage. It contains no network code and no payment or license-gate logic.

#![forbid(unsafe_code)]

pub mod config;
pub mod discovery;
pub mod index;
pub mod paths;
pub mod search;
pub mod storage;

pub use config::{
    Config, ConfigError, ConfigScope, ConfigSource, ConfigWarning, LoadedConfig, LogFormat,
    LogLevel, LoggingConfig,
};
pub use discovery::{DiscoveredRepository, RepositoryKind, discover_repositories};
pub use index::{
    IndexError, IndexOptions, IndexProgress, IndexReport, RepositoryIndexReport,
    index_repositories, index_repositories_with_registry, recover_stale_runs,
};
pub use paths::ConfigPaths;
pub use search::{SearchError, SearchFilters, SearchResult, SearchResults, search_symbols};
pub use storage::{Database, StorageError, StorageStats};
