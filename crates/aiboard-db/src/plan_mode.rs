use aiboard_core::new_id;
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::{Database, DbError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanTask {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub depends_on: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanDraft {
    pub id: String,
    pub project_id: String,
    pub thread_id: Option<String>,
    pub revision: i64,
    pub body: String,
    pub approved_revision: Option<i64>,
    pub executed_revision: Option<i64>,
    pub updated_at: DateTime<Utc>,
}

impl Database {
    pub(crate) fn init_plan_mode(&self) -> Result<(), DbError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_plans (
                id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                thread_id TEXT, revision INTEGER NOT NULL, body TEXT NOT NULL,
                approved_revision INTEGER, executed_revision INTEGER, updated_at TEXT NOT NULL,
                UNIQUE(project_id, thread_id)
             );",
        )?;
        self.conn.execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS idx_chat_plans_scope ON chat_plans(project_id, ifnull(thread_id, ''));")?;
        self.ensure_column(
            "chat_plans",
            "executed_revision",
            "ALTER TABLE chat_plans ADD COLUMN executed_revision INTEGER",
        )?;
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_plan_tasks (
                project_id TEXT NOT NULL,
                thread_id TEXT,
                plan_id TEXT NOT NULL,
                revision INTEGER NOT NULL,
                step_index INTEGER NOT NULL,
                task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                PRIMARY KEY (plan_id, revision, step_index)
             );
             CREATE INDEX IF NOT EXISTS idx_chat_plan_tasks_scope
                 ON chat_plan_tasks(project_id, ifnull(thread_id, ''), revision);",
        )?;
        Ok(())
    }

    pub fn save_plan_revision_fenced(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        expected_revision: Option<i64>,
        body: &str,
    ) -> Result<PlanDraft, DbError> {
        let body = body.trim();
        if body.len() > 65536 {
            return Err(DbError::InvalidPlan("plan exceeds 64 KiB".into()));
        }
        if body.is_empty() {
            return Err(DbError::InvalidPlan("plan cannot be empty".into()));
        }
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let current_rev: Option<i64> = tx
            .query_row(
                "SELECT revision FROM chat_plans WHERE project_id=?1 AND thread_id IS ?2",
                params![project_id, thread_id],
                |r| r.get(0),
            )
            .optional()?;
        let now = Utc::now().to_rfc3339();
        match (expected_revision, current_rev) {
            (Some(exp), Some(cur)) if exp != cur => {
                return Err(DbError::InvalidPlan(format!(
                    "plan conflict: opened revision {exp}, but current revision is {cur}"
                )));
            }
            (Some(exp), None) => {
                return Err(DbError::InvalidPlan(format!(
                    "plan conflict: opened revision {exp}, but plan no longer exists"
                )));
            }
            (None, Some(cur)) => {
                return Err(DbError::InvalidPlan(format!(
                    "plan conflict: another revision ({cur}) already exists for this thread"
                )));
            }
            (Some(exp), Some(_)) => {
                let changed = tx.execute(
                    "UPDATE chat_plans
                     SET revision=revision+1, body=?3, approved_revision=NULL, executed_revision=NULL, updated_at=?4
                     WHERE project_id=?1 AND thread_id IS ?2 AND revision=?5",
                    params![project_id, thread_id, body, now, exp],
                )?;
                if changed != 1 {
                    return Err(DbError::InvalidPlan(format!(
                        "plan conflict: revision {exp} changed concurrently"
                    )));
                }
            }
            (None, None) => {
                let changed = tx.execute(
                    "INSERT INTO chat_plans(id, project_id, thread_id, revision, body, updated_at)
                     SELECT ?1, ?2, ?3, 1, ?4, ?5 WHERE ?3 IS NULL OR EXISTS
                     (SELECT 1 FROM chat_threads WHERE project_id=?2 AND id=?3)",
                    params![new_id("plan"), project_id, thread_id, body, now],
                )?;
                if changed == 0 {
                    return Err(DbError::InvalidPlan(
                        "plan thread is unavailable in this project".into(),
                    ));
                }
            }
        }
        tx.commit()?;
        self.get_plan_draft(project_id, thread_id)?
            .ok_or_else(|| DbError::InvalidPlan("saved plan disappeared".into()))
    }

    pub fn save_plan_revision(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        body: &str,
    ) -> Result<PlanDraft, DbError> {
        let body = body.trim();
        if body.len() > 65536 {
            return Err(DbError::InvalidPlan("plan exceeds 64 KiB".into()));
        }
        if body.is_empty() {
            return Err(DbError::InvalidPlan("plan cannot be empty".into()));
        }
        let now = Utc::now();
        let changed = self.conn.execute(
            "INSERT INTO chat_plans(id, project_id, thread_id, revision, body, updated_at)
             SELECT ?1, ?2, ?3, 1, ?4, ?5 WHERE ?3 IS NULL OR EXISTS
             (SELECT 1 FROM chat_threads WHERE project_id=?2 AND id=?3)
             ON CONFLICT DO UPDATE SET revision=chat_plans.revision+1,
             body=excluded.body, approved_revision=NULL, executed_revision=NULL, updated_at=excluded.updated_at",
            params![
                new_id("plan"),
                project_id,
                thread_id,
                body,
                now.to_rfc3339()
            ],
        )?;
        if changed == 0 {
            return Err(DbError::InvalidPlan(
                "plan thread is unavailable in this project".into(),
            ));
        }
        self.get_plan_draft(project_id, thread_id)?
            .ok_or_else(|| DbError::InvalidPlan("saved plan disappeared".into()))
    }

    pub fn get_plan_draft(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
    ) -> Result<Option<PlanDraft>, DbError> {
        self.conn.query_row(
            "SELECT id, project_id, thread_id, revision, body, approved_revision, executed_revision, updated_at FROM chat_plans WHERE project_id=?1 AND thread_id IS ?2",
            params![project_id, thread_id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,i64>(3)?,r.get::<_,String>(4)?,r.get::<_,Option<i64>>(5)?,r.get::<_,Option<i64>>(6)?,r.get::<_,String>(7)?))
        ).optional()?.map(|(id,project_id,thread_id,revision,body,approved_revision,executed_revision,updated)| Ok(PlanDraft {
            id, project_id, thread_id, revision, body, approved_revision, executed_revision,
            updated_at: DateTime::parse_from_rfc3339(&updated).map_err(|e| DbError::InvalidPlan(e.to_string()))?.with_timezone(&Utc),
        })).transpose()
    }

    pub fn list_plan_drafts_for_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<PlanDraft>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, thread_id, revision, body, approved_revision, executed_revision, updated_at
             FROM chat_plans WHERE project_id=?1 ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![project_id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<i64>>(5)?,
                r.get::<_, Option<i64>>(6)?,
                r.get::<_, String>(7)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (
                id,
                project_id,
                thread_id,
                revision,
                body,
                approved_revision,
                executed_revision,
                updated,
            ) = row?;
            let updated_at = DateTime::parse_from_rfc3339(&updated)
                .map_err(|e| DbError::InvalidPlan(e.to_string()))?
                .with_timezone(&Utc);
            out.push(PlanDraft {
                id,
                project_id,
                thread_id,
                revision,
                body,
                approved_revision,
                executed_revision,
                updated_at,
            });
        }
        Ok(out)
    }

    pub fn list_plan_task_ids(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        revision: i64,
    ) -> Result<Vec<String>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT task_id FROM chat_plan_tasks
             WHERE project_id=?1 AND thread_id IS ?2 AND revision=?3
             ORDER BY step_index ASC",
        )?;
        let rows = stmt.query_map(params![project_id, thread_id, revision], |r| {
            r.get::<_, String>(0)
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn approve_plan_revision(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        revision: i64,
    ) -> Result<(), DbError> {
        let changed = self.conn.execute("UPDATE chat_plans SET approved_revision=revision WHERE project_id=?1 AND thread_id IS ?2 AND revision=?3", params![project_id, thread_id, revision])?;
        if changed == 1 {
            Ok(())
        } else {
            Err(DbError::InvalidPlan(
                "approval requires the current plan revision".into(),
            ))
        }
    }

    pub fn convert_approved_plan(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        revision: i64,
    ) -> Result<Vec<String>, DbError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let (plan_id, body): (String, String) = tx.query_row("SELECT id, body FROM chat_plans WHERE project_id=?1 AND thread_id IS ?2 AND revision=?3 AND approved_revision=?3 AND executed_revision IS NULL", params![project_id, thread_id, revision], |r| Ok((r.get(0)?, r.get(1)?))).optional()?.ok_or_else(|| DbError::InvalidPlan("approve the current, unexecuted revision before execution".into()))?;
        let plan: Vec<PlanTask> = serde_json::from_str(&body)
            .map_err(|e| DbError::InvalidPlan(format!("plan must be a JSON task list: {e}")))?;
        if plan.len() > 128 {
            return Err(DbError::InvalidPlan("at most 128 tasks per plan".into()));
        }
        if plan.is_empty() {
            return Err(DbError::InvalidPlan("plan must contain tasks".into()));
        }
        for task in &plan {
            if task.title.trim().is_empty() || task.depends_on.iter().any(|i| *i >= plan.len()) {
                return Err(DbError::InvalidPlan(
                    "task titles and dependency indexes must be valid".into(),
                ));
            }
        }
        validate_acyclic(&plan)?;
        let now = Utc::now().to_rfc3339();
        let mut ids = Vec::with_capacity(plan.len());
        let (agent, model) = self.get_project_defaults(project_id)?;
        for (idx, task) in plan.iter().enumerate() {
            let id = new_id("task");
            tx.execute("INSERT INTO tasks(id, project_id, title, description, kind, status, created_at, updated_at,assigned_agent,model) VALUES(?1,?2,?3,?4,'task','backlog',?5,?5,?6,?7)", params![id, project_id, task.title.trim(), task.description, now,agent,model])?;
            tx.execute(
                "INSERT INTO chat_plan_tasks(project_id, thread_id, plan_id, revision, step_index, task_id) VALUES(?1,?2,?3,?4,?5,?6)",
                params![project_id, thread_id, plan_id, revision, idx as i64, id],
            )?;
            ids.push(id);
        }
        for (i, task) in plan.iter().enumerate() {
            for dep in &task.depends_on {
                if *dep == i {
                    return Err(DbError::InvalidPlan("task cannot depend on itself".into()));
                }
                tx.execute(
                    "INSERT INTO task_dependencies(task_id, prerequisite_id) VALUES(?1,?2)",
                    params![ids[i], ids[*dep]],
                )?;
            }
        }
        tx.execute(
            "UPDATE chat_plans SET executed_revision=?3 WHERE project_id=?1 AND thread_id IS ?2",
            params![project_id, thread_id, revision],
        )?;
        tx.commit()?;
        Ok(ids)
    }
}

fn validate_acyclic(plan: &[PlanTask]) -> Result<(), DbError> {
    fn visit(i: usize, plan: &[PlanTask], marks: &mut [u8]) -> bool {
        if marks[i] == 1 {
            return false;
        }
        if marks[i] == 2 {
            return true;
        }
        marks[i] = 1;
        for d in &plan[i].depends_on {
            if *d < plan.len() && !visit(*d, plan, marks) {
                return false;
            }
        }
        marks[i] = 2;
        true
    }
    let mut marks = vec![0; plan.len()];
    if (0..plan.len()).all(|i| visit(i, plan, &mut marks)) {
        Ok(())
    } else {
        Err(DbError::InvalidPlan(
            "task dependencies contain a cycle".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_core::DEFAULT_PROJECT_ID;

    #[test]
    fn plan_mode_reopen_reject_stale_and_execute_once_per_revision() {
        let root = std::env::temp_dir().join(new_id("plan-mode"));
        let db = Database::open(&root).expect("open");
        db.ensure_default_project("p", "/tmp").expect("project");
        let body = r#"[{"title":"Task"}]"#;
        db.save_plan_revision(DEFAULT_PROJECT_ID, None, body)
            .expect("save");
        drop(db);
        let db = Database::open(&root).expect("reopen");
        for version in 1..=2 {
            assert!(
                db.approve_plan_revision(DEFAULT_PROJECT_ID, None, version - 1)
                    .is_err()
            );
            db.approve_plan_revision(DEFAULT_PROJECT_ID, None, version)
                .expect("approve");
            db.convert_approved_plan(DEFAULT_PROJECT_ID, None, version)
                .expect("convert");
            assert!(
                db.convert_approved_plan(DEFAULT_PROJECT_ID, None, version)
                    .is_err()
            );
            db.save_plan_revision(DEFAULT_PROJECT_ID, None, body)
                .expect("next version");
        }
        assert_eq!(db.list_tasks().expect("tasks").len(), 2);
        drop(db);
        std::fs::remove_file(root).expect("cleanup");
    }

    #[test]
    fn plan_revisions_are_thread_scoped_and_approval_is_invalidated() {
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("test", "/tmp").expect("project");
        let a = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "a")
            .expect("thread");
        let b = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "b")
            .expect("thread");
        let first = db
            .save_plan_revision(DEFAULT_PROJECT_ID, Some(&a.id), "[]")
            .expect("save");
        db.approve_plan_revision(DEFAULT_PROJECT_ID, Some(&a.id), first.revision)
            .expect("approve");
        let second = db
            .save_plan_revision(DEFAULT_PROJECT_ID, Some(&a.id), "[]")
            .expect("save second");
        assert_eq!(second.revision, 2);
        assert_eq!(second.approved_revision, None);
        assert!(
            db.get_plan_draft(DEFAULT_PROJECT_ID, Some(&b.id))
                .expect("load")
                .is_none()
        );
        assert_eq!(
            db.save_plan_revision(DEFAULT_PROJECT_ID, None, "main one")
                .expect("main first")
                .revision,
            1
        );
        assert_eq!(
            db.save_plan_revision(DEFAULT_PROJECT_ID, None, "main two")
                .expect("main second")
                .revision,
            2
        );
    }

    #[test]
    fn conversion_requires_approval_and_is_atomic_for_invalid_dependencies() {
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("test", "/tmp").expect("project");
        let thread = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "a")
            .expect("thread");
        let body = r#"[{"title":"one","depends_on":[1]},{"title":"two","depends_on":[0]}]"#;
        let draft = db
            .save_plan_revision(DEFAULT_PROJECT_ID, Some(&thread.id), body)
            .expect("save");
        assert!(
            db.convert_approved_plan(DEFAULT_PROJECT_ID, Some(&thread.id), draft.revision)
                .is_err()
        );
        db.approve_plan_revision(DEFAULT_PROJECT_ID, Some(&thread.id), draft.revision)
            .expect("approve");
        assert!(
            db.convert_approved_plan(DEFAULT_PROJECT_ID, Some(&thread.id), draft.revision)
                .is_err()
        );
        assert!(db.list_tasks().expect("tasks").is_empty());
    }

    #[test]
    fn plan_fenced_save_and_task_link_mapping_work_atomically() {
        let db = Database::open_in_memory().expect("db");
        db.ensure_default_project("test", "/tmp").expect("project");
        let thread = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "checkout")
            .expect("thread");

        let body1 =
            r#"[{"title":"Add retry policy"},{"title":"Show retry status","depends_on":[0]}]"#;
        let rev1 = db
            .save_plan_revision_fenced(DEFAULT_PROJECT_ID, Some(&thread.id), None, body1)
            .expect("rev1");
        assert_eq!(rev1.revision, 1);
        assert_eq!(rev1.executed_revision, None);

        // Dual-window conflict: saving with None or stale revision fails
        assert!(
            db.save_plan_revision_fenced(DEFAULT_PROJECT_ID, Some(&thread.id), None, body1)
                .is_err()
        );
        let rev2 = db
            .save_plan_revision_fenced(
                DEFAULT_PROJECT_ID,
                Some(&thread.id),
                Some(rev1.revision),
                body1,
            )
            .expect("rev2");
        assert_eq!(rev2.revision, 2);
        assert!(
            db.save_plan_revision_fenced(
                DEFAULT_PROJECT_ID,
                Some(&thread.id),
                Some(rev1.revision),
                body1
            )
            .is_err()
        );

        db.approve_plan_revision(DEFAULT_PROJECT_ID, Some(&thread.id), rev2.revision)
            .expect("approve");
        let created_ids = db
            .convert_approved_plan(DEFAULT_PROJECT_ID, Some(&thread.id), rev2.revision)
            .expect("convert");
        assert_eq!(created_ids.len(), 2);

        let loaded = db
            .get_plan_draft(DEFAULT_PROJECT_ID, Some(&thread.id))
            .expect("load")
            .expect("exists");
        assert_eq!(loaded.executed_revision, Some(2));
        let mapped = db
            .list_plan_task_ids(DEFAULT_PROJECT_ID, Some(&thread.id), 2)
            .expect("mapped");
        assert_eq!(mapped, created_ids);
        assert_eq!(
            db.list_plan_drafts_for_project(DEFAULT_PROJECT_ID)
                .expect("list")
                .len(),
            1
        );
    }
}
