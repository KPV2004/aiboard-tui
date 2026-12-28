use aiboard_core::{HarnessVersion, QuarantinePolicy, RunStatus};
use aiboard_db::Database;

use crate::RsiError;

fn is_failure(status: RunStatus) -> bool {
    matches!(status, RunStatus::Failed | RunStatus::Timeout)
}

/// Checks post-promotion run health for the active harness version.
/// If failures exceed `policy` thresholds (`>= 2` consecutive failures OR `>= 50%` failure rate
/// over `>= 3` runs), marks `harness_versions.quarantined = 1` and returns the quarantined version.
/// Baseline versions (`proposal_id.is_none()`) are never auto-quarantined.
pub fn evaluate_quarantine(
    db: &Database,
    policy: QuarantinePolicy,
) -> Result<Option<HarnessVersion>, RsiError> {
    let Some(mut active) = db.active_harness_version()? else {
        return Ok(None);
    };
    if active.proposal_id.is_none() {
        return Ok(None);
    }

    let runs = db.list_runs_for_harness_version(&active.version_tag)?;
    if runs.is_empty() {
        return Ok(None);
    }

    let consecutive_failures = runs.iter().take_while(|r| is_failure(r.status)).count();
    let total_failures = runs.iter().filter(|r| is_failure(r.status)).count();
    let failure_rate = (total_failures as f64) / (runs.len() as f64);

    let should_quarantine = consecutive_failures >= policy.max_consecutive_failures
        || (runs.len() >= policy.min_runs_for_rate && failure_rate >= policy.max_failure_rate);

    if should_quarantine {
        if !active.quarantined {
            db.set_harness_quarantined(active.id, true)?;
            active.quarantined = true;
        }
        return Ok(Some(active));
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::{approve_and_promote, init_harness, rollback_harness};
    use aiboard_core::{
        EvalStatus, FailureTag, ProposalCategory, ProposalStatus, RsiProposal, RunRecord, Task,
        new_id,
    };
    use chrono::Utc;
    use tempfile::TempDir;

    #[test]
    fn auto_quarantine_triggers_on_consecutive_failures_and_clears_on_rollback() {
        let tmp = TempDir::new().expect("tempdir");
        let mut db = Database::open_in_memory().expect("db");
        init_harness(tmp.path(), &mut db).expect("init v1");

        let prop = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::PromptTuning,
            title: "Aggressive prompt".to_string(),
            rationale: "test".to_string(),
            target_path: ".aiboard/harness/prompts/implementer.md".to_string(),
            failure_tag: FailureTag::BadPrompt,
            recurrence_count: 2,
            evidence_event_ids: vec![1, 2],
            proposed_content: "New prompt v2\n".to_string(),
            unified_diff: "+New prompt v2".to_string(),
            status: ProposalStatus::Pending,
            eval_status: EvalStatus::Passed,
            decision_note: String::new(),
            created_at: Utc::now(),
            decided_at: None,
        };
        db.insert_proposal(&prop).expect("insert prop");
        let v2 = approve_and_promote(tmp.path(), &mut db, &prop.id, "ok")
            .expect("promote")
            .expect("v2");

        let task = Task::new("Build feature", "", "claude", "implementer");
        db.insert_task(&task).expect("insert task");

        // 1 failure: below threshold (2)
        let now = Utc::now();
        db.insert_run(&RunRecord {
            id: new_id("run"),
            task_id: task.id.clone(),
            agent: "claude".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            attempt: 1,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: Some(1),
            duration_ms: 200,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: Some(v2.version_tag.clone()),
            log_excerpt: "err1".to_string(),
            started_at: now,
            finished_at: Some(now),
        })
        .expect("run 1");
        assert!(
            evaluate_quarantine(&db, QuarantinePolicy::default())
                .expect("eval 1")
                .is_none()
        );

        // 2nd consecutive failure: triggers Auto-Quarantine!
        db.insert_run(&RunRecord {
            id: new_id("run"),
            task_id: task.id,
            agent: "claude".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            attempt: 2,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: Some(1),
            duration_ms: 200,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: Some(v2.version_tag),
            log_excerpt: "err2".to_string(),
            started_at: now,
            finished_at: Some(now),
        })
        .expect("run 2");
        let quarantined = evaluate_quarantine(&db, QuarantinePolicy::default())
            .expect("eval 2")
            .expect("must quarantine");
        assert!(quarantined.quarantined);
        assert_eq!(quarantined.version_tag, "v2");

        // One-key rollback restores v1 (which is NOT quarantined)
        let restored = rollback_harness(tmp.path(), &mut db).expect("rollback");
        assert_eq!(restored.version_tag, "v1");
        assert!(!restored.quarantined);
    }

    #[test]
    fn baseline_never_quarantines_and_failure_rate_branch_triggers() {
        let tmp = TempDir::new().expect("tempdir");
        let mut db = Database::open_in_memory().expect("db");
        let v1 = init_harness(tmp.path(), &mut db).expect("init v1");

        let task = Task::new("Task", "", "claude", "implementer");
        db.insert_task(&task).expect("insert task");
        let now = Utc::now();

        // Even 3 consecutive failures on baseline v1 must NEVER quarantine v1
        for attempt in 1..=3 {
            db.insert_run(&RunRecord {
                id: new_id("run"),
                task_id: task.id.clone(),
                agent: "claude".to_string(),
                model: String::new(),
                role: "implementer".to_string(),
                attempt,
                status: RunStatus::Failed,
                first_pass: false,
                exit_code: Some(1),
                duration_ms: 100,
                tokens_in: 0,
                tokens_out: 0,
                cost_usd: 0.0,
                harness_version: Some(v1.version_tag.clone()),
                log_excerpt: "err".to_string(),
                started_at: now,
                finished_at: Some(now),
            })
            .expect("insert baseline failure");
        }
        assert!(
            evaluate_quarantine(&db, QuarantinePolicy::default())
                .expect("baseline eval")
                .is_none()
        );

        // Promote v2 and record non-consecutive fail -> pass -> fail (2/3 = 66.7% >= 50%)
        let prop = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::PromptTuning,
            title: "Prompt v2".to_string(),
            rationale: "test".to_string(),
            target_path: ".aiboard/harness/prompts/implementer.md".to_string(),
            failure_tag: FailureTag::BadPrompt,
            recurrence_count: 2,
            evidence_event_ids: vec![1, 2],
            proposed_content: "Prompt v2\n".to_string(),
            unified_diff: "+Prompt v2".to_string(),
            status: ProposalStatus::Pending,
            eval_status: EvalStatus::Passed,
            decision_note: String::new(),
            created_at: now,
            decided_at: None,
        };
        db.insert_proposal(&prop).expect("insert prop");
        let v2 = approve_and_promote(tmp.path(), &mut db, &prop.id, "ok")
            .expect("promote")
            .expect("v2");

        for (idx, status) in [RunStatus::Failed, RunStatus::Passed, RunStatus::Failed]
            .into_iter()
            .enumerate()
        {
            db.insert_run(&RunRecord {
                id: new_id("run"),
                task_id: task.id.clone(),
                agent: "claude".to_string(),
                model: String::new(),
                role: "implementer".to_string(),
                attempt: u32::try_from(idx + 1).expect("attempt"),
                status,
                first_pass: status == RunStatus::Passed,
                exit_code: Some(if status == RunStatus::Passed { 0 } else { 1 }),
                duration_ms: 100,
                tokens_in: 0,
                tokens_out: 0,
                cost_usd: 0.0,
                harness_version: Some(v2.version_tag.clone()),
                log_excerpt: String::new(),
                started_at: now,
                finished_at: Some(now),
            })
            .expect("insert v2 run");
        }

        let quarantined = evaluate_quarantine(&db, QuarantinePolicy::default())
            .expect("rate eval")
            .expect("must quarantine on >= 50% failure rate over 3 runs");
        assert!(quarantined.quarantined);
    }
}
