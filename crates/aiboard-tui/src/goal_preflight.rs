//! One project-aware readiness check for Board, Inspector and CLI.
use std::path::{Path, PathBuf};

use aiboard_core::{Goal, GoalStatus, TaskStatus, load_models_for_agent};
use aiboard_db::Database;
use aiboard_rsi::loop_engine::{GoalPreflightReport, run_goal_preflight};
use anyhow::{Result, ensure};

pub fn root(db: &Database, goal: &Goal) -> Result<PathBuf> {
    let project = db
        .get_project(&goal.project_id)?
        .ok_or_else(|| anyhow::anyhow!("Goal project {} is missing", goal.project_id))?;
    let path = PathBuf::from(project.root_path);
    ensure!(
        path.is_dir(),
        "Goal project directory unavailable: {}",
        path.display()
    );
    Ok(path)
}

pub fn check(db: &Database, path: &Path, goal: &Goal, quota: Option<&str>) -> GoalPreflightReport {
    let mut report = run_goal_preflight(path, goal, quota);
    if report.can_start()
        && aiboard_rsi::loop_engine::needs_restricted_check(goal)
        && let Err(err) = aiboard_runner::VerificationRunner::probe(path)
    {
        report.errors.push(err.to_string());
    }
    if [
        Some(goal.verify_cmd.as_str()),
        goal.heldout_verify_cmd.as_deref(),
    ]
    .into_iter()
    .flatten()
    .any(|cmd| cmd.contains("cargo "))
        && path.join("Cargo.lock").is_file()
        && !path.join("vendor").is_dir()
    {
        report.warnings.push(
            "Restricted Cargo checks start offline with an empty cache. Supply vendored dependencies and a Cargo source config before running.".into(),
        );
    }
    if let Err(err) = goal.budget.validate() {
        report.errors.push(err);
    }
    if goal.status == GoalStatus::PendingMerge {
        report
            .errors
            .push("Complete the pending merge before rerunning this goal.".into());
    }
    if goal.lease_owner.is_some() {
        report
            .errors
            .push("This goal already has an active worker.".into());
    }
    if !goal.model.trim().is_empty()
        && !load_models_for_agent(path, &goal.agent)
            .iter()
            .any(|m| m == &goal.model)
    {
        report.warnings.push(format!(
            "Model {} is not in the local {} list. Check provider availability.",
            goal.model, goal.agent
        ));
    }
    match db.list_goals_for_project(&goal.project_id) {
        Ok(goals)
            if goals.iter().any(|g| {
                g.id != goal.id && (g.status == GoalStatus::Active || g.lease_owner.is_some())
            }) =>
        {
            report
                .warnings
                .push("Another goal is active in this project.".into());
        }
        Err(err) => report
            .errors
            .push(format!("Could not check active goals: {err}")),
        _ => {}
    }
    match db.list_tasks_for_project(&goal.project_id) {
        Ok(tasks) if tasks.iter().any(|t| t.status == TaskStatus::InProgress) => report
            .warnings
            .push("A task is running in this project.".into()),
        Err(err) => report
            .errors
            .push(format!("Could not check active tasks: {err}")),
        _ => {}
    }
    report
}

pub fn cli(db: &Database, goal: &Goal) -> Result<PathBuf> {
    let path = root(db, goal)?;
    let report = check(db, &path, goal, None);
    for warning in &report.warnings {
        eprintln!("[Preflight warning] {warning}");
    }
    ensure!(
        report.can_start(),
        "Preflight blocked: {}",
        report.errors.join(" | ")
    );
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_core::DEFAULT_PROJECT_ID;
    #[test]
    fn cli_and_board_block_pending_merge_and_report_active_work() {
        let dir = tempfile::tempdir().expect("temp");
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("test", &dir.path().to_string_lossy())
            .expect("project");
        let mut active = Goal::new(DEFAULT_PROJECT_ID, "active", "obj", "manual", "agy", "");
        active.status = GoalStatus::Active;
        db.insert_goal(&active).expect("insert");
        let mut goal = Goal::new(
            DEFAULT_PROJECT_ID,
            "draft",
            "obj",
            "manual",
            "agy",
            "nonexistent-model",
        );
        goal.status = GoalStatus::PendingMerge;
        let report = check(&db, dir.path(), &goal, None);
        assert!(!report.can_start());
        assert!(report.warnings.iter().any(|w| w.contains("Another goal")));
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("nonexistent-model"))
        );
        assert!(cli(&db, &goal).is_err());
        goal.project_id = "missing".into();
        assert!(root(&db, &goal).is_err());
    }

    #[test]
    fn fresh_cli_project_can_save_a_draft_but_cannot_run_an_empty_check() {
        let dir = tempfile::tempdir().expect("temp");
        let db = Database::open_in_memory().expect("db");
        crate::handle_goal_cli(
            dir.path(),
            &db,
            crate::GoalAction::Create {
                title: "draft".into(),
                objective: "check readiness".into(),
                verify_cmd: String::new(),
                heldout_cmd: None,
                agent: "agy".into(),
                model: String::new(),
                max_iterations: 1,
            },
        )
        .expect("create");
        let goal = db
            .list_goals_for_project(DEFAULT_PROJECT_ID)
            .expect("list")
            .remove(0);
        let err = crate::handle_goal_cli(
            dir.path(),
            &db,
            crate::GoalAction::Run {
                goal_id: goal.id.clone(),
            },
        )
        .expect_err("preflight");
        assert!(err.to_string().contains("Not configured"));
        assert_eq!(
            db.get_goal(&goal.id).expect("read").expect("goal").status,
            GoalStatus::Pending
        );
    }
}
