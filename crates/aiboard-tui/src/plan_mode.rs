use aiboard_db::Database;

/// Handles the human-controlled Plan workflow commands in the Chat composer.
pub fn dispatch_plan_command(
    db: &Database,
    project_id: &str,
    thread_id: Option<&str>,
    input: &str,
) -> Option<String> {
    let command = input.strip_prefix("/plan")?;
    let command = command.trim();
    if command.is_empty() || command == "help" {
        return Some("Plan controls: `/plan chat`, `/plan <task request>`, `/plan save <JSON task list>`, `/plan show`, `/plan approve <revision>`, `/plan execute`. Plan generation is restricted to Codex read-only mode; other providers are refused. Execution requires approval of the current revision.".into());
    }
    if command == "chat" {
        return Some("Chat mode selected for this thread.".into());
    }
    if let Some(body) = command
        .strip_prefix("save ")
        .or_else(|| command.strip_prefix("edit "))
    {
        return Some(match db.save_plan_revision(project_id, thread_id, body) {
            Ok(plan) => format!(
                "Saved plan revision {}. Review with `/plan show`, then approve that revision.",
                plan.revision
            ),
            Err(err) => format!("Could not save plan: {err}"),
        });
    }
    if command == "show" {
        return Some(match db.get_plan_draft(project_id, thread_id) {
            Ok(Some(plan)) => format!(
                "### Plan revision {}{}\n```json\n{}\n```",
                plan.revision,
                if plan.approved_revision == Some(plan.revision) {
                    " · approved"
                } else {
                    " · not approved"
                },
                plan.body
            ),
            Ok(None) => "No plan is saved for this thread.".into(),
            Err(err) => format!("Could not load plan: {err}"),
        });
    }
    if let Some(revision) = command.strip_prefix("approve ") {
        let Ok(revision) = revision.trim().parse::<i64>() else {
            return Some(
                "Specify the revision shown by `/plan show`, such as `/plan approve 2`.".into(),
            );
        };
        return Some(match db.get_plan_draft(project_id, thread_id) {
            Ok(Some(plan)) if plan.revision == revision => {
                match db.approve_plan_revision(project_id, thread_id, revision) {
                    Ok(()) => format!(
                        "Approved plan revision {revision}. Use `/plan execute` to create its tasks."
                    ),
                    Err(err) => format!("Could not approve plan: {err}"),
                }
            }
            Ok(Some(plan)) => format!(
                "Revision {revision} is stale. Current revision is {}.",
                plan.revision
            ),
            Ok(None) => "No plan is saved for this thread.".into(),
            Err(err) => format!("Could not load plan: {err}"),
        });
    }
    if command == "execute" {
        return Some(match db.get_plan_draft(project_id, thread_id) {
            Ok(Some(plan)) => {
                match db.convert_approved_plan(project_id, thread_id, plan.revision) {
                    Ok(ids) => format!(
                        "Created {} task(s) atomically from approved revision {}. Dependencies are validated and ready for separate execution.",
                        ids.len(),
                        plan.revision
                    ),
                    Err(err) => format!("Plan was not executed: {err}"),
                }
            }
            Ok(None) => "No plan is saved for this thread.".into(),
            Err(err) => format!("Could not load plan: {err}"),
        });
    }
    Some("Unknown Plan command. Use `/plan help`.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_core::DEFAULT_PROJECT_ID;

    #[test]
    fn plan_commands_require_approval_before_atomic_task_creation() {
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("test", "/tmp").expect("project");
        let thread = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "planning")
            .expect("thread");
        let json = r#"[{"title":"first"},{"title":"second","depends_on":[0]}]"#;
        dispatch_plan_command(
            &db,
            DEFAULT_PROJECT_ID,
            Some(&thread.id),
            &format!("/plan save {json}"),
        )
        .expect("save");
        let refused =
            dispatch_plan_command(&db, DEFAULT_PROJECT_ID, Some(&thread.id), "/plan execute")
                .expect("execute");
        assert!(refused.contains("approve"));
        dispatch_plan_command(&db, DEFAULT_PROJECT_ID, Some(&thread.id), "/plan approve 1");
        let created =
            dispatch_plan_command(&db, DEFAULT_PROJECT_ID, Some(&thread.id), "/plan execute")
                .expect("execute");
        assert!(created.contains("Created 2 task"));
        let tasks = db.list_tasks().expect("tasks");
        assert_eq!(tasks.len(), 2);
        assert_eq!(
            db.task_dependencies(&tasks[1].id).expect("deps"),
            vec![tasks[0].id.clone()]
        );
    }
}
