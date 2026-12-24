//! Structured logging setup.
//!
//! Logs always go to stderr so stdout stays reserved for command results.
//! Color follows `logging.color`; `auto` requires a terminal and respects
//! `NO_COLOR`.

use std::io::{self, IsTerminal};

use aether_core::config::ColorChoice;
use aether_core::{LogFormat, LoggingConfig};
use tracing_subscriber::EnvFilter;

/// Initialise the global tracing subscriber from configuration.
///
/// Returns a short error if the filter or subscriber cannot be built. The
/// caller reports it; logging never fails silently.
pub fn init(config: &LoggingConfig) -> Result<(), String> {
    let filter = EnvFilter::try_new(config.level.as_str())
        .map_err(|error| format!("invalid log filter `{}`: {error}", config.level))?;

    let color = match config.color {
        ColorChoice::Always => true,
        ColorChoice::Never => false,
        ColorChoice::Auto => io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
    };

    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_ansi(color);

    let result = match config.format {
        LogFormat::Pretty => builder.pretty().try_init(),
        LogFormat::Compact => builder.compact().try_init(),
        LogFormat::Json => builder.json().flatten_event(true).try_init(),
    };
    result.map_err(|error| format!("could not initialise logging: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_core::LogLevel;

    #[test]
    fn config_levels_are_valid_filter_directives() {
        for level in [
            LogLevel::Trace,
            LogLevel::Debug,
            LogLevel::Info,
            LogLevel::Warn,
            LogLevel::Error,
        ] {
            let filter = EnvFilter::try_new(level.as_str());
            assert!(filter.is_ok(), "level {level} must build a filter");
        }
    }
}
