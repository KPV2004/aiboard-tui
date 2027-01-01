//! Sequential Sub-task Execution & Parent Supervisor Review Pipeline.
//!
//! Runs ordered sub-tasks strictly one at a time in the shared workspace so
//! sibling tasks never collide on files. After each sub-task completes, the
//! parent task's agent/model reviews the result (Per-Step Gate) before advancing
//! to the next sub-task. Once all sub-tasks are Done, the parent agent performs
//! a Final Integration Review and moves the parent task to Review for human approval.

use std::path::Path;
use std::process::Command;

use aiboard_core::Task;

pub const MAX_SUBTASK_REVISIONS: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PipelinePhase {
    ExecutingSubtask { subtask_id: String, revision: u8 },
    ReviewingSubtask { subtask_id: String, revision: u8 },
    FinalIntegrationReview,
}

#[derive(Debug, Clone)]
pub struct ActiveSubtaskPipeline {
    pub parent_task_id: String,
    pub project_id: String,
    pub phase: PipelinePhase,
    pub step_summaries: Vec<String>,
    pub last_feedback: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorVerdict {
    pub passed: bool,
    pub feedback: String,
}

/// Parses a structured JSON supervisor verdict (`{"verdict":"PASS"|"CHANGES_REQUESTED","feedback":"..."}`).
/// Fails closed (`passed: false`) when no valid verdict JSON can be extracted.
pub fn parse_supervisor_verdict(output: &str) -> SupervisorVerdict {
    let trimmed = output.trim();
    if let Some(parsed) = parse_verdict_json(trimmed) {
        return parsed;
    }
    // Scan fenced code blocks or trailing JSON objects from the end of the reply.
    for (idx, ch) in trimmed.char_indices().rev() {
        if ch == '{'
            && let Some(candidate) = trimmed.get(idx..)
            && let Some(end) = candidate.rfind('}')
            && let Some(slice) = candidate.get(..=end)
            && let Some(parsed) = parse_verdict_json(slice)
        {
            return parsed;
        }
    }
    SupervisorVerdict {
        passed: false,
        feedback: "Supervisor did not return a valid JSON verdict; paused for human review."
            .to_string(),
    }
}

fn parse_verdict_json(raw: &str) -> Option<SupervisorVerdict> {
    let val = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let verdict_raw = val.get("verdict")?.as_str()?.trim();
    let feedback = val
        .get("feedback")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string();
    let upper = verdict_raw.to_ascii_uppercase();
    match upper.as_str() {
        "PASS" | "PASSED" | "APPROVE" | "APPROVED" => Some(SupervisorVerdict {
            passed: true,
            feedback: if feedback.is_empty() {
                "Supervisor approved this step.".to_string()
            } else {
                feedback
            },
        }),
        "CHANGES_REQUESTED" | "FAIL" | "FAILED" | "REJECT" | "REJECTED" => {
            Some(SupervisorVerdict {
                passed: false,
                feedback: if feedback.is_empty() {
                    "Supervisor requested revisions.".to_string()
                } else {
                    feedback
                },
            })
        }
        _ => None,
    }
}

pub fn build_subtask_worker_prompt(
    parent: &Task,
    subtask: &Task,
    step_num: usize,
    total_steps: usize,
    completed_summaries: &[String],
    revision_feedback: Option<&str>,
) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "You are executing Sub-task {step_num}/{total_steps} of Parent Task: {}\n",
        parent.title
    ));
    if !parent.description.trim().is_empty() {
        out.push_str(&format!(
            "Parent Goal / Context:\n{}\n\n",
            parent.description.trim()
        ));
    }
    if !completed_summaries.is_empty() {
        out.push_str("Completed previous sub-tasks (already in the workspace):\n");
        for line in completed_summaries {
            out.push_str(&format!("- {line}\n"));
        }
        out.push('\n');
    }
    out.push_str(&format!(
        "Current Sub-task ({step_num}/{total_steps}): {}\n",
        subtask.title
    ));
    if !subtask.description.trim().is_empty() {
        out.push_str(&format!(
            "Sub-task Details:\n{}\n",
            subtask.description.trim()
        ));
    }
    if let Some(fb) = revision_feedback.filter(|s| !s.trim().is_empty()) {
        out.push_str(&format!(
            "\nSupervisor Review Feedback from previous attempt (address ALL points):\n{}\n",
            fb.trim()
        ));
    }
    out.push_str(
        "\nFocus strictly on this sub-task cleanly so subsequent sub-tasks can build on your changes.",
    );
    out
}

pub fn build_step_supervisor_prompt(
    parent: &Task,
    subtask: &Task,
    step_num: usize,
    total_steps: usize,
    worker_output_tail: &str,
    diff_summary: &str,
) -> String {
    format!(
        "You are the Supervisor Agent for Parent Task: `{parent_title}`.\n\
         Parent Objective:\n{parent_desc}\n\n\
         Sub-task {step_num}/{total_steps} just finished:\n\
         Title: {sub_title}\n\
         Details: {sub_desc}\n\n\
         Worker Output Tail:\n```\n{tail}\n```\n\n\
         Current Workspace Diff / Status:\n```\n{diff}\n```\n\n\
         Review whether Sub-task {step_num}/{total_steps} is complete, safe, and ready to unlock the next sub-task.\n\
         Do NOT edit files directly; only inspect and decide.\n\
         Respond with a single JSON object at the end of your reply:\n\
         ```json\n\
         {{\"verdict\": \"PASS\" | \"CHANGES_REQUESTED\", \"feedback\": \"concise explanation or concrete fix instructions\"}}\n\
         ```",
        parent_title = parent.title,
        parent_desc = if parent.description.trim().is_empty() {
            "(none)"
        } else {
            parent.description.trim()
        },
        sub_title = subtask.title,
        sub_desc = if subtask.description.trim().is_empty() {
            "(none)"
        } else {
            subtask.description.trim()
        },
        tail = tail_chars(worker_output_tail, 2500),
        diff = tail_chars(diff_summary, 4000),
    )
}

pub fn build_final_integration_prompt(
    parent: &Task,
    subtasks: &[Task],
    step_summaries: &[String],
    diff_summary: &str,
) -> String {
    let mut list = String::new();
    for (idx, sub) in subtasks.iter().enumerate() {
        list.push_str(&format!(
            "{}. [{}] {}\n",
            idx + 1,
            sub.status.as_str(),
            sub.title
        ));
    }
    let notes = if step_summaries.is_empty() {
        "(none)".to_string()
    } else {
        step_summaries
            .iter()
            .map(|s| format!("- {s}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "You are the Supervisor Agent performing the FINAL INTEGRATION REVIEW for Parent Task: `{parent_title}`.\n\
         Parent Objective:\n{parent_desc}\n\n\
         Completed Sub-tasks:\n{list}\n\
         Per-Step Review Notes:\n{notes}\n\n\
         Current Workspace Diff / Status:\n```\n{diff}\n```\n\n\
         Verify that all sub-tasks integrate cleanly, meet the parent objective, and have no glaring regressions.\n\
         Do NOT edit files directly; only inspect and decide.\n\
         Respond with a single JSON object at the end of your reply:\n\
         ```json\n\
         {{\"verdict\": \"PASS\" | \"CHANGES_REQUESTED\", \"feedback\": \"final integration summary for human approval or remaining issues\"}}\n\
         ```",
        parent_title = parent.title,
        parent_desc = if parent.description.trim().is_empty() {
            "(none)"
        } else {
            parent.description.trim()
        },
        diff = tail_chars(diff_summary, 6000),
    )
}

pub fn capture_workspace_diff_summary(project_root: &Path) -> String {
    let status = Command::new("git")
        .current_dir(project_root)
        .args(["status", "--short"])
        .output();
    let Ok(st) = status else {
        return "(non-git workspace)".to_string();
    };
    if !st.status.success() {
        return "(non-git workspace)".to_string();
    }
    let status_txt = String::from_utf8_lossy(&st.stdout).trim().to_string();
    let stat = Command::new("git")
        .current_dir(project_root)
        .args(["diff", "--stat"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let diff = Command::new("git")
        .current_dir(project_root)
        .args(["diff", "--unified=2"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    let mut out = String::new();
    if !status_txt.is_empty() {
        out.push_str("git status --short:\n");
        out.push_str(&status_txt);
        out.push_str("\n\n");
    }
    if !stat.is_empty() {
        out.push_str("git diff --stat:\n");
        out.push_str(&stat);
        out.push_str("\n\n");
    }
    if !diff.is_empty() {
        let excerpt: String = diff.chars().take(4000).collect();
        out.push_str(&excerpt);
    }
    if out.trim().is_empty() {
        "(working tree clean)".to_string()
    } else {
        out
    }
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        s.to_string()
    } else {
        let start = s
            .char_indices()
            .nth(total.saturating_sub(max_chars))
            .map(|(i, _)| i)
            .unwrap_or(0);
        format!("…{}", &s[start..])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_raw_and_fenced_supervisor_verdicts_and_fails_closed() {
        let pass = parse_supervisor_verdict(r#"{"verdict":"PASS","feedback":"All checks pass"}"#);
        assert!(pass.passed);
        assert_eq!(pass.feedback, "All checks pass");

        let fenced = parse_supervisor_verdict(
            "Looks incomplete.\n```json\n{\"verdict\": \"CHANGES_REQUESTED\", \"feedback\": \"Missing migration\"}\n```",
        );
        assert!(!fenced.passed);
        assert_eq!(fenced.feedback, "Missing migration");

        let invalid = parse_supervisor_verdict("I think it looks fine!");
        assert!(!invalid.passed);
        assert!(invalid.feedback.contains("valid JSON verdict"));
    }

    #[test]
    fn worker_prompt_includes_parent_context_completed_steps_and_feedback() {
        let parent = Task::new("Build Auth", "JWT login + refresh", "codex", "reviewer");
        let sub = Task::new_subtask(&parent, "Add login endpoint", "POST /login", 1);
        let prompt = build_subtask_worker_prompt(
            &parent,
            &sub,
            2,
            3,
            &["1. Schema created".to_string()],
            Some("Return 401 on wrong password"),
        );
        assert!(prompt.contains("Sub-task 2/3"));
        assert!(prompt.contains("Build Auth"));
        assert!(prompt.contains("1. Schema created"));
        assert!(prompt.contains("Return 401 on wrong password"));
    }
}
