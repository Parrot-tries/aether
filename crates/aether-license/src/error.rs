//! Errors from local license state.

use std::path::PathBuf;

use thiserror::Error;

/// Errors that prevent reading or updating local license state.
///
/// A malformed token is not an error at this level: [`crate::TrialStatus::Invalid`]
/// reports it so callers can keep core features available. Errors here mean
/// the state could not be accessed or the operating system failed.
#[derive(Debug, Error)]
pub enum LicenseError {
    /// A license file or directory could not be read or written.
    #[error("could not access license state at `{path}`: {source}")]
    Io {
        /// Path involved in the failed operation.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },

    /// Local state is incomplete, malformed, or internally inconsistent.
    #[error("license state at `{path}` is invalid: {message}")]
    InvalidState {
        /// Path of the malformed file.
        path: PathBuf,
        /// What is wrong.
        message: String,
    },

    /// The operating system random source failed.
    #[error("could not generate secure random bytes: {message}")]
    Random {
        /// Description of the random source failure.
        message: String,
    },

    /// The system clock cannot be represented as a valid trial timestamp.
    #[error("system time is outside the supported range")]
    InvalidTime,
}
