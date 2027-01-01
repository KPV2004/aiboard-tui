//! Read-only, versioned Goal evidence for ADLC review.

pub mod approval;

use aiboard_core::goal::{Goal, GoalStatus, GoalVerification, GoalVerifyConfig};
use aiboard_db::Database;
use serde_json::{Value, json};

use crate::RsiError;

pub struct GoalReport {
    pub json: Value,
    pub summary: String,
}

pub fn goal_report(db: &Database, goal_id: &str) -> Result<GoalReport, RsiError> {
    let goal = db
        .get_goal(goal_id)?
        .ok_or_else(|| RsiError::GoalNotFound(goal_id.to_owned()))?;
    let criteria = db.list_goal_criteria(goal_id, goal.goal_revision)?;
    let verifications = db.list_goal_verifications(goal_id, goal.resume_epoch)?;

    // Spec edits can invalidate evidence while a report is being read.
    if db.get_goal(goal_id)?.is_none_or(|fresh| {
        fresh.state_version != goal.state_version
            || fresh.goal_revision != goal.goal_revision
            || fresh.resume_epoch != goal.resume_epoch
    }) {
        return Err(RsiError::GoalTransitionRejected(
            "Goal changed while gathering evidence. Run the report again.".into(),
        ));
    }

    let criterion_count = criteria.len();
    let required_count = criteria
        .iter()
        .filter(|criterion| criterion.required)
        .count();
    let criteria: Vec<_> = criteria
        .iter()
        .map(|criterion| {
            json!({
                "id": criterion.id,
                "position": criterion.position,
                "method": criterion.verify_method.as_str(),
                "required": criterion.required,
                "result": "unverified",
            })
        })
        .collect();

    let stale = verifications
        .iter()
        .filter(|result| result_state(&goal, result) == "stale")
        .count();
    let passed = verifications
        .iter()
        .filter(|result| result_state(&goal, result) == "passed")
        .count();
    let failed = verifications
        .iter()
        .filter(|result| result_state(&goal, result) == "failed")
        .count();
    let baseline = verifications
        .iter()
        .filter(|result| result_state(&goal, result) == "baseline")
        .count();
    let manual_pending = verifications
        .iter()
        .filter(|result| result_state(&goal, result) == "manual_pending")
        .count();
    let latest = verifications.last();
    let config = goal.verify_config();
    let verify_mode = match config {
        GoalVerifyConfig::NotConfigured => "not_configured",
        GoalVerifyConfig::Manual => "manual",
        GoalVerifyConfig::Command(_) => "command",
    };
    let heldout_configured = goal
        .heldout_verify_cmd
        .as_ref()
        .is_some_and(|command| !command.trim().is_empty());
    let latest_pinned = latest.is_some_and(|result| {
        result_state(&goal, result) != "stale"
            && result.iteration_index > 0
            && goal.verified_tree_hash.as_deref() == Some(result.tree_hash.as_str())
            && !result.tree_hash.is_empty()
            && result.heldout_passed != Some(false)
            && (!heldout_configured || result.heldout_passed == Some(true))
            && config.is_configured()
            && if config.is_manual() {
                result.manual_pending
                    || (goal.status == GoalStatus::VerifiedComplete && result.verify_passed)
            } else {
                result.verify_passed && !result.manual_pending
            }
    });

    let approval = match goal.status {
        GoalStatus::AwaitingFinalSignOff => "awaiting_human_sign_off",
        GoalStatus::PendingMerge => "pending_merge",
        GoalStatus::VerifiedComplete => "recorded_complete",
        _ => "unverified",
    };
    let next_action = match goal.status {
        GoalStatus::AwaitingFinalSignOff if !latest_pinned => "refresh_goal_verification",
        GoalStatus::AwaitingFinalSignOff => "review_for_human_sign_off",
        GoalStatus::PendingMerge if !latest_pinned => "refresh_goal_verification",
        GoalStatus::PendingMerge => "review_pending_merge",
        GoalStatus::Pending if !config.is_configured() => "configure_goal_verification",
        GoalStatus::Pending => "review_goal_spec_and_plan",
        GoalStatus::AwaitingClarification => "answer_goal_clarification",
        GoalStatus::PausedUser => "review_before_resuming",
        GoalStatus::PausedBudget => "review_goal_retry_budget",
        GoalStatus::PausedStuck | GoalStatus::Failed => "inspect_goal_failure",
        GoalStatus::Active => "check_current_iteration",
        GoalStatus::Cancelled => "review_cancellation",
        GoalStatus::VerifiedComplete => "review_feedback",
    };
    let spec = if !goal.objective.trim().is_empty() {
        "recorded"
    } else {
        "unverified"
    };
    let build = if goal.current_iteration > 0
        || goal.status == GoalStatus::Active
        || latest.is_some_and(|result| result.iteration_index > 0)
    {
        "activity_recorded"
    } else {
        "unverified"
    };
    let verify = if latest.is_some() {
        "goal_checks_recorded"
    } else {
        "unverified"
    };
    let latest = latest.map(|result| {
        json!({
            "id": result.id,
            "goal_revision": result.goal_revision,
            "resume_epoch": result.resume_epoch,
            "iteration": result.iteration_index,
            "status": result_state(&goal, result),
            "stale": result.stale || result.goal_revision != goal.goal_revision,
            "manual_pending": result.manual_pending,
            "command_or_manual_passed": result.verify_passed,
            "heldout_passed": result.heldout_passed,
            "agent_review": result.a2a_verdict.as_str(),
            "tests_run": result.tests_run,
            "tests_failed": result.tests_failed,
        })
    });
    let json = json!({
        "schema_version": 1,
        "goal": {
            "id": goal.id,
            "project_id": goal.project_id,
            "status": goal.status.as_str(),
            "goal_revision": goal.goal_revision,
            "state_version": goal.state_version,
            "resume_epoch": goal.resume_epoch,
            "verified_tree_hash": goal.verified_tree_hash,
            "scope": {
                "objective_recorded": !goal.objective.trim().is_empty(),
                "scope_recorded": !goal.scope.trim().is_empty(),
                "out_of_scope_recorded": !goal.out_of_scope.trim().is_empty(),
            },
        },
        "criteria": criteria,
        "retry": {
            "current_iteration": goal.current_iteration,
            "max_iterations": goal.budget.max_iterations,
            "consecutive_failures": goal.consecutive_failures,
            "max_consecutive_failures": goal.budget.max_consecutive_failures,
            "heldout_failures": goal.heldout_failures,
            "max_heldout_failures": goal.budget.max_heldout_failures,
        },
        "verification": {
            "mode": verify_mode,
            "heldout_configured": heldout_configured,
            "counts": {
                "total": verifications.len(),
                "baseline": baseline,
                "passed": passed,
                "failed": failed,
                "stale": stale,
                "manual_pending": manual_pending,
            },
            "latest": latest,
            "tiers": {
                "deterministic": "unverified",
                "visual_manual": "unverified",
                "security": "unverified",
            },
        },
        "approval": {
            "state": approval,
            "external_evidence_required":approval::enforced(),
            "recorded_evidence": latest_pinned,
            "live_workspace": "unverified",
            "pending_merge": goal.status == GoalStatus::PendingMerge,
        },
        "stages": [
            {"stage": "spec", "status": spec},
            {"stage": "plan", "status": "unverified"},
            {"stage": "build", "status": build},
            {"stage": "verify", "status": verify},
            {"stage": "review_approval", "status": approval},
            {"stage": "feedback", "status": "unverified"},
        ],
        "next_actions": [next_action],
    });
    let summary = format!(
        "Goal {} [{}] revision {} · state version {} · epoch {}\n\
         Criteria {criterion_count} ({required_count} required, results unverified)\n\
         Goal verification ({verify_mode}) · {passed} passed · {failed} failed · \
         {stale} stale · {manual_pending} awaiting manual review · {baseline} baseline\n\
         ADLC gate evidence unverified\n\
         Approval {} · next {}",
        goal.id,
        goal.status,
        goal.goal_revision,
        goal.state_version,
        goal.resume_epoch,
        approval.replace('_', " "),
        next_action.replace('_', " "),
    );
    Ok(GoalReport { json, summary })
}

fn result_state(goal: &Goal, result: &GoalVerification) -> &'static str {
    if result.stale || result.goal_revision != goal.goal_revision {
        "stale"
    } else if result.iteration_index == 0 {
        "baseline"
    } else if result.manual_pending {
        "manual_pending"
    } else if result.verify_passed && result.heldout_passed != Some(false) {
        "passed"
    } else {
        "failed"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_core::goal::{A2aVerdict, CriterionVerifyMethod, GoalCriterion};

    fn fixture(status: GoalStatus, verify_cmd: &str) -> (Database, Goal) {
        let db = Database::open_in_memory().expect("database");
        let mut goal = Goal::new(
            "project",
            "secret title",
            "secret objective",
            verify_cmd,
            "codex",
            "",
        );
        goal.scope = "secret scope".into();
        goal.status = status;
        goal.verified_tree_hash = Some("recorded-tree".into());
        db.insert_goal(&goal).expect("goal");
        (db, goal)
    }

    fn verification(goal: &Goal) -> GoalVerification {
        GoalVerification {
            id: 0,
            goal_id: goal.id.clone(),
            goal_revision: goal.goal_revision,
            resume_epoch: goal.resume_epoch,
            iteration_index: 1,
            verify_passed: true,
            manual_pending: false,
            heldout_passed: None,
            a2a_verdict: A2aVerdict::Skipped,
            tree_hash: "recorded-tree".into(),
            error_sig: "secret error".into(),
            summary: "secret log".into(),
            duration_ms: 1,
            stale: false,
            tests_run: Some(12),
            tests_failed: Some(0),
            created_at: goal.created_at,
        }
    }

    #[test]
    fn report_exposes_sanitized_current_epoch_and_keeps_criteria_unverified() {
        let (db, goal) = fixture(GoalStatus::AwaitingFinalSignOff, "secret command");
        db.insert_goal_verification(&verification(&goal))
            .expect("verification");
        let mut old = verification(&goal);
        old.resume_epoch += 1;
        db.insert_goal_verification(&old).expect("other epoch");
        let report = goal_report(&db, &goal.id).expect("report");
        assert_eq!(report.json["schema_version"], 1);
        assert_eq!(report.json["verification"]["counts"]["total"], 1);
        assert_eq!(report.json["verification"]["latest"]["tests_run"], 12);
        assert_eq!(report.json["approval"]["state"], "awaiting_human_sign_off");
        assert_eq!(
            report.json["verification"]["tiers"]["deterministic"],
            "unverified"
        );
        assert_eq!(report.json["stages"].as_array().expect("stages").len(), 6);
        assert!(!report.json.to_string().contains("secret"));
        assert!(!report.summary.contains("secret"));
    }

    #[test]
    fn criteria_metadata_does_not_claim_results_or_export_free_text() {
        let (db, goal) = fixture(GoalStatus::Pending, "cargo test");
        let criterion = GoalCriterion::new(
            &goal.id,
            goal.goal_revision,
            "secret title",
            CriterionVerifyMethod::Regression,
            true,
            "secret hint",
            1,
        );
        db.replace_goal_criteria(&goal.id, &[criterion], "review")
            .expect("criteria");
        let report = goal_report(&db, &goal.id).expect("report");
        assert_eq!(report.json["goal"]["goal_revision"], goal.goal_revision + 1);
        assert_eq!(report.json["criteria"][0]["method"], "regression");
        assert_eq!(report.json["criteria"][0]["required"], true);
        assert_eq!(report.json["criteria"][0]["result"], "unverified");
        assert!(!report.json.to_string().contains("secret"));
    }

    #[test]
    fn stale_latest_result_cannot_supply_sign_off_evidence() {
        let (db, goal) = fixture(GoalStatus::AwaitingFinalSignOff, "cargo test");
        let mut latest = verification(&goal);
        latest.stale = true;
        db.insert_goal_verification(&latest).expect("verification");

        let report = goal_report(&db, &goal.id).expect("report");
        assert_eq!(report.json["verification"]["counts"]["stale"], 1);
        assert_eq!(report.json["verification"]["counts"]["passed"], 0);
        assert_eq!(report.json["approval"]["recorded_evidence"], false);
        assert_eq!(report.json["next_actions"][0], "refresh_goal_verification");
    }

    #[test]
    fn manual_review_and_pending_merge_do_not_imply_completion() {
        let (db, goal) = fixture(GoalStatus::PendingMerge, "manual");
        let mut latest = verification(&goal);
        latest.verify_passed = false;
        latest.manual_pending = true;
        latest.tests_run = None;
        db.insert_goal_verification(&latest).expect("verification");

        let report = goal_report(&db, &goal.id).expect("report");
        assert_eq!(report.json["verification"]["counts"]["manual_pending"], 1);
        assert!(report.json["verification"]["latest"]["tests_run"].is_null());
        assert_eq!(report.json["approval"]["state"], "pending_merge");
        assert_eq!(report.json["next_actions"][0], "review_pending_merge");
    }
}
