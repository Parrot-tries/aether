//! `aether search`: keyword search over indexed symbols.

use aether_core::Database;
use aether_core::search::{SearchFilters, search_symbols};

use crate::app::AppError;
use crate::cli::SearchArgs;
use crate::commands::CommandContext;
use crate::output;

/// Run the search command.
pub fn run(args: SearchArgs, context: &CommandContext) -> Result<(), AppError> {
    let config = context.config();
    let database = Database::open(&config.storage.database, config.storage.busy_timeout_ms)?;
    let filters = SearchFilters {
        limit: args.limit,
        language: args.language,
        repo: args.repo,
        kind: args.kind,
    };
    let results = search_symbols(&database, config, &args.query, &filters)?;

    if context.json {
        return output::print_json_success(&results);
    }

    let mut text = String::new();
    if results.results.is_empty() {
        text.push_str(&format!(
            "No results for \"{}\" (limit {}).\nIf you have not indexed yet, run `aether index`.\n",
            results.query, results.limit
        ));
    } else {
        text.push_str(&format!(
            "Found {} result(s) for \"{}\" (limit {}):\n\n",
            results.results.len(),
            results.query,
            results.limit
        ));
        for (position, result) in results.results.iter().enumerate() {
            text.push_str(&format!(
                "{}. {} [{}] {}:{}-{} (score {:.3})\n",
                position + 1,
                result.qualified_name,
                result.kind,
                result.path,
                result.start_line,
                result.end_line,
                result.score
            ));
            text.push_str(&format!(
                "   {} | repo: {} | lines {}-{}\n",
                result.language, result.repo_name, result.start_line, result.end_line
            ));
            if let Some(signature) = &result.signature {
                text.push_str(&format!("   {signature}\n"));
            }
            if let Some(documentation) = &result.documentation {
                let flat = documentation
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                let snippet: String = flat.chars().take(200).collect();
                if !snippet.is_empty() {
                    let suffix = if flat.chars().count() > 200 {
                        "..."
                    } else {
                        ""
                    };
                    text.push_str(&format!("   {snippet}{suffix}\n"));
                }
            }
            text.push('\n');
        }
    }
    output::print_human(&text)
}
