//! Install-scoped offline trial tokens.
//!
//! Layout under `<data_dir>/license/`:
//!
//! * `identity/key.hex`    — local Ed25519 private key (32 bytes, hex, mode 0600)
//! * `identity/install.json` — install id and matching public key
//! * `trial.json`          — signed trial token envelope
//!
//! The clock starts at the first **successful** index, not at first launch and
//! not when a search or report runs. Before that point [`TrialStatus::NotStarted`]
//! is returned and no files are written.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signature, Signer, SigningKey, Verifier};
use serde::{Deserialize, Serialize};

use crate::LicenseError;

/// Trial length in days, fixed by the product definition.
pub const TRIAL_DAYS: i64 = 90;
/// Trial length in seconds (exactly 90 * 24 * 60 * 60).
pub const TRIAL_SECONDS: i64 = TRIAL_DAYS * 86_400;
/// Clock rollback smaller than this is treated as normal drift.
pub const CLOCK_ROLLBACK_TOLERANCE_SECS: i64 = 300;
/// Minimum interval between persisted last-seen updates.
pub const LAST_SEEN_WRITE_INTERVAL_SECS: i64 = 3_600;

const TOKEN_VERSION: u32 = 1;
const TOKEN_KIND: &str = "trial";
const TOKEN_DOMAIN: &str = "aether.trial.token.v1\n";
const ROOT_DIR_NAME: &str = "license";
const IDENTITY_DIR_NAME: &str = "identity";
const KEY_FILE_NAME: &str = "key.hex";
const META_FILE_NAME: &str = "install.json";
const TOKEN_FILE_NAME: &str = "trial.json";

/// Result of inspecting the local trial clock.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TrialStatus {
    /// No trial token exists. The trial has not started because no index has
    /// completed successfully yet.
    NotStarted,
    /// The trial is running.
    Active {
        /// Unix timestamp when the first index completed.
        started_at: i64,
        /// Unix timestamp `started_at + 90 days`.
        expires_at: i64,
        /// Last timestamp persisted as seen by a checking command.
        last_seen_at: i64,
    },
    /// The 90-day window has ended. Core features stay available.
    Expired {
        /// Unix timestamp when the first index completed.
        started_at: i64,
        /// Unix timestamp when the trial ended.
        expires_at: i64,
    },
    /// A token file exists but cannot be trusted. Commercial features fail
    /// closed; core features remain available.
    Invalid {
        /// Short, non-sensitive explanation suitable for the user.
        reason: String,
    },
}

impl TrialStatus {
    /// Effective "now" after protecting against a backwards clock jump.
    ///
    /// A jump of more than [`CLOCK_ROLLBACK_TOLERANCE_SECS`] behind the last
    /// persisted `last_seen_at` is ignored: time is treated as `last_seen_at`.
    /// This prevents a clock change from extending the trial.
    pub fn effective_now(&self, now: i64) -> i64 {
        match self {
            Self::Active { last_seen_at, .. } => {
                if is_clock_rollback(now, *last_seen_at) {
                    *last_seen_at
                } else {
                    now
                }
            }
            Self::Expired { .. } | Self::NotStarted | Self::Invalid { .. } => now,
        }
    }

    /// Whole days left, rounded up. `None` when the trial is not running and
    /// has not expired; `Some(0)` when it has expired.
    pub fn days_remaining(&self, now: i64) -> Option<u32> {
        match self {
            Self::Active { expires_at, .. } => {
                let effective = self.effective_now(now);
                let remaining = expires_at.saturating_sub(effective);
                if remaining <= 0 {
                    return Some(0);
                }
                let days = (remaining as i128 + 86_399) / 86_400;
                Some(days.min(i128::from(TRIAL_DAYS)) as u32)
            }
            Self::Expired { .. } => Some(0),
            Self::NotStarted | Self::Invalid { .. } => None,
        }
    }

    /// Whether a clock jump larger than the tolerance was detected.
    pub fn clock_rollback_detected(&self, now: i64) -> bool {
        match self {
            Self::Active { last_seen_at, .. } => is_clock_rollback(now, *last_seen_at),
            _ => false,
        }
    }

    /// Whether the trial is currently running.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Active { .. })
    }
}

/// Manages local trial state under one data directory.
#[derive(Debug, Clone)]
pub struct LicenseManager {
    root_dir: PathBuf,
    identity_dir: PathBuf,
    token_path: PathBuf,
}

impl LicenseManager {
    /// Create a manager rooted at `<data_dir>/license`.
    ///
    /// Construction performs no I/O and creates no files.
    pub fn new(data_dir: impl AsRef<Path>) -> Self {
        let root_dir = data_dir.as_ref().join(ROOT_DIR_NAME);
        let identity_dir = root_dir.join(IDENTITY_DIR_NAME);
        let token_path = root_dir.join(TOKEN_FILE_NAME);
        Self {
            root_dir,
            identity_dir,
            token_path,
        }
    }

    /// Directory that holds all license state.
    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    /// Path of the signed trial token.
    pub fn token_path(&self) -> &Path {
        &self.token_path
    }

    /// Inspect the trial without writing anything.
    ///
    /// Missing state is [`TrialStatus::NotStarted`]. A malformed, tampered, or
    /// mismatched token is [`TrialStatus::Invalid`]. Only OS-level access errors
    /// return `Err`.
    pub fn inspect(&self, now: i64) -> Result<TrialStatus, LicenseError> {
        validate_now(now)?;
        match self.read_token()? {
            TokenRead::Missing => Ok(TrialStatus::NotStarted),
            TokenRead::Invalid(reason) => Ok(TrialStatus::Invalid { reason }),
            TokenRead::Valid { payload, .. } => Ok(status_from_payload(&payload, now)),
        }
    }

    /// Start the trial if it has not started, and return the resulting status.
    ///
    /// Call this only after the first index has been committed successfully.
    /// If a token already exists it is never overwritten, including when it is
    /// expired or invalid. That prevents accidental trial resets.
    pub fn start_if_needed(&self, now: i64) -> Result<TrialStatus, LicenseError> {
        validate_now(now)?;
        match self.inspect(now)? {
            TrialStatus::NotStarted => {}
            existing => return Ok(existing),
        }

        let identity = self.ensure_identity(now)?;
        let expires_at = now
            .checked_add(TRIAL_SECONDS)
            .ok_or(LicenseError::InvalidTime)?;
        let token_id = hex::encode(random_bytes::<16>()?);
        let payload = TrialPayload {
            version: TOKEN_VERSION,
            kind: TOKEN_KIND.to_owned(),
            token_id,
            install_id: identity.install_id.clone(),
            issued_at: now,
            started_at: now,
            expires_at,
            last_seen_at: now,
        };
        let envelope = sign_payload(&identity, &payload, &self.token_path)?;
        self.write_token(&envelope)?;

        Ok(TrialStatus::Active {
            started_at: now,
            expires_at,
            last_seen_at: now,
        })
    }

    /// Inspect the trial and persist a new `last_seen_at` checkpoint.
    ///
    /// While the trial is active, the checkpoint advances at most once per hour.
    /// A clock jump backwards larger than the tolerance never rewrites it. Once
    /// the clock reaches or passes expiry, `last_seen_at` is persisted as
    /// `expires_at` once, so a later clock rollback cannot revive the trial.
    /// Commands that unlock commercial features call this after checking the
    /// trial. Failed checkpoint writes return an error; the previous valid token
    /// remains in place because writes are atomic.
    pub fn check_and_touch(&self, now: i64) -> Result<TrialStatus, LicenseError> {
        validate_now(now)?;
        let status = self.inspect(now)?;
        if !matches!(
            status,
            TrialStatus::Active { .. } | TrialStatus::Expired { .. }
        ) {
            return Ok(status);
        }

        let TokenRead::Valid {
            mut payload,
            identity,
        } = self.read_token()?
        else {
            return self.inspect(now);
        };

        if now >= payload.expires_at {
            if payload.last_seen_at >= payload.expires_at {
                return Ok(status_from_payload(&payload, now));
            }
            payload.last_seen_at = payload.expires_at;
        } else {
            let rolled_back = is_clock_rollback(now, payload.last_seen_at);
            let due = now
                >= payload
                    .last_seen_at
                    .saturating_add(LAST_SEEN_WRITE_INTERVAL_SECS);
            if rolled_back || !due {
                return Ok(status_from_payload(&payload, now));
            }
            payload.last_seen_at = now;
        }

        let envelope = sign_payload(&identity, &payload, &self.token_path)?;
        self.write_token(&envelope)?;
        Ok(status_from_payload(&payload, now))
    }

    fn read_token(&self) -> Result<TokenRead, LicenseError> {
        let text = match fs::read_to_string(&self.token_path) {
            Ok(text) => text,
            Err(source) if source.kind() == io::ErrorKind::NotFound => {
                return Ok(TokenRead::Missing);
            }
            Err(source) => {
                return Err(LicenseError::Io {
                    path: self.token_path.clone(),
                    source,
                });
            }
        };

        let envelope: TokenFile = match serde_json::from_str(&text) {
            Ok(envelope) => envelope,
            Err(error) => {
                return Ok(TokenRead::Invalid(format!(
                    "trial token is not valid JSON or has an unsupported shape ({error})"
                )));
            }
        };

        let identity = match self.try_load_identity() {
            Ok(Some(identity)) => identity,
            Ok(None) => {
                return Ok(TokenRead::Invalid(
                    "trial token exists but the local install identity is missing".to_owned(),
                ));
            }
            Err(LicenseError::InvalidState { message, .. }) => {
                return Ok(TokenRead::Invalid(format!(
                    "local install identity is invalid: {message}"
                )));
            }
            Err(other) => return Err(other),
        };

        if let Err(reason) = verify_envelope(&envelope, &identity) {
            return Ok(TokenRead::Invalid(reason));
        }

        Ok(TokenRead::Valid {
            payload: envelope.payload,
            identity: Box::new(identity),
        })
    }

    fn write_token(&self, envelope: &TokenFile) -> Result<(), LicenseError> {
        let mut bytes =
            serde_json::to_vec_pretty(envelope).map_err(|error| LicenseError::InvalidState {
                path: self.token_path.clone(),
                message: format!("could not encode trial token: {error}"),
            })?;
        bytes.push(b'\n');
        self.write_private_atomic(&self.token_path, &bytes)
    }

    fn try_load_identity(&self) -> Result<Option<Identity>, LicenseError> {
        match fs::metadata(&self.identity_dir) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                return Err(LicenseError::InvalidState {
                    path: self.identity_dir.clone(),
                    message: "identity path is not a directory".to_owned(),
                });
            }
            Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(LicenseError::Io {
                    path: self.identity_dir.clone(),
                    source,
                });
            }
        }

        let key_path = self.identity_dir.join(KEY_FILE_NAME);
        let meta_path = self.identity_dir.join(META_FILE_NAME);
        let key_text = read_state_text(&key_path)?;
        let meta_text = read_state_text(&meta_path)?;

        let meta: InstallMeta =
            serde_json::from_str(&meta_text).map_err(|error| LicenseError::InvalidState {
                path: meta_path.clone(),
                message: format!("install metadata is malformed: {error}"),
            })?;
        if meta.version != TOKEN_VERSION {
            return Err(LicenseError::InvalidState {
                path: meta_path,
                message: format!("unsupported install metadata version {}", meta.version),
            });
        }
        if !is_lower_hex(&meta.install_id, 32) {
            return Err(LicenseError::InvalidState {
                path: meta_path,
                message: "install_id must be 32 lowercase hex characters".to_owned(),
            });
        }

        let public_bytes: [u8; 32] =
            decode_hex_exact(&meta.public_key, "public_key").map_err(|message| {
                LicenseError::InvalidState {
                    path: meta_path.clone(),
                    message,
                }
            })?;
        let secret_bytes: [u8; 32] =
            decode_hex_exact(key_text.trim(), "private key").map_err(|message| {
                LicenseError::InvalidState {
                    path: key_path,
                    message,
                }
            })?;
        let signing_key = SigningKey::from_bytes(&secret_bytes);
        if signing_key.verifying_key().to_bytes() != public_bytes {
            return Err(LicenseError::InvalidState {
                path: meta_path,
                message: "local private key does not match the recorded public key".to_owned(),
            });
        }

        Ok(Some(Identity {
            install_id: meta.install_id,
            signing_key,
        }))
    }

    fn ensure_identity(&self, now: i64) -> Result<Identity, LicenseError> {
        if let Some(identity) = self.try_load_identity()? {
            return Ok(identity);
        }

        self.ensure_root_dir()?;

        let secret_bytes = random_bytes::<32>()?;
        let signing_key = SigningKey::from_bytes(&secret_bytes);
        let public_key = hex::encode(signing_key.verifying_key().to_bytes());
        let install_id = hex::encode(random_bytes::<16>()?);
        let meta = InstallMeta {
            version: TOKEN_VERSION,
            install_id: install_id.clone(),
            public_key,
            created_at: now,
        };
        let meta_bytes =
            serde_json::to_vec_pretty(&meta).map_err(|error| LicenseError::InvalidState {
                path: self.identity_dir.join(META_FILE_NAME),
                message: format!("could not encode install metadata: {error}"),
            })?;
        let key_bytes = hex::encode(secret_bytes);

        // Build a complete identity in a unique directory, then rename it into
        // place. The rename publishes both files atomically; if another process
        // wins the race, this process loads the winner's identity.
        let unique = hex::encode(random_bytes::<8>()?);
        let temp_dir = self
            .root_dir
            .join(format!(".identity.tmp-{}-{unique}", std::process::id()));
        create_private_dir(&temp_dir).map_err(|source| LicenseError::Io {
            path: temp_dir.clone(),
            source,
        })?;

        let write_result = (|| -> io::Result<()> {
            write_new_private(&temp_dir.join(KEY_FILE_NAME), key_bytes.as_bytes())?;
            write_new_private(&temp_dir.join(META_FILE_NAME), &meta_bytes)?;
            Ok(())
        })();
        if let Err(source) = write_result {
            let _ = fs::remove_dir_all(&temp_dir);
            return Err(LicenseError::Io {
                path: self.identity_dir.clone(),
                source,
            });
        }

        match fs::rename(&temp_dir, &self.identity_dir) {
            Ok(()) => {
                sync_directory(&self.root_dir);
                Ok(Identity {
                    install_id,
                    signing_key,
                })
            }
            Err(rename_error) => {
                let _ = fs::remove_dir_all(&temp_dir);
                if self.identity_dir.exists() {
                    self.try_load_identity()?.ok_or(LicenseError::InvalidState {
                        path: self.identity_dir.clone(),
                        message: "identity directory disappeared; retry the operation".to_owned(),
                    })
                } else {
                    Err(LicenseError::Io {
                        path: self.identity_dir.clone(),
                        source: rename_error,
                    })
                }
            }
        }
    }

    fn ensure_root_dir(&self) -> Result<(), LicenseError> {
        fs::create_dir_all(&self.root_dir).map_err(|source| LicenseError::Io {
            path: self.root_dir.clone(),
            source,
        })?;
        restrict_directory(&self.root_dir).map_err(|source| LicenseError::Io {
            path: self.root_dir.clone(),
            source,
        })
    }

    fn write_private_atomic(&self, target: &Path, bytes: &[u8]) -> Result<(), LicenseError> {
        self.ensure_root_dir()?;
        let parent = target.parent().unwrap_or(&self.root_dir);
        let name = target
            .file_name()
            .ok_or_else(|| LicenseError::InvalidState {
                path: target.to_path_buf(),
                message: "target path has no file name".to_owned(),
            })?
            .to_string_lossy()
            .into_owned();
        let temp_name = format!(
            ".{name}.tmp-{}-{}",
            std::process::id(),
            hex::encode(random_bytes::<6>()?)
        );
        let temp_path = parent.join(temp_name);

        let result = (|| -> io::Result<()> {
            let mut file = create_private_file(&temp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp_path, target)?;
            sync_directory(parent);
            Ok(())
        })();

        if let Err(source) = result {
            let _ = fs::remove_file(&temp_path);
            return Err(LicenseError::Io {
                path: target.to_path_buf(),
                source,
            });
        }
        Ok(())
    }
}

/// Current Unix timestamp in seconds, or an error if the clock is before 1970.
pub fn unix_now() -> Result<i64, LicenseError> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| LicenseError::InvalidTime)?;
    i64::try_from(duration.as_secs()).map_err(|_| LicenseError::InvalidTime)
}

enum TokenRead {
    Missing,
    Invalid(String),
    Valid {
        payload: TrialPayload,
        identity: Box<Identity>,
    },
}

struct Identity {
    install_id: String,
    signing_key: SigningKey,
}

#[derive(Debug, Serialize, Deserialize)]
struct InstallMeta {
    version: u32,
    install_id: String,
    public_key: String,
    created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct TrialPayload {
    version: u32,
    kind: String,
    token_id: String,
    install_id: String,
    issued_at: i64,
    started_at: i64,
    expires_at: i64,
    last_seen_at: i64,
}

#[derive(Debug, Serialize, Deserialize)]
struct TokenFile {
    version: u32,
    algorithm: String,
    payload: TrialPayload,
    signature: String,
}

fn validate_now(now: i64) -> Result<(), LicenseError> {
    if now < 0 {
        Err(LicenseError::InvalidTime)
    } else {
        Ok(())
    }
}

fn is_clock_rollback(now: i64, last_seen_at: i64) -> bool {
    now.saturating_add(CLOCK_ROLLBACK_TOLERANCE_SECS) < last_seen_at
}

fn status_from_payload(payload: &TrialPayload, now: i64) -> TrialStatus {
    let last_seen_at = payload.last_seen_at;
    let effective = if is_clock_rollback(now, last_seen_at) {
        last_seen_at
    } else {
        now
    };
    if effective >= payload.expires_at {
        TrialStatus::Expired {
            started_at: payload.started_at,
            expires_at: payload.expires_at,
        }
    } else {
        TrialStatus::Active {
            started_at: payload.started_at,
            expires_at: payload.expires_at,
            last_seen_at,
        }
    }
}

fn sign_payload(
    identity: &Identity,
    payload: &TrialPayload,
    path: &Path,
) -> Result<TokenFile, LicenseError> {
    let encoded = serde_json::to_vec(payload).map_err(|error| LicenseError::InvalidState {
        path: path.to_path_buf(),
        message: format!("could not encode trial payload: {error}"),
    })?;
    let message = domain_message(&encoded);
    let signature = identity.signing_key.sign(&message);
    Ok(TokenFile {
        version: TOKEN_VERSION,
        algorithm: "ed25519".to_owned(),
        payload: payload.clone(),
        signature: hex::encode(signature.to_bytes()),
    })
}

fn verify_envelope(envelope: &TokenFile, identity: &Identity) -> Result<(), String> {
    if envelope.version != TOKEN_VERSION {
        return Err(format!(
            "unsupported trial token envelope version {}",
            envelope.version
        ));
    }
    if envelope.algorithm != "ed25519" {
        return Err(format!(
            "unsupported trial signature algorithm `{}`",
            envelope.algorithm
        ));
    }
    verify_payload(&envelope.payload, identity)?;

    let signature_bytes: [u8; 64] = decode_hex_exact(&envelope.signature, "signature")?;
    let signature = Signature::from_slice(&signature_bytes)
        .map_err(|_| "trial token signature is malformed".to_owned())?;
    let encoded = serde_json::to_vec(&envelope.payload)
        .map_err(|_| "trial token payload could not be re-encoded".to_owned())?;
    let message = domain_message(&encoded);
    identity
        .signing_key
        .verifying_key()
        .verify(&message, &signature)
        .map_err(|_| "trial token signature is not valid".to_owned())
}

fn verify_payload(payload: &TrialPayload, identity: &Identity) -> Result<(), String> {
    if payload.version != TOKEN_VERSION {
        return Err(format!(
            "unsupported trial payload version {}",
            payload.version
        ));
    }
    if payload.kind != TOKEN_KIND {
        return Err(format!("unexpected token kind `{}`", payload.kind));
    }
    if !is_lower_hex(&payload.token_id, 32) {
        return Err("token_id must be 32 lowercase hex characters".to_owned());
    }
    if !is_lower_hex(&payload.install_id, 32) {
        return Err("install_id must be 32 lowercase hex characters".to_owned());
    }
    if payload.install_id != identity.install_id {
        return Err("trial token belongs to a different install identity".to_owned());
    }
    if payload.issued_at < 0 || payload.started_at < 0 {
        return Err("trial timestamps must not be negative".to_owned());
    }
    if payload.issued_at > payload.started_at {
        return Err("trial token was issued after the trial started".to_owned());
    }
    let expected_expiry = payload
        .started_at
        .checked_add(TRIAL_SECONDS)
        .ok_or_else(|| "trial expiry overflows the timestamp range".to_owned())?;
    if payload.expires_at != expected_expiry {
        return Err("trial expiry is not exactly 90 days after the start".to_owned());
    }
    if payload.last_seen_at < payload.started_at || payload.last_seen_at > payload.expires_at {
        return Err("trial last-seen timestamp is outside the trial window".to_owned());
    }
    Ok(())
}

fn domain_message(encoded_payload: &[u8]) -> Vec<u8> {
    let mut message = Vec::with_capacity(TOKEN_DOMAIN.len() + encoded_payload.len());
    message.extend_from_slice(TOKEN_DOMAIN.as_bytes());
    message.extend_from_slice(encoded_payload);
    message
}

fn random_bytes<const N: usize>() -> Result<[u8; N], LicenseError> {
    let mut bytes = [0_u8; N];
    getrandom::getrandom(&mut bytes).map_err(|error| LicenseError::Random {
        message: error.to_string(),
    })?;
    Ok(bytes)
}

fn is_lower_hex(value: &str, expected_len: usize) -> bool {
    value.len() == expected_len
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn decode_hex_exact<const N: usize>(value: &str, label: &str) -> Result<[u8; N], String> {
    let bytes = hex::decode(value).map_err(|_| format!("{label} is not valid hex"))?;
    bytes
        .try_into()
        .map_err(|_| format!("{label} must be exactly {N} bytes"))
}

fn read_state_text(path: &Path) -> Result<String, LicenseError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            Err(LicenseError::InvalidState {
                path: path.to_path_buf(),
                message: "required file is missing; local license state is incomplete".to_owned(),
            })
        }
        Err(source) => Err(LicenseError::Io {
            path: path.to_path_buf(),
            source,
        }),
    }
}

fn create_private_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(path)
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(path)
    }
}

fn restrict_directory(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

fn create_private_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn write_new_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = create_private_file(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(unix)]
fn sync_directory(path: &Path) {
    if let Ok(directory) = File::open(path) {
        let _ = directory.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_directory(_path: &Path) {
    // Directory handles cannot be fsynced portably with std on Windows.
    // Both files are flushed before the atomic rename publishes the directory.
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: i64 = 1_800_000_000;

    fn manager() -> (tempfile::TempDir, LicenseManager) {
        let temp = tempfile::tempdir().expect("temp dir");
        let manager = LicenseManager::new(temp.path());
        (temp, manager)
    }

    fn read_token_value(manager: &LicenseManager) -> serde_json::Value {
        let text = fs::read_to_string(manager.token_path()).expect("read token");
        serde_json::from_str(&text).expect("token JSON")
    }

    #[test]
    fn trial_is_not_started_until_explicitly_started() {
        let (_temp, manager) = manager();
        let status = manager.inspect(T0).expect("inspect");
        assert_eq!(status, TrialStatus::NotStarted);
        assert!(!manager.token_path().exists());
        assert!(!manager.root_dir().exists());
        assert_eq!(status.days_remaining(T0), None);
        assert!(!status.is_active());
    }

    #[test]
    fn start_writes_a_valid_90_day_token_that_persists() {
        let (_temp, manager) = manager();
        let status = manager.start_if_needed(T0).expect("start");
        assert_eq!(
            status,
            TrialStatus::Active {
                started_at: T0,
                expires_at: T0 + TRIAL_SECONDS,
                last_seen_at: T0,
            }
        );
        assert_eq!(status.days_remaining(T0), Some(90));
        assert!(manager.token_path().is_file());

        let token = read_token_value(&manager);
        assert_eq!(token["version"], 1);
        assert_eq!(token["algorithm"], "ed25519");
        assert_eq!(token["payload"]["kind"], "trial");
        assert_eq!(token["payload"]["expires_at"], T0 + TRIAL_SECONDS);
        assert_eq!(token["signature"].as_str().expect("signature").len(), 128);

        let reopened = LicenseManager::new(manager.root_dir().parent().expect("data dir"));
        let status = reopened.inspect(T0 + 10).expect("inspect after reopen");
        assert!(status.is_active());
        assert_eq!(status.days_remaining(T0 + 10), Some(90));

        // A second start is a no-op and does not move the clock.
        let again = reopened.start_if_needed(T0 + 5_000).expect("second start");
        assert_eq!(again, status);
    }

    #[test]
    fn expiry_is_exact_to_the_second() {
        let (_temp, manager) = manager();
        manager.start_if_needed(T0).expect("start");
        let expiry = T0 + TRIAL_SECONDS;

        let before = manager.inspect(expiry - 1).expect("before expiry");
        assert!(before.is_active());
        assert_eq!(before.days_remaining(expiry - 1), Some(1));

        let at = manager.inspect(expiry).expect("at expiry");
        assert_eq!(
            at,
            TrialStatus::Expired {
                started_at: T0,
                expires_at: expiry,
            }
        );
        assert_eq!(at.days_remaining(expiry), Some(0));

        let token_before = fs::read(manager.token_path()).expect("token bytes");
        let after = manager.start_if_needed(expiry + 100).expect("no reset");
        assert!(matches!(after, TrialStatus::Expired { .. }));
        let token_after = fs::read(manager.token_path()).expect("token bytes");
        assert_eq!(
            token_before, token_after,
            "expired token must not be replaced"
        );
    }

    #[test]
    fn tampered_payload_is_detected_and_never_reset() {
        let (_temp, manager) = manager();
        manager.start_if_needed(T0).expect("start");

        let mut token = read_token_value(&manager);
        // last_seen_at stays inside the 90-day window, so the structural checks
        // pass and only the Ed25519 signature can detect the change.
        token["payload"]["last_seen_at"] = serde_json::json!(T0 + 12_345);
        let tampered = serde_json::to_vec_pretty(&token).expect("encode");
        fs::write(manager.token_path(), &tampered).expect("write tampered token");

        let status = manager.inspect(T0 + 1).expect("inspect tampered");
        match &status {
            TrialStatus::Invalid { reason } => assert!(reason.contains("signature"), "{reason}"),
            other => panic!("expected invalid, got {other:?}"),
        }
        let after = manager.start_if_needed(T0 + 1).expect("start on tampered");
        assert!(matches!(after, TrialStatus::Invalid { .. }));
        assert_eq!(
            fs::read(manager.token_path()).expect("token bytes"),
            tampered,
            "invalid token must not be overwritten"
        );
    }

    #[test]
    fn malformed_token_and_corrupt_identity_are_reported_as_invalid() {
        let (_temp, manager) = manager();
        fs::create_dir_all(manager.root_dir()).expect("license dir");
        fs::write(manager.token_path(), b"{ not json").expect("write junk token");
        match manager.inspect(T0).expect("inspect malformed") {
            TrialStatus::Invalid { reason } => {
                assert!(reason.contains("not valid JSON"), "{reason}")
            }
            other => panic!("expected invalid, got {other:?}"),
        }

        // Replace with a valid token, then corrupt the private key.
        fs::remove_file(manager.token_path()).expect("remove junk");
        manager.start_if_needed(T0).expect("start");
        let key_path = manager.identity_dir.join(KEY_FILE_NAME);
        fs::write(&key_path, hex::encode([7_u8; 32])).expect("corrupt key");
        match manager.inspect(T0 + 1).expect("inspect corrupt key") {
            TrialStatus::Invalid { reason } => {
                assert!(reason.contains("identity"), "{reason}");
            }
            other => panic!("expected invalid, got {other:?}"),
        }
    }

    #[test]
    fn token_from_another_install_is_invalid() {
        let (_temp_a, first) = manager();
        first.start_if_needed(T0).expect("start");

        let (_temp_b, second) = manager();
        fs::create_dir_all(second.root_dir()).expect("second license dir");
        fs::copy(first.token_path(), second.token_path()).expect("copy token");

        match second.inspect(T0 + 1).expect("inspect foreign token") {
            TrialStatus::Invalid { reason } => {
                assert!(reason.contains("identity"), "{reason}");
            }
            other => panic!("expected invalid, got {other:?}"),
        }
    }

    #[test]
    fn touch_persists_last_seen_at_most_once_per_hour() {
        let (_temp, manager) = manager();
        manager.start_if_needed(T0).expect("start");

        let unchanged = manager.check_and_touch(T0 + 60).expect("early touch");
        assert_eq!(
            unchanged,
            TrialStatus::Active {
                started_at: T0,
                expires_at: T0 + TRIAL_SECONDS,
                last_seen_at: T0,
            }
        );

        let touched = manager.check_and_touch(T0 + 3_600).expect("hourly touch");
        assert_eq!(
            touched,
            TrialStatus::Active {
                started_at: T0,
                expires_at: T0 + TRIAL_SECONDS,
                last_seen_at: T0 + 3_600,
            }
        );
        let persisted = read_token_value(&manager);
        assert_eq!(
            persisted["payload"]["last_seen_at"],
            serde_json::json!(T0 + 3_600)
        );

        let reopened = LicenseManager::new(manager.root_dir().parent().expect("data dir"));
        let status = reopened.inspect(T0 + 4_000).expect("inspect");
        match status {
            TrialStatus::Active { last_seen_at, .. } => assert_eq!(last_seen_at, T0 + 3_600),
            other => panic!("unexpected status: {other:?}"),
        }
    }

    #[test]
    fn clock_rollback_does_not_extend_the_trial() {
        let (_temp, manager) = manager();
        manager.start_if_needed(T0).expect("start");

        let day = 86_400;
        let later = T0 + 10 * day;
        manager.check_and_touch(later).expect("touch");

        let status = manager.inspect(T0).expect("rollback clock");
        assert!(status.is_active());
        assert!(
            status.clock_rollback_detected(T0),
            "large rollback must be flagged"
        );
        assert_eq!(
            status.days_remaining(T0),
            Some(80),
            "time is evaluated at the persisted high-water mark, not the rolled-back clock"
        );
        assert_eq!(status.effective_now(T0), later);

        // An expired-at-high-water token cannot be revived by moving the clock back.
        let almost_expired = T0 + TRIAL_SECONDS - 10;
        manager
            .check_and_touch(almost_expired)
            .expect("touch near expiry");
        let status = manager.inspect(T0).expect("rollback again");
        assert!(status.is_active());
        assert_eq!(status.days_remaining(T0), Some(1));
        assert_eq!(status.effective_now(T0), almost_expired);

        // Touching the token at or after expiry persists the expiry high-water
        // mark once, so moving the clock back cannot revive the trial.
        let expiry = T0 + TRIAL_SECONDS;
        let past_expiry = manager
            .check_and_touch(expiry + 100)
            .expect("touch past expiry");
        assert!(matches!(past_expiry, TrialStatus::Expired { .. }));
        let persisted = read_token_value(&manager);
        assert_eq!(
            persisted["payload"]["last_seen_at"],
            serde_json::json!(expiry)
        );
        let after_rollback = manager.inspect(T0 + day).expect("inspect after expiry");
        assert!(
            matches!(after_rollback, TrialStatus::Expired { .. }),
            "the persisted expiry marker must keep the trial expired"
        );
        let token_before = fs::read(manager.token_path()).expect("token bytes");
        manager
            .check_and_touch(expiry + 200)
            .expect("second touch past expiry");
        assert_eq!(
            fs::read(manager.token_path()).expect("token bytes"),
            token_before,
            "the expiry marker is written once"
        );
    }

    #[test]
    fn small_clock_drift_is_tolerated_and_never_shows_more_than_90_days() {
        let (_temp, manager) = manager();
        manager.start_if_needed(T0).expect("start");

        // Five minutes is the tolerance boundary; inside it, real time is used.
        let drifted = T0 - CLOCK_ROLLBACK_TOLERANCE_SECS;
        let status = manager.inspect(drifted).expect("inspect with drift");
        assert!(status.is_active());
        assert!(!status.clock_rollback_detected(drifted));
        assert_eq!(status.effective_now(drifted), drifted);
        assert_eq!(
            status.days_remaining(drifted),
            Some(90),
            "remaining days are capped at the trial length"
        );

        let beyond = T0 - CLOCK_ROLLBACK_TOLERANCE_SECS - 1;
        let status = manager.inspect(beyond).expect("inspect beyond tolerance");
        assert!(status.clock_rollback_detected(beyond));
        assert_eq!(status.effective_now(beyond), T0);
    }

    #[test]
    fn invalid_timestamps_are_rejected() {
        let (_temp, manager) = manager();
        assert!(matches!(
            manager.inspect(-1),
            Err(LicenseError::InvalidTime)
        ));
        assert!(matches!(
            manager.start_if_needed(-1),
            Err(LicenseError::InvalidTime)
        ));
        assert!(matches!(
            manager.start_if_needed(i64::MAX),
            Err(LicenseError::InvalidTime)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn private_files_and_directories_use_restrictive_modes() {
        use std::os::unix::fs::PermissionsExt;

        let (_temp, manager) = manager();
        manager.start_if_needed(T0).expect("start");

        let mode = |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode(&manager.root_dir), 0o700);
        assert_eq!(mode(&manager.identity_dir), 0o700);
        assert_eq!(mode(&manager.identity_dir.join(KEY_FILE_NAME)), 0o600);
        assert_eq!(mode(&manager.token_path), 0o600);
    }
}
