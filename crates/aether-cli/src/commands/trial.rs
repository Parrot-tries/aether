//! `aether trial status` and shared trial rendering.

use std::path::PathBuf;

use aether_license::{Feature, FeatureGate, LicenseManager, TrialStatus, unix_now};
use serde::Serialize;

use crate::app::AppError;
use crate::commands::CommandContext;
use crate::output;

/// JSON- and human-friendly view of a [`TrialStatus`].
#[derive(Debug, Clone, Serialize)]
pub struct TrialView {
    /// `not_started`, `active`, `expired`, or `invalid`.
    pub state: &'static str,
    /// Unix timestamp when the trial started, if it started.
    pub started_at: Option<i64>,
    /// Start time as UTC RFC 3339.
    pub started_at_utc: Option<String>,
    /// Unix timestamp when the trial ends, if it started.
    pub expires_at: Option<i64>,
    /// End time as UTC RFC 3339.
    pub expires_at_utc: Option<String>,
    /// Persisted high-water mark used for clock-rollback detection.
    pub last_seen_at: Option<i64>,
    /// Whole days remaining, rounded up.
    pub days_remaining: Option<u32>,
    /// Whether a backwards clock jump larger than the tolerance was detected.
    pub clock_rollback_detected: bool,
    /// Whether commercial features are currently available.
    pub commercial_features_available: bool,
    /// Calm, actionable explanation for the user.
    pub message: String,
    /// Technical detail for an invalid record (not shown in human output).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Convert a trial status into a view for output at time `now`.
pub fn trial_view(status: &TrialStatus, now: i64) -> TrialView {
    let days_remaining = status.days_remaining(now);
    let commercial_features_available = FeatureGate::allows(Feature::DesktopApp, status);
    let clock_rollback_detected = status.clock_rollback_detected(now);

    let (state, started_at, expires_at, last_seen_at, message, detail) = match status {
        TrialStatus::NotStarted => (
            "not_started",
            None,
            None,
            None,
            "The 90-day trial starts when the first index completes. No account, payment method, or email is needed."
                .to_owned(),
            None,
        ),
        TrialStatus::Active {
            started_at,
            expires_at,
            last_seen_at,
        } => {
            let days = days_remaining.unwrap_or(0);
            (
                "active",
                Some(*started_at),
                Some(*expires_at),
                Some(*last_seen_at),
                format!("Full access is active. {days} of 90 trial days remain."),
                None,
            )
        }
        TrialStatus::Expired {
            started_at,
            expires_at,
        } => (
            "expired",
            Some(*started_at),
            Some(*expires_at),
            None,
            "The 90-day trial has ended. Core features stay free. Advanced features are available with a $5.99/month subscription."
                .to_owned(),
            None,
        ),
        TrialStatus::Invalid { reason } => (
            "invalid",
            None,
            None,
            None,
            "The local trial record could not be verified. Core features remain free, and commercial features are locked."
                .to_owned(),
            Some(reason.clone()),
        ),
    };

    TrialView {
        state,
        started_at,
        started_at_utc: started_at.map(output::format_utc),
        expires_at,
        expires_at_utc: expires_at.map(output::format_utc),
        last_seen_at,
        days_remaining,
        clock_rollback_detected,
        commercial_features_available,
        message,
        detail,
    }
}

/// Render trial lines with two-space indentation for status output.
pub fn render_trial(view: &TrialView) -> String {
    let mut text = String::new();
    text.push_str(&format!(
        "  State:           {}\n",
        view.state.replace('_', " ")
    ));
    if let Some(started) = &view.started_at_utc {
        text.push_str(&format!("  Started:         {started}\n"));
    }
    if let Some(expires) = &view.expires_at_utc {
        text.push_str(&format!("  Expires:         {expires}\n"));
    }
    if let Some(days) = view.days_remaining
        && matches!(view.state, "active" | "expired")
    {
        text.push_str(&format!("  Days remaining:  {days}\n"));
    }
    if view.clock_rollback_detected {
        text.push_str(
            "  Clock:           backwards change detected; remaining time uses the last recorded time\n",
        );
    }
    text.push_str(&format!(
        "  Commercial:      {}\n",
        if view.commercial_features_available {
            "available"
        } else {
            "locked"
        }
    ));
    text.push_str(&format!("  Message:         {}\n", view.message));
    text
}

#[derive(Serialize)]
struct TrialData {
    trial: TrialView,
    license_dir: PathBuf,
}

/// `aether trial status`: inspect trial state without writing any files.
pub fn status(context: &CommandContext) -> Result<(), AppError> {
    let now = unix_now()?;
    let manager = LicenseManager::new(&context.paths.data_dir);
    let trial_status = manager.inspect(now)?;
    let view = trial_view(&trial_status, now);
    let license_dir = manager.root_dir().to_path_buf();

    if context.json {
        return output::print_json_success(&TrialData {
            trial: view,
            license_dir,
        });
    }

    let mut text = String::from("Trial\n");
    text.push_str(&render_trial(&view));
    text.push_str(&format!(
        "\nLicense state directory: {}\nNo files were changed by this command.\n",
        license_dir.display()
    ));
    output::print_human(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_license::TRIAL_SECONDS;

    const T0: i64 = 1_800_000_000;

    fn active(last_seen_at: i64) -> TrialStatus {
        TrialStatus::Active {
            started_at: T0,
            expires_at: T0 + TRIAL_SECONDS,
            last_seen_at,
        }
    }

    #[test]
    fn view_messages_gate_and_day_counts_follow_state() {
        let not_started = trial_view(&TrialStatus::NotStarted, T0);
        assert_eq!(not_started.state, "not_started");
        assert_eq!(not_started.days_remaining, None);
        assert!(not_started.commercial_features_available);
        assert!(not_started.message.contains("first index completes"));

        let running = trial_view(&active(T0), T0 + 86_400);
        assert_eq!(running.state, "active");
        assert_eq!(running.days_remaining, Some(89));
        assert!(running.commercial_features_available);
        assert!(running.message.contains("89 of 90 trial days remain"));

        let expired = trial_view(
            &TrialStatus::Expired {
                started_at: T0,
                expires_at: T0 + TRIAL_SECONDS,
            },
            T0 + TRIAL_SECONDS,
        );
        assert_eq!(expired.state, "expired");
        assert_eq!(expired.days_remaining, Some(0));
        assert!(!expired.commercial_features_available);
        assert!(expired.message.contains("Core features stay free"));
        assert!(expired.message.contains("$5.99/month"));

        let invalid = trial_view(
            &TrialStatus::Invalid {
                reason: "signature is not valid".to_owned(),
            },
            T0,
        );
        assert_eq!(invalid.state, "invalid");
        assert_eq!(invalid.days_remaining, None);
        assert!(!invalid.commercial_features_available);
        assert_eq!(invalid.detail.as_deref(), Some("signature is not valid"));
        assert!(!invalid.message.contains("signature"));
    }

    #[test]
    fn render_shows_dates_days_and_clock_rollback_without_pressure() {
        let ten_days = 10 * 86_400;
        let view = trial_view(&active(T0 + ten_days), T0);
        assert!(view.clock_rollback_detected);
        assert_eq!(view.days_remaining, Some(80));

        let rendered = render_trial(&view);
        assert!(rendered.contains("State:           active"), "{rendered}");
        assert!(rendered.contains("2027-01-15T08:00:00Z"), "{rendered}");
        assert!(rendered.contains("Days remaining:  80"), "{rendered}");
        assert!(
            rendered
                .contains("backwards change detected; remaining time uses the last recorded time"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Commercial:      available"),
            "{rendered}"
        );
    }
}
