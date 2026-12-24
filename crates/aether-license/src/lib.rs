//! Offline trial tokens and centralized feature gates for Aether.
//!
//! # Security model
//!
//! Trial state is local by design. On the first successful index Aether creates
//! an install-scoped Ed25519 key pair in the user's data directory, signs a
//! 90-day trial token with the local private key, and verifies it with the local
//! public key. No private signing key for trials is embedded in the binary.
//!
//! Paid licenses will be signed by the vendor. Only the vendor **public** key is
//! compiled into release binaries through `AETHER_LICENSE_PUBLIC_KEY`.
//!
//! A local attacker who controls the machine and deletes every local state file
//! can restart a trial. No offline scheme can prevent that without contacting a
//! server, and Aether does not contact a server during the trial. The token
//! makes casual editing detectable and prevents isolated file tampering.
//!
//! See `docs/trial.md` for the full format, clock handling, and subscription
//! design.

#![forbid(unsafe_code)]

mod error;
mod feature;
mod trial;

pub use error::LicenseError;
pub use feature::{Feature, FeatureGate};
pub use trial::{
    CLOCK_ROLLBACK_TOLERANCE_SECS, LAST_SEEN_WRITE_INTERVAL_SECS, LicenseManager, TRIAL_DAYS,
    TRIAL_SECONDS, TrialStatus, unix_now,
};

/// Vendor public key for paid subscription tokens, as 64 lowercase hex characters.
///
/// Set `AETHER_LICENSE_PUBLIC_KEY` at release build time. The private key never
/// enters a build or this repository. When unset, paid-token verification is
/// unavailable and only the offline trial can unlock commercial features.
pub const VENDOR_PUBLIC_KEY_HEX: Option<&str> = option_env!("AETHER_LICENSE_PUBLIC_KEY");
