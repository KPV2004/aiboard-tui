use std::collections::HashSet;
use std::fmt;
use std::path::{Component, Path};
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::guardrails::GuardrailError;
use crate::{DEFAULT_PROJECT_ID, ParseEnumError, new_id};

/// Explicit sentinel stored in `verify_cmd` when a Goal uses human/manual verification.
pub const MANUAL_VERIFY_CMD: &str = "manual";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalVerifyConfig {
    NotConfigured,
    Manual,
    Command(String),
}

impl GoalVerifyConfig {
    pub fn from_verify_cmd(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            Self::NotConfigured
        } else if trimmed.eq_ignore_ascii_case(MANUAL_VERIFY_CMD) {
            Self::Manual
        } else {
            Self::Command(trimmed.to_string())
        }
    }

    pub const fn is_configured(&self) -> bool {
        !matches!(self, Self::NotConfigured)
    }

    pub const fn is_manual(&self) -> bool {
        matches!(self, Self::Manual)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CriterionVerifyMethod {
    Automated,
    Integration,
    Behavioral,
    Manual,
    Regression,
}

impl CriterionVerifyMethod {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Automated => "automated",
            Self::Integration => "integration",
            Self::Behavioral => "behavioral",
            Self::Manual => "manual",
            Self::Regression => "regression",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Automated => "Automated",
            Self::Integration => "Integration",
            Self::Behavioral => "Behavioral",
            Self::Manual => "Manual",
            Self::Regression => "Regression",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Automated => Self::Integration,
            Self::Integration => Self::Behavioral,
            Self::Behavioral => Self::Manual,
            Self::Manual => Self::Regression,
            Self::Regression => Self::Automated,
        }
    }
}

impl FromStr for CriterionVerifyMethod {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "automated" => Ok(Self::Automated),
            "integration" => Ok(Self::Integration),
            "behavioral" => Ok(Self::Behavioral),
            "manual" => Ok(Self::Manual),
            "regression" => Ok(Self::Regression),
            other => Err(ParseEnumError::InvalidValue {
                kind: "criterion_verify_method",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalRevision {
    pub id: i64,
    pub goal_id: String,
    pub revision: i64,
    pub objective: String,
    pub scope: String,
    pub out_of_scope: String,
    pub verify_cmd: String,
    pub reason: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalCriterion {
    pub id: String,
    pub goal_id: String,
    pub revision: i64,
    pub title: String,
    pub verify_method: CriterionVerifyMethod,
    pub required: bool,
    pub evidence_hint: String,
    pub position: i64,
}

impl GoalCriterion {
    pub fn new(
        goal_id: impl Into<String>,
        revision: i64,
        title: impl Into<String>,
        verify_method: CriterionVerifyMethod,
        required: bool,
        evidence_hint: impl Into<String>,
        position: i64,
    ) -> Self {
        Self {
            id: new_id("crit"),
            goal_id: goal_id.into(),
            revision,
            title: title.into(),
            verify_method,
            required,
            evidence_hint: evidence_hint.into(),
            position,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GoalStatus {
    Pending,
    Active,
    PausedUser,
    PausedBudget,
    PausedStuck,
    AwaitingClarification,
    AwaitingFinalSignOff,
    PendingMerge,
    VerifiedComplete,
    Failed,
    Cancelled,
}

impl GoalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::PausedUser => "paused_user",
            Self::PausedBudget => "paused_budget",
            Self::PausedStuck => "paused_stuck",
            Self::AwaitingClarification => "awaiting_clarification",
            Self::AwaitingFinalSignOff => "awaiting_final_sign_off",
            Self::PendingMerge => "pending_merge",
            Self::VerifiedComplete => "verified_complete",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::VerifiedComplete | Self::Failed | Self::Cancelled
        )
    }

    /// Approval is strictly legal ONLY from `AwaitingFinalSignOff` (never from `AwaitingClarification`).
    pub const fn can_approve(self) -> bool {
        matches!(self, Self::AwaitingFinalSignOff)
    }

    pub const fn can_complete_merge(self) -> bool {
        matches!(self, Self::PendingMerge)
    }
}

impl fmt::Display for GoalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for GoalStatus {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "pending" => Ok(Self::Pending),
            "active" => Ok(Self::Active),
            "paused_user" => Ok(Self::PausedUser),
            "paused_budget" => Ok(Self::PausedBudget),
            "paused_stuck" => Ok(Self::PausedStuck),
            "awaiting_clarification" => Ok(Self::AwaitingClarification),
            "awaiting_final_sign_off" => Ok(Self::AwaitingFinalSignOff),
            "pending_merge" => Ok(Self::PendingMerge),
            "verified_complete" => Ok(Self::VerifiedComplete),
            "failed" => Ok(Self::Failed),
            "cancelled" => Ok(Self::Cancelled),
            other => Err(ParseEnumError::InvalidValue {
                kind: "goal_status",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoopStopReason {
    Verified,
    ManualReview,
    MaxIterations,
    MaxWallClock,
    MaxConsecutiveFailures,
    MaxHeldoutFailures,
    OscillationDetected,
    NoOpDetected,
    IntegrityViolation,
    NeedsClarification,
    UserPaused,
    UserCancelled,
    BudgetError,
}

impl LoopStopReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::ManualReview => "manual_review",
            Self::MaxIterations => "max_iterations",
            Self::MaxWallClock => "max_wall_clock",
            Self::MaxConsecutiveFailures => "max_consecutive_failures",
            Self::MaxHeldoutFailures => "max_heldout_failures",
            Self::OscillationDetected => "oscillation_detected",
            Self::NoOpDetected => "no_op_detected",
            Self::IntegrityViolation => "integrity_violation",
            Self::NeedsClarification => "needs_clarification",
            Self::UserPaused => "user_paused",
            Self::UserCancelled => "user_cancelled",
            Self::BudgetError => "budget_error",
        }
    }
}

impl fmt::Display for LoopStopReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum A2aVerdict {
    Approved,
    ChangesRequested,
    Skipped,
}

impl A2aVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approved => "approved",
            Self::ChangesRequested => "changes_requested",
            Self::Skipped => "skipped",
        }
    }
}

impl FromStr for A2aVerdict {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "approved" => Ok(Self::Approved),
            "changes_requested" => Ok(Self::ChangesRequested),
            "skipped" => Ok(Self::Skipped),
            other => Err(ParseEnumError::InvalidValue {
                kind: "a2a_verdict",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoopBudgetPolicy {
    pub max_iterations: u32,
    pub max_consecutive_failures: u32,
    pub max_heldout_failures: u32,
    pub max_wall_clock_secs: u64,
    pub max_cost_usd: Option<f64>,
    pub require_human_signoff: bool,
}

impl Default for LoopBudgetPolicy {
    fn default() -> Self {
        Self {
            max_iterations: 8,
            max_consecutive_failures: 3,
            max_heldout_failures: 2,
            max_wall_clock_secs: 1800,
            max_cost_usd: None,
            require_human_signoff: true,
        }
    }
}

impl LoopBudgetPolicy {
    /// Fail-closed validation: v1 rejects `max_cost_usd: Some(_)` until real CLI usage telemetry exists.
    pub fn validate(&self) -> Result<(), String> {
        if self.max_cost_usd.is_some() {
            return Err(
                "max_cost_usd is not supported in v1 (fail-closed until CLI JSON usage telemetry is implemented)"
                    .to_string(),
            );
        }
        if self.max_iterations == 0 {
            return Err("max_iterations must be >= 1".to_string());
        }
        if self.max_consecutive_failures == 0 {
            return Err("max_consecutive_failures must be >= 1".to_string());
        }
        if self.max_heldout_failures == 0 {
            return Err("max_heldout_failures must be >= 1".to_string());
        }
        if self.max_wall_clock_secs == 0 {
            return Err("max_wall_clock_secs must be >= 1".to_string());
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Goal {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub objective: String,
    pub scope: String,
    pub out_of_scope: String,
    pub verify_cmd: String,
    pub heldout_verify_cmd: Option<String>,
    pub agent: String,
    pub model: String,
    pub status: GoalStatus,
    pub budget: LoopBudgetPolicy,
    pub goal_revision: i64,
    pub state_version: i64,
    pub resume_epoch: i64,
    pub current_iteration: u32,
    pub consecutive_failures: u32,
    pub heldout_failures: u32,
    pub lease_owner: Option<String>,
    pub worktree_path: Option<String>,
    pub pre_run_base_sha: Option<String>,
    pub verified_tree_hash: Option<String>,
    pub protected_manifest_json: String,
    pub pending_question: Option<String>,
    pub stop_reason: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Goal {
    pub fn new(
        project_id: impl Into<String>,
        title: impl Into<String>,
        objective: impl Into<String>,
        verify_cmd: impl Into<String>,
        agent: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        let now = Utc::now();
        let pid = project_id.into();
        Self {
            id: new_id("goal"),
            project_id: if pid.trim().is_empty() {
                DEFAULT_PROJECT_ID.to_string()
            } else {
                pid
            },
            title: title.into(),
            objective: objective.into(),
            scope: String::new(),
            out_of_scope: String::new(),
            verify_cmd: verify_cmd.into(),
            heldout_verify_cmd: None,
            agent: agent.into(),
            model: model.into(),
            status: GoalStatus::Pending,
            budget: LoopBudgetPolicy::default(),
            goal_revision: 1,
            state_version: 1,
            resume_epoch: 0,
            current_iteration: 0,
            consecutive_failures: 0,
            heldout_failures: 0,
            lease_owner: None,
            worktree_path: None,
            pre_run_base_sha: None,
            verified_tree_hash: None,
            protected_manifest_json: "{}".to_string(),
            pending_question: None,
            stop_reason: None,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn verify_config(&self) -> GoalVerifyConfig {
        GoalVerifyConfig::from_verify_cmd(&self.verify_cmd)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalVerification {
    pub id: i64,
    pub goal_id: String,
    pub goal_revision: i64,
    pub resume_epoch: i64,
    pub iteration_index: u32,
    pub verify_passed: bool,
    #[serde(default)]
    pub manual_pending: bool,
    pub heldout_passed: Option<bool>,
    pub a2a_verdict: A2aVerdict,
    pub tree_hash: String,
    pub error_sig: String,
    pub summary: String,
    pub duration_ms: i64,
    pub stale: bool,
    pub tests_run: Option<i64>,
    pub tests_failed: Option<i64>,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoalAuditEvent {
    pub id: i64,
    pub goal_id: String,
    pub actor: String,
    pub action: String,
    pub from_status: String,
    pub to_status: String,
    pub state_version: i64,
    pub detail: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowUpProposalInput {
    pub title: String,
    pub description: String,
    pub target_paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LoopGuardInput<'a> {
    pub budget: &'a LoopBudgetPolicy,
    pub current_iteration: u32,
    pub elapsed_secs: u64,
    pub consecutive_failures: u32,
    pub heldout_failures: u32,
    pub user_paused: bool,
    pub user_cancelled: bool,
    pub integrity_violated: bool,
    pub needs_clarification: bool,
    pub verified_green: bool,
    /// History of `(tree_hash, error_sig)` observed in prior failed iterations of the current epoch.
    pub prior_state_signatures: &'a [(String, String)],
    /// Current iteration's `(tree_hash, error_sig)` (if an iteration just ran).
    pub latest_state_signature: Option<(&'a str, &'a str)>,
}

/// Pure deterministic Phase 2 guard evaluator covering all stopping criteria with strict precedence:
/// UserCancel > IntegrityViolation > UserPause > NeedsClarification > BudgetError >
/// Verified > MaxIterations > MaxWallClock > MaxHeldoutFailures > MaxConsecutiveFailures >
/// NoOpDetected > OscillationDetected.
pub fn evaluate_loop_guards(input: &LoopGuardInput<'_>) -> Option<LoopStopReason> {
    if input.user_cancelled {
        return Some(LoopStopReason::UserCancelled);
    }
    if input.integrity_violated {
        return Some(LoopStopReason::IntegrityViolation);
    }
    if input.user_paused {
        return Some(LoopStopReason::UserPaused);
    }
    if input.needs_clarification {
        return Some(LoopStopReason::NeedsClarification);
    }
    if input.budget.validate().is_err() {
        return Some(LoopStopReason::BudgetError);
    }
    if input.verified_green {
        return Some(LoopStopReason::Verified);
    }
    if input.current_iteration >= input.budget.max_iterations {
        return Some(LoopStopReason::MaxIterations);
    }
    if input.elapsed_secs >= input.budget.max_wall_clock_secs {
        return Some(LoopStopReason::MaxWallClock);
    }
    if input.heldout_failures >= input.budget.max_heldout_failures {
        return Some(LoopStopReason::MaxHeldoutFailures);
    }
    if input.consecutive_failures >= input.budget.max_consecutive_failures {
        return Some(LoopStopReason::MaxConsecutiveFailures);
    }
    if let Some((latest_tree, latest_err)) = input.latest_state_signature {
        // No-op detection: consecutive identical tree_hash without passing verification
        if let Some((prev_tree, _)) = input.prior_state_signatures.last()
            && !latest_tree.is_empty()
            && prev_tree == latest_tree
        {
            return Some(LoopStopReason::NoOpDetected);
        }
        // General cycle / oscillation detection: repeated (tree_hash, error_sig) pair
        let seen: HashSet<(&str, &str)> = input
            .prior_state_signatures
            .iter()
            .map(|(t, e)| (t.as_str(), e.as_str()))
            .collect();
        if !latest_tree.is_empty() && seen.contains(&(latest_tree, latest_err)) {
            return Some(LoopStopReason::OscillationDetected);
        }
    }
    None
}

/// Pure validator for dynamic follow-up tasks spawned by the inner loop.
/// Blocks empty titles, path traversal, case-insensitive immutable/protected targets,
/// `.aiboard/` harness paths, and ancestor-symlink escapes outside `worktree_root`.
pub fn validate_follow_up_proposal(
    worktree_root: &Path,
    input: &FollowUpProposalInput,
) -> Result<(), GuardrailError> {
    if input.title.trim().is_empty() {
        return Err(GuardrailError::UnsafeTargetPath(
            "follow-up title cannot be empty".to_string(),
        ));
    }

    let canon_root = worktree_root
        .canonicalize()
        .unwrap_or_else(|_| worktree_root.to_path_buf());

    for raw in &input.target_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let normalized = trimmed.replace('\\', "/");
        let normalized = normalized.trim_start_matches("./");
        let lower = normalized.to_ascii_lowercase();

        if normalized.starts_with('/') {
            return Err(GuardrailError::UnsafeTargetPath(raw.clone()));
        }
        for comp in Path::new(normalized).components() {
            if matches!(comp, Component::ParentDir) {
                return Err(GuardrailError::UnsafeTargetPath(raw.clone()));
            }
        }

        let is_protected = lower == "constraints.md"
            || lower.ends_with("/constraints.md")
            || lower == ".git"
            || lower.starts_with(".git/")
            || lower.contains("/.git/")
            || lower == ".aiboard"
            || lower.starts_with(".aiboard/")
            || lower.contains("/.aiboard/")
            || lower == ".adlc"
            || lower.starts_with(".adlc/")
            || lower.contains("gate_thresholds")
            || lower.contains("eval_suite");

        if is_protected {
            return Err(GuardrailError::ImmutableEvalTarget(raw.clone()));
        }

        // Ancestor + leaf symlink escape check (fail-closed on dangling or protected-target symlinks)
        let mut cursor = worktree_root.to_path_buf();
        for comp in Path::new(normalized).components() {
            cursor.push(comp);
            if let Ok(meta) = std::fs::symlink_metadata(&cursor)
                && meta.file_type().is_symlink()
            {
                let Ok(resolved) = cursor.canonicalize() else {
                    return Err(GuardrailError::UnsafeTargetPath(raw.clone()));
                };
                if !resolved.starts_with(&canon_root) {
                    return Err(GuardrailError::UnsafeTargetPath(raw.clone()));
                }
                if let Ok(rel_resolved) = resolved.strip_prefix(&canon_root) {
                    let rel_low = rel_resolved
                        .to_string_lossy()
                        .replace('\\', "/")
                        .to_ascii_lowercase();
                    if is_protected_follow_up_path(&rel_low) {
                        return Err(GuardrailError::ImmutableEvalTarget(raw.clone()));
                    }
                }
            }
        }
    }

    Ok(())
}

fn is_protected_follow_up_path(lower: &str) -> bool {
    lower == "constraints.md"
        || lower.ends_with("/constraints.md")
        || lower == ".git"
        || lower.starts_with(".git/")
        || lower.contains("/.git/")
        || lower == ".aiboard"
        || lower.starts_with(".aiboard/")
        || lower.contains("/.aiboard/")
        || lower == ".adlc"
        || lower.starts_with(".adlc/")
        || lower.contains("gate_thresholds")
        || lower.contains("eval_suite")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_policy_fails_closed_on_max_cost_usd() {
        let mut policy = LoopBudgetPolicy::default();
        assert!(policy.validate().is_ok());
        policy.max_cost_usd = Some(5.0);
        assert!(policy.validate().is_err());
        policy.max_cost_usd = None;
        policy.max_iterations = 0;
        assert!(policy.validate().is_err());
    }

    #[test]
    fn goal_status_allows_approve_only_from_awaiting_final_sign_off() {
        assert!(GoalStatus::AwaitingFinalSignOff.can_approve());
        assert!(!GoalStatus::AwaitingClarification.can_approve());
        assert!(!GoalStatus::Active.can_approve());
        assert!(!GoalStatus::PausedStuck.can_approve());
    }

    #[test]
    fn evaluate_loop_guards_covers_all_stop_reasons_and_precedence() {
        let budget = LoopBudgetPolicy::default();
        let base = LoopGuardInput {
            budget: &budget,
            current_iteration: 1,
            elapsed_secs: 10,
            consecutive_failures: 0,
            heldout_failures: 0,
            user_paused: false,
            user_cancelled: false,
            integrity_violated: false,
            needs_clarification: false,
            verified_green: false,
            prior_state_signatures: &[],
            latest_state_signature: None,
        };
        assert_eq!(evaluate_loop_guards(&base), None);

        // UserCancel > IntegrityViolation
        let mut cancel_and_integrity = base.clone();
        cancel_and_integrity.user_cancelled = true;
        cancel_and_integrity.integrity_violated = true;
        assert_eq!(
            evaluate_loop_guards(&cancel_and_integrity),
            Some(LoopStopReason::UserCancelled)
        );

        let mut integrity = base.clone();
        integrity.integrity_violated = true;
        assert_eq!(
            evaluate_loop_guards(&integrity),
            Some(LoopStopReason::IntegrityViolation)
        );

        let mut paused = base.clone();
        paused.user_paused = true;
        assert_eq!(
            evaluate_loop_guards(&paused),
            Some(LoopStopReason::UserPaused)
        );

        let mut clarify = base.clone();
        clarify.needs_clarification = true;
        assert_eq!(
            evaluate_loop_guards(&clarify),
            Some(LoopStopReason::NeedsClarification)
        );

        let mut verified = base.clone();
        verified.verified_green = true;
        assert_eq!(
            evaluate_loop_guards(&verified),
            Some(LoopStopReason::Verified)
        );

        let mut max_iter = base.clone();
        max_iter.current_iteration = budget.max_iterations;
        assert_eq!(
            evaluate_loop_guards(&max_iter),
            Some(LoopStopReason::MaxIterations)
        );

        let mut max_wall = base.clone();
        max_wall.elapsed_secs = budget.max_wall_clock_secs;
        assert_eq!(
            evaluate_loop_guards(&max_wall),
            Some(LoopStopReason::MaxWallClock)
        );

        let mut max_heldout = base.clone();
        max_heldout.heldout_failures = budget.max_heldout_failures;
        assert_eq!(
            evaluate_loop_guards(&max_heldout),
            Some(LoopStopReason::MaxHeldoutFailures)
        );

        let mut max_fail = base.clone();
        max_fail.consecutive_failures = budget.max_consecutive_failures;
        assert_eq!(
            evaluate_loop_guards(&max_fail),
            Some(LoopStopReason::MaxConsecutiveFailures)
        );

        // No-op precedence over oscillation when consecutive tree_hash is identical
        let prior_noop = vec![("tree-a".to_string(), "err-1".to_string())];
        let mut noop = base.clone();
        noop.prior_state_signatures = &prior_noop;
        noop.latest_state_signature = Some(("tree-a", "err-2"));
        assert_eq!(
            evaluate_loop_guards(&noop),
            Some(LoopStopReason::NoOpDetected)
        );

        // Oscillation A -> B -> A
        let prior_osc = vec![
            ("tree-a".to_string(), "err-1".to_string()),
            ("tree-b".to_string(), "err-2".to_string()),
        ];
        let mut osc = base;
        osc.prior_state_signatures = &prior_osc;
        osc.latest_state_signature = Some(("tree-a", "err-1"));
        assert_eq!(
            evaluate_loop_guards(&osc),
            Some(LoopStopReason::OscillationDetected)
        );
    }

    #[test]
    fn validate_follow_up_proposal_blocks_case_insensitive_immutable_and_symlink_escapes() {
        let base = std::env::temp_dir().join(new_id("goal-guard-test"));
        let worktree = base.join("wt");
        let outside = base.join("outside");
        std::fs::create_dir_all(&worktree).expect("create wt");
        std::fs::create_dir_all(&outside).expect("create outside");
        let ok = FollowUpProposalInput {
            title: "Fix parser".to_string(),
            description: "Handle empty input".to_string(),
            target_paths: vec!["crates/aiboard-core/src/lib.rs".to_string()],
        };
        assert!(validate_follow_up_proposal(&worktree, &ok).is_ok());

        for blocked in [
            "CONSTRAINTS.md",
            "constraints.MD",
            ".aiboard/harness/prompts/implementer.md",
            ".GIT/config",
            "../outside.rs",
        ] {
            let bad = FollowUpProposalInput {
                title: "Bad".to_string(),
                description: String::new(),
                target_paths: vec![blocked.to_string()],
            };
            assert!(
                validate_follow_up_proposal(&worktree, &bad).is_err(),
                "expected `{blocked}` to be rejected"
            );
        }

        #[cfg(unix)]
        {
            let link = worktree.join("escape_link");
            std::os::unix::fs::symlink(&outside, &link).expect("symlink");
            let sym_bad = FollowUpProposalInput {
                title: "Symlink escape".to_string(),
                description: String::new(),
                target_paths: vec!["escape_link/secret.txt".to_string()],
            };
            assert!(validate_follow_up_proposal(&worktree, &sym_bad).is_err());
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
