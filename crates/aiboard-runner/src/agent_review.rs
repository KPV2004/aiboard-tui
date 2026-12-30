//! Bounded planner, implementer, and independent reviewer orchestration.
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use aiboard_core::RunStatus;

use crate::{AgentCommandSpec, AgentRunner, RunOutcome, RunRequest};

pub const MAX_REVISIONS: u8 = 2;
pub const DEFAULT_REVIEW_TIMEOUT: Duration = Duration::from_secs(300);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewConfig {
    pub planner_agent: String,
    pub planner_model: String,
    pub implementer_agent: String,
    pub implementer_model: String,
    pub reviewer_agent: String,
    pub reviewer_model: String,
    pub max_revisions: u8,
    pub timeout: Duration,
}

impl Default for ReviewConfig {
    fn default() -> Self {
        Self {
            planner_agent: "codex".into(),
            planner_model: String::new(),
            implementer_agent: "claude".into(),
            implementer_model: String::new(),
            reviewer_agent: "codex".into(),
            reviewer_model: String::new(),
            max_revisions: MAX_REVISIONS,
            timeout: DEFAULT_REVIEW_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PinnedFinding {
    pub attempt_id: String,
    pub diff_hash: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewResult {
    pub status: RunStatus,
    pub plan: String,
    pub implementation: String,
    pub reviewer_output: String,
    pub findings: Vec<PinnedFinding>,
    pub revisions: u8,
    pub diff: Vec<u8>,
    /// Passing review still requires the normal human approval action.
    pub requires_human_signoff: bool,
}

/// Executes all roles in one bounded attempt. The caller supplies an isolated worktree and
/// persists the returned diff/findings against its attempt id.
pub fn run_review(
    runner: &dyn AgentRunner,
    config: &ReviewConfig,
    task_brief: &str,
    attempt: (&Path, &str),
    mut capture_diff: impl FnMut() -> Result<Vec<u8>, String>,
    cancel: Arc<AtomicBool>,
    mut on_output: impl FnMut(&str),
) -> Result<ReviewResult, String> {
    let (cwd, attempt_id) = attempt;
    if config.timeout.is_zero() {
        return Err("multi-agent review requires a finite timeout".into());
    }
    if config.planner_agent != "codex" || config.reviewer_agent != "codex" {
        return Err("planner and reviewer require Codex read-only mode".into());
    }
    let revision_limit = config.max_revisions.min(MAX_REVISIONS);
    let prompt = task_brief.to_owned();
    let plan = execute_role(
        runner,
        (&config.planner_agent, &config.planner_model, "planner"),
        &format!(
            "Create a concise implementation plan for this task. Do not edit files.\n\n{prompt}"
        ),
        (cwd, config.timeout, cancel.clone()),
        &mut on_output,
    )?;
    if plan.status != RunStatus::Passed {
        return Ok(result(
            plan.status,
            plan.output,
            String::new(),
            String::new(),
            vec![],
            0,
            vec![],
        ));
    }

    let mut implementation = execute_role(
        runner,
        (
            &config.implementer_agent,
            &config.implementer_model,
            "implementer",
        ),
        &format!(
            "Implement the task. Follow this plan:\n{}\n\n{prompt}",
            plan.output
        ),
        (cwd, config.timeout, cancel.clone()),
        &mut on_output,
    )?;
    if implementation.status != RunStatus::Passed {
        let diff = capture_diff()?;
        return Ok(result(
            implementation.status,
            plan.output,
            implementation.output,
            String::new(),
            vec![],
            0,
            diff,
        ));
    }

    let mut findings = Vec::new();
    let mut revisions = 0;
    loop {
        let diff = capture_diff()?;
        if diff.len() > 128 * 1024 {
            return Err("Review diff exceeds 128 KiB".into());
        }
        let diff_hash = crate::sha256_hex(&diff);
        let review = execute_role(
            runner,
            (&config.reviewer_agent, &config.reviewer_model, "reviewer"),
            &format!(
                "Independently review this attempt. You are read-only. First line must be exactly [REVIEW: PASS] if no actionable defect remains; otherwise first line [REVIEW: FINDINGS], followed by specific file:line findings.\n\nTask:\n{prompt}\n\nDiff:\n{}",
                String::from_utf8_lossy(&diff)
            ),
            (cwd, config.timeout, cancel.clone()),
            &mut on_output,
        )?;
        let reviewer_output = review.output;
        if review.status != RunStatus::Passed {
            return Ok(result(
                review.status,
                plan.output,
                implementation.output,
                reviewer_output,
                findings,
                revisions,
                diff,
            ));
        }
        let Some(parsed) = parse_findings(&reviewer_output, attempt_id, &diff_hash) else {
            return Ok(result(
                RunStatus::Failed,
                plan.output,
                implementation.output,
                reviewer_output,
                findings,
                revisions,
                diff,
            ));
        };
        if parsed.is_empty() {
            if capture_diff()? != diff {
                return Err("Changes after review. Run again before approval".into());
            }
            return Ok(result(
                RunStatus::Passed,
                plan.output,
                implementation.output,
                reviewer_output,
                findings,
                revisions,
                diff,
            ));
        }
        findings = parsed;
        if revisions >= revision_limit {
            return Ok(result(
                RunStatus::Failed,
                plan.output,
                implementation.output,
                reviewer_output,
                findings,
                revisions,
                diff,
            ));
        }
        revisions += 1;
        implementation = execute_role(
            runner,
            (
                &config.implementer_agent,
                &config.implementer_model,
                "implementer",
            ),
            &format!(
                "Address only these reviewer findings, then stop:\n{reviewer_output}\n\nTask:\n{prompt}"
            ),
            (cwd, config.timeout, cancel.clone()),
            &mut on_output,
        )?;
        if implementation.status != RunStatus::Passed {
            let diff = capture_diff()?;
            return Ok(result(
                implementation.status,
                plan.output,
                implementation.output,
                reviewer_output,
                findings,
                revisions,
                diff,
            ));
        }
    }
}

fn execute_role(
    runner: &dyn AgentRunner,
    identity: (&str, &str, &str),
    prompt: &str,
    limits: (&Path, Duration, Arc<AtomicBool>),
    on_output: &mut dyn FnMut(&str),
) -> Result<RunOutcome, String> {
    let (agent, model, role) = identity;
    let (cwd, timeout, cancel_flag) = limits;
    let command = if role == "implementer" {
        AgentCommandSpec::for_agent_with_model(agent, model, prompt)
    } else {
        AgentCommandSpec::for_plan(agent, model, prompt)?
    };
    on_output(&format!("\n· {role}\n"));
    let request = RunRequest {
        task_id: "agent-review".into(),
        agent: agent.into(),
        model: model.into(),
        role: role.into(),
        command,
        cwd: cwd.to_path_buf(),
        timeout,
        harness_version: None,
        cancel_flag,
    };
    runner
        .execute(&request, on_output)
        .map_err(|e| e.to_string())
}

fn parse_findings(output: &str, attempt_id: &str, diff_hash: &str) -> Option<Vec<PinnedFinding>> {
    let mut lines = output.lines();
    match lines.next()?.trim() {
        "[REVIEW: PASS]" => return Some(Vec::new()),
        "[REVIEW: FINDINGS]" => {}
        _ => return None,
    }
    let findings = lines
        .filter(|line| !line.trim().is_empty())
        .take(100)
        .map(|line| {
            let (location, text) = line.rsplit_once(": ").map_or((None, line), |(loc, text)| {
                (Some(loc.trim().to_owned()), text.trim())
            });
            let (file, number) = location
                .map(|loc| match loc.rsplit_once(':') {
                    Some((file, number)) => (Some(file.to_owned()), number.parse::<u32>().ok()),
                    None => (Some(loc), None),
                })
                .unwrap_or((None, None));
            PinnedFinding {
                attempt_id: attempt_id.into(),
                diff_hash: diff_hash.into(),
                file,
                line: number,
                text: text.chars().take(2_000).collect(),
            }
        })
        .collect::<Vec<_>>();
    (!findings.is_empty()).then_some(findings)
}

fn result(
    status: RunStatus,
    plan: String,
    implementation: String,
    reviewer_output: String,
    findings: Vec<PinnedFinding>,
    revisions: u8,
    diff: Vec<u8>,
) -> ReviewResult {
    ReviewResult {
        status,
        plan,
        implementation,
        reviewer_output,
        findings,
        revisions,
        diff,
        requires_human_signoff: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct ScriptedRunner {
        outputs: Mutex<VecDeque<RunOutcome>>,
        roles: Mutex<Vec<String>>,
    }

    impl AgentRunner for ScriptedRunner {
        fn execute(
            &self,
            req: &RunRequest,
            _on_chunk: &mut dyn FnMut(&str),
        ) -> Result<RunOutcome, crate::RunnerError> {
            self.roles
                .lock()
                .expect("roles lock")
                .push(req.role.clone());
            if req.cancel_flag.load(std::sync::atomic::Ordering::Relaxed) {
                return Ok(RunOutcome {
                    status: RunStatus::Cancelled,
                    exit_code: None,
                    duration_ms: 0,
                    output: "cancelled".into(),
                });
            }
            Ok(self
                .outputs
                .lock()
                .expect("outputs lock")
                .pop_front()
                .expect("scripted outcome"))
        }
    }

    fn outcome(output: &str) -> RunOutcome {
        RunOutcome {
            status: RunStatus::Passed,
            exit_code: Some(0),
            duration_ms: 1,
            output: output.into(),
        }
    }

    fn git_repo() -> tempfile::TempDir {
        let repo = tempfile::tempdir().expect("temp repo");
        for args in [
            vec!["init"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "base",
            ],
        ] {
            let output = std::process::Command::new("git")
                .current_dir(repo.path())
                .args(args)
                .output()
                .expect("git");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        repo
    }

    #[test]
    fn codex_planner_and_reviewer_are_explicitly_read_only() {
        let cmd = AgentCommandSpec::for_plan("codex", "", "review").expect("read-only");
        assert_eq!(&cmd.args[..3], ["--ask-for-approval", "never", "exec"]);
        assert!(
            cmd.args
                .windows(2)
                .any(|pair| pair == ["--sandbox", "read-only"])
        );
    }

    #[test]
    fn findings_pin_to_attempt_and_diff_and_pass_is_empty() {
        let findings = parse_findings(
            "[REVIEW: FINDINGS]\nsrc/lib.rs:42: handle error",
            "attempt-7",
            "sha256:abc",
        );
        let findings = findings.expect("structured findings");
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].attempt_id, "attempt-7");
        assert_eq!(findings[0].diff_hash, "sha256:abc");
        assert_eq!(findings[0].file.as_deref(), Some("src/lib.rs"));
        assert_eq!(findings[0].line, Some(42));
        assert!(parse_findings("[REVIEW: PASS]", "a", "d").is_some_and(|items| items.is_empty()));
        assert!(parse_findings("Looks good to me", "a", "d").is_none());
    }

    #[test]
    fn revision_cap_is_two_and_timeout_must_be_finite() {
        let config = ReviewConfig {
            max_revisions: u8::MAX,
            timeout: Duration::ZERO,
            ..ReviewConfig::default()
        };
        assert_eq!(config.max_revisions.min(MAX_REVISIONS), 2);
        assert!(config.timeout.is_zero());
    }

    #[test]
    fn agent_review_stale_diff_timeout_and_human_signoff() {
        let repo = git_repo();
        for case in ["changed", "timeout", "pass"] {
            let mut verdict = outcome("[REVIEW: PASS]");
            if case == "timeout" {
                verdict.status = RunStatus::Timeout;
            }
            let runner = ScriptedRunner {
                outputs: Mutex::new(VecDeque::from([outcome("plan"), outcome("work"), verdict])),
                roles: Mutex::new(Vec::new()),
            };
            let mut count = 0;
            let result = run_review(
                &runner,
                &ReviewConfig::default(),
                "brief",
                (repo.path(), "run"),
                || {
                    count += 1;
                    Ok(vec![if case == "changed" { count } else { 0 }])
                },
                Arc::new(AtomicBool::new(false)),
                |_| {},
            );
            if case == "changed" {
                assert!(result.is_err());
                continue;
            }
            let result = result.expect("completed");
            assert_eq!(
                result.status,
                if case == "timeout" {
                    RunStatus::Timeout
                } else {
                    RunStatus::Passed
                }
            );
            assert!(result.requires_human_signoff);
        }
    }
    #[test]
    fn orchestrator_stops_when_revision_budget_is_exhausted() {
        let runner = ScriptedRunner {
            outputs: Mutex::new(VecDeque::from([
                outcome("plan"),
                outcome("implementation"),
                outcome("[REVIEW: FINDINGS]\nsrc/lib.rs:2: defect"),
                outcome("revision"),
                outcome("[REVIEW: FINDINGS]\nsrc/lib.rs:2: still broken"),
                outcome("last revision"),
                outcome("[REVIEW: FINDINGS]\nsrc/lib.rs:2: still broken"),
            ])),
            roles: Mutex::new(Vec::new()),
        };
        let repo = git_repo();
        let cancel = Arc::new(AtomicBool::new(false));
        let result = run_review(
            &runner,
            &ReviewConfig {
                max_revisions: 10,
                ..ReviewConfig::default()
            },
            "Add a thing\nKeep it bounded",
            (repo.path(), "attempt-1"),
            || Ok(Vec::new()),
            cancel,
            |_| {},
        )
        .expect("review result");
        assert_eq!(result.status, RunStatus::Failed);
        assert_eq!(result.revisions, 2);
        assert_eq!(
            runner.roles.lock().expect("roles").as_slice(),
            [
                "planner",
                "implementer",
                "reviewer",
                "implementer",
                "reviewer",
                "implementer",
                "reviewer"
            ]
        );
        assert!(result.requires_human_signoff);
    }

    #[test]
    fn orchestrator_propagates_cancellation_and_rejects_unbounded_timeout() {
        let repo = git_repo();
        let cancelled = ScriptedRunner {
            outputs: Mutex::new(VecDeque::new()),
            roles: Mutex::new(Vec::new()),
        };
        let result = run_review(
            &cancelled,
            &ReviewConfig::default(),
            "Add a thing",
            (repo.path(), "attempt-2"),
            || Ok(Vec::new()),
            Arc::new(AtomicBool::new(true)),
            |_| {},
        )
        .expect("cancelled result");
        assert_eq!(result.status, RunStatus::Cancelled);
        assert_eq!(cancelled.roles.lock().expect("roles").len(), 1);
        let error = run_review(
            &cancelled,
            &ReviewConfig {
                timeout: Duration::ZERO,
                ..ReviewConfig::default()
            },
            "Add a thing",
            (repo.path(), "attempt-3"),
            || Ok(Vec::new()),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .expect_err("unbounded timeout refused");
        assert!(error.contains("finite timeout"));
    }
}
