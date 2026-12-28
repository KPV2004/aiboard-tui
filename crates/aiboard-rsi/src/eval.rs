use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use aiboard_core::guardrails::validate_proposal_target;
use aiboard_core::{EvalRun, EvalStatus, GoldenTask, RunStatus, new_id};
use aiboard_db::Database;
use aiboard_runner::{AgentCommandSpec, AgentRunner, RunRequest, SubprocessRunner};
use chrono::Utc;
use tempfile::TempDir;

use crate::RsiError;
use crate::harness::{HARNESS_REL_DIR, harness_dir, init_harness};

#[derive(Debug, Clone, Copy)]
struct SuiteMetrics {
    pass_rate: f64,
    avg_retries: f64,
    avg_duration_ms: f64,
    avg_cost: f64,
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String, RsiError> {
    let output = Command::new("git").args(args).current_dir(dir).output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RsiError::Git(format!(
            "git {} failed: {}",
            args.join(" "),
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

fn run_golden_suite(
    project_root: &Path,
    harness_worktree: &Path,
    tasks: &[GoldenTask],
) -> Result<SuiteMetrics, RsiError> {
    let mut passed = 0_usize;
    let mut total_retries = 0_usize;
    let mut total_duration_ms = 0_u128;
    let runner = SubprocessRunner;
    let timeout = Duration::from_secs(120);

    for task in tasks {
        let cmd = format!(
            "export AIBOARD_HARNESS_DIR='{}'; {}",
            harness_worktree.to_string_lossy().replace('\'', "'\\''"),
            task.verify_cmd
        );
        let req = RunRequest {
            task_id: task.id.clone(),
            agent: "golden-eval".to_string(),
            model: String::new(),
            role: "evaluator".to_string(),
            command: AgentCommandSpec {
                program: "sh".to_string(),
                args: vec!["-c".to_string(), cmd],
            },
            cwd: project_root.to_path_buf(),
            timeout,
            harness_version: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };
        let outcome = runner
            .execute(&req, &mut |_| {})
            .map_err(|err| RsiError::Git(format!("golden eval runner error: {err}")))?;
        total_duration_ms += u128::from(outcome.duration_ms);
        if outcome.status == RunStatus::Passed {
            passed += 1;
        } else {
            total_retries += 1;
        }
    }

    let n = tasks.len().max(1) as f64;
    Ok(SuiteMetrics {
        pass_rate: (passed as f64) / n,
        avg_retries: (total_retries as f64) / n,
        avg_duration_ms: (total_duration_ms as f64) / n,
        avg_cost: 0.0,
    })
}

/// Evaluates a candidate `[RSI]` proposal in two isolated git worktrees of `.aiboard/harness/`:
/// Version A (active baseline) vs Version B (candidate with proposal applied).
/// Enforces the No-Regression Metric Gate and persists the result to `eval_runs` & `rsi_proposals`.
pub fn run_shadow_eval(
    project_root: &Path,
    db: &mut Database,
    proposal_id: &str,
) -> Result<EvalRun, RsiError> {
    let proposal = db
        .get_proposal(proposal_id)?
        .ok_or_else(|| RsiError::ProposalNotFound(proposal_id.to_string()))?;

    validate_proposal_target(&proposal.target_path)?;

    let all_golden = db.list_golden_tasks()?;
    let matching: Vec<GoldenTask> = all_golden
        .into_iter()
        .filter(|g| g.failure_tag.is_none() || g.failure_tag == Some(proposal.failure_tag))
        .collect();
    if matching.is_empty() {
        return Err(RsiError::NoGoldenTasks);
    }

    let _ = init_harness(project_root, db)?;
    let repo_dir = harness_dir(project_root);

    let wt_root = TempDir::new()?;
    let wt_a = wt_root.path().join("version-a");
    let wt_b = wt_root.path().join("version-b");
    let wt_a_str = wt_a.to_string_lossy().to_string();
    let wt_b_str = wt_b.to_string_lossy().to_string();

    run_git(
        &repo_dir,
        &["worktree", "add", "--detach", &wt_a_str, "HEAD"],
    )?;
    if let Err(err) = run_git(
        &repo_dir,
        &["worktree", "add", "--detach", &wt_b_str, "HEAD"],
    ) {
        let _ = run_git(&repo_dir, &["worktree", "remove", "--force", &wt_a_str]);
        return Err(err);
    }

    // Apply candidate proposal inside Version B worktree (never touching the live workspace).
    let normalized = proposal.target_path.trim().trim_start_matches("./");
    let harness_prefix = format!("{HARNESS_REL_DIR}/");
    let eval_result: Result<(SuiteMetrics, SuiteMetrics), RsiError> = (|| {
        let dest = if let Some(rel) = normalized.strip_prefix(&harness_prefix) {
            wt_b.join(rel)
        } else {
            wt_b.join(normalized)
        };
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, &proposal.proposed_content)?;
        let metrics_a = run_golden_suite(project_root, &wt_a, &matching)?;
        let metrics_b = run_golden_suite(project_root, &wt_b, &matching)?;
        Ok((metrics_a, metrics_b))
    })();

    let _ = run_git(&repo_dir, &["worktree", "remove", "--force", &wt_a_str]);
    let _ = run_git(&repo_dir, &["worktree", "remove", "--force", &wt_b_str]);
    let _ = run_git(&repo_dir, &["worktree", "prune"]);

    let (a, b) = eval_result?;
    let no_regression = b.pass_rate >= a.pass_rate
        && b.avg_retries <= a.avg_retries
        && b.avg_cost <= a.avg_cost * 1.05;
    let verdict = if no_regression {
        EvalStatus::Passed
    } else {
        EvalStatus::Regressed
    };

    let eval_run = EvalRun {
        id: new_id("eval"),
        proposal_id: proposal.id.clone(),
        golden_count: matching.len(),
        pass_rate_a: a.pass_rate,
        pass_rate_b: b.pass_rate,
        avg_retries_a: a.avg_retries,
        avg_retries_b: b.avg_retries,
        avg_duration_ms_a: a.avg_duration_ms,
        avg_duration_ms_b: b.avg_duration_ms,
        avg_cost_a: a.avg_cost,
        avg_cost_b: b.avg_cost,
        verdict,
        created_at: Utc::now(),
    };

    db.insert_eval_run(&eval_run)?;
    db.update_proposal_eval_status(&proposal.id, verdict)?;
    Ok(eval_run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::harness::approve_and_promote;
    use aiboard_core::guardrails::GuardrailError;
    use aiboard_core::{FailureTag, ProposalCategory, ProposalStatus, RsiProposal};

    #[test]
    fn shadow_eval_passes_improving_candidate_and_blocks_regressed_candidate() {
        let tmp = TempDir::new().expect("tempdir");
        let mut db = Database::open_in_memory().expect("db");
        init_harness(tmp.path(), &mut db).expect("init harness");

        // Golden task expects the checklist to contain "adlc-gate context"
        let golden = GoldenTask::new(
            "Checklist mentions adlc-gate context",
            "grep -q 'adlc-gate context' \"$AIBOARD_HARNESS_DIR/skills/context-checklist.md\"",
            Some(FailureTag::MissingContext),
        );
        db.insert_golden_task(&golden).expect("insert golden");

        // Candidate 1: improves baseline (A fails 0%, B passes 100%)
        let good = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::SkillUpdate,
            title: "Add context lookup".to_string(),
            rationale: "fix".to_string(),
            target_path: ".aiboard/harness/skills/context-checklist.md".to_string(),
            failure_tag: FailureTag::MissingContext,
            recurrence_count: 2,
            evidence_event_ids: vec![1, 2],
            proposed_content: "# Context Checklist\n- Run adlc-gate context\n".to_string(),
            unified_diff: "+- Run adlc-gate context".to_string(),
            status: ProposalStatus::Pending,
            eval_status: EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: Utc::now(),
            decided_at: None,
        };
        db.insert_proposal(&good).expect("insert good");

        let eval_good = run_shadow_eval(tmp.path(), &mut db, &good.id).expect("eval good");
        assert_eq!(eval_good.verdict, EvalStatus::Passed);
        assert_eq!(eval_good.pass_rate_a, 0.0);
        assert_eq!(eval_good.pass_rate_b, 1.0);

        // Promote good proposal -> now baseline has "adlc-gate context"
        approve_and_promote(tmp.path(), &mut db, &good.id, "LGTM").expect("promote good");

        // Candidate 2: removes "adlc-gate context" -> A passes 100%, B fails 0% -> Regressed!
        let bad = RsiProposal {
            id: new_id("rsi"),
            proposed_content: "# Context Checklist\n- Nothing here\n".to_string(),
            ..good
        };
        db.insert_proposal(&bad).expect("insert bad");

        let eval_bad = run_shadow_eval(tmp.path(), &mut db, &bad.id).expect("eval bad");
        assert_eq!(eval_bad.verdict, EvalStatus::Regressed);
        assert_eq!(eval_bad.pass_rate_a, 1.0);
        assert_eq!(eval_bad.pass_rate_b, 0.0);

        // Metric gate must block promoting a regressed proposal
        let err = approve_and_promote(tmp.path(), &mut db, &bad.id, "force")
            .expect_err("regressed proposal must be blocked");
        assert!(matches!(
            err,
            RsiError::Guardrail(GuardrailError::EvalRegressed)
        ));
    }
}
