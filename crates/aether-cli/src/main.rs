//! Aether command-line entry point.

#![forbid(unsafe_code)]

mod app;
mod cli;
mod commands;
mod logging;
mod output;

use std::process::ExitCode;

fn main() -> ExitCode {
    app::run()
}
