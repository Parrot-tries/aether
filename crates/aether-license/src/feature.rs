//! Central feature catalog and trial gate.
//!
//! Open-source features are always allowed. Commercial features are allowed
//! while the trial has not started, during the 90-day trial, and (in later
//! phases) with a valid subscription or offline grace period. After trial
//! expiry without a subscription, only core features remain.

use serde::Serialize;

use crate::TrialStatus;

/// Every gated capability, in one place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    /// Full and incremental repository indexing.
    CoreIndex,
    /// Keyword, structural, and hybrid search.
    CoreSearch,
    /// Basic Markdown and JSON reports.
    CoreReports,
    /// Desktop application shell.
    DesktopApp,
    /// Technical debt and cross-language consistency analysis.
    AdvancedAnalysis,
    /// Interactive architecture and relationship diagrams.
    ArchitectureDiagrams,
    /// Grounded technical documentation and onboarding packs.
    GroundedReports,
    /// Onboarding pack generation (part of grounded reports).
    OnboardingPack,
    /// Migration roadmap generation.
    MigrationRoadmap,
    /// Custom report templates.
    CustomTemplates,
    /// Team and multi-seat features.
    TeamSeats,
    /// Priority update channel.
    PriorityUpdates,
}

impl Feature {
    /// All features, for documentation, tests, and entitlement dumps.
    pub const ALL: [Feature; 12] = [
        Self::CoreIndex,
        Self::CoreSearch,
        Self::CoreReports,
        Self::DesktopApp,
        Self::AdvancedAnalysis,
        Self::ArchitectureDiagrams,
        Self::GroundedReports,
        Self::OnboardingPack,
        Self::MigrationRoadmap,
        Self::CustomTemplates,
        Self::TeamSeats,
        Self::PriorityUpdates,
    ];

    /// Stable lowercase name used in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CoreIndex => "core_index",
            Self::CoreSearch => "core_search",
            Self::CoreReports => "core_reports",
            Self::DesktopApp => "desktop_app",
            Self::AdvancedAnalysis => "advanced_analysis",
            Self::ArchitectureDiagrams => "architecture_diagrams",
            Self::GroundedReports => "grounded_reports",
            Self::OnboardingPack => "onboarding_pack",
            Self::MigrationRoadmap => "migration_roadmap",
            Self::CustomTemplates => "custom_templates",
            Self::TeamSeats => "team_seats",
            Self::PriorityUpdates => "priority_updates",
        }
    }

    /// Whether this feature is permanently free and open source.
    pub fn is_core(self) -> bool {
        matches!(self, Self::CoreIndex | Self::CoreSearch | Self::CoreReports)
    }

    /// Whether this feature belongs to the commercial tier.
    pub fn is_commercial(self) -> bool {
        !self.is_core()
    }
}

/// The single decision point for feature access.
#[derive(Debug, Clone, Copy, Default)]
pub struct FeatureGate;

impl FeatureGate {
    /// Decide whether `feature` is available for `status`.
    ///
    /// * Core features: always allowed.
    /// * Commercial features: allowed before the trial starts and while it is
    ///   active. A malformed token fails closed for commercial features only.
    /// * Expired trial: commercial features are locked; core stays free.
    ///
    /// Subscription and grace-period states plug into this function in Phase 3.
    /// They never alter the result for core features.
    pub fn allows(feature: Feature, status: &TrialStatus) -> bool {
        feature.is_core() || Self::commercial_allowed(status)
    }

    /// Whether commercial features are available for `status`.
    ///
    /// Shared by per-feature checks and user-facing summaries so there is one
    /// definition of the current trial rule.
    pub fn commercial_allowed(status: &TrialStatus) -> bool {
        matches!(status, TrialStatus::NotStarted | TrialStatus::Active { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statuses() -> [TrialStatus; 5] {
        [
            TrialStatus::NotStarted,
            TrialStatus::Active {
                started_at: 100,
                expires_at: 100 + crate::TRIAL_SECONDS,
                last_seen_at: 200,
            },
            TrialStatus::Expired {
                started_at: 100,
                expires_at: 100 + crate::TRIAL_SECONDS,
            },
            TrialStatus::Invalid {
                reason: "tampered".to_owned(),
            },
            TrialStatus::NotStarted,
        ]
    }

    #[test]
    fn core_features_are_never_locked() {
        for status in statuses() {
            for feature in Feature::ALL.into_iter().filter(|item| item.is_core()) {
                assert!(
                    FeatureGate::allows(feature, &status),
                    "{feature:?} must stay free for {status:?}"
                );
            }
        }
    }

    #[test]
    fn commercial_features_follow_the_trial() {
        let [not_started, active, expired, invalid, _] = statuses();
        for feature in Feature::ALL.into_iter().filter(|item| item.is_commercial()) {
            assert!(FeatureGate::allows(feature, &not_started));
            assert!(FeatureGate::allows(feature, &active));
            assert!(!FeatureGate::allows(feature, &expired));
            assert!(
                !FeatureGate::allows(feature, &invalid),
                "a malformed token must fail closed for commercial features"
            );
        }
    }

    #[test]
    fn feature_catalog_is_complete_and_unique() {
        let mut names: Vec<&str> = Feature::ALL
            .iter()
            .map(|feature| feature.as_str())
            .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Feature::ALL.len());
        assert_eq!(Feature::ALL.iter().filter(|item| item.is_core()).count(), 3);
    }
}
