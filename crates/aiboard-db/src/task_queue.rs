use chrono::Utc;
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{Database, DbError};

#[derive(Debug)]
pub struct TaskRunArtifact {
    pub isolated: bool,
    pub patch: Vec<u8>,
}

impl Database {
    pub fn insert_task_run_with_artifact(
        &self,
        run: &aiboard_core::RunRecord,
        isolated: bool,
        patch: Option<&[u8]>,
    ) -> Result<(), DbError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        self.insert_run(run)?;
        if isolated || patch.is_some() {
            self.save_task_run_artifact(&run.id, isolated, patch.unwrap_or_default())?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn init_task_queue(&self) -> Result<(), DbError> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS task_dependencies (
                task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
                prerequisite_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE RESTRICT,
                PRIMARY KEY (task_id, prerequisite_id)
             );
             CREATE INDEX IF NOT EXISTS idx_task_prerequisite
             ON task_dependencies(prerequisite_id);
             CREATE TABLE IF NOT EXISTS task_run_queue (
                position INTEGER PRIMARY KEY AUTOINCREMENT,
                task_id TEXT NOT NULL UNIQUE REFERENCES tasks(id) ON DELETE CASCADE
             );
             CREATE TABLE IF NOT EXISTS task_run_artifacts (
                run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
                isolated INTEGER NOT NULL CHECK (isolated IN (0, 1)),
                patch BLOB NOT NULL
             );",
        )?;
        Ok(())
    }

    pub fn task_dependencies(&self, task_id: &str) -> Result<Vec<String>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT prerequisite_id FROM task_dependencies WHERE task_id = ?1
             ORDER BY prerequisite_id",
        )?;
        let ids = statement.query_map([task_id], |row| row.get(0))?;
        Ok(ids.collect::<Result<_, _>>()?)
    }

    pub fn set_task_dependencies(
        &self,
        task_id: &str,
        prerequisites: &[String],
    ) -> Result<(), DbError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let project: Option<String> = tx
            .query_row(
                "SELECT project_id FROM tasks WHERE id = ?1 AND kind = 'task'",
                [task_id],
                |row| row.get(0),
            )
            .optional()?;
        let Some(project) = project else {
            return Err(DbError::InvalidTaskDependency(task_id.to_owned()));
        };
        tx.execute(
            "DELETE FROM task_dependencies WHERE task_id = ?1",
            [task_id],
        )?;
        for prerequisite in prerequisites {
            let valid: bool = tx.query_row(
                "SELECT EXISTS (
                    SELECT 1 FROM tasks
                    WHERE id = ?1 AND project_id = ?2 AND kind = 'task'
                 )",
                params![prerequisite, project],
                |row| row.get(0),
            )?;
            if !valid {
                return Err(DbError::InvalidTaskDependency(prerequisite.clone()));
            }
            let cyclic: bool = tx.query_row(
                "WITH RECURSIVE ancestors(id) AS (
                    SELECT ?1
                    UNION
                    SELECT d.prerequisite_id
                    FROM task_dependencies d JOIN ancestors a ON d.task_id = a.id
                 )
                 SELECT EXISTS (SELECT 1 FROM ancestors WHERE id = ?2)",
                params![prerequisite, task_id],
                |row| row.get(0),
            )?;
            if cyclic {
                return Err(DbError::TaskDependencyCycle);
            }
            tx.execute(
                "INSERT OR IGNORE INTO task_dependencies (task_id, prerequisite_id)
                 VALUES (?1, ?2)",
                params![task_id, prerequisite],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn task_has_unfinished_dependencies(&self, task_id: &str) -> Result<bool, DbError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM task_dependencies d JOIN tasks t ON t.id = d.prerequisite_id
                WHERE d.task_id = ?1 AND t.status <> 'done'
             )",
            [task_id],
            |row| row.get(0),
        )?)
    }

    pub fn enqueue_task(&self, task_id: &str) -> Result<bool, DbError> {
        Ok(self.conn.execute(
            "INSERT OR IGNORE INTO task_run_queue (task_id)
             SELECT id FROM tasks WHERE id = ?1 AND kind = 'task'
                AND status IN ('backlog', 'in_progress')",
            [task_id],
        )? == 1)
    }

    pub fn requeue_isolated_task(&self, task_id: &str) -> Result<bool, DbError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let eligible = tx.execute(
            "UPDATE tasks SET status = 'in_progress', updated_at = ?1
             WHERE id = ?2 AND kind = 'task' AND status <> 'done'",
            params![Utc::now().to_rfc3339(), task_id],
        )? == 1;
        if eligible {
            self.enqueue_task(task_id)?;
        }
        tx.commit()?;
        Ok(eligible)
    }

    pub fn remove_queued_task(&self, task_id: &str) -> Result<bool, DbError> {
        Ok(self
            .conn
            .execute("DELETE FROM task_run_queue WHERE task_id = ?1", [task_id])?
            == 1)
    }

    pub fn is_task_queued(&self, task_id: &str) -> Result<bool, DbError> {
        Ok(self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM task_run_queue WHERE task_id = ?1)",
            [task_id],
            |row| row.get(0),
        )?)
    }

    pub fn list_queued_tasks(&self) -> Result<Vec<String>, DbError> {
        let mut statement = self
            .conn
            .prepare("SELECT task_id FROM task_run_queue ORDER BY position")?;
        let ids = statement.query_map([], |row| row.get(0))?;
        Ok(ids.collect::<Result<_, _>>()?)
    }

    pub fn list_ready_queued_tasks(&self) -> Result<Vec<String>, DbError> {
        let mut statement = self.conn.prepare(
            "SELECT q.task_id FROM task_run_queue q JOIN tasks t ON t.id = q.task_id
             WHERE t.kind = 'task' AND t.status IN ('backlog', 'in_progress')
               AND NOT EXISTS (
                   SELECT 1 FROM task_dependencies d
                   JOIN tasks p ON p.id = d.prerequisite_id
                   WHERE d.task_id = q.task_id AND p.status <> 'done'
               )
             ORDER BY q.position",
        )?;
        let ids = statement.query_map([], |row| row.get(0))?;
        Ok(ids.collect::<Result<_, _>>()?)
    }

    pub fn claim_queued_task(&self, task_id: &str) -> Result<bool, DbError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let changed = tx.execute(
            "UPDATE tasks SET status = 'in_progress', updated_at = ?1
             WHERE id = ?2 AND kind = 'task' AND status IN ('backlog', 'in_progress')
               AND EXISTS (SELECT 1 FROM task_run_queue WHERE task_id = ?2)
               AND NOT EXISTS (
                   SELECT 1 FROM task_dependencies d
                   JOIN tasks p ON p.id = d.prerequisite_id
                   WHERE d.task_id = ?2 AND p.status <> 'done'
               )",
            params![Utc::now().to_rfc3339(), task_id],
        )? == 1;
        if changed {
            tx.execute("DELETE FROM task_run_queue WHERE task_id = ?1", [task_id])?;
        }
        tx.commit()?;
        Ok(changed)
    }

    pub fn save_task_run_artifact(
        &self,
        run_id: &str,
        isolated: bool,
        patch: &[u8],
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO task_run_artifacts (run_id, isolated, patch) VALUES (?1, ?2, ?3)",
            params![run_id, isolated, patch],
        )?;
        Ok(())
    }

    pub fn task_run_artifact(&self, run_id: &str) -> Result<Option<TaskRunArtifact>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT isolated, patch FROM task_run_artifacts WHERE run_id = ?1",
                [run_id],
                |row| {
                    Ok(TaskRunArtifact {
                        isolated: row.get(0)?,
                        patch: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }
}

#[cfg(test)]
mod tests {
    use aiboard_core::{DEFAULT_PROJECT_ID, Project, Task, TaskStatus};

    use crate::Database;

    #[test]
    fn task_queue_persists_and_only_releases_tasks_with_done_dependencies() {
        let directory = std::env::temp_dir().join(aiboard_core::new_id("queue-test"));
        let path = directory.join("test.db");
        let db = Database::open(&path).expect("database");
        db.ensure_default_project("Test", ".")
            .expect("default project");
        let prerequisite = Task::new("Prerequisite", "", "agy", "implementer");
        let dependent = Task::new("Dependent", "", "agy", "implementer");
        db.insert_task(&prerequisite).expect("prerequisite");
        db.insert_task(&dependent).expect("dependent");
        db.set_task_dependencies(&dependent.id, std::slice::from_ref(&prerequisite.id))
            .expect("dependency");
        assert!(
            db.set_task_dependencies(&prerequisite.id, std::slice::from_ref(&dependent.id))
                .is_err()
        );
        assert!(db.enqueue_task(&dependent.id).expect("queued"));
        assert!(!db.enqueue_task(&dependent.id).expect("already queued"));
        assert!(db.list_ready_queued_tasks().expect("ready").is_empty());
        drop(db);
        let db = Database::open(&path).expect("reopen");
        assert!(db.is_task_queued(&dependent.id).expect("stored queue row"));
        db.update_task_status(&prerequisite.id, TaskStatus::Review)
            .expect("review");
        assert!(db.list_ready_queued_tasks().expect("ready").is_empty());
        db.update_task_status(&prerequisite.id, TaskStatus::Done)
            .expect("done");
        assert_eq!(
            db.list_ready_queued_tasks().expect("ready"),
            vec![dependent.id.clone()]
        );
        assert!(db.claim_queued_task(&dependent.id).expect("claim once"));
        assert!(
            !db.claim_queued_task(&dependent.id)
                .expect("no duplicate claim")
        );
        assert_eq!(
            db.get_task(&dependent.id)
                .expect("task")
                .expect("present")
                .status,
            TaskStatus::InProgress
        );
        drop(db);
        std::fs::remove_dir_all(directory).expect("remove temporary db");
    }

    #[test]
    fn task_queue_rejects_other_projects_and_preserves_prerequisites() {
        let db = Database::open_in_memory().expect("database");
        db.ensure_default_project("First", ".")
            .expect("default project");
        let second = Project::new("Second", ".");
        db.insert_project(&second).expect("second project");
        let mut other = Task::new("Other", "", "agy", "implementer");
        other.project_id = second.id;
        let task = Task::new("Task", "", "agy", "implementer");
        let prerequisite = Task::new("Prerequisite", "", "agy", "implementer");
        for task in [&other, &task, &prerequisite] {
            db.insert_task(task).expect("task");
        }
        assert_eq!(task.project_id, DEFAULT_PROJECT_ID);
        assert!(db.set_task_dependencies(&task.id, &[other.id]).is_err());
        db.set_task_dependencies(&task.id, std::slice::from_ref(&prerequisite.id))
            .expect("dependency");
        assert!(db.delete_task(&prerequisite.id).is_err());
        db.set_task_dependencies(&task.id, &[])
            .expect("remove dependency");
        db.delete_task(&prerequisite.id)
            .expect("delete after removal");
    }
}
