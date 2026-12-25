# Trial Token and Licensing Design

**Current phase:** Phase 1 — Indexing and keyword search.
**Goal of this document:** define how the local 90-day trial token is generated, stored, verified, and used by the feature gate; define clock and tamper handling; and specify the subscription design that plugs into the same gate in Phase 3.

Implementation: `crates/aether-license/` (trial and feature gate) and `crates/aether-cli/src/commands/index.rs` (start after the first committed index). Subscription verification is planned for Phase 3 and is not implemented yet.

## 1. Product rules

| Rule | Decision |
|---|---|
| Trial length | Exactly **90 days** = 7,776,000 seconds |
| What starts the clock | The **first successful index commit** |
| What does not start it | First launch, `status`, opening the desktop app, reading configuration, running search, generating a report |
| Access during trial | Every feature, including all commercial features |
| Requirements to start | None: no account, email, credit card, or payment method |
| Network during trial | None. Aether never phones home during the trial. The only permitted network operation is an optional update check started explicitly by the user. This workspace has no network code. |
| After trial | Core open-source features remain free forever. Commercial features require a **$5.99/month** subscription. |
| Cancellation | Must be easy; no retention flow, no hidden steps. Subscription portal is planned for Phase 3. |

## 2. Why the clock starts at the first successful index

Starting at first launch punishes users who install the tool and do not use it for a week. Starting at first launch or first search is also easy to trigger accidentally. The first successful index commit is a deliberate, meaningful action and is exactly when Aether begins delivering value.

Trial start rule (implemented in Phase 1):

1. Index the repository and commit the main transaction.
2. Only after at least one repository commits successfully, call `LicenseManager::start_if_needed(now)`.
3. If `start_if_needed` fails (for example, the data directory became unwritable), the index remains valid. The CLI reports the license-state error (`trial_error` in JSON, a warning in human output); the next successful index retries. Core features are unaffected.
4. A failed discovery, a failed or rolled-back index, and any `search`, `status`, `config`, or `trial status` command never start the trial.
5. Existing trial state is never overwritten. A later successful index does not reset an active, expired, or invalid token.

`aether status` and `aether trial status` only inspect; they do not call `start_if_needed`. Only `aether index` can start a trial.

## 3. Threat model and honest limits

The trial is fully offline. That gives a precise security boundary:

- **Protected against:** editing the token JSON, extending the expiry field, copying a token from another install, swapping the recorded public key, truncating or corrupting state files, normal accidental clock drift, moving the clock backwards to extend the window.
- **Not protected against:** the owner of the machine deleting all local license state and starting over, or replacing the application binary. No offline scheme can prevent this without contacting a server.

Aether chooses the zero-phone-home rule over tamper-proof enforcement. The token is **tamper-evident**, not tamper-proof. This is a documented trade-off, not a bug.

Consequences:

- The binary contains **no trial signing private key**. The trial key pair is generated locally on the user's machine.
- Deleting `<data-dir>/license/` resets the trial. The design does not hide or scatter state to make removal hard, because that would be user-hostile.
- A malformed or untrusted token fails closed for commercial features only. Core features never depend on the token.
- The trial token contains no personal data: only random identifiers and timestamps.

## 4. Key hierarchy

| Key | Where generated | Where stored | Where verification happens |
|---|---|---|---|
| Trial install key (Ed25519) | Locally, on first successful index | Private key: `<data-dir>/license/identity/key.hex` (mode 0600 on Unix). Public key: `identity/install.json` | Trial token verification uses the local install public key |
| Vendor subscription key (Ed25519) | Vendor infrastructure (future) | Private key: vendor only, never in this repository or a build. Public key: compiled into release binary | Subscription token verification uses the embedded vendor public key |

Vendor public key injection:

```rust
pub const VENDOR_PUBLIC_KEY_HEX: Option<&str> = option_env!("AETHER_LICENSE_PUBLIC_KEY");
```

Set `AETHER_LICENSE_PUBLIC_KEY` to 64 lowercase hex characters at release build time. If it is unset, paid-token verification is unavailable; the trial still works. No private key is ever accepted from the build environment.

Why a local key pair:

- A trial must be creatable offline at the moment of first index.
- Signing with an embedded vendor private key would put that key in every binary, so anyone could mint unlimited trials.
- Signing on a server would require phoning home, which is forbidden.
- A local install key stops isolated edits and token swapping. It cannot stop deletion of the whole state, as stated above.

## 5. Files and permissions

Under `<data-dir>/license/` (default data directory: `~/.local/share/aether`):

```text
license/
├── identity/
│   ├── key.hex          # 64 hex characters = 32-byte Ed25519 secret key, mode 0600
│   └── install.json     # install id, public key, metadata
└── trial.json           # signed trial token envelope, mode 0600
```

- The license root directory and `identity/` are mode `0700` on Unix.
- Key and token files are created with mode `0600` on Unix. On Windows, files inherit the per-user profile ACL of the data directory; no extra ACL package is used in this build.
- Atomic writes: every file is written to a unique sibling temp file, flushed with `sync_all`, then renamed over the target. A crash leaves the old complete file or the new complete file. Parent directory fsync is performed where the platform supports it.
- Identity publication is atomic: the key and metadata are written into a unique temporary directory and the directory is renamed to `identity/`. If another process wins this race, the loser removes its temp directory and loads the winner's identity.
- Token updates (last-seen checkpoints) also use atomic rename. A concurrent reader sees either the old token or the new token, never a partial JSON document.

`identity/install.json`:

```json
{
  "version": 1,
  "install_id": "5c1f0d2c9a7b4e13a0b1c2d3e4f50617",
  "public_key": "64 lowercase hex characters",
  "created_at": 1800000000
}
```

## 6. Trial token format

`trial.json` is a JSON envelope. The exact field order below is canonical because the signature is computed over the compact JSON serialization of the payload structure.

```json
{
  "version": 1,
  "algorithm": "ed25519",
  "payload": {
    "version": 1,
    "kind": "trial",
    "token_id": "9e7d6c5b4a39281706f5e4d3c2b1a091",
    "install_id": "5c1f0d2c9a7b4e13a0b1c2d3e4f50617",
    "issued_at": 1800000000,
    "started_at": 1800000000,
    "expires_at": 1807776000,
    "last_seen_at": 1800000000
  },
  "signature": "128 lowercase hex characters (64-byte Ed25519 signature)"
}
```

| Field | Meaning | Validation |
|---|---|---|
| `version` (envelope) | Envelope version | Must be `1` |
| `algorithm` | Signature algorithm | Must be `"ed25519"` |
| `payload.version` | Payload version | Must be `1` |
| `payload.kind` | Token type | Must be `"trial"` |
| `payload.token_id` | Random 128-bit ID, hex | 32 lowercase hex characters |
| `payload.install_id` | Random install ID, hex | 32 lowercase hex characters and equal to the identity's `install_id` |
| `payload.issued_at` | Unix seconds when the token was signed | Non-negative, not after `started_at` |
| `payload.started_at` | Unix seconds of the first successful index | Non-negative |
| `payload.expires_at` | Trial end | Must equal `started_at + 7,776,000` exactly |
| `payload.last_seen_at` | Clock high-water mark | `started_at <= last_seen_at <= expires_at`; value `expires_at` is the expiry marker |
| `signature` | Ed25519 signature, hex | 64 bytes; verifies with the local install public key |

### Signing and verification

Signed bytes:

```text
"aether.trial.token.v1\n" || compact_struct_json(payload)
```

1. Parse the envelope. Any JSON or shape error yields `TrialStatus::Invalid`.
2. Load the local install identity. Missing or malformed identity with an existing token yields `Invalid`.
3. Run structural validation from the table above.
4. Re-serialize the parsed payload struct deterministically and verify the Ed25519 signature with the install public key. Any change to a signed field fails verification.
5. Evaluate expiry against the effective time (Section 7).

The JSON file is stored pretty-printed for supportability, but the signature is over the compact deterministic serialization of the parsed struct, not over the file bytes. Whitespace changes alone do not invalidate the token; any payload field change does. When the trial expires, `last_seen_at` may equal `expires_at` as the expiry high-water mark; values after `expires_at` are rejected.

## 7. Lifecycle, statuses, and clock rules

### Statuses

| Status | Meaning | Commercial features | Core features |
|---|---|---|---|
| `NotStarted` | No token exists | Allowed (nothing has been used yet) | Allowed |
| `Active` | Valid token, effective time before expiry | Allowed | Allowed |
| `Expired` | Valid token, effective time at or after expiry | Locked | Allowed |
| `Invalid` | Token exists but is corrupt, tampered, structurally wrong, or does not match the identity | Locked | Allowed |

Core features (`CoreIndex`, `CoreSearch`, `CoreReports`) are always allowed in every state. A damaged trial record never disables the open-source tool.

If a token is `Invalid` or `Expired`, `start_if_needed` returns that status and does **not** overwrite the file. This prevents accidental resets from a corrupt file or a clock problem. There is no self-service "reset trial" command.

### Expiry

- Trial ends exactly at `expires_at = started_at + 90 * 86,400` seconds.
- At `now = expires_at - 1`, the trial is still `Active` with 1 day remaining (days are rounded up).
- At `now = expires_at` and later, it is `Expired`.
- Displayed days remaining are capped at 90 and never negative.
- `Expired` reports `days_remaining = Some(0)`; `NotStarted` and `Invalid` report `None`.

### Clock rollback protection

Each valid token contains `last_seen_at`. `LicenseManager::check_and_touch(now)`:

1. Verifies the token as usual.
2. If `now` is more than **300 seconds (5 minutes)** behind `last_seen_at`, treats it as a clock rollback and does not rewrite the checkpoint. Expiry evaluation uses `last_seen_at` as the effective time. A rollback cannot make an expired trial active or add days.
3. If `now` is at or after `expires_at`, records `last_seen_at = expires_at` once, re-signs the payload, and writes the token atomically. This expiry marker stays inside the allowed token window and prevents a later clock rollback from reviving the trial.
4. Otherwise, if at least **3600 seconds (1 hour)** have passed since `last_seen_at`, updates `last_seen_at = now`, re-signs the payload, and writes the token atomically.
5. A clock jump smaller than 300 seconds is treated as normal drift. Real time is used, and the displayed remaining days are capped at 90 so a tiny backwards drift never shows "91 days".

`inspect(now)` is read-only and never writes. It still applies the same rollback rule when computing the returned status and days remaining. `aether status` and `aether trial status` use `inspect`, so viewing status never changes license files. Commands that unlock commercial features call `check_and_touch` after verifying the gate.

Moving the clock forward can expire the trial early. If a touching command runs while the clock is at or after expiry, the token records `last_seen_at = expires_at`, and moving the clock back later cannot revive the trial. Moving the clock back before the recorded high-water mark cannot add days; effective time stays at the high-water mark. `inspect`-only commands do not write, so if the clock is moved forward past expiry and back again without any touching command running while it was forward, the trial can look active again; this is an accepted limit of the read-only status path. Deleting or fully replacing local state remains outside the protected threat model.

### Integration with the feature gate

The single decision point is `FeatureGate::allows(feature, status)` in `aether-license/src/feature.rs`.

Current behavior:

```text
core feature      -> always true
commercial feature -> true for NotStarted or Active
commercial feature -> false for Expired or Invalid
```

Core indexing and keyword search do not consult this gate; they remain free and available in every trial state.

Phase 3 adds subscription and grace states to the same function. Core results never change.

### Feature catalog

The catalog is centralized as the `Feature` enum:

| Feature | Tier |
|---|---|
| `CoreIndex`, `CoreSearch`, `CoreReports` | Open source, always free |
| `DesktopApp` | Commercial |
| `AdvancedAnalysis` | Commercial |
| `ArchitectureDiagrams` | Commercial |
| `GroundedReports`, `OnboardingPack` | Commercial |
| `MigrationRoadmap` | Commercial |
| `CustomTemplates` | Commercial |
| `TeamSeats` | Commercial |
| `PriorityUpdates` | Commercial |

Any code that gates a capability must use one of these variants. Ad-hoc strings or boolean license checks are not allowed.

## 8. `LicenseError`: when access fails

`inspect` converts bad token contents into `TrialStatus::Invalid`, but real access failures return `Err(LicenseError)` so they are never hidden:

- `Io`: the token or identity path could not be read or written, with path and OS error.
- `InvalidState`: identity files are incomplete, malformed, or the private key does not match the recorded public key.
- `Random`: the OS secure random source failed.
- `InvalidTime`: the clock is before 1970 or a timestamp would overflow.

If writing a checkpoint fails (disk full, read-only folder), the error is returned. The previous token remains valid because writes are atomic. A failed write is not silently ignored.

## 9. Subscription design (Phase 3, not implemented)

The subscription plugs into the same envelope format, key storage, and `FeatureGate`.

### Vendor-signed token

```json
{
  "version": 1,
  "algorithm": "ed25519",
  "payload": {
    "version": 1,
    "kind": "subscription",
    "license_id": "opaque vendor identifier",
    "plan": "monthly",
    "issued_at": 1810000000,
    "expires_at": 1812592000,
    "offline_grace_until": 1813801600,
    "features": ["desktop_app", "advanced_analysis", "..."],
    "key_id": "vendor-key-1"
  },
  "signature": "128 hex characters"
}
```

Design rules:

- Signed by the vendor Ed25519 key. Verified only with `VENDOR_PUBLIC_KEY_HEX` compiled into the binary. The private key never enters a build.
- Stored at `<data-dir>/license/subscription.json` with the same atomic-write and 0600 rules.
- `features` is a subset of `Feature` plus `"*"` for all commercial features. Unknown feature names are ignored conservatively; an unknown token version is invalid.
- `expires_at` is the end of paid access. `offline_grace_until` is at least **14 days** after `expires_at` (within the required 7–14 day offline grace; 14 days is the default). During grace, commercial features stay available with a calm reminder to renew. After grace, features lock; core stays free.
- Validation is fully local. Aether never checks a subscription on startup and never blocks startup on a network call.
- Renewal is a user-initiated action in the app or CLI (Phase 3). A successful renewal replaces the token atomically. There is no background telemetry or periodic phone-home.
- A subscription token for another machine is simply a valid signed token; seat binding, if any, is an account-side policy, not something inferred from telemetry. Team/multi-seat features are a separate commercial module.
- Cancellation: the subscription stops renewing and the token naturally expires at the end of the paid period plus the offline grace. No code path deletes user data or degrades the open-source core.
- Price: **$5.99 per month**. Payment processing is Phase 3 work and must be isolated in commercial code; none of it belongs in the core path.

The paid-token verifier will live in `aether-license/src/subscription.rs`. A `LicenseState` will combine trial and subscription statuses, and `FeatureGate::allows` will be extended without changing its signature or its core guarantees.

## 10. Edge cases and expected behavior

| Event | Expected behavior |
|---|---|
| First index succeeds, then crashes before token write | Repository index is committed and valid. No token exists until the next successful index calls `start_if_needed`. Trial did not start early. |
| Crash during token write | Previous file remains (atomic rename); temp files may remain and are harmless. Identity directory rename is atomic. |
| Token file deleted, identity kept | `inspect` reports `NotStarted`. The next successful index starts a new trial with the existing identity. This is part of the documented reset limitation. |
| Identity deleted, token kept | `Invalid`; commercial locked; core works; token is not overwritten. |
| Token copied from another install | `Invalid` because the install identity is missing or `install_id` differs. |
| Token payload edited to extend expiry | Structural check or signature verification fails -> `Invalid`; token is not overwritten. |
| Token has unknown envelope/payload version | `Invalid`, never ignored. |
| Clock moved back 2 hours | Rollback detected (>300 s). Effective time is `last_seen_at`; no extra days. |
| Clock moved back 2 minutes | Treated as drift. Real time used; days capped at 90. |
| Clock moved forward past expiry, then back | If `check_and_touch` ran while the clock was at or after expiry, the expiry marker (`last_seen_at = expires_at`) is persisted and the trial stays `Expired` after the clock moves back. `inspect`-only commands never write, so with no touching command while the clock was forward the trial can show `Active` again. This is an accepted limitation of the read-only status path. |
| Data directory is read-only | Reading an existing token works. `start_if_needed` or a checkpoint write returns an I/O error naming the path; nothing is silently reset. |
| Trial expires during a long index | The running command completes; entitlement is re-checked before a commercial feature is used. The open-source index itself is not interrupted. |
| Trial record invalid | Core commands work normally. Commercial UI shows a calm explanation and does not loop on errors or aggressively prompt for payment. |

## 11. Trial messaging

Messages are calm, factual, and non-aggressive:

- **Not started:** "The 90-day trial starts when the first index completes. No account, payment method, or email is needed."
- **Active:** "Full access is active. N of 90 trial days remain."
- **Expired:** "The 90-day trial has ended. Core features stay free. Advanced features are available with a $5.99/month subscription."
- **Invalid:** "The local trial record could not be verified. Core features remain free, and commercial features are locked."

Forbidden: countdown pressure language, repeated nag modals, disabled core features, hiding exported data, or blocking CLI use because a trial ended. The current `status`, `index`, and `trial status` outputs use these messages. The Phase 3 subscription screen will show the same facts with a clear purchase or renewal action and an equally clear way to cancel.

## 12. Privacy

- Trial state never leaves the machine.
- No trial or subscription data is included in any report, log, or future telemetry.
- The install ID and token ID are random; they are not derived from hardware, username, hostname, or MAC address.
- No email or account identifier is required for the trial. Subscription tokens should carry only the minimum fields needed for entitlement; customer records stay in vendor systems, not in the local token or the code index.

## 13. Verification

Tests in `crates/aether-license` cover:

- Not started before any explicit start; no files created by inspection.
- Start creates a valid 90-day token; it persists across manager instances; a second start does not move the clock.
- Exact expiry at `started_at + 90 days`; an expired token is never overwritten.
- Payload tampering detected by signature; malformed JSON and a corrupt identity produce `Invalid`, not a crash.
- A token copied to another install is rejected.
- Last-seen persistence at most hourly while active; touching at or past expiry persists the expiry marker once so rollback cannot revive the trial; rollback does not extend remaining days; small drift is tolerated and capped at 90 days.
- Negative and overflowing timestamps are rejected.
- On Unix, license root and identity directories are `0700` and key/token files are `0600`.
- Feature-gate matrix: core always allowed; commercial allowed for `NotStarted`/`Active`, locked for `Expired`/`Invalid`.

Phase 1 CLI fixture tests additionally verify:

- no trial token exists before indexing, after search, or after a failed index (no roots or no repositories);
- the first successful index commits searchable rows and then creates an active token with exactly 90 days remaining and `started_at` recorded;
- second and later indexes (incremental and `--force`) keep the same `started_at` and do not rewrite the token bytes;
- if the token file is corrupted, a later successful index still succeeds and reports trial state `invalid` without overwriting the corrupted file.

Not yet verified because subscription is not implemented: vendor-signed token verification, renewal replacement, grace-period behavior, and the Phase 3 purchase UI. These are Phase 3 tasks and acceptance criteria.
