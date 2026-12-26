//! Stdout and stderr formatting.
//!
//! JSON mode always prints exactly one object on stdout. Diagnostics and logs
//! go to stderr so JSON consumers can parse stdout directly. Broken pipes are
//! treated as success, as is normal for command-line tools.

use std::io::{self, Write};

use serde::Serialize;

use crate::app::AppError;

#[derive(Serialize)]
struct SuccessEnvelope<'a, T: Serialize> {
    ok: bool,
    data: &'a T,
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    code: &'a str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    hint: Option<String>,
}

#[derive(Serialize)]
struct ErrorEnvelope<'a> {
    ok: bool,
    error: ErrorBody<'a>,
}

/// Print a successful JSON envelope on stdout.
pub fn print_json_success<T: Serialize>(data: &T) -> Result<(), AppError> {
    let encoded = serde_json::to_string(&SuccessEnvelope { ok: true, data }).map_err(|error| {
        AppError::Internal {
            message: format!("could not encode JSON output: {error}"),
        }
    })?;
    write_stdout(&format!("{encoded}\n"))
}

/// Print human-readable text on stdout. Callers supply the final newline.
pub fn print_human(text: &str) -> Result<(), AppError> {
    write_stdout(text)
}

/// Report an error as JSON on stdout or as calm text on stderr.
///
/// Reporting failures are ignored: there is no useful recovery when stdout
/// and stderr are both unavailable.
pub fn report_error(error: &AppError, json: bool) {
    if json {
        let envelope = ErrorEnvelope {
            ok: false,
            error: ErrorBody {
                code: error.code(),
                message: error.to_string(),
                hint: error.hint(),
            },
        };
        let line = match serde_json::to_string(&envelope) {
            Ok(encoded) => encoded,
            Err(_) => {
                r#"{"ok":false,"error":{"code":"internal_error","message":"could not encode error output"}}"#
                    .to_owned()
            }
        };
        let _ = write_stdout(&format!("{line}\n"));
    } else {
        let mut stderr = io::stderr().lock();
        let _ = writeln!(stderr, "error: {error}");
        if let Some(hint) = error.hint() {
            let _ = writeln!(stderr, "hint: {hint}");
        }
    }
}

fn write_stdout(text: &str) -> Result<(), AppError> {
    let mut stdout = io::stdout().lock();
    match stdout
        .write_all(text.as_bytes())
        .and_then(|()| stdout.flush())
    {
        Ok(()) => Ok(()),
        Err(source) if source.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        Err(source) => Err(AppError::Io {
            action: "write to stdout",
            source,
        }),
    }
}
