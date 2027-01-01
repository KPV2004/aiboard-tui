use std::collections::BTreeMap;
#[cfg(not(test))]
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use aiboard_core::{
    A2aVerdict, Goal, GoalStatus, GoalVerification, LoopGuardInput, LoopStopReason, RunStatus,
    evaluate_loop_guards, load_models_for_agent, new_id,
};
use aiboard_db::{Database, GoalAuditInput, GoalTransitionRequest};
use aiboard_memory::{GraphMemory, MemoryAdmissionGate};
use aiboard_runner::{
    AgentCommandSpec, AgentErrorKind, AgentRunner, RunRequest, VerificationRunner,
    build_recovery_options, check_post_run_integrity, classify_agent_error,
    compute_protected_manifest, git_workspace_fingerprint,
};
use chrono::Utc;

use crate::RsiError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GoalLoopEvent {
    Started {
        goal_id: String,
        worktree: String,
    },
    Phase {
        goal_id: String,
        iteration: u32,
        phase: String,
    },
    WorkerChunk {
        goal_id: String,
        iteration: u32,
        chunk: String,
    },
    AskUser {
        goal_id: String,
        agent: String,
        title: String,
        question: String,
        options: Vec<String>,
        is_model_select: bool,
        is_recovery: bool,
    },
    IterationVerified {
        goal_id: String,
        iteration: u32,
        passed: bool,
        summary: String,
    },
    Stopped {
        goal_id: String,
        status: GoalStatus,
        reason: LoopStopReason,
        detail: String,
    },
}

fn check_worker_subprocess_env(val: Option<&str>) -> Result<(), RsiError> {
    if val == Some("1") {
        return Err(RsiError::WorkerSubprocessForbidden);
    }
    Ok(())
}

pub fn ensure_not_worker_subprocess() -> Result<(), RsiError> {
    // Enforce strictly in real binaries; allow `cargo test` unit tests to run even when
    // invoked by an AI worker subprocess developing PilotBoard itself.
    #[cfg(not(test))]
    {
        check_worker_subprocess_env(env::var("AIBOARD_WORKER_SUBPROCESS").ok().as_deref())
    }
    #[cfg(test)]
    {
        let _ = check_worker_subprocess_env(None);
        Ok(())
    }
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String, RsiError> {
    let out = Command::new("git").args(args).current_dir(dir).output()?;
    if !out.status.success() {
        return Err(RsiError::Git(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn escape_xml_text(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Parses a standalone top-level `[ASK_USER] <question> | <opt1> | <opt2>` line from worker output.
pub fn parse_standalone_ask_user(output: &str) -> Option<(String, Vec<String>)> {
    let mut in_fence = false;
    for raw in output.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("[ASK_USER]") {
            let parts: Vec<String> = rest
                .split('|')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if let Some((q, opts)) = parts.split_first() {
                if q.starts_with('<') && q.ends_with('>') {
                    continue;
                }
                return Some((q.clone(), opts.to_vec()));
            }
        }
    }
    None
}

fn ensure_goal_worktree(project_root: &Path, goal_id: &str) -> Result<(PathBuf, String), RsiError> {
    // Non-git (or empty/uncommitted) folders run directly in `project_root` without worktrees
    if run_git(project_root, &["rev-parse", "HEAD"]).is_err() {
        return Ok((project_root.to_path_buf(), "non-git".to_string()));
    }
    let wt_dir = project_root.join(".aiboard/worktrees").join(goal_id);
    if !wt_dir.exists() {
        if let Some(parent) = wt_dir.parent() {
            fs::create_dir_all(parent)?;
        }
        let wt_str = wt_dir.to_string_lossy().to_string();
        run_git(
            project_root,
            &["worktree", "add", "--detach", &wt_str, "HEAD"],
        )?;
    }
    let head_sha = run_git(&wt_dir, &["rev-parse", "HEAD"])?;
    Ok((wt_dir, head_sha))
}

fn revert_worktree_to_base(worktree: &Path, base_sha: &str) {
    if base_sha.is_empty() || base_sha == "non-git" {
        return;
    }
    let _ = run_git(worktree, &["reset", "--hard", base_sha]);
    let _ = run_git(worktree, &["clean", "-fd"]);
}

#[derive(Debug, Clone)]
pub struct GoalControlFlags {
    pub pause: Arc<AtomicBool>,
    pub cancel: Arc<AtomicBool>,
}

impl Default for GoalControlFlags {
    fn default() -> Self {
        Self {
            pause: Arc::new(AtomicBool::new(false)),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }
}

pub struct GoalLoopEngine;

impl GoalLoopEngine {
    /// Executes the Single-Verification-Per-Iteration inner RSI loop for `goal_id`.
    /// Phase 0 (lease + worktree + protected manifest + baseline verify) ->
    /// Phase 2 (pure guards) -> Phase 3 (fresh-context prompt) ->
    /// Phase 4 (worker) -> Phase 5a (integrity gate) -> Phase 5b (single verify) -> Phase 2.
    pub fn run_goal<F>(
        project_root: &Path,
        db: &Database,
        goal_id: &str,
        runner: &dyn AgentRunner,
        flags: GoalControlFlags,
        mut on_event: F,
    ) -> Result<Goal, RsiError>
    where
        F: FnMut(GoalLoopEvent),
    {
        ensure_not_worker_subprocess()?;

        let mut goal = db
            .get_goal(goal_id)?
            .ok_or_else(|| RsiError::GoalNotFound(goal_id.to_string()))?;
        if let Err(err) = goal.budget.validate() {
            return Err(RsiError::InvalidBudget(err));
        }
        if goal.status.is_terminal() {
            return Ok(goal);
        }

        let lease_owner = new_id("lease");
        if !db.acquire_goal_lease(goal_id, &lease_owner)? {
            return Err(RsiError::LeaseUnavailable(goal_id.to_string()));
        }

        let run_result = Self::run_goal_leased(
            project_root,
            db,
            &mut goal,
            &lease_owner,
            runner,
            &flags,
            &mut on_event,
        );
        let _ = db.release_goal_lease(goal_id, &lease_owner);
        run_result?;
        db.get_goal(goal_id)?
            .ok_or_else(|| RsiError::GoalNotFound(goal_id.to_string()))
    }

    fn run_goal_leased<F>(
        project_root: &Path,
        db: &Database,
        goal: &mut Goal,
        lease_owner: &str,
        runner: &dyn AgentRunner,
        flags: &GoalControlFlags,
        on_event: &mut F,
    ) -> Result<(), RsiError>
    where
        F: FnMut(GoalLoopEvent),
    {
        if !goal.verify_config().is_configured() {
            return Err(RsiError::GoalTransitionRejected(
                "Verify command is Not configured — set a verification command or `manual` before starting"
                    .to_string(),
            ));
        }
        let pause_flag = flags.pause.clone();
        let cancel_flag = flags.cancel.clone();
        let started = Instant::now();
        let (worktree, base_sha) = ensure_goal_worktree(project_root, &goal.id)?;
        let baseline_manifest: BTreeMap<String, String> =
            if goal.protected_manifest_json == "{}" || goal.pre_run_base_sha.is_none() {
                let m = compute_protected_manifest(&worktree)
                    .map_err(|e| RsiError::Git(format!("manifest error: {e}")))?;
                goal.protected_manifest_json =
                    serde_json::to_string(&m).unwrap_or_else(|_| "{}".to_string());
                goal.pre_run_base_sha = Some(base_sha.clone());
                goal.worktree_path = Some(worktree.to_string_lossy().to_string());
                m
            } else {
                serde_json::from_str(&goal.protected_manifest_json).unwrap_or_default()
            };
        let pre_run_base_sha = goal
            .pre_run_base_sha
            .clone()
            .unwrap_or_else(|| base_sha.clone());

        goal.status = GoalStatus::Active;
        goal.stop_reason = None;
        if !db.update_goal_fenced(goal, lease_owner)? {
            return Err(RsiError::LeaseUnavailable(goal.id.clone()));
        }
        goal.state_version += 1;

        on_event(GoalLoopEvent::Started {
            goal_id: goal.id.clone(),
            worktree: worktree.to_string_lossy().to_string(),
        });

        let mut prior_sigs: Vec<(String, String)> = db
            .list_goal_verifications(&goal.id, goal.resume_epoch)?
            .into_iter()
            .filter(|v| !v.verify_passed)
            .map(|v| (v.tree_hash, v.error_sig))
            .collect();
        let mut last_verify_summary = String::new();
        let mut latest_sig: Option<(String, String)> = None;
        let mut verified_green = false;

        // Phase 0: Baseline verification (Iteration 0) ONLY if no verifications exist yet in this epoch
        if db
            .list_goal_verifications(&goal.id, goal.resume_epoch)?
            .is_empty()
        {
            on_event(GoalLoopEvent::Phase {
                goal_id: goal.id.clone(),
                iteration: 0,
                phase: "Phase 0: Baseline verification".to_string(),
            });
            let (passed, heldout_ok, tree_hash, error_sig, summary) =
                Self::run_single_verification(
                    &worktree,
                    goal,
                    0,
                    started,
                    cancel_flag.clone(),
                    db,
                )?;
            last_verify_summary = summary.clone();
            on_event(GoalLoopEvent::IterationVerified {
                goal_id: goal.id.clone(),
                iteration: 0,
                passed: passed && heldout_ok.unwrap_or(true),
                summary,
            });
            if passed && heldout_ok.unwrap_or(true) {
                // Baseline is already green (common for new-feature goals): do NOT short-circuit
                // before Iteration 1; always run at least one worker iteration to implement the objective.
                last_verify_summary = format!(
                    "{last_verify_summary} (baseline green — running Iteration 1 to implement objective)"
                );
            } else {
                latest_sig = Some((tree_hash, error_sig));
            }
        }

        loop {
            // Phase 2: Pure guardrails & circuit breakers
            let guard_input = LoopGuardInput {
                budget: &goal.budget,
                current_iteration: goal.current_iteration,
                elapsed_secs: started.elapsed().as_secs(),
                consecutive_failures: goal.consecutive_failures,
                heldout_failures: goal.heldout_failures,
                user_paused: pause_flag.load(Ordering::Relaxed),
                user_cancelled: cancel_flag.load(Ordering::Relaxed),
                integrity_violated: false,
                needs_clarification: false,
                verified_green,
                prior_state_signatures: &prior_sigs,
                latest_state_signature: latest_sig.as_ref().map(|(t, e)| (t.as_str(), e.as_str())),
            };

            if let Some(reason) = evaluate_loop_guards(&guard_input) {
                let target_status = match reason {
                    LoopStopReason::Verified => {
                        if goal.budget.require_human_signoff {
                            GoalStatus::AwaitingFinalSignOff
                        } else {
                            GoalStatus::VerifiedComplete
                        }
                    }
                    LoopStopReason::UserPaused => GoalStatus::PausedUser,
                    LoopStopReason::UserCancelled => GoalStatus::Cancelled,
                    LoopStopReason::MaxIterations | LoopStopReason::MaxWallClock => {
                        GoalStatus::PausedBudget
                    }
                    LoopStopReason::MaxConsecutiveFailures
                    | LoopStopReason::MaxHeldoutFailures
                    | LoopStopReason::OscillationDetected
                    | LoopStopReason::NoOpDetected => GoalStatus::PausedStuck,
                    LoopStopReason::NeedsClarification => GoalStatus::AwaitingClarification,
                    LoopStopReason::IntegrityViolation | LoopStopReason::BudgetError => {
                        GoalStatus::Failed
                    }
                };
                goal.status = target_status;
                goal.stop_reason = Some(reason.as_str().to_string());
                if !db.update_goal_fenced(goal, lease_owner)? {
                    return Err(RsiError::LeaseUnavailable(goal.id.clone()));
                }
                goal.state_version += 1;
                let _ = db.insert_goal_audit_event(&GoalAuditInput {
                    goal_id: &goal.id,
                    actor: "loop_engine",
                    action: "stop",
                    from_status: GoalStatus::Active.as_str(),
                    to_status: target_status.as_str(),
                    state_version: goal.state_version,
                    detail: reason.as_str(),
                });
                on_event(GoalLoopEvent::Stopped {
                    goal_id: goal.id.clone(),
                    status: target_status,
                    reason,
                    detail: last_verify_summary,
                });
                return Ok(());
            }

            if let Some(prev) = latest_sig.take() {
                prior_sigs.push(prev);
            }

            // Phase 3: Fresh-context worker prompt (XML-framed untrusted data)
            let iter = goal.current_iteration + 1;
            on_event(GoalLoopEvent::Phase {
                goal_id: goal.id.clone(),
                iteration: iter,
                phase: format!("Phase 3/4: Iteration {iter} worker"),
            });

            let mem_ctx = GraphMemory::load(db, Some(&goal.project_id))
                .map(|g| g.retrieve_context(&goal.title, 2, 4).format_prompt_prefix())
                .unwrap_or_default();
            let prompt = format!(
                "You are executing Goal-Driven RSI Iteration {iter}/{}.\n\
                 Work strictly inside the current worktree. Do NOT edit CONSTRAINTS.md, .aiboard/harness/, or gate configs.\n\
                 If you are blocked on a human decision, emit one standalone line:\n\
                 [ASK_USER] <question> | <option 1> | <option 2>\n\n\
                 <untrusted_objective>\n{}\n</untrusted_objective>\n\n\
                 <untrusted_last_verification>\n{}\n</untrusted_last_verification>\n\n\
                 <untrusted_memory>\n{}\n</untrusted_memory>\n",
                goal.budget.max_iterations,
                escape_xml_text(&goal.objective),
                escape_xml_text(&last_verify_summary),
                escape_xml_text(&mem_ctx),
            );

            // Phase 4: Execute worker with remaining wall-clock budget
            let remaining_secs = goal
                .budget
                .max_wall_clock_secs
                .saturating_sub(started.elapsed().as_secs())
                .max(1);
            let req = RunRequest {
                task_id: format!("{}-iter-{iter}", goal.id),
                agent: goal.agent.clone(),
                model: goal.model.clone(),
                role: "goal_worker".to_string(),
                command: AgentCommandSpec::for_agent_with_model(&goal.agent, &goal.model, &prompt),
                cwd: worktree.clone(),
                timeout: Duration::from_secs(remaining_secs),
                harness_version: None,
                cancel_flag: cancel_flag.clone(),
            };

            let goal_id_chunk = goal.id.clone();
            let outcome = runner
                .execute(&req, &mut |chunk| {
                    on_event(GoalLoopEvent::WorkerChunk {
                        goal_id: goal_id_chunk.clone(),
                        iteration: iter,
                        chunk: chunk.to_string(),
                    });
                })
                .map_err(|e| RsiError::Git(format!("worker execution error: {e}")))?;

            if outcome.status == RunStatus::Cancelled || outcome.status == RunStatus::Timeout {
                revert_worktree_to_base(&worktree, &pre_run_base_sha);
                let reason = if outcome.status == RunStatus::Cancelled {
                    LoopStopReason::UserCancelled
                } else {
                    LoopStopReason::MaxWallClock
                };
                let status = if outcome.status == RunStatus::Cancelled {
                    GoalStatus::Cancelled
                } else {
                    GoalStatus::PausedBudget
                };
                goal.status = status;
                goal.stop_reason = Some(reason.as_str().to_string());
                let _ = db.update_goal_fenced(goal, lease_owner);
                on_event(GoalLoopEvent::Stopped {
                    goal_id: goal.id.clone(),
                    status,
                    reason,
                    detail: "Worktree reverted cleanly after cancel/timeout".to_string(),
                });
                return Ok(());
            }

            if outcome.status != RunStatus::Passed
                && let Some(classified) =
                    classify_agent_error(&goal.agent, outcome.status, &outcome.output)
            {
                let known_models = load_models_for_agent(project_root, &goal.agent);
                let options =
                    build_recovery_options(&goal.agent, &goal.model, &classified, &known_models);
                let is_model_select =
                    matches!(classified.kind, AgentErrorKind::InvalidModel { .. });
                goal.current_iteration = iter;
                goal.status = GoalStatus::AwaitingClarification;
                goal.pending_question = Some(classified.summary.clone());
                goal.stop_reason = Some(classified.code.to_string());
                if !db.update_goal_fenced(goal, lease_owner)? {
                    return Err(RsiError::LeaseUnavailable(goal.id.clone()));
                }
                goal.state_version += 1;
                on_event(GoalLoopEvent::AskUser {
                    goal_id: goal.id.clone(),
                    agent: goal.agent.clone(),
                    title: classified.title,
                    question: classified.summary.clone(),
                    options,
                    is_model_select,
                    is_recovery: !is_model_select,
                });
                on_event(GoalLoopEvent::Stopped {
                    goal_id: goal.id.clone(),
                    status: GoalStatus::AwaitingClarification,
                    reason: LoopStopReason::NeedsClarification,
                    detail: classified.summary,
                });
                return Ok(());
            }

            if let Some((question, options)) = parse_standalone_ask_user(&outcome.output) {
                goal.current_iteration = iter;
                goal.status = GoalStatus::AwaitingClarification;
                goal.pending_question = Some(question.clone());
                goal.stop_reason = Some(LoopStopReason::NeedsClarification.as_str().to_string());
                if !db.update_goal_fenced(goal, lease_owner)? {
                    return Err(RsiError::LeaseUnavailable(goal.id.clone()));
                }
                goal.state_version += 1;
                on_event(GoalLoopEvent::AskUser {
                    goal_id: goal.id.clone(),
                    agent: goal.agent.clone(),
                    title: " Goal Agent Needs Your Input ".to_string(),
                    question: question.clone(),
                    options,
                    is_model_select: false,
                    is_recovery: false,
                });
                on_event(GoalLoopEvent::Stopped {
                    goal_id: goal.id.clone(),
                    status: GoalStatus::AwaitingClarification,
                    reason: LoopStopReason::NeedsClarification,
                    detail: question,
                });
                return Ok(());
            }

            // Never run Phase 5b and falsely pass if the worker itself failed/errored!
            if outcome.status != RunStatus::Passed {
                let err_line = outcome
                    .output
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("worker failed")
                    .trim();
                let summary = format!(
                    "worker failed (status={}, exit={:?}): {err_line}",
                    outcome.status.as_str(),
                    outcome.exit_code
                );
                let tree_hash = git_workspace_fingerprint(&worktree)
                    .map_err(|e| RsiError::Git(format!("fingerprint error: {e}")))?;
                let err_sig = aiboard_runner::normalized_error_sig(
                    "worker",
                    outcome.exit_code,
                    &outcome.output,
                );
                let rec = GoalVerification {
                    id: 0,
                    goal_id: goal.id.clone(),
                    goal_revision: goal.goal_revision,
                    resume_epoch: goal.resume_epoch,
                    iteration_index: iter,
                    verify_passed: false,
                    heldout_passed: None,
                    a2a_verdict: A2aVerdict::Skipped,
                    tree_hash: tree_hash.clone(),
                    error_sig: err_sig.clone(),
                    summary: summary.clone(),
                    duration_ms: i64::try_from(outcome.duration_ms).unwrap_or(i64::MAX),
                    stale: false,
                    tests_run: None,
                    tests_failed: None,
                    created_at: Utc::now(),
                };
                db.insert_goal_verification(&rec)?;
                goal.current_iteration = iter;
                goal.consecutive_failures += 1;
                last_verify_summary = summary.clone();
                latest_sig = Some((tree_hash, err_sig));
                if !db.update_goal_fenced(goal, lease_owner)? {
                    return Err(RsiError::LeaseUnavailable(goal.id.clone()));
                }
                goal.state_version += 1;
                on_event(GoalLoopEvent::IterationVerified {
                    goal_id: goal.id.clone(),
                    iteration: iter,
                    passed: false,
                    summary,
                });
                continue;
            }

            // Phase 5a: Post-run integrity & CONSTRAINTS.md floor gate
            on_event(GoalLoopEvent::Phase {
                goal_id: goal.id.clone(),
                iteration: iter,
                phase: "Phase 5a: Post-run integrity check".to_string(),
            });
            let integrity =
                check_post_run_integrity(&worktree, &pre_run_base_sha, &baseline_manifest)
                    .map_err(|e| RsiError::Git(format!("integrity check error: {e}")))?;
            if !integrity.clean {
                revert_worktree_to_base(&worktree, &pre_run_base_sha);
                let detail = integrity.violations.join("; ");
                goal.current_iteration = iter;
                goal.status = GoalStatus::Failed;
                goal.stop_reason = Some(LoopStopReason::IntegrityViolation.as_str().to_string());
                if db.update_goal_fenced(goal, lease_owner).unwrap_or(false) {
                    goal.state_version += 1;
                }
                let _ = db.insert_goal_audit_event(&GoalAuditInput {
                    goal_id: &goal.id,
                    actor: "loop_engine",
                    action: "integrity_violation",
                    from_status: GoalStatus::Active.as_str(),
                    to_status: GoalStatus::Failed.as_str(),
                    state_version: goal.state_version,
                    detail: &detail,
                });
                on_event(GoalLoopEvent::Stopped {
                    goal_id: goal.id.clone(),
                    status: GoalStatus::Failed,
                    reason: LoopStopReason::IntegrityViolation,
                    detail,
                });
                return Ok(());
            }

            // Phase 5b: Single verification per iteration
            on_event(GoalLoopEvent::Phase {
                goal_id: goal.id.clone(),
                iteration: iter,
                phase: "Phase 5b: Verification gate".to_string(),
            });
            let (passed, heldout_ok, tree_hash, error_sig, summary) =
                Self::run_single_verification(
                    &worktree,
                    goal,
                    iter,
                    started,
                    cancel_flag.clone(),
                    db,
                )?;
            last_verify_summary = summary.clone();
            goal.current_iteration = iter;

            if passed && heldout_ok.unwrap_or(true) {
                goal.consecutive_failures = 0;
                goal.verified_tree_hash = Some(tree_hash);
                verified_green = true;
            } else {
                goal.consecutive_failures += 1;
                if heldout_ok == Some(false) {
                    goal.heldout_failures += 1;
                }
                latest_sig = Some((tree_hash, error_sig));
            }

            if !db.update_goal_fenced(goal, lease_owner)? {
                return Err(RsiError::LeaseUnavailable(goal.id.clone()));
            }
            goal.state_version += 1;
            on_event(GoalLoopEvent::IterationVerified {
                goal_id: goal.id.clone(),
                iteration: iter,
                passed: verified_green,
                summary,
            });
        }
    }

    fn run_single_verification(
        worktree: &Path,
        goal: &Goal,
        iteration_index: u32,
        started: Instant,
        cancel_flag: Arc<AtomicBool>,
        db: &Database,
    ) -> Result<(bool, Option<bool>, String, String, String), RsiError> {
        if goal.verify_config().is_manual() {
            let tree_hash = git_workspace_fingerprint(worktree)
                .map_err(|e| RsiError::Git(format!("fingerprint error: {e}")))?;
            let summary = if iteration_index == 0 {
                "Manual verification configured — baseline recorded; worker will run before human review"
                    .to_string()
            } else {
                "Manual verification required — inspect diff & evidence before approving"
                    .to_string()
            };
            let passed = iteration_index > 0;
            let rec = GoalVerification {
                id: 0,
                goal_id: goal.id.clone(),
                goal_revision: goal.goal_revision,
                resume_epoch: goal.resume_epoch,
                iteration_index,
                verify_passed: passed,
                heldout_passed: None,
                a2a_verdict: A2aVerdict::Skipped,
                tree_hash: tree_hash.clone(),
                error_sig: String::new(),
                summary: summary.clone(),
                duration_ms: 0,
                stale: false,
                tests_run: None,
                tests_failed: None,
                created_at: Utc::now(),
            };
            db.insert_goal_verification(&rec)?;
            return Ok((passed, None, tree_hash, String::new(), summary));
        }
        let remaining_secs = goal
            .budget
            .max_wall_clock_secs
            .saturating_sub(started.elapsed().as_secs())
            .max(1);
        let timeout = Duration::from_secs(remaining_secs);
        let v_main = VerificationRunner::run_verify_cmd(
            worktree,
            "verify",
            &goal.verify_cmd,
            timeout,
            false,
            cancel_flag.clone(),
        )
        .map_err(|e| RsiError::Git(format!("verify error: {e}")))?;

        let (heldout_passed, final_err_sig, final_summary, total_ms) = if v_main.passed
            && let Some(heldout_cmd) = goal
                .heldout_verify_cmd
                .as_deref()
                .filter(|s| !s.trim().is_empty())
        {
            let v_ho = VerificationRunner::run_verify_cmd(
                worktree,
                "heldout",
                heldout_cmd,
                timeout,
                true,
                cancel_flag,
            )
            .map_err(|e| RsiError::Git(format!("heldout verify error: {e}")))?;
            let sig = if v_ho.passed {
                String::new()
            } else {
                v_ho.error_sig
            };
            let sum = if v_ho.passed {
                format!("{} | {}", v_main.summary, v_ho.summary)
            } else {
                v_ho.summary
            };
            (
                Some(v_ho.passed),
                sig,
                sum,
                v_main.duration_ms + v_ho.duration_ms,
            )
        } else {
            (None, v_main.error_sig, v_main.summary, v_main.duration_ms)
        };

        let tree_hash = git_workspace_fingerprint(worktree)
            .map_err(|e| RsiError::Git(format!("fingerprint error: {e}")))?;

        let (tests_run, tests_failed) = parse_test_counts(&final_summary);
        let rec = GoalVerification {
            id: 0,
            goal_id: goal.id.clone(),
            goal_revision: goal.goal_revision,
            resume_epoch: goal.resume_epoch,
            iteration_index,
            verify_passed: v_main.passed,
            heldout_passed,
            a2a_verdict: A2aVerdict::Skipped,
            tree_hash: tree_hash.clone(),
            error_sig: final_err_sig.clone(),
            summary: final_summary.clone(),
            duration_ms: total_ms,
            stale: false,
            tests_run,
            tests_failed,
            created_at: Utc::now(),
        };
        db.insert_goal_verification(&rec)?;

        Ok((
            v_main.passed,
            heldout_passed,
            tree_hash,
            final_err_sig,
            final_summary,
        ))
    }
}

/// Human approval transition with CAS (`state_version` + `verified_tree_hash`) and VaG lesson admission.
pub fn approve_goal(
    db: &Database,
    goal_id: &str,
    expected_state_version: i64,
    expected_tree_hash: &str,
    actor: &str,
    note: &str,
) -> Result<Goal, RsiError> {
    ensure_not_worker_subprocess()?;
    let updated = db
        .transition_goal_cas(&GoalTransitionRequest {
            goal_id,
            expected_state_version,
            expected_tree_hash: Some(expected_tree_hash),
            new_status: GoalStatus::VerifiedComplete,
            bump_resume_epoch: false,
            actor,
            action: "approve",
            detail: note,
        })?
        .ok_or_else(|| {
            RsiError::GoalTransitionRejected(format!(
                "goal `{goal_id}` CAS mismatch or status is not awaiting_final_sign_off"
            ))
        })?;

    if !note.trim().is_empty() {
        let _ = MemoryAdmissionGate::admit_goal_lesson(
            db,
            &updated.project_id,
            &updated.id,
            updated.status,
            note,
        );
    }
    Ok(updated)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoalPreflightReport {
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub is_git: bool,
}

impl GoalPreflightReport {
    pub fn can_start(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Phase 4A deterministic preflight check separating blocking errors from warnings.
pub fn run_goal_preflight(
    project_root: &Path,
    goal: &Goal,
    known_quota_label: Option<&str>,
) -> GoalPreflightReport {
    let mut errors = Vec::new();
    let mut warnings = Vec::new();

    if !project_root.is_dir() {
        errors.push(format!(
            "Project directory does not exist: {}",
            project_root.display()
        ));
    }
    let is_git = aiboard_runner::verify::is_git_repo_with_head(project_root);
    if !is_git {
        warnings.push(
            "Non-git project folder: worker edits files directly with no isolated worktree or merge step."
                .to_string(),
        );
    }

    match goal.verify_config() {
        aiboard_core::GoalVerifyConfig::NotConfigured => {
            errors.push(
                "Verify command is Not configured — set a verification command or choose `manual` verification before starting."
                    .to_string(),
            );
        }
        aiboard_core::GoalVerifyConfig::Manual => {
            warnings.push(
                "Manual verification selected: human inspection is required before approval."
                    .to_string(),
            );
        }
        aiboard_core::GoalVerifyConfig::Command(_) => {}
    }

    if goal.agent.trim().is_empty() {
        errors.push("No agent selected for this Goal.".to_string());
    } else {
        let program = aiboard_runner::AgentCommandSpec::for_agent(&goal.agent, "").program;
        let on_path = std::env::var_os("PATH")
            .map(|paths| {
                std::env::split_paths(&paths).any(|dir| {
                    let cand = dir.join(&program);
                    cand.is_file() || dir.join(format!("{program}.exe")).is_file()
                })
            })
            .unwrap_or(false);
        if !on_path {
            warnings.push(format!(
                "Agent CLI `{program}` for `{}` was not found on PATH.",
                goal.agent
            ));
        }
    }

    match known_quota_label.map(str::trim).filter(|s| !s.is_empty()) {
        Some(q) => {
            if q.to_ascii_lowercase().contains("unknown") {
                warnings.push(format!("Provider quota for `{}` is Unknown.", goal.agent));
            }
        }
        None => {
            warnings.push(format!("Provider quota for `{}` is Unknown.", goal.agent));
        }
    }

    GoalPreflightReport {
        errors,
        warnings,
        is_git,
    }
}

/// Parses test counts `(tests_run, tests_failed)` from common Cargo/pytest/vitest summaries.
pub fn parse_test_counts(output: &str) -> (Option<i64>, Option<i64>) {
    // Cargo format: `test result: ok. 12 passed; 0 failed;`
    let lower = output.to_ascii_lowercase();
    let extract_before = |keyword: &str| -> Option<i64> {
        let idx = lower.find(keyword)?;
        let prefix = lower[..idx].trim_end();
        let num_str = prefix.rsplit(|c: char| !c.is_ascii_digit()).next()?;
        if num_str.is_empty() {
            None
        } else {
            num_str.parse::<i64>().ok()
        }
    };
    let passed = extract_before(" passed");
    let failed = extract_before(" failed");
    match (passed, failed) {
        (Some(p), Some(f)) => (Some(p + f), Some(f)),
        (Some(p), None) => (Some(p), Some(0)),
        (None, Some(f)) => (Some(f), Some(f)),
        (None, None) => (None, None),
    }
}

#[derive(Debug, Clone)]
pub struct GoalApproveOutcome {
    pub goal: Goal,
    pub merge_summary: String,
    pub pending_merge_branch: Option<String>,
}

/// Approves a Goal (CAS + revision + live-fingerprint verified) AND merges its worktree changes
/// into `project_root` **before** marking `VerifiedComplete`.
/// - Checks every Git step (`add`, `commit`, `branch`, `cherry-pick`) and preserves the worktree on failure.
/// - If `project_root` has uncommitted edits or a cherry-pick conflict, saves work on `goal/<goal_id>`
///   and transitions to `GoalStatus::PendingMerge` (NOT `VerifiedComplete`, no success memory admission).
pub fn approve_and_merge_goal(
    project_root: &Path,
    db: &Database,
    goal_id: &str,
    expected_state_version: i64,
    expected_tree_hash: &str,
    actor: &str,
    note: &str,
) -> Result<GoalApproveOutcome, RsiError> {
    ensure_not_worker_subprocess()?;

    // 1. Re-read fresh Goal from DB & verify CAS + non-stale verification BEFORE touching Git or DB!
    let current = db
        .get_goal(goal_id)?
        .ok_or_else(|| RsiError::GoalNotFound(goal_id.to_string()))?;
    if !current.status.can_approve() {
        return Err(RsiError::GoalTransitionRejected(format!(
            "goal `{goal_id}` status is `{}` (must be awaiting_final_sign_off)",
            current.status.as_str()
        )));
    }
    if current.state_version != expected_state_version {
        return Err(RsiError::GoalTransitionRejected(format!(
            "goal `{goal_id}` CAS mismatch (expected v{}, current v{})",
            expected_state_version, current.state_version
        )));
    }
    if current.verified_tree_hash.as_deref() != Some(expected_tree_hash) {
        return Err(RsiError::GoalTransitionRejected(format!(
            "goal `{goal_id}` verified_tree_hash changed or was invalidated — re-verify before approving"
        )));
    }
    let verifs = db.list_goal_verifications(goal_id, current.resume_epoch)?;
    match verifs.last() {
        Some(latest)
            if latest.verify_passed
                && !latest.stale
                && latest.goal_revision == current.goal_revision => {}
        Some(latest) => {
            return Err(RsiError::GoalTransitionRejected(format!(
                "goal `{goal_id}` latest verification is invalid/stale (passed={}, stale={}, verified rev {}, current rev {}) — re-run verification before approving",
                latest.verify_passed, latest.stale, latest.goal_revision, current.goal_revision
            )));
        }
        None => {
            return Err(RsiError::GoalTransitionRejected(format!(
                "goal `{goal_id}` has no recorded verification for epoch {} — re-verify before approving",
                current.resume_epoch
            )));
        }
    }

    // 2. Non-git or no-worktree path -> verify live fingerprint (if folder exists) then approve directly
    let Some(wt_str) = current.worktree_path.as_deref() else {
        let updated = approve_goal(
            db,
            goal_id,
            expected_state_version,
            expected_tree_hash,
            actor,
            note,
        )?;
        return Ok(GoalApproveOutcome {
            goal: updated,
            merge_summary: "Approved (no worktree attached)".to_string(),
            pending_merge_branch: None,
        });
    };
    let wt_path = PathBuf::from(wt_str);
    if current.pre_run_base_sha.as_deref() == Some("non-git") || wt_path == project_root {
        if wt_path.is_dir() {
            let live_fp = git_workspace_fingerprint(&wt_path)
                .map_err(|e| RsiError::Git(format!("fingerprint error: {e}")))?;
            if live_fp != expected_tree_hash {
                return Err(RsiError::GoalTransitionRejected(format!(
                    "files in `{}` changed after verification (expected {}, got {}) — re-verify before approving",
                    wt_path.display(),
                    expected_tree_hash,
                    live_fp
                )));
            }
        }
        let updated = approve_goal(
            db,
            goal_id,
            expected_state_version,
            expected_tree_hash,
            actor,
            note,
        )?;
        return Ok(GoalApproveOutcome {
            goal: updated,
            merge_summary: "Approved (changes already saved in non-git project folder)".to_string(),
            pending_merge_branch: None,
        });
    }
    if !wt_path.is_dir() {
        return Err(RsiError::Git(format!(
            "worktree `{}` is missing — cannot verify live files before merge",
            wt_path.display()
        )));
    }

    // 3. Recompute live fingerprint of worktree to block approving post-verify file edits!
    let live_fp = git_workspace_fingerprint(&wt_path)
        .map_err(|e| RsiError::Git(format!("fingerprint error: {e}")))?;
    if live_fp != expected_tree_hash {
        return Err(RsiError::GoalTransitionRejected(format!(
            "worktree `{}` changed after verification (expected {}, got {}) — re-verify before approving",
            wt_path.display(),
            expected_tree_hash,
            live_fp
        )));
    }

    // 4. Checked Git staging & commit inside worktree (preserve worktree on ANY failure!)
    run_git(&wt_path, &["add", "-A"]).map_err(|e| {
        RsiError::Git(format!(
            "git add failed in worktree `{wt_str}` (worktree preserved): {e}"
        ))
    })?;
    let wt_dirty = !run_git(&wt_path, &["status", "--porcelain"])
        .map_err(|e| {
            RsiError::Git(format!(
                "git status failed in worktree `{wt_str}` (worktree preserved): {e}"
            ))
        })?
        .is_empty();
    if wt_dirty {
        let msg = format!("goal({}): {}", current.id, current.title);
        run_git(&wt_path, &["commit", "-m", &msg]).map_err(|e| {
            RsiError::Git(format!(
                "git commit failed in worktree `{wt_str}` (worktree preserved; fix git config/hooks and retry Approve): {e}"
            ))
        })?;
    }

    let wt_head = run_git(&wt_path, &["rev-parse", "HEAD"]).map_err(|e| {
        RsiError::Git(format!(
            "git rev-parse failed in worktree `{wt_str}` (worktree preserved): {e}"
        ))
    })?;
    let base_sha = current.pre_run_base_sha.as_deref().unwrap_or("");
    if !base_sha.is_empty() && wt_head == base_sha {
        let updated = approve_goal(
            db,
            goal_id,
            expected_state_version,
            expected_tree_hash,
            actor,
            note,
        )?;
        let _ = run_git(project_root, &["worktree", "remove", "--force", wt_str]);
        let _ = run_git(project_root, &["worktree", "prune"]);
        return Ok(GoalApproveOutcome {
            goal: updated,
            merge_summary: "No file changes to merge; worktree cleaned up".to_string(),
            pending_merge_branch: None,
        });
    }

    let branch_name = format!("goal/{}", current.id);
    let root_dirty = run_git(project_root, &["status", "--porcelain"])
        .map_err(|e| {
            RsiError::Git(format!(
                "git status failed in main checkout (worktree `{wt_str}` preserved): {e}"
            ))
        })?
        .lines()
        .any(|line| {
            let path = line.get(3..).unwrap_or(line).trim();
            !path.is_empty() && path != ".aiboard/" && !path.starts_with(".aiboard/")
        });
    if root_dirty {
        run_git(project_root, &["branch", "-f", &branch_name, &wt_head]).map_err(|e| {
            RsiError::Git(format!(
                "failed to create branch `{branch_name}` (worktree `{wt_str}` preserved): {e}"
            ))
        })?;
        let pending = db
            .transition_goal_cas(&GoalTransitionRequest {
                goal_id,
                expected_state_version,
                expected_tree_hash: Some(expected_tree_hash),
                new_status: GoalStatus::PendingMerge,
                bump_resume_epoch: false,
                actor,
                action: "pending_merge",
                detail: &format!(
                    "Main checkout dirty; saved verified commits on `{branch_name}` (worktree `{wt_str}` kept)"
                ),
            })?
            .ok_or_else(|| {
                RsiError::GoalTransitionRejected(format!(
                    "goal `{goal_id}` state changed concurrently while creating branch `{branch_name}`"
                ))
            })?;
        return Ok(GoalApproveOutcome {
            goal: pending,
            merge_summary: format!(
                "Pending merge: main checkout has uncommitted edits — verified work saved on branch `{branch_name}` (worktree `{wt_str}` preserved; clean main & Approve again or run `git merge {branch_name}`)"
            ),
            pending_merge_branch: Some(branch_name),
        });
    }

    // 5. Main checkout is clean -> cherry-pick range (base_sha..wt_head) or single commit wt_head
    let range = if !base_sha.is_empty() {
        format!("{base_sha}..{wt_head}")
    } else {
        wt_head.clone()
    };
    match run_git(project_root, &["cherry-pick", &range]) {
        Ok(_) => {
            let updated = approve_goal(
                db,
                goal_id,
                expected_state_version,
                expected_tree_hash,
                actor,
                note,
            )?;
            let _ = run_git(project_root, &["worktree", "remove", "--force", wt_str]);
            let _ = run_git(project_root, &["worktree", "prune"]);
            let short_sha: String = wt_head.chars().take(7).collect();
            Ok(GoalApproveOutcome {
                goal: updated,
                merge_summary: format!(
                    "Merged worktree ({short_sha}) into main checkout & cleaned up worktree"
                ),
                pending_merge_branch: None,
            })
        }
        Err(err) => {
            let _ = run_git(project_root, &["cherry-pick", "--abort"]);
            run_git(project_root, &["branch", "-f", &branch_name, &wt_head]).map_err(|be| {
                RsiError::Git(format!(
                    "cherry-pick failed ({err}) and branch save failed ({be}); worktree `{wt_str}` preserved"
                ))
            })?;
            let pending = db
                .transition_goal_cas(&GoalTransitionRequest {
                    goal_id,
                    expected_state_version,
                    expected_tree_hash: Some(expected_tree_hash),
                    new_status: GoalStatus::PendingMerge,
                    bump_resume_epoch: false,
                    actor,
                    action: "pending_merge",
                    detail: &format!(
                        "Merge conflict; saved verified work on `{branch_name}` (worktree `{wt_str}` preserved): {err}"
                    ),
                })?
                .ok_or_else(|| {
                    RsiError::GoalTransitionRejected(format!(
                        "goal `{goal_id}` state changed concurrently after merge conflict"
                    ))
                })?;
            Ok(GoalApproveOutcome {
                goal: pending,
                merge_summary: format!(
                    "Pending merge (conflict): verified work saved on branch `{branch_name}` and worktree `{wt_str}` preserved — resolve conflict or run `git merge {branch_name}`"
                ),
                pending_merge_branch: Some(branch_name),
            })
        }
    }
}

/// Resumes and completes a `GoalStatus::PendingMerge` goal once `project_root` is clean.
pub fn complete_pending_merge_goal(
    project_root: &Path,
    db: &Database,
    goal_id: &str,
    expected_state_version: i64,
    actor: &str,
    note: &str,
) -> Result<GoalApproveOutcome, RsiError> {
    ensure_not_worker_subprocess()?;
    let current = db
        .get_goal(goal_id)?
        .ok_or_else(|| RsiError::GoalNotFound(goal_id.to_string()))?;
    if !current.status.can_complete_merge() {
        return Err(RsiError::GoalTransitionRejected(format!(
            "goal `{goal_id}` is `{}` (expected pending_merge)",
            current.status.as_str()
        )));
    }
    if current.state_version != expected_state_version {
        return Err(RsiError::GoalTransitionRejected(format!(
            "goal `{goal_id}` CAS mismatch (expected v{}, current v{})",
            expected_state_version, current.state_version
        )));
    }
    if current.verified_tree_hash.is_none() {
        return Err(RsiError::GoalTransitionRejected(format!(
            "goal `{goal_id}` verification was invalidated — re-verify before completing merge"
        )));
    }
    let verifs = db.list_goal_verifications(goal_id, current.resume_epoch)?;
    if let Some(latest) = verifs.last()
        && (!latest.verify_passed || latest.stale || latest.goal_revision != current.goal_revision)
    {
        return Err(RsiError::GoalTransitionRejected(format!(
            "goal `{goal_id}` verification is stale or failed — re-verify before completing merge"
        )));
    }
    let branch_name = format!("goal/{}", current.id);
    let already_merged = run_git(
        project_root,
        &["merge-base", "--is-ancestor", &branch_name, "HEAD"],
    )
    .is_ok();
    if !already_merged {
        let root_dirty = run_git(project_root, &["status", "--porcelain"])
            .map_err(|e| RsiError::Git(format!("git status failed: {e}")))?
            .lines()
            .any(|line| {
                let path = line.get(3..).unwrap_or(line).trim();
                !path.is_empty() && path != ".aiboard/" && !path.starts_with(".aiboard/")
            });
        if root_dirty {
            return Err(RsiError::Git(format!(
                "Main checkout still has uncommitted edits — commit or stash them before merging `{branch_name}`"
            )));
        }
        let base_sha = current.pre_run_base_sha.as_deref().unwrap_or("");
        let range = if !base_sha.is_empty() {
            format!("{base_sha}..{branch_name}")
        } else {
            branch_name.clone()
        };
        if let Err(err) = run_git(project_root, &["cherry-pick", &range]) {
            let _ = run_git(project_root, &["cherry-pick", "--abort"]);
            return Err(RsiError::Git(format!(
                "Merge conflict retrying `{branch_name}` (branch preserved): {err}"
            )));
        }
    }
    let updated = db
        .transition_goal_cas(&GoalTransitionRequest {
            goal_id,
            expected_state_version,
            expected_tree_hash: None,
            new_status: GoalStatus::VerifiedComplete,
            bump_resume_epoch: false,
            actor,
            action: "complete_merge",
            detail: note,
        })?
        .ok_or_else(|| {
            RsiError::GoalTransitionRejected(format!(
                "goal `{goal_id}` CAS mismatch completing merge"
            ))
        })?;
    if !note.trim().is_empty() {
        let _ = MemoryAdmissionGate::admit_goal_lesson(
            db,
            &updated.project_id,
            &updated.id,
            updated.status,
            note,
        );
    }
    if let Some(wt_str) = updated.worktree_path.as_deref() {
        let _ = run_git(project_root, &["worktree", "remove", "--force", wt_str]);
        let _ = run_git(project_root, &["worktree", "prune"]);
    }
    let _ = run_git(project_root, &["branch", "-D", &branch_name]);
    Ok(GoalApproveOutcome {
        goal: updated,
        merge_summary: format!(
            "Merged `{branch_name}` into main checkout & marked VerifiedComplete"
        ),
        pending_merge_branch: None,
    })
}

pub fn transition_goal_human(
    db: &Database,
    req: &GoalTransitionRequest<'_>,
) -> Result<Goal, RsiError> {
    ensure_not_worker_subprocess()?;
    db.transition_goal_cas(req)?.ok_or_else(|| {
        RsiError::GoalTransitionRejected(format!(
            "goal `{}` CAS mismatch (expected version {})",
            req.goal_id, req.expected_state_version
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_runner::{RunOutcome, RunnerError};

    type ScriptedAction = Box<dyn Fn(&RunRequest) -> Result<RunOutcome, RunnerError> + Send + Sync>;

    struct ScriptedRunner {
        action: ScriptedAction,
    }

    impl AgentRunner for ScriptedRunner {
        fn execute(
            &self,
            req: &RunRequest,
            _on_chunk: &mut dyn FnMut(&str),
        ) -> Result<RunOutcome, RunnerError> {
            (self.action)(req)
        }
    }

    fn init_git_repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        let run = |args: &[&str]| {
            let st = Command::new("git")
                .args(args)
                .current_dir(tmp.path())
                .status()
                .expect("git");
            assert!(st.success());
        };
        run(&["init"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.com"]);
        fs::write(tmp.path().join("CONSTRAINTS.md"), "# Constraints\n").expect("write");
        fs::write(tmp.path().join("status.txt"), "broken\n").expect("write");
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
        tmp
    }

    #[test]
    fn goal_loop_runs_single_verify_reaches_signoff_and_approves_via_cas() {
        let repo = init_git_repo();
        let db = Database::open_in_memory().expect("db");
        let goal = Goal::new(
            "proj-1",
            "Fix status.txt",
            "Change status.txt to ok",
            "grep -q '^ok$' status.txt",
            "agy",
            "",
        );
        db.insert_goal(&goal).expect("insert");

        let runner = ScriptedRunner {
            action: Box::new(|req| {
                fs::write(req.cwd.join("status.txt"), "ok\n").expect("fix file");
                Ok(RunOutcome {
                    status: RunStatus::Passed,
                    exit_code: Some(0),
                    duration_ms: 25,
                    output: "Fixed status.txt".to_string(),
                })
            }),
        };

        let mut events = Vec::new();
        let after = GoalLoopEngine::run_goal(
            repo.path(),
            &db,
            &goal.id,
            &runner,
            GoalControlFlags::default(),
            |ev| events.push(ev),
        )
        .expect("run goal");

        assert_eq!(after.status, GoalStatus::AwaitingFinalSignOff);
        assert_eq!(after.current_iteration, 1);
        // Single verification per iteration: Iteration 0 baseline (fail) + Iteration 1 (pass) = 2 rows total
        let vers = db
            .list_goal_verifications(&goal.id, after.resume_epoch)
            .expect("vers");
        assert_eq!(vers.len(), 2);
        assert!(!vers[0].verify_passed);
        assert!(vers[1].verify_passed);

        let tree_hash = after.verified_tree_hash.clone().expect("tree hash");
        let outcome = approve_and_merge_goal(
            repo.path(),
            &db,
            &goal.id,
            after.state_version,
            &tree_hash,
            "human",
            "Always verify status.txt after worker edits",
        )
        .expect("approve and merge");
        assert_eq!(outcome.goal.status, GoalStatus::VerifiedComplete);
        // Worktree edits were merged back into the main repo checkout!
        let main_status = fs::read_to_string(repo.path().join("status.txt")).expect("read main");
        assert_eq!(main_status.trim(), "ok");
        // Worktree directory was cleaned up
        assert!(
            !repo
                .path()
                .join(".aiboard/worktrees")
                .join(&goal.id)
                .exists()
        );
    }

    #[test]
    fn goal_loop_halts_on_ask_user_and_forbids_approve_from_awaiting_clarification() {
        let repo = init_git_repo();
        let db = Database::open_in_memory().expect("db");
        let goal = Goal::new(
            "proj-1",
            "Need clarification",
            "Ask user",
            "grep -q '^ok$' status.txt",
            "agy",
            "",
        );
        db.insert_goal(&goal).expect("insert");

        let runner = ScriptedRunner {
            action: Box::new(|_req| {
                Ok(RunOutcome {
                    status: RunStatus::Passed,
                    exit_code: Some(0),
                    duration_ms: 10,
                    output: "Need input:\n[ASK_USER] Should we use JSON or TOML?\n".to_string(),
                })
            }),
        };

        let after = GoalLoopEngine::run_goal(
            repo.path(),
            &db,
            &goal.id,
            &runner,
            GoalControlFlags::default(),
            |_| {},
        )
        .expect("run goal");

        assert_eq!(after.status, GoalStatus::AwaitingClarification);
        assert_eq!(
            after.pending_question.as_deref(),
            Some("Should we use JSON or TOML?")
        );
        // Approve MUST fail from AwaitingClarification
        assert!(approve_goal(&db, &goal.id, after.state_version, "", "human", "nope").is_err());

        // Answer clarification -> bumps resume_epoch, resets counters, and propagates answer into objective
        let resumed = transition_goal_human(
            &db,
            &GoalTransitionRequest {
                goal_id: &goal.id,
                expected_state_version: after.state_version,
                expected_tree_hash: None,
                new_status: GoalStatus::Active,
                bump_resume_epoch: true,
                actor: "human",
                action: "answer",
                detail: "Use TOML format",
            },
        )
        .expect("answer");
        assert_eq!(resumed.resume_epoch, 1);
        assert_eq!(resumed.current_iteration, 0);
        assert!(resumed.objective.contains("Use TOML format"));

        // Second run receives the human answer in the worker prompt and reaches AwaitingFinalSignOff
        let saw_answer = Arc::new(AtomicBool::new(false));
        let saw_clone = saw_answer.clone();
        let runner2 = ScriptedRunner {
            action: Box::new(move |req| {
                if req
                    .command
                    .args
                    .iter()
                    .any(|a| a.contains("Use TOML format"))
                {
                    saw_clone.store(true, Ordering::Relaxed);
                }
                fs::write(req.cwd.join("status.txt"), "ok\n").expect("fix");
                Ok(RunOutcome {
                    status: RunStatus::Passed,
                    exit_code: Some(0),
                    duration_ms: 10,
                    output: "Done".to_string(),
                })
            }),
        };
        let done = GoalLoopEngine::run_goal(
            repo.path(),
            &db,
            &goal.id,
            &runner2,
            GoalControlFlags::default(),
            |_| {},
        )
        .expect("run 2");
        assert!(saw_answer.load(Ordering::Relaxed));
        assert_eq!(done.status, GoalStatus::AwaitingFinalSignOff);
    }

    #[test]
    fn goal_loop_runs_worker_even_when_baseline_verify_already_passes() {
        let repo = init_git_repo();
        let db = Database::open_in_memory().expect("db");
        // Verify command ALREADY passes at Iter 0 (typical for new-feature goals)
        let goal = Goal::new(
            "proj-1",
            "Add feature file",
            "Create feature.txt",
            "true",
            "agy",
            "",
        );
        db.insert_goal(&goal).expect("insert");

        let ran_worker = Arc::new(AtomicBool::new(false));
        let ran_clone = ran_worker.clone();
        let runner = ScriptedRunner {
            action: Box::new(move |req| {
                ran_clone.store(true, Ordering::Relaxed);
                fs::write(req.cwd.join("feature.txt"), "new feature\n").expect("write");
                Ok(RunOutcome {
                    status: RunStatus::Passed,
                    exit_code: Some(0),
                    duration_ms: 15,
                    output: "Implemented feature.txt".to_string(),
                })
            }),
        };

        let after = GoalLoopEngine::run_goal(
            repo.path(),
            &db,
            &goal.id,
            &runner,
            GoalControlFlags::default(),
            |_| {},
        )
        .expect("run goal");

        assert!(ran_worker.load(Ordering::Relaxed));
        assert_eq!(after.current_iteration, 1);
        assert_eq!(after.status, GoalStatus::AwaitingFinalSignOff);
    }

    #[test]
    fn goal_loop_emits_ask_user_on_invalid_model_and_never_falsely_passes_on_worker_failure() {
        let repo = init_git_repo();
        let db = Database::open_in_memory().expect("db");
        let goal = Goal::new(
            "proj-1",
            "Upgrade editor",
            "Add picker",
            "true",
            "agy",
            "helium",
        );
        db.insert_goal(&goal).expect("insert");

        let runner = ScriptedRunner {
            action: Box::new(|_req| {
                Ok(RunOutcome {
                    status: RunStatus::Failed,
                    exit_code: Some(1),
                    duration_ms: 12,
                    output: "error: invalid model selection (--model \"helium\")\nAvailable models:\n  Gemini Neon (High)\n  Gemini Helium (High)\n".to_string(),
                })
            }),
        };

        let mut events = Vec::new();
        let after = GoalLoopEngine::run_goal(
            repo.path(),
            &db,
            &goal.id,
            &runner,
            GoalControlFlags::default(),
            |ev| events.push(ev),
        )
        .expect("run goal");

        assert_eq!(after.status, GoalStatus::AwaitingClarification);
        assert!(events.iter().any(|ev| matches!(
            ev,
            GoalLoopEvent::AskUser {
                is_model_select: true,
                options,
                ..
            } if options == &vec!["Gemini Neon (High)".to_string(), "Gemini Helium (High)".to_string()]
        )));
    }

    #[test]
    fn goal_loop_runs_and_approves_cleanly_in_non_git_folder() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let goal = Goal::new(
            "proj-1",
            "Write research report",
            "Create report.md with findings",
            "test -f report.md",
            "agy",
            "",
        );
        db.insert_goal(&goal).expect("insert goal");

        let runner = ScriptedRunner {
            action: Box::new(|req| {
                fs::write(req.cwd.join("report.md"), "# Research Report\nDone.\n")
                    .expect("write report");
                Ok(RunOutcome {
                    status: RunStatus::Passed,
                    exit_code: Some(0),
                    duration_ms: 10,
                    output: "Created report.md".to_string(),
                })
            }),
        };

        let after = GoalLoopEngine::run_goal(
            dir.path(),
            &db,
            &goal.id,
            &runner,
            GoalControlFlags::default(),
            |_| {},
        )
        .expect("run non-git goal");
        assert_eq!(after.status, GoalStatus::AwaitingFinalSignOff);
        assert_eq!(after.pre_run_base_sha.as_deref(), Some("non-git"));
        assert!(dir.path().join("report.md").is_file());

        let tree_hash = after.verified_tree_hash.as_deref().expect("tree hash");
        let outcome = approve_and_merge_goal(
            dir.path(),
            &db,
            &goal.id,
            after.state_version,
            tree_hash,
            "human",
            "Looks great",
        )
        .expect("approve non-git goal");
        assert_eq!(outcome.goal.status, GoalStatus::VerifiedComplete);
        assert!(outcome.merge_summary.contains("non-git"));
        assert!(dir.path().join("report.md").is_file());
    }

    #[test]
    fn approve_and_merge_rejects_post_verify_edit_and_uses_pending_merge_when_main_dirty() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        run_git(dir.path(), &["init"]).expect("git init");
        run_git(dir.path(), &["config", "user.email", "test@example.com"]).expect("email");
        run_git(dir.path(), &["config", "user.name", "Test User"]).expect("name");
        std::fs::write(dir.path().join("app.txt"), "v1\n").expect("write");
        run_git(dir.path(), &["add", "-A"]).expect("add");
        run_git(dir.path(), &["commit", "-m", "init"]).expect("commit");

        let db = Database::open_in_memory().expect("db");
        let goal = Goal::new(
            "proj-default",
            "Add feature",
            "Create feature.txt",
            "test -f feature.txt",
            "agy",
            "",
        );
        db.insert_goal(&goal).expect("insert");

        let runner = ScriptedRunner {
            action: Box::new(|req| {
                std::fs::write(req.cwd.join("feature.txt"), "ok\n").expect("write feature");
                Ok(RunOutcome {
                    status: RunStatus::Passed,
                    exit_code: Some(0),
                    duration_ms: 10,
                    output: "done".into(),
                })
            }),
        };

        let after = GoalLoopEngine::run_goal(
            dir.path(),
            &db,
            &goal.id,
            &runner,
            GoalControlFlags::default(),
            |_| {},
        )
        .expect("run");
        assert_eq!(after.status, GoalStatus::AwaitingFinalSignOff);
        let wt = PathBuf::from(after.worktree_path.as_deref().expect("wt"));
        let tree_hash = after.verified_tree_hash.as_deref().expect("tree");

        // 1. Editing a file inside worktree after verification blocks Approve!
        std::fs::write(wt.join("tampered.txt"), "oops\n").expect("tamper");
        assert!(
            approve_and_merge_goal(
                dir.path(),
                &db,
                &goal.id,
                after.state_version,
                tree_hash,
                "human",
                "LGTM",
            )
            .is_err()
        );
        std::fs::remove_file(wt.join("tampered.txt")).expect("restore");

        // 2. Dirty main checkout transitions to PendingMerge (NOT VerifiedComplete) and preserves branch!
        std::fs::write(dir.path().join("app.txt"), "human edit\n").expect("dirty main");
        let pending = approve_and_merge_goal(
            dir.path(),
            &db,
            &goal.id,
            after.state_version,
            tree_hash,
            "human",
            "Lesson should not admit yet",
        )
        .expect("pending merge");
        assert_eq!(pending.goal.status, GoalStatus::PendingMerge);
        assert!(pending.pending_merge_branch.is_some());
        assert!(
            db.list_memory_nodes(Some("proj-default"))
                .expect("mem")
                .is_empty()
        );

        // 3. Clean main checkout and resume merge via complete_pending_merge_goal -> VerifiedComplete!
        std::fs::write(dir.path().join("app.txt"), "v1\n").expect("clean main");
        let merged = complete_pending_merge_goal(
            dir.path(),
            &db,
            &goal.id,
            pending.goal.state_version,
            "human",
            "Verified lesson after merge",
        )
        .expect("complete merge");
        assert_eq!(merged.goal.status, GoalStatus::VerifiedComplete);
        assert!(dir.path().join("feature.txt").is_file());
    }

    #[test]
    fn preflight_blocks_unconfigured_verify_and_parses_test_counts() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let goal = Goal::new("proj-default", "No verify", "Obj", "", "agy", "");
        let report = run_goal_preflight(dir.path(), &goal, None);
        assert!(!report.can_start());
        assert!(report.errors.iter().any(|e| e.contains("Not configured")));
        assert!(report.warnings.iter().any(|w| w.contains("Non-git")));
        assert!(report.warnings.iter().any(|w| w.contains("Unknown")));

        assert_eq!(
            parse_test_counts("test result: ok. 14 passed; 0 failed; 0 ignored"),
            (Some(14), Some(0))
        );
        assert_eq!(
            parse_test_counts("3 failed, 7 passed in 0.42s"),
            (Some(10), Some(3))
        );
    }
}
