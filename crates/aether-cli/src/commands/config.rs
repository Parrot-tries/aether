//! `aether config` commands: init, show, validate.

use std::collections::HashSet;
use std::fs;

use aether_core::config::{
    Config, ConfigScope, ConfigSource, ConfigWarning, resolve_root, write_starter_config,
};
use serde::Serialize;

use crate::app::AppError;
use crate::cli::InitArgs;
use crate::commands::{CommandContext, PathsView, paths_view};
use crate::output;

#[derive(Serialize)]
struct InitData {
    config_path: std::path::PathBuf,
    roots: Vec<std::path::PathBuf>,
    next_steps: Vec<String>,
}

/// `aether config init`: write a commented global configuration file.
pub fn init(args: InitArgs, context: &CommandContext) -> Result<(), AppError> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();

    for raw in &args.roots {
        let resolved =
            resolve_root(raw, &context.paths.cwd, &context.paths.home_dir).map_err(|message| {
                AppError::InvalidArgument {
                    flag: "--root",
                    message,
                }
            })?;
        let canonical = fs::canonicalize(&resolved).map_err(|source| AppError::Io {
            action: "resolve a repository root",
            source,
        })?;
        if !seen.insert(canonical) {
            return Err(AppError::InvalidArgument {
                flag: "--root",
                message: format!("root `{}` was given more than once", resolved.display()),
            });
        }
        roots.push(resolved);
    }

    let config_path = context.paths.global_config.clone();
    write_starter_config(&config_path, &roots, args.force)?;

    let mut next_steps = Vec::new();
    if roots.is_empty() {
        next_steps.push(format!(
            "Edit `{}` and add at least one path to `roots` in the `[index]` table.",
            config_path.display()
        ));
    } else {
        next_steps.push("Run `aether config validate` to confirm the setup.".to_owned());
    }
    next_steps.push("Run `aether status` to see storage and trial state.".to_owned());

    if context.json {
        return output::print_json_success(&InitData {
            config_path,
            roots,
            next_steps,
        });
    }

    let mut text = String::new();
    text.push_str(&format!(
        "Created configuration: {}\n\n",
        config_path.display()
    ));
    if roots.is_empty() {
        text.push_str("Repository roots: none yet\n\n");
    } else {
        text.push_str("Repository roots:\n");
        for root in &roots {
            text.push_str(&format!("  - {}\n", root.display()));
        }
        text.push('\n');
    }
    text.push_str("Next steps:\n");
    for (index, step) in next_steps.iter().enumerate() {
        text.push_str(&format!("  {}. {step}\n", index + 1));
    }
    text.push_str(
        "\nNext: run `aether index` to build the first index. The 90-day trial starts after it commits.\n",
    );
    output::print_human(&text)
}

#[derive(Serialize)]
struct ShowData<'a> {
    config: &'a Config,
    sources: &'a [ConfigSource],
    warnings: &'a [ConfigWarning],
    paths: PathsView,
}

/// `aether config show`: print effective configuration and its sources.
pub fn show(context: &CommandContext) -> Result<(), AppError> {
    let view = paths_view(context);

    if context.json {
        return output::print_json_success(&ShowData {
            config: context.config(),
            sources: context.sources(),
            warnings: context.warnings(),
            paths: view,
        });
    }

    let toml_text =
        toml::to_string_pretty(context.config()).map_err(|error| AppError::Internal {
            message: format!("could not render effective configuration as TOML: {error}"),
        })?;

    let mut text = String::new();
    text.push_str(
        "# Effective configuration (read-only; edit the source files, not this output).\n",
    );
    text.push_str("# Precedence: defaults < global file < nearest project file.\n\n");
    text.push_str(&toml_text);
    if !toml_text.ends_with('\n') {
        text.push('\n');
    }

    text.push_str("\n# Sources (lowest precedence first)\n");
    if context.sources().is_empty() {
        text.push_str("#   none: built-in defaults\n");
    } else {
        for source in context.sources() {
            let scope = match source.scope {
                ConfigScope::Global => "global",
                ConfigScope::Project => "project",
            };
            text.push_str(&format!("#   {scope}: {}\n", source.path.display()));
        }
    }

    text.push_str(&format!("\n# Database file: {}\n", view.database.display()));
    text.push_str(&format!("# Trial state:   {}\n", view.trial_dir.display()));

    if !context.warnings().is_empty() {
        text.push_str("\n# Warnings\n");
        for warning in context.warnings() {
            text.push_str(&format!("#   [{}] {}\n", warning.key, warning.message));
        }
    }
    output::print_human(&text)
}

#[derive(Serialize)]
struct ValidateData<'a> {
    valid: bool,
    sources: &'a [ConfigSource],
    warnings: &'a [ConfigWarning],
}

/// `aether config validate`: report success and any non-fatal warnings.
pub fn validate(context: &CommandContext) -> Result<(), AppError> {
    if context.json {
        return output::print_json_success(&ValidateData {
            valid: true,
            sources: context.sources(),
            warnings: context.warnings(),
        });
    }

    let mut text = String::from("Configuration is valid.\n\nFiles (lowest precedence first):\n");
    if context.sources().is_empty() {
        text.push_str("  none: built-in defaults are in effect\n");
    } else {
        for source in context.sources() {
            let scope = match source.scope {
                ConfigScope::Global => "global",
                ConfigScope::Project => "project",
            };
            text.push_str(&format!("  {scope}: {}\n", source.path.display()));
        }
    }

    if context.warnings().is_empty() {
        text.push_str("\nNo warnings.\n");
    } else {
        text.push_str("\nWarnings:\n");
        for warning in context.warnings() {
            text.push_str(&format!("  - [{}] {}\n", warning.key, warning.message));
        }
    }
    output::print_human(&text)
}
