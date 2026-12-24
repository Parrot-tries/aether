//! Command implementations and shared context.

pub mod config;
pub mod index;
pub mod search;
pub mod status;
pub mod trial;

use std::path::PathBuf;

use aether_core::LoadedConfig;
use aether_core::config::{Config, ConfigSource, ConfigWarning};
use aether_core::paths::ConfigPaths;
use aether_license::LicenseManager;
use serde::Serialize;

/// Validated state shared by every command handler.
pub struct CommandContext {
    /// Whether `--json` was requested.
    pub json: bool,
    /// Discovered configuration, data, and database paths.
    pub paths: ConfigPaths,
    /// Validated effective configuration and its sources.
    pub loaded: LoadedConfig,
}

impl CommandContext {
    /// Effective configuration.
    pub fn config(&self) -> &Config {
        &self.loaded.config
    }

    /// Configuration files that contributed, lowest precedence first.
    pub fn sources(&self) -> &[ConfigSource] {
        &self.loaded.sources
    }

    /// Non-fatal validation messages.
    pub fn warnings(&self) -> &[ConfigWarning] {
        &self.loaded.warnings
    }
}

/// JSON representation of resolved paths.
#[derive(Debug, Clone, Serialize)]
pub struct PathsView {
    /// Working directory used for project configuration discovery.
    pub cwd: PathBuf,
    /// Home directory used for `~` expansion.
    pub home_dir: PathBuf,
    /// Global configuration directory.
    pub config_dir: PathBuf,
    /// Data directory.
    pub data_dir: PathBuf,
    /// Global configuration file.
    pub global_config: PathBuf,
    /// Nearest project configuration file, when present.
    pub project_config: Option<PathBuf>,
    /// Effective SQLite database file.
    pub database: PathBuf,
    /// Local trial and license state directory.
    pub trial_dir: PathBuf,
}

/// Build the serialisable path view for a context.
pub fn paths_view(context: &CommandContext) -> PathsView {
    let paths = &context.paths;
    PathsView {
        cwd: paths.cwd.clone(),
        home_dir: paths.home_dir.clone(),
        config_dir: paths.config_dir.clone(),
        data_dir: paths.data_dir.clone(),
        global_config: paths.global_config.clone(),
        project_config: paths.project_config.clone(),
        database: context.config().storage.database.clone(),
        trial_dir: LicenseManager::new(&paths.data_dir)
            .root_dir()
            .to_path_buf(),
    }
}
