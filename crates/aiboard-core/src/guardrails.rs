use std::path::{Component, Path};

use chrono::{DateTime, Duration, Utc};
use thiserror::Error;

use crate::{EvalStatus, FailureTag, ProposalStatus, RsiProposal};

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GuardrailError {
    #[error("immutable eval/gate target cannot be modified by RSI: {0}")]
    ImmutableEvalTarget(String),
    #[error("unsafe target path rejected: {0}")]
    UnsafeTargetPath(String),
    #[error("mandatory human approval missing before promotion")]
    MissingHumanApproval,
    #[error("shadow replay eval regressed; promotion blocked by metric gate")]
    EvalRegressed,
    #[error("recurrence count {found} is below required threshold {required}")]
    InsufficientRecurrence { found: usize, required: usize },
    #[error("cooldown active for ({failure_tag}, {target_path})")]
    CooldownActive {
        failure_tag: String,
        target_path: String,
    },
    #[error("scope cap exceeded: max {max_per_run} proposals per retro run")]
    ScopeCapExceeded { max_per_run: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardrailPolicy {
    pub min_recurrence: usize,
    pub cooldown_hours: i64,
    pub max_proposals_per_retro: usize,
}

impl Default for GuardrailPolicy {
    fn default() -> Self {
        Self {
            min_recurrence: 2,
            cooldown_hours: 24,
            max_proposals_per_retro: 3,
        }
    }
}

/// Guardrail #1: Immutable Eval & Gate + Safe Target Allowlist.
/// Rejects any RSI proposal targeting test suites, CONSTRAINTS.md, gate configs,
/// `.git/`, unsafe traversal paths, or files outside `.aiboard/harness/` and `AGENTS.md`.
pub fn validate_proposal_target(target_path: &str) -> Result<(), GuardrailError> {
    let trimmed = target_path.trim();
    if trimmed.is_empty() {
        return Err(GuardrailError::UnsafeTargetPath(target_path.to_string()));
    }

    let normalized = trimmed.trim_start_matches("./");
    let lower = normalized.to_ascii_lowercase();

    if normalized.starts_with('/') {
        return Err(GuardrailError::UnsafeTargetPath(target_path.to_string()));
    }

    for component in Path::new(normalized).components() {
        if matches!(component, Component::ParentDir) {
            return Err(GuardrailError::UnsafeTargetPath(target_path.to_string()));
        }
    }

    let is_immutable = lower == "constraints.md"
        || lower.ends_with("/constraints.md")
        || lower.starts_with("tests/")
        || lower.contains("/tests/")
        || lower.ends_with("_test.rs")
        || lower.ends_with("_tests.rs")
        || lower.starts_with("benches/")
        || lower.contains("/benches/")
        || lower.starts_with(".adlc/")
        || lower.contains("gate_thresholds")
        || lower.contains("eval_suite");

    if is_immutable {
        return Err(GuardrailError::ImmutableEvalTarget(target_path.to_string()));
    }

    // Block .git internals anywhere in the path
    if lower == ".git" || lower.starts_with(".git/") || lower.contains("/.git/") {
        return Err(GuardrailError::UnsafeTargetPath(target_path.to_string()));
    }

    // Explicit allowlist: only `.aiboard/harness/...` or `AGENTS.md`
    let is_allowed = normalized == "AGENTS.md" || normalized.starts_with(".aiboard/harness/");
    if !is_allowed {
        return Err(GuardrailError::UnsafeTargetPath(target_path.to_string()));
    }

    Ok(())
}

/// Guardrail #2: Mandatory Human Approval + No-Regression Eval Gate before promotion.
pub fn validate_promotion(proposal: &RsiProposal) -> Result<(), GuardrailError> {
    validate_proposal_target(&proposal.target_path)?;
    if proposal.eval_status == EvalStatus::Regressed {
        return Err(GuardrailError::EvalRegressed);
    }
    if proposal.status != ProposalStatus::Approved || proposal.decided_at.is_none() {
        return Err(GuardrailError::MissingHumanApproval);
    }
    Ok(())
}

/// Guardrail #3: Cooldown & Recurrence Gate.
pub fn validate_emission(
    policy: GuardrailPolicy,
    failure_tag: FailureTag,
    target_path: &str,
    recurrence_count: usize,
    last_proposal_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    emitted_this_run: usize,
) -> Result<(), GuardrailError> {
    validate_proposal_target(target_path)?;

    if recurrence_count < policy.min_recurrence {
        return Err(GuardrailError::InsufficientRecurrence {
            found: recurrence_count,
            required: policy.min_recurrence,
        });
    }

    if emitted_this_run >= policy.max_proposals_per_retro {
        return Err(GuardrailError::ScopeCapExceeded {
            max_per_run: policy.max_proposals_per_retro,
        });
    }

    if let Some(last_at) = last_proposal_at
        && now - last_at < Duration::hours(policy.cooldown_hours)
    {
        return Err(GuardrailError::CooldownActive {
            failure_tag: failure_tag.as_str().to_string(),
            target_path: target_path.to_string(),
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProposalCategory;

    #[test]
    fn rejects_immutable_eval_and_gate_targets() {
        let blocked = [
            "CONSTRAINTS.md",
            "./CONSTRAINTS.md",
            "tests/integration.rs",
            "crates/aiboard-db/tests/db.rs",
            "crates/aiboard-core/src/foo_test.rs",
            ".adlc/state.json",
            ".aiboard/harness/gate_thresholds.toml",
            "../outside.md",
            "/etc/passwd",
        ];
        for path in blocked {
            assert!(
                validate_proposal_target(path).is_err(),
                "expected {path} to be rejected"
            );
        }
    }

    #[test]
    fn allows_harness_and_agents_targets_and_blocks_git_or_arbitrary_files() {
        let allowed = [
            ".aiboard/harness/prompts/implementer.md",
            ".aiboard/harness/skills/db-migration-checklist.md",
            ".aiboard/harness/routing.toml",
            ".aiboard/harness/wiki-drafts/stale-doc-lesson.md",
            "AGENTS.md",
        ];
        for path in allowed {
            assert!(
                validate_proposal_target(path).is_ok(),
                "expected {path} to be allowed"
            );
        }

        let blocked_extra = [
            ".aiboard/harness/.git/config",
            ".git/hooks/pre-commit",
            "crates/aiboard-core/src/lib.rs",
            "~/wiki/wiki/projects/ratatui.md",
        ];
        for path in blocked_extra {
            assert!(
                validate_proposal_target(path).is_err(),
                "expected {path} to be blocked"
            );
        }
    }

    #[test]
    fn promotion_requires_explicit_human_approval() {
        let mut proposal = RsiProposal {
            id: "rsi-1".to_string(),
            category: ProposalCategory::PromptTuning,
            title: "Tighten implementer prompt".to_string(),
            rationale: "Repeated missing_context".to_string(),
            target_path: ".aiboard/harness/prompts/implementer.md".to_string(),
            failure_tag: FailureTag::MissingContext,
            recurrence_count: 3,
            evidence_event_ids: vec![1, 2, 3],
            proposed_content: "Always inspect schema".to_string(),
            unified_diff: "+Always inspect schema".to_string(),
            status: ProposalStatus::Pending,
            eval_status: EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: Utc::now(),
            decided_at: None,
        };

        assert_eq!(
            validate_promotion(&proposal),
            Err(GuardrailError::MissingHumanApproval)
        );

        proposal.status = ProposalStatus::Approved;
        assert_eq!(
            validate_promotion(&proposal),
            Err(GuardrailError::MissingHumanApproval)
        );

        proposal.decided_at = Some(Utc::now());
        assert!(validate_promotion(&proposal).is_ok());

        proposal.eval_status = EvalStatus::Regressed;
        assert_eq!(
            validate_promotion(&proposal),
            Err(GuardrailError::EvalRegressed)
        );
    }

    #[test]
    fn emission_enforces_recurrence_cooldown_and_scope_cap() {
        let policy = GuardrailPolicy::default();
        let now = Utc::now();
        let target = ".aiboard/harness/prompts/implementer.md";

        assert!(matches!(
            validate_emission(policy, FailureTag::BadPrompt, target, 1, None, now, 0),
            Err(GuardrailError::InsufficientRecurrence {
                found: 1,
                required: 2
            })
        ));

        let recent = now - Duration::hours(2);
        assert!(matches!(
            validate_emission(
                policy,
                FailureTag::BadPrompt,
                target,
                2,
                Some(recent),
                now,
                0
            ),
            Err(GuardrailError::CooldownActive { .. })
        ));

        let expired = now - Duration::hours(25);
        assert!(
            validate_emission(
                policy,
                FailureTag::BadPrompt,
                target,
                2,
                Some(expired),
                now,
                0
            )
            .is_ok()
        );

        assert!(matches!(
            validate_emission(policy, FailureTag::BadPrompt, target, 3, None, now, 3),
            Err(GuardrailError::ScopeCapExceeded { max_per_run: 3 })
        ));
    }
}
