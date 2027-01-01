use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

use crate::{Database, DbError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentReviewSettings {
    pub enabled: bool,
    pub planner_agent: String,
    pub planner_model: String,
    pub implementer_agent: String,
    pub implementer_model: String,
    pub reviewer_agent: String,
    pub reviewer_model: String,
    pub max_revisions: u8,
    pub timeout_secs: u64,
}

impl Default for AgentReviewSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            planner_agent: "codex".into(),
            planner_model: String::new(),
            implementer_agent: "claude".into(),
            implementer_model: String::new(),
            reviewer_agent: "codex".into(),
            reviewer_model: String::new(),
            max_revisions: 2,
            timeout_secs: 300,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentReviewAttempt {
    pub attempt_id: String,
    pub task_id: String,
    pub diff_hash: String,
    pub status: String,
    pub planner_output: String,
    pub reviewer_output: String,
    pub findings: Value,
    pub revisions: u8,
    pub updated_at: String,
}

impl Database {
    pub(crate) fn init_agent_review(&self) -> Result<(), DbError> {
        self.conn.execute_batch("CREATE INDEX IF NOT EXISTS idx_agent_review_task ON agent_review_attempts(task_id, updated_at DESC);")?;
        Ok(())
    }

    pub fn agent_review_settings(&self, project_id: &str) -> Result<AgentReviewSettings, DbError> {
        let row = self.conn.query_row(
            "SELECT enabled, planner_agent, planner_model, implementer_agent, implementer_model, reviewer_agent, reviewer_model, max_revisions, timeout_secs FROM agent_review_settings WHERE project_id = ?1",
            [project_id],
            |row| Ok(AgentReviewSettings { enabled: row.get::<_, i64>(0)? != 0, planner_agent: row.get(1)?, planner_model: row.get(2)?, implementer_agent: row.get(3)?, implementer_model: row.get(4)?, reviewer_agent: row.get(5)?, reviewer_model: row.get(6)?, max_revisions: row.get::<_, i64>(7)?.clamp(0, 2) as u8, timeout_secs: row.get::<_, i64>(8)?.clamp(1, 3600) as u64 }),
        ).optional()?;
        Ok(row.unwrap_or_default())
    }

    pub fn set_agent_review_settings(
        &self,
        project_id: &str,
        settings: &AgentReviewSettings,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO agent_review_settings(project_id, enabled, planner_agent, planner_model, implementer_agent, implementer_model, reviewer_agent, reviewer_model, max_revisions, timeout_secs) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) ON CONFLICT(project_id) DO UPDATE SET enabled=excluded.enabled, planner_agent=excluded.planner_agent, planner_model=excluded.planner_model, implementer_agent=excluded.implementer_agent, implementer_model=excluded.implementer_model, reviewer_agent=excluded.reviewer_agent, reviewer_model=excluded.reviewer_model, max_revisions=excluded.max_revisions, timeout_secs=excluded.timeout_secs",
            params![project_id, i64::from(settings.enabled), settings.planner_agent, settings.planner_model, settings.implementer_agent, settings.implementer_model, settings.reviewer_agent, settings.reviewer_model, settings.max_revisions.min(2), settings.timeout_secs.clamp(1, 3600)],
        )?;
        Ok(())
    }

    pub fn save_agent_review_attempt(&self, attempt: &AgentReviewAttempt) -> Result<(), DbError> {
        let findings = serde_json::to_string(&attempt.findings)?;
        self.conn.execute(
            "INSERT INTO agent_review_attempts(attempt_id, task_id, diff_hash, status, planner_output, reviewer_output, findings_json, revisions, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9) ON CONFLICT(attempt_id) DO UPDATE SET diff_hash=excluded.diff_hash, status=excluded.status, planner_output=excluded.planner_output, reviewer_output=excluded.reviewer_output, findings_json=excluded.findings_json, revisions=excluded.revisions, updated_at=excluded.updated_at",
            params![attempt.attempt_id, attempt.task_id, attempt.diff_hash, attempt.status, attempt.planner_output, attempt.reviewer_output, findings, attempt.revisions.min(2), Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    pub fn agent_review_attempt(
        &self,
        attempt_id: &str,
    ) -> Result<Option<AgentReviewAttempt>, DbError> {
        let row = self.conn.query_row(
            "SELECT attempt_id, task_id, diff_hash, status, planner_output, reviewer_output, findings_json, revisions, updated_at FROM agent_review_attempts WHERE attempt_id=?1",
            [attempt_id],
            |row| {
                let findings: String = row.get(6)?;
                Ok(AgentReviewAttempt { attempt_id: row.get(0)?, task_id: row.get(1)?, diff_hash: row.get(2)?, status: row.get(3)?, planner_output: row.get(4)?, reviewer_output: row.get(5)?, findings: serde_json::from_str(&findings).unwrap_or(Value::Null), revisions: row.get::<_, i64>(7)?.clamp(0, 2) as u8, updated_at: row.get(8)? })
            },
        ).optional()?;
        Ok(row)
    }

    pub fn latest_agent_review_attempt(
        &self,
        task_id: &str,
    ) -> Result<Option<AgentReviewAttempt>, DbError> {
        let id = self.conn.query_row("SELECT attempt_id FROM agent_review_attempts WHERE task_id=?1 ORDER BY updated_at DESC LIMIT 1", [task_id], |row| row.get::<_, String>(0)).optional()?;
        id.map(|id| self.agent_review_attempt(&id))
            .transpose()
            .map(Option::flatten)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_core::{Task, TaskKind, TaskStatus, new_id};

    #[test]
    fn review_settings_are_opt_in_and_attempt_findings_survive_reopen() {
        let tmp = tempfile::tempdir().expect("temp db");
        let path = tmp.path().join("board.db");
        let db = Database::open(&path).expect("open");
        db.ensure_default_project("review", "/tmp/review")
            .expect("project");
        let settings = db
            .agent_review_settings("proj-default")
            .expect("default settings");
        assert!(!settings.enabled);
        db.set_agent_review_settings(
            "proj-default",
            &AgentReviewSettings {
                enabled: true,
                max_revisions: u8::MAX,
                timeout_secs: 0,
                ..settings
            },
        )
        .expect("save settings");
        let settings = db
            .agent_review_settings("proj-default")
            .expect("reload settings");
        assert!(settings.enabled);
        assert_eq!(settings.max_revisions, 2);
        assert_eq!(settings.timeout_secs, 1);
        let task = Task {
            id: new_id("task"),
            project_id: "proj-default".into(),
            title: "review me".into(),
            description: String::new(),
            kind: TaskKind::Task,
            status: TaskStatus::Review,
            assigned_agent: "claude".into(),
            model: String::new(),
            skill: String::new(),
            attachments: vec![],
            role: "implementer".into(),
            proposal_id: None,
            parent_task_id: None,
            subtask_order: 0,
            created_at: Utc::now(),
            updated_at: Utc::now(),
        };
        db.insert_task(&task).expect("task");
        let run = aiboard_core::RunRecord {
            id: new_id("run"),
            task_id: task.id.clone(),
            agent: "claude".into(),
            model: String::new(),
            role: "implementer".into(),
            attempt: 1,
            status: aiboard_core::RunStatus::Passed,
            first_pass: true,
            exit_code: Some(0),
            duration_ms: 1,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: None,
            log_excerpt: String::new(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
        };
        db.insert_run(&run).expect("run");
        let record = AgentReviewAttempt {
            attempt_id: run.id.clone(),
            task_id: task.id.clone(),
            diff_hash: "sha256:test".into(),
            status: "findings".into(),
            planner_output: "plan".into(),
            reviewer_output: "review".into(),
            findings: serde_json::json!([{"file":"src/lib.rs","line":2}]),
            revisions: 2,
            updated_at: Utc::now().to_rfc3339(),
        };
        db.save_agent_review_attempt(&record).expect("save review");
        drop(db);
        let db = Database::open(&path).expect("reopen");
        let stored = db
            .agent_review_attempt(&run.id)
            .expect("read")
            .expect("row");
        assert_eq!(stored.diff_hash, "sha256:test");
        assert_eq!(stored.findings[0]["file"], "src/lib.rs");
        assert_eq!(stored.revisions, 2);
    }
}
