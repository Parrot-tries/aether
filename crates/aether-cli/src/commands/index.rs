//! `aether index`: discover repositories, index them, then start the trial.
//!
//! The 90-day trial starts only after `index_repositories` returns a report
//! with at least one committed repository. Discovery or commit failures return
//! before that point and never write trial state.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

use aether_core::Database;
use aether_core::config::resolve_root;
use aether_core::index::{IndexOptions, IndexProgress, IndexReport, index_repositories};
use aether_license::{LicenseManager, unix_now};
use serde::Serialize;

use crate::app::AppError;
use crate::cli::IndexArgs;
use crate::commands::CommandContext;
use crate::commands::trial::{TrialView, render_trial, trial_view};
use crate::output;

#[derive(Serialize)]
struct IndexData<'a> {
    report: &'a IndexReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    trial: Option<TrialView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    trial_error: Option<String>,
}

/// Run the index command.
pub fn run(args: IndexArgs, context: &CommandContext) -> Result<(), AppError> {
    let roots = if args.paths.is_empty() {
        context.config().index.roots.clone()
    } else {
        resolve_cli_roots(&args.paths, context)?
    };
    let options = IndexOptions {
        roots,
        force: args.force,
    };
    let config = context.config();
    let mut database = Database::open(&config.storage.database, config.storage.busy_timeout_ms)?;

    let report = index_repositories(&mut database, config, &options, report_progress)?;

    // The index is committed at this point. Only now may the trial start.
    let mut trial = None;
    let mut trial_error = None;
    if report.repositories_indexed() > 0 {
        match unix_now() {
            Ok(now) => match LicenseManager::new(&context.paths.data_dir).start_if_needed(now) {
                Ok(status) => trial = Some(trial_view(&status, now)),
                Err(error) => {
                    trial_error = Some(format!(
                        "the index was committed, but the trial could not be started: {error}"
                    ));
                }
            },
            Err(error) => {
                trial_error = Some(format!(
                    "the index was committed, but the trial could not be started: {error}"
                ));
            }
        }
    }

    if context.json {
        return output::print_json_success(&IndexData {
            report: &report,
            trial,
            trial_error,
        });
    }

    let mut text = render_report(&report);
    if let Some(view) = &trial {
        text.push_str("\nTrial\n");
        text.push_str(&render_trial(view));
    }
    if let Some(error) = &trial_error {
        text.push_str(&format!("\nWarning: {error}\n"));
    }
    output::print_human(&text)
}

fn resolve_cli_roots(
    raw_paths: &[PathBuf],
    context: &CommandContext,
) -> Result<Vec<PathBuf>, AppError> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    for raw in raw_paths {
        let resolved =
            resolve_root(raw, &context.paths.cwd, &context.paths.home_dir).map_err(|message| {
                AppError::InvalidArgument {
                    flag: "PATH",
                    message,
                }
            })?;
        let canonical = fs::canonicalize(&resolved).map_err(|source| AppError::Io {
            action: "resolve a repository path",
            source,
        })?;
        if !seen.insert(canonical) {
            return Err(AppError::InvalidArgument {
                flag: "PATH",
                message: format!("path `{}` was given more than once", resolved.display()),
            });
        }
        roots.push(resolved);
    }
    Ok(roots)
}

fn report_progress(event: IndexProgress) {
    let mut stderr = io::stderr().lock();
    match event {
        IndexProgress::RepositoryStarted { name, index, total } => {
            let _ = writeln!(stderr, "Indexing {name} ({index}/{total})...");
        }
        IndexProgress::RepositoryFinished {
            name,
            files_indexed,
        } => {
            let _ = writeln!(stderr, "Indexed {name}: {files_indexed} file(s) written.");
        }
    }
}

fn render_report(report: &IndexReport) -> String {
    let mut text = format!(
        "Indexed repositories: {} in {:.2}s ({} file(s) written)\n",
        report.repositories.len(),
        report.duration_ms as f64 / 1_000.0,
        report.total_files_indexed()
    );
    for repository in &report.repositories {
        text.push_str(&format!(
            "\n  {} ({}, {})\n",
            repository.name,
            repository.kind.as_str(),
            repository.mode
        ));
        text.push_str(&format!(
            "    files: {} written, {} unchanged, {} removed, {} failed\n",
            repository.files_indexed,
            repository.files_skipped,
            repository.files_removed,
            repository.files_failed
        ));
        text.push_str(&format!(
            "    skipped: {} unsupported language, {} too large, {} binary\n",
            repository.files_unsupported, repository.files_too_large, repository.files_binary
        ));
        text.push_str(&format!(
            "    symbols: {} written, relationships: {}\n",
            repository.symbols_written, repository.relationships_written
        ));
        for warning in &repository.warnings {
            text.push_str(&format!("    warning: {warning}\n"));
        }
    }
    for warning in &report.warnings {
        text.push_str(&format!("\nWarning: {warning}\n"));
    }
    text
}
