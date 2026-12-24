//! Command-line grammar and help text.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

/// Top-level CLI options and subcommands.
#[derive(Debug, Parser)]
#[command(
    name = "aether",
    version,
    about = "Local-first codebase intelligence for senior engineers and consultants",
    long_about = "Aether is a local-first codebase intelligence engine for senior engineers and consultants.\n\
                  It builds a private, queryable knowledge graph and semantic index of your repositories.\n\
                  Core indexing, search, and basic reports work fully offline.\n\n\
                  Full access is free for 90 days. No account, email, credit card, or payment method\n\
                  is required to start. After the trial, the full version is $5.99/month; core\n\
                  open-source features stay free forever.",
    after_help = "Examples:\n  aether config init --root ~/src\n  aether index\n  aether search \"rate limiting\" --language rust\n  aether status\n  aether trial status\n  aether search \"retry policy\" --json\n\nDocumentation: docs/architecture.md, docs/configuration.md, docs/trial.md",
    propagate_version = true,
    arg_required_else_help = true
)]
pub struct Cli {
    /// Print one machine-readable JSON object on stdout. Logs stay on stderr.
    #[arg(long, global = true)]
    pub json: bool,

    /// Use DIR instead of ~/.config/aether for configuration (also: AETHER_CONFIG_DIR).
    #[arg(long, global = true, value_name = "DIR")]
    pub config_dir: Option<PathBuf>,

    /// Use DIR instead of ~/.local/share/aether for data (also: AETHER_DATA_DIR).
    #[arg(long, global = true, value_name = "DIR")]
    pub data_dir: Option<PathBuf>,

    /// Command to run.
    #[command(subcommand)]
    pub command: Command,
}

/// Top-level subcommands.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Create, show, or validate configuration.
    Config {
        /// Configuration action.
        #[command(subcommand)]
        command: ConfigCommand,
    },

    /// Show effective configuration, storage state, and trial state.
    #[command(after_help = "Examples:\n  aether status\n  aether status --json")]
    Status,

    /// Index configured repositories, or the paths given on the command line.
    #[command(
        after_help = "Examples:\n  aether index\n  aether index --json\n  aether index path/to/repo --force\n\nIndexing discovers Git repositories under the configured roots (or the given\npaths), walks respect .gitignore and .aetherignore, and writes Rust, TypeScript,\nand Python symbols to the local SQLite index. Unchanged files are skipped\nincrementally; --force re-extracts every supported file. Progress and warnings\ngo to stderr. The 90-day trial starts only after the first index commits\nsuccessfully."
    )]
    Index(IndexArgs),

    /// Search indexed symbols by keyword.
    #[command(
        after_help = "Examples:\n  aether search \"rate limiting\" --language rust\n  aether search \"retry policy\" --repo payments --json\n  aether search RateLimiter --kind class --limit 5\n\nResults are ranked by BM25 relevance over symbol names, qualified names,\nsignatures, and documentation. Filters: --language, --repo, --kind, --limit.\nUse --json for one machine-readable JSON object on stdout."
    )]
    Search(SearchArgs),

    /// Inspect the local trial state.
    Trial {
        /// Trial action.
        #[command(subcommand)]
        command: TrialCommand,
    },
}

/// Configuration subcommands.
#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Write a commented global configuration file.
    #[command(
        after_help = "Examples:\n  aether config init\n  aether config init --root ~/src --root ~/work\n  aether config init --force --root ~/src\n\nThe command writes ~/.config/aether/config.toml unless --config-dir or\nAETHER_CONFIG_DIR selects another directory."
    )]
    Init(InitArgs),

    /// Print the effective configuration and its sources.
    #[command(after_help = "Examples:\n  aether config show\n  aether config show --json")]
    Show,

    /// Validate configuration files and report warnings.
    #[command(after_help = "Examples:\n  aether config validate\n  aether config validate --json")]
    Validate,
}

/// Arguments for `aether config init`.
#[derive(Debug, Args)]
pub struct InitArgs {
    /// Repository root to add; may be repeated. Relative paths resolve from the current directory.
    #[arg(long = "root", value_name = "PATH")]
    pub roots: Vec<PathBuf>,

    /// Replace an existing global configuration file atomically.
    #[arg(long)]
    pub force: bool,
}

/// Arguments for `aether index`.
#[derive(Debug, Args)]
pub struct IndexArgs {
    /// Index these paths instead of the configured roots; may be repeated.
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,

    /// Re-extract every supported file, even when files appear unchanged.
    #[arg(long)]
    pub force: bool,
}

/// Arguments for `aether search`.
#[derive(Debug, Args)]
pub struct SearchArgs {
    /// Natural-language or keyword query.
    #[arg(value_name = "QUERY")]
    pub query: String,

    /// Maximum results (default: search.default_limit from configuration).
    #[arg(long, value_name = "N")]
    pub limit: Option<usize>,

    /// Restrict to a language such as rust, typescript, or python.
    #[arg(long, value_name = "LANGUAGE")]
    pub language: Option<String>,

    /// Restrict to a repository name or stable id.
    #[arg(long, value_name = "REPO")]
    pub repo: Option<String>,

    /// Restrict to a symbol kind such as function, class, or method.
    #[arg(long, value_name = "KIND")]
    pub kind: Option<String>,
}

/// Trial subcommands.
#[derive(Debug, Subcommand)]
pub enum TrialCommand {
    /// Show the trial state without changing local files.
    #[command(after_help = "Examples:\n  aether trial status\n  aether trial status --json")]
    Status,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn clap_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn global_json_flag_works_before_and_after_subcommand() {
        let before = Cli::try_parse_from(["aether", "--json", "status"]).expect("before");
        assert!(before.json);
        assert!(matches!(before.command, Command::Status));

        let after = Cli::try_parse_from(["aether", "status", "--json"]).expect("after");
        assert!(after.json);
    }

    #[test]
    fn index_accepts_paths_and_force() {
        let cli = Cli::try_parse_from(["aether", "index", "crates", "--force"]).expect("parse");
        match cli.command {
            Command::Index(args) => {
                assert_eq!(args.paths, vec![PathBuf::from("crates")]);
                assert!(args.force);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn search_accepts_filters() {
        let cli = Cli::try_parse_from([
            "aether",
            "search",
            "rate limiting",
            "--limit",
            "5",
            "--language",
            "rust",
            "--repo",
            "api",
            "--kind",
            "function",
        ])
        .expect("parse");
        match cli.command {
            Command::Search(args) => {
                assert_eq!(args.query, "rate limiting");
                assert_eq!(args.limit, Some(5));
                assert_eq!(args.language.as_deref(), Some("rust"));
                assert_eq!(args.repo.as_deref(), Some("api"));
                assert_eq!(args.kind.as_deref(), Some("function"));
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }

    #[test]
    fn init_accepts_repeated_roots() {
        let cli = Cli::try_parse_from([
            "aether", "config", "init", "--root", "one", "--root", "two", "--force",
        ])
        .expect("parse");
        match cli.command {
            Command::Config {
                command: ConfigCommand::Init(args),
            } => {
                assert_eq!(args.roots, vec![PathBuf::from("one"), PathBuf::from("two")]);
                assert!(args.force);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    }
}
