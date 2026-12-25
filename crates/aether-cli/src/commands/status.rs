//! `aether status`: one calm overview of setup, storage, and trial state.

use std::path::PathBuf;

use aether_core::config::{ConfigScope, ConfigSource, ConfigWarning};
use aether_core::{Database, StorageStats};
use aether_license::{LicenseManager, unix_now};
use serde::Serialize;

use crate::app::AppError;
use crate::commands::trial::{TrialView, render_trial, trial_view};
use crate::commands::{CommandContext, PathsView, paths_view};
use crate::output;

const BUILD_PHASE: &str = "phase_1_indexing_and_search";
const CAPABILITY_NOTE: &str = "Phase 1 build: repository indexing and keyword symbol search are available. Reports and advanced features arrive in later phases.";

#[derive(Serialize)]
struct StorageView {
    path: PathBuf,
    #[serde(flatten)]
    stats: StorageStats,
}

#[derive(Serialize)]
struct Capabilities {
    phase: &'static str,
    indexing: bool,
    search: bool,
    reports: bool,
    note: &'static str,
}

impl Capabilities {
    fn current() -> Self {
        Self {
            phase: BUILD_PHASE,
            indexing: true,
            search: true,
            reports: false,
            note: CAPABILITY_NOTE,
        }
    }
}

#[derive(Serialize)]
struct StatusData {
    name: &'static str,
    version: &'static str,
    build_phase: &'static str,
    paths: PathsView,
    config_sources: Vec<ConfigSource>,
    warnings: Vec<ConfigWarning>,
    storage: StorageView,
    trial: TrialView,
    capabilities: Capabilities,
    next_steps: Vec<String>,
}

/// Open storage, inspect local state, and print the status overview.
pub fn run(context: &CommandContext) -> Result<(), AppError> {
    let config = context.config();
    let database = Database::open(&config.storage.database, config.storage.busy_timeout_ms)?;
    let stats = database.stats()?;
    let repository_count = stats.repositories;
    let storage = StorageView {
        path: database.path().to_path_buf(),
        stats,
    };

    let now = unix_now()?;
    let manager = LicenseManager::new(&context.paths.data_dir);
    let trial_status = manager.inspect(now)?;
    let trial = trial_view(&trial_status, now);

    let next_steps = if config.index.roots.is_empty() {
        vec![
            "Run `aether config init --root <PATH>` to add your first repository root.".to_owned(),
            "Run `aether status` again to confirm the setup.".to_owned(),
        ]
    } else if repository_count == 0 {
        vec![
            "Run `aether index` to build the first index; the 90-day trial starts after it commits."
                .to_owned(),
            "Then run `aether search <query>` to find indexed symbols.".to_owned(),
        ]
    } else {
        Vec::new()
    };

    let data = StatusData {
        name: "aether",
        version: env!("CARGO_PKG_VERSION"),
        build_phase: BUILD_PHASE,
        paths: paths_view(context),
        config_sources: context.sources().to_vec(),
        warnings: context.warnings().to_vec(),
        storage,
        trial,
        capabilities: Capabilities::current(),
        next_steps,
    };

    if context.json {
        return output::print_json_success(&data);
    }

    output::print_human(&render_status(&data))
}

fn render_status(data: &StatusData) -> String {
    let mut text = format!(
        "Aether {} - Phase 1 indexing and search build\n\n",
        data.version
    );

    text.push_str("Configuration\n");
    let global_loaded = data
        .config_sources
        .iter()
        .any(|source| source.scope == ConfigScope::Global);
    let global_status = if global_loaded { "loaded" } else { "not found" };
    text.push_str(&format!(
        "  Global:   {} ({global_status})\n",
        data.paths.global_config.display()
    ));
    let project_line = data
        .config_sources
        .iter()
        .find(|source| source.scope == ConfigScope::Project)
        .map(|source| format!("{} (loaded)", source.path.display()))
        .unwrap_or_else(|| "none".to_owned());
    text.push_str(&format!("  Project:  {project_line}\n"));
    text.push_str(&format!("  Database: {}\n", data.paths.database.display()));
    for warning in &data.warnings {
        text.push_str(&format!(
            "  Warning [{}]: {}\n",
            warning.key, warning.message
        ));
    }

    text.push_str("\nStorage\n");
    text.push_str(&format!("  File:     {}\n", data.storage.path.display()));
    text.push_str(&format!(
        "  Schema:   v{}\n",
        data.storage.stats.schema_version
    ));
    text.push_str(&format!(
        "  Indexed:  {} repositories, {} files, {} symbols, {} embeddings, {} findings\n",
        data.storage.stats.repositories,
        data.storage.stats.files,
        data.storage.stats.symbols,
        data.storage.stats.embeddings,
        data.storage.stats.findings
    ));

    text.push_str("\nTrial\n");
    text.push_str(&render_trial(&data.trial));

    text.push_str("\nCapabilities\n");
    let capability = |available: bool| {
        if available {
            "available".to_owned()
        } else {
            "not available in this build".to_owned()
        }
    };
    text.push_str(&format!(
        "  Indexing: {}\n",
        capability(data.capabilities.indexing)
    ));
    text.push_str(&format!(
        "  Search:   {}\n",
        capability(data.capabilities.search)
    ));
    text.push_str(&format!(
        "  Reports:  {}\n",
        capability(data.capabilities.reports)
    ));
    text.push_str(&format!("  Note:     {}\n", data.capabilities.note));

    if !data.next_steps.is_empty() {
        text.push_str("\nNext steps\n");
        for (index, step) in data.next_steps.iter().enumerate() {
            text.push_str(&format!("  {}. {step}\n", index + 1));
        }
    }
    text
}
