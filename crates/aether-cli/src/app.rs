//! Application wiring: parse, discover config, initialise logging, dispatch.

use std::env;
use std::ffi::OsString;
use std::io;
use std::process::ExitCode;

use aether_core::config::{self, ConfigError};
use aether_core::index::IndexError;
use aether_core::paths::{ENV_CONFIG_DIR, ENV_DATA_DIR};
use aether_core::search::SearchError;
use aether_core::{ConfigPaths, StorageError};
use aether_license::LicenseError;
use clap::Parser;
use thiserror::Error;

use crate::cli::{Cli, Command, ConfigCommand, TrialCommand};
use crate::commands::{self, CommandContext};
use crate::{logging, output};

/// CLI-level errors with stable JSON codes and exit codes.
#[derive(Debug, Error)]
pub enum AppError {
    /// Configuration could not be read or validated. Exit code 2.
    #[error(transparent)]
    Config(#[from] ConfigError),

    /// A command-line value is invalid (for example, a missing `--root`). Exit code 2.
    #[error("invalid value for `{flag}`: {message}")]
    InvalidArgument {
        /// Flag name.
        flag: &'static str,
        /// What is wrong.
        message: String,
    },

    /// Storage could not be opened. Exit code 1.
    #[error(transparent)]
    Storage(#[from] StorageError),

    /// Trial state could not be read or updated. Exit code 1.
    #[error(transparent)]
    License(#[from] LicenseError),

    /// Indexing failed. Exit code 2 for no roots/repositories, otherwise 1.
    #[error(transparent)]
    Index(#[from] IndexError),

    /// Searching failed. Exit code 2 for invalid query/filters, otherwise 1.
    #[error(transparent)]
    Search(#[from] SearchError),

    /// Logging could not be initialised. Exit code 1.
    #[error("could not initialise logging: {0}")]
    Logging(String),

    /// An operating-system operation failed. Exit code 1.
    #[error("could not {action}: {source}")]
    Io {
        /// Short description of the failed action.
        action: &'static str,
        /// Underlying I/O error.
        #[source]
        source: io::Error,
    },

    /// An internal invariant failed while producing output. Exit code 1.
    #[error("internal error: {message}")]
    Internal {
        /// What failed.
        message: String,
    },
}

impl AppError {
    /// Stable machine-readable error code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Config(_) => "config_error",
            Self::InvalidArgument { .. } => "invalid_argument",
            Self::Storage(_) => "storage_error",
            Self::License(_) => "license_error",
            Self::Index(_) => "index_error",
            Self::Search(_) => "search_error",
            Self::Logging(_) => "logging_error",
            Self::Io { .. } => "io_error",
            Self::Internal { .. } => "internal_error",
        }
    }

    /// Process exit code: 2 for input/configuration, 1 for runtime failures.
    pub fn exit_code(&self) -> u8 {
        match self {
            Self::Config(_) | Self::InvalidArgument { .. } => 2,
            Self::Index(IndexError::NoRoots | IndexError::NoRepositories { .. }) => 2,
            Self::Search(
                SearchError::InvalidQuery
                | SearchError::InvalidKind { .. }
                | SearchError::InvalidLanguage { .. }
                | SearchError::InvalidLimit { .. },
            ) => 2,
            Self::Storage(_)
            | Self::License(_)
            | Self::Index(_)
            | Self::Search(_)
            | Self::Logging(_)
            | Self::Io { .. }
            | Self::Internal { .. } => 1,
        }
    }

    /// Optional next step shown with the error.
    pub fn hint(&self) -> Option<String> {
        match self {
            Self::Config(ConfigError::AlreadyExists { .. }) => {
                Some("Pass `--force` only when you intend to replace the file.".to_owned())
            }
            Self::Index(IndexError::NoRepositories { .. }) => Some(
                "Add a Git repository below a configured root, or set index.include_non_git = true to index the folder itself."
                    .to_owned(),
            ),
            _ => None,
        }
    }
}

/// Parse arguments, run the selected command, and map errors to exit codes.
pub fn run() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run_with(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            output::report_error(&error, json);
            ExitCode::from(error.exit_code())
        }
    }
}

fn run_with(cli: Cli) -> Result<(), AppError> {
    let cwd = env::current_dir().map_err(|source| AppError::Io {
        action: "read the current directory",
        source,
    })?;

    let config_dir_flag = cli.config_dir.clone();
    let data_dir_flag = cli.data_dir.clone();
    let paths = ConfigPaths::discover_with(&cwd, move |key| match key {
        ENV_CONFIG_DIR => config_dir_flag
            .as_ref()
            .map(|path| OsString::from(path.as_os_str()))
            .or_else(|| env::var_os(key)),
        ENV_DATA_DIR => data_dir_flag
            .as_ref()
            .map(|path| OsString::from(path.as_os_str()))
            .or_else(|| env::var_os(key)),
        _ => env::var_os(key),
    });

    let loaded = config::load(&paths)?;
    logging::init(&loaded.config.logging).map_err(AppError::Logging)?;
    tracing::debug!(
        global_config = %paths.global_config.display(),
        project_config = ?paths.project_config,
        roots = loaded.config.index.roots.len(),
        "configuration loaded"
    );

    let context = CommandContext {
        json: cli.json,
        paths,
        loaded,
    };

    match cli.command {
        Command::Config { command } => match command {
            ConfigCommand::Init(args) => commands::config::init(args, &context),
            ConfigCommand::Show => commands::config::show(&context),
            ConfigCommand::Validate => commands::config::validate(&context),
        },
        Command::Status => commands::status::run(&context),
        Command::Index(args) => commands::index::run(args, &context),
        Command::Search(args) => commands::search::run(args, &context),
        Command::Trial { command } => match command {
            TrialCommand::Status => commands::trial::status(&context),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_stable() {
        let no_roots = AppError::Index(IndexError::NoRoots);
        assert_eq!(no_roots.code(), "index_error");
        assert_eq!(no_roots.exit_code(), 2);

        let bad_search = AppError::Search(SearchError::InvalidQuery);
        assert_eq!(bad_search.code(), "search_error");
        assert_eq!(bad_search.exit_code(), 2);

        let invalid = AppError::InvalidArgument {
            flag: "--root",
            message: "missing".to_owned(),
        };
        assert_eq!(invalid.exit_code(), 2);
        assert_eq!(invalid.code(), "invalid_argument");
    }
}
