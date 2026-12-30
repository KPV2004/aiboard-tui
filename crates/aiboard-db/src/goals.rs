use std::str::FromStr;

use aiboard_core::{
    A2aVerdict, Goal, GoalAuditEvent, GoalStatus, GoalVerification, LoopBudgetPolicy,
};
use chrono::Utc;
use rusqlite::{OptionalExtension, Row, params};

use crate::{Database, DbError, parse_utc};

pub(crate) const GOAL_SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS rsi_goals (
    id                      TEXT PRIMARY KEY,
    project_id              TEXT NOT NULL DEFAULT 'proj-default',
    title                   TEXT NOT NULL,
    objective               TEXT NOT NULL DEFAULT '',
    verify_cmd              TEXT NOT NULL,
    heldout_verify_cmd      TEXT,
    agent                   TEXT NOT NULL DEFAULT 'agy',
    model                   TEXT NOT NULL DEFAULT '',
    status                  TEXT NOT NULL DEFAULT 'pending',
    budget_json             TEXT NOT NULL DEFAULT '{}',
    state_version           INTEGER NOT NULL DEFAULT 1,
    resume_epoch            INTEGER NOT NULL DEFAULT 0,
    current_iteration       INTEGER NOT NULL DEFAULT 0,
    consecutive_failures    INTEGER NOT NULL DEFAULT 0,
    heldout_failures        INTEGER NOT NULL DEFAULT 0,
    lease_owner             TEXT,
    worktree_path           TEXT,
    pre_run_base_sha        TEXT,
    verified_tree_hash      TEXT,
    protected_manifest_json TEXT NOT NULL DEFAULT '{}',
    pending_question        TEXT,
    stop_reason             TEXT,
    created_at              TEXT NOT NULL,
    updated_at              TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS goal_verifications (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    goal_id         TEXT NOT NULL REFERENCES rsi_goals(id) ON DELETE CASCADE,
    resume_epoch    INTEGER NOT NULL DEFAULT 0,
    iteration_index INTEGER NOT NULL DEFAULT 0,
    verify_passed   INTEGER NOT NULL DEFAULT 0,
    heldout_passed  INTEGER,
    a2a_verdict     TEXT NOT NULL DEFAULT 'skipped',
    tree_hash       TEXT NOT NULL DEFAULT '',
    error_sig       TEXT NOT NULL DEFAULT '',
    summary         TEXT NOT NULL DEFAULT '',
    duration_ms     INTEGER NOT NULL DEFAULT 0,
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS goal_audit_events (
    id            INTEGER PRIMARY KEY AUTOINCREMENT,
    goal_id       TEXT NOT NULL REFERENCES rsi_goals(id) ON DELETE CASCADE,
    actor         TEXT NOT NULL,
    action        TEXT NOT NULL,
    from_status   TEXT NOT NULL,
    to_status     TEXT NOT NULL,
    state_version INTEGER NOT NULL,
    detail        TEXT NOT NULL DEFAULT '',
    created_at    TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_rsi_goals_project ON rsi_goals(project_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_goal_verifications_goal ON goal_verifications(goal_id, resume_epoch, iteration_index);
CREATE INDEX IF NOT EXISTS idx_goal_audit_goal ON goal_audit_events(goal_id, id DESC);
"#;

pub struct GoalTransitionRequest<'a> {
    pub goal_id: &'a str,
    pub expected_state_version: i64,
    pub expected_tree_hash: Option<&'a str>,
    pub new_status: GoalStatus,
    pub bump_resume_epoch: bool,
    pub actor: &'a str,
    pub action: &'a str,
    pub detail: &'a str,
}

pub struct GoalAuditInput<'a> {
    pub goal_id: &'a str,
    pub actor: &'a str,
    pub action: &'a str,
    pub from_status: &'a str,
    pub to_status: &'a str,
    pub state_version: i64,
    pub detail: &'a str,
}

impl Database {
    pub(crate) fn init_goal_migrations(&self) -> Result<(), DbError> {
        self.conn.execute_batch(GOAL_SCHEMA_SQL)?;

        // Additive columns on tasks for Goal-scoped deduplication & lineage
        self.ensure_column(
            "tasks",
            "goal_id",
            "ALTER TABLE tasks ADD COLUMN goal_id TEXT",
        )?;
        self.ensure_column(
            "tasks",
            "resume_epoch",
            "ALTER TABLE tasks ADD COLUMN resume_epoch INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "tasks",
            "iteration_index",
            "ALTER TABLE tasks ADD COLUMN iteration_index INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "tasks",
            "attempt",
            "ALTER TABLE tasks ADD COLUMN attempt INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "tasks",
            "fingerprint",
            "ALTER TABLE tasks ADD COLUMN fingerprint TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "tasks",
            "idempotency_key",
            "ALTER TABLE tasks ADD COLUMN idempotency_key TEXT",
        )?;
        self.ensure_column(
            "tasks",
            "payload_hash",
            "ALTER TABLE tasks ADD COLUMN payload_hash TEXT NOT NULL DEFAULT ''",
        )?;
        self.conn.execute_batch(
            "CREATE UNIQUE INDEX IF NOT EXISTS idx_tasks_goal_iter_attempt
             ON tasks(goal_id, resume_epoch, iteration_index, attempt)
             WHERE goal_id IS NOT NULL;
             CREATE UNIQUE INDEX IF NOT EXISTS idx_tasks_goal_idempotency
             ON tasks(goal_id, idempotency_key)
             WHERE goal_id IS NOT NULL AND idempotency_key IS NOT NULL;",
        )?;

        // Additive columns on projects for default agent/model
        self.ensure_column(
            "projects",
            "default_agent",
            "ALTER TABLE projects ADD COLUMN default_agent TEXT NOT NULL DEFAULT 'agy'",
        )?;
        self.ensure_column(
            "projects",
            "default_model",
            "ALTER TABLE projects ADD COLUMN default_model TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "projects",
            "routing_json",
            "ALTER TABLE projects ADD COLUMN routing_json TEXT NOT NULL DEFAULT '{}'",
        )?;

        // Additive project_id columns on RSI tables (Audit fix)
        for table in [
            "run_events",
            "rsi_proposals",
            "harness_versions",
            "golden_tasks",
        ] {
            self.ensure_column(
                table,
                "project_id",
                &format!(
                    "ALTER TABLE {table} ADD COLUMN project_id TEXT NOT NULL DEFAULT 'proj-default'"
                ),
            )?;
        }

        Ok(())
    }

    pub fn get_project_default_agent(&self, project_id: &str) -> Result<String, DbError> {
        Ok(self.get_project_defaults(project_id)?.0)
    }

    pub fn get_project_defaults(&self, project_id: &str) -> Result<(String, String), DbError> {
        let row: Option<(String, String)> = self
            .conn
            .query_row(
                "SELECT default_agent, default_model FROM projects WHERE id = ?1",
                params![project_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            Some((agent, model)) if !agent.trim().is_empty() => Ok((agent, model)),
            Some((_, model)) => Ok(("agy".to_string(), model)),
            None => Ok(("agy".to_string(), String::new())),
        }
    }

    pub fn set_project_defaults(
        &self,
        project_id: &str,
        default_agent: &str,
        default_model: &str,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE projects SET default_agent = ?2, default_model = ?3 WHERE id = ?1",
            params![project_id, default_agent, default_model],
        )?;
        Ok(())
    }

    pub fn get_project_routing(&self, project_id: &str) -> Result<String, DbError> {
        let value = self
            .conn
            .query_row(
                "SELECT routing_json FROM projects WHERE id = ?1",
                params![project_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.unwrap_or_else(|| "{}".to_string()))
    }

    pub fn set_project_routing(&self, project_id: &str, routing_json: &str) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE projects SET routing_json = ?2 WHERE id = ?1",
            params![project_id, routing_json],
        )?;
        Ok(())
    }

    pub fn update_goal_agent_model(
        &self,
        goal_id: &str,
        agent: &str,
        model: &str,
    ) -> Result<(), DbError> {
        let now = Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE rsi_goals SET agent = ?2, model = ?3, updated_at = ?4 WHERE id = ?1",
            params![goal_id, agent, model, now],
        )?;
        Ok(())
    }

    pub fn update_goal_details(
        &self,
        goal_id: &str,
        title: &str,
        objective: &str,
        verify_cmd: &str,
    ) -> Result<(), DbError> {
        let now = Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE rsi_goals SET title = ?2, objective = ?3, verify_cmd = ?4, updated_at = ?5 WHERE id = ?1",
            params![goal_id, title, objective, verify_cmd, now],
        )?;
        Ok(())
    }

    pub fn delete_goal(&self, goal_id: &str) -> Result<(), DbError> {
        self.conn.execute(
            "DELETE FROM goal_verifications WHERE goal_id = ?1",
            params![goal_id],
        )?;
        self.conn.execute(
            "DELETE FROM goal_audit_events WHERE goal_id = ?1",
            params![goal_id],
        )?;
        self.conn
            .execute("DELETE FROM rsi_goals WHERE id = ?1", params![goal_id])?;
        Ok(())
    }

    pub fn insert_goal(&self, goal: &Goal) -> Result<(), DbError> {
        let budget_json = serde_json::to_string(&goal.budget)?;
        self.conn.execute(
            "INSERT INTO rsi_goals (
                id, project_id, title, objective, verify_cmd, heldout_verify_cmd,
                agent, model, status, budget_json, state_version, resume_epoch,
                current_iteration, consecutive_failures, heldout_failures,
                lease_owner, worktree_path, pre_run_base_sha, verified_tree_hash,
                protected_manifest_json, pending_question, stop_reason, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6,
                ?7, ?8, ?9, ?10, ?11, ?12,
                ?13, ?14, ?15,
                ?16, ?17, ?18, ?19,
                ?20, ?21, ?22, ?23, ?24
             )",
            params![
                goal.id,
                goal.project_id,
                goal.title,
                goal.objective,
                goal.verify_cmd,
                goal.heldout_verify_cmd,
                goal.agent,
                goal.model,
                goal.status.as_str(),
                budget_json,
                goal.state_version,
                goal.resume_epoch,
                i64::from(goal.current_iteration),
                i64::from(goal.consecutive_failures),
                i64::from(goal.heldout_failures),
                goal.lease_owner,
                goal.worktree_path,
                goal.pre_run_base_sha,
                goal.verified_tree_hash,
                goal.protected_manifest_json,
                goal.pending_question,
                goal.stop_reason,
                goal.created_at.to_rfc3339(),
                goal.updated_at.to_rfc3339(),
            ],
        )?;
        self.insert_goal_audit_event(&GoalAuditInput {
            goal_id: &goal.id,
            actor: "system",
            action: "create",
            from_status: "none",
            to_status: goal.status.as_str(),
            state_version: goal.state_version,
            detail: &goal.title,
        })?;
        Ok(())
    }

    pub fn get_goal(&self, id: &str) -> Result<Option<Goal>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, objective, verify_cmd, heldout_verify_cmd,
                    agent, model, status, budget_json, state_version, resume_epoch,
                    current_iteration, consecutive_failures, heldout_failures,
                    lease_owner, worktree_path, pre_run_base_sha, verified_tree_hash,
                    protected_manifest_json, pending_question, stop_reason, created_at, updated_at
             FROM rsi_goals WHERE id = ?1",
        )?;
        let row = stmt.query_row(params![id], goal_from_row).optional()?;
        match row {
            Some(res) => Ok(Some(res?)),
            None => Ok(None),
        }
    }

    pub fn list_goals_for_project(&self, project_id: &str) -> Result<Vec<Goal>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, objective, verify_cmd, heldout_verify_cmd,
                    agent, model, status, budget_json, state_version, resume_epoch,
                    current_iteration, consecutive_failures, heldout_failures,
                    lease_owner, worktree_path, pre_run_base_sha, verified_tree_hash,
                    protected_manifest_json, pending_question, stop_reason, created_at, updated_at
             FROM rsi_goals WHERE project_id = ?1 ORDER BY updated_at DESC",
        )?;
        let rows = stmt.query_map(params![project_id], goal_from_row)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }

    pub fn acquire_goal_lease(&self, goal_id: &str, lease_owner: &str) -> Result<bool, DbError> {
        let now = Utc::now().to_rfc3339();
        let affected = self.conn.execute(
            "UPDATE rsi_goals
             SET lease_owner = ?2, updated_at = ?3
             WHERE id = ?1 AND (lease_owner IS NULL OR lease_owner = ?2)",
            params![goal_id, lease_owner, now],
        )?;
        Ok(affected == 1)
    }

    pub fn release_goal_lease(&self, goal_id: &str, lease_owner: &str) -> Result<bool, DbError> {
        let now = Utc::now().to_rfc3339();
        let affected = self.conn.execute(
            "UPDATE rsi_goals
             SET lease_owner = NULL, updated_at = ?3
             WHERE id = ?1 AND lease_owner = ?2",
            params![goal_id, lease_owner, now],
        )?;
        Ok(affected == 1)
    }

    /// Lease-fenced write for Phase 3–5 loop state updates.
    /// Returns `Ok(false)` if another runner stole or released the lease.
    pub fn update_goal_fenced(
        &self,
        goal: &Goal,
        expected_lease_owner: &str,
    ) -> Result<bool, DbError> {
        let budget_json = serde_json::to_string(&goal.budget)?;
        let now = Utc::now().to_rfc3339();
        let affected = self.conn.execute(
            "UPDATE rsi_goals
             SET status = ?2,
                 budget_json = ?3,
                 state_version = state_version + 1,
                 resume_epoch = ?4,
                 current_iteration = ?5,
                 consecutive_failures = ?6,
                 heldout_failures = ?7,
                 worktree_path = ?8,
                 pre_run_base_sha = ?9,
                 verified_tree_hash = ?10,
                 protected_manifest_json = ?11,
                 pending_question = ?12,
                 stop_reason = ?13,
                 updated_at = ?14
             WHERE id = ?1 AND lease_owner = ?15",
            params![
                goal.id,
                goal.status.as_str(),
                budget_json,
                goal.resume_epoch,
                i64::from(goal.current_iteration),
                i64::from(goal.consecutive_failures),
                i64::from(goal.heldout_failures),
                goal.worktree_path,
                goal.pre_run_base_sha,
                goal.verified_tree_hash,
                goal.protected_manifest_json,
                goal.pending_question,
                goal.stop_reason,
                now,
                expected_lease_owner,
            ],
        )?;
        Ok(affected == 1)
    }

    /// ABA-safe Compare-And-Swap state transition for human/CLI actions.
    /// Enforces monotonic `state_version`, optional `expected_tree_hash`, and
    /// strictly forbids approving (`VerifiedComplete`) from any status other than `AwaitingFinalSignOff`.
    pub fn transition_goal_cas(
        &self,
        req: &GoalTransitionRequest<'_>,
    ) -> Result<Option<Goal>, DbError> {
        let Some(current) = self.get_goal(req.goal_id)? else {
            return Ok(None);
        };
        if current.state_version != req.expected_state_version {
            return Ok(None);
        }
        if req.new_status == GoalStatus::VerifiedComplete && !current.status.can_approve() {
            return Ok(None);
        }
        if let Some(exp_hash) = req.expected_tree_hash
            && current.verified_tree_hash.as_deref() != Some(exp_hash)
        {
            return Ok(None);
        }

        let next_epoch = if req.bump_resume_epoch {
            current.resume_epoch + 1
        } else {
            current.resume_epoch
        };
        let (next_iter, next_consec_fail, next_heldout_fail) = if req.bump_resume_epoch {
            (0_i64, 0_i64, 0_i64)
        } else {
            (
                i64::from(current.current_iteration),
                i64::from(current.consecutive_failures),
                i64::from(current.heldout_failures),
            )
        };
        let next_objective = if matches!(req.action, "answer" | "request_changes")
            && !req.detail.trim().is_empty()
        {
            format!(
                "{}\n\n[Human {} (epoch {next_epoch})]: {}",
                current.objective.trim_end(),
                req.action,
                req.detail.trim()
            )
        } else {
            current.objective.clone()
        };
        let next_version = current.state_version + 1;
        let now = Utc::now().to_rfc3339();
        let clear_question = matches!(
            req.new_status,
            GoalStatus::Active | GoalStatus::VerifiedComplete | GoalStatus::Cancelled
        );
        let next_question = if clear_question {
            None
        } else {
            current.pending_question.clone()
        };

        let affected = self.conn.execute(
            "UPDATE rsi_goals
             SET status = ?2,
                 state_version = ?3,
                 resume_epoch = ?4,
                 current_iteration = ?5,
                 consecutive_failures = ?6,
                 heldout_failures = ?7,
                 objective = ?8,
                 pending_question = ?9,
                 updated_at = ?10
             WHERE id = ?1 AND state_version = ?11",
            params![
                req.goal_id,
                req.new_status.as_str(),
                next_version,
                next_epoch,
                next_iter,
                next_consec_fail,
                next_heldout_fail,
                next_objective,
                next_question,
                now,
                req.expected_state_version,
            ],
        )?;
        if affected != 1 {
            return Ok(None);
        }
        self.insert_goal_audit_event(&GoalAuditInput {
            goal_id: req.goal_id,
            actor: req.actor,
            action: req.action,
            from_status: current.status.as_str(),
            to_status: req.new_status.as_str(),
            state_version: next_version,
            detail: req.detail,
        })?;
        self.get_goal(req.goal_id)
    }

    pub fn insert_goal_verification(&self, v: &GoalVerification) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO goal_verifications (
                goal_id, resume_epoch, iteration_index, verify_passed, heldout_passed,
                a2a_verdict, tree_hash, error_sig, summary, duration_ms, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                v.goal_id,
                v.resume_epoch,
                i64::from(v.iteration_index),
                i64::from(v.verify_passed),
                v.heldout_passed.map(i64::from),
                v.a2a_verdict.as_str(),
                v.tree_hash,
                v.error_sig,
                v.summary,
                v.duration_ms,
                v.created_at.to_rfc3339(),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_goal_verifications(
        &self,
        goal_id: &str,
        resume_epoch: i64,
    ) -> Result<Vec<GoalVerification>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, goal_id, resume_epoch, iteration_index, verify_passed, heldout_passed,
                    a2a_verdict, tree_hash, error_sig, summary, duration_ms, created_at
             FROM goal_verifications
             WHERE goal_id = ?1 AND resume_epoch = ?2
             ORDER BY iteration_index ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![goal_id, resume_epoch], |row| {
            let id: i64 = row.get(0)?;
            let goal_id: String = row.get(1)?;
            let resume_epoch: i64 = row.get(2)?;
            let iteration_index: i64 = row.get(3)?;
            let verify_passed: i64 = row.get(4)?;
            let heldout_passed: Option<i64> = row.get(5)?;
            let a2a_raw: String = row.get(6)?;
            let tree_hash: String = row.get(7)?;
            let error_sig: String = row.get(8)?;
            let summary: String = row.get(9)?;
            let duration_ms: i64 = row.get(10)?;
            let created_raw: String = row.get(11)?;
            Ok((|| -> Result<GoalVerification, DbError> {
                Ok(GoalVerification {
                    id,
                    goal_id,
                    resume_epoch,
                    iteration_index: u32::try_from(iteration_index).unwrap_or(0),
                    verify_passed: verify_passed != 0,
                    heldout_passed: heldout_passed.map(|n| n != 0),
                    a2a_verdict: A2aVerdict::from_str(&a2a_raw)?,
                    tree_hash,
                    error_sig,
                    summary,
                    duration_ms,
                    created_at: parse_utc(&created_raw)?,
                })
            })())
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }

    pub fn insert_goal_audit_event(&self, ev: &GoalAuditInput<'_>) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO goal_audit_events (
                goal_id, actor, action, from_status, to_status, state_version, detail, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                ev.goal_id,
                ev.actor,
                ev.action,
                ev.from_status,
                ev.to_status,
                ev.state_version,
                ev.detail,
                Utc::now().to_rfc3339(),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_goal_audit_events(
        &self,
        goal_id: &str,
        limit: usize,
    ) -> Result<Vec<GoalAuditEvent>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, goal_id, actor, action, from_status, to_status, state_version, detail, created_at
             FROM goal_audit_events
             WHERE goal_id = ?1
             ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![goal_id, i64::try_from(limit).unwrap_or(50)],
            |row| {
                let id: i64 = row.get(0)?;
                let goal_id: String = row.get(1)?;
                let actor: String = row.get(2)?;
                let action: String = row.get(3)?;
                let from_status: String = row.get(4)?;
                let to_status: String = row.get(5)?;
                let state_version: i64 = row.get(6)?;
                let detail: String = row.get(7)?;
                let created_raw: String = row.get(8)?;
                Ok((|| -> Result<GoalAuditEvent, DbError> {
                    Ok(GoalAuditEvent {
                        id,
                        goal_id,
                        actor,
                        action,
                        from_status,
                        to_status,
                        state_version,
                        detail,
                        created_at: parse_utc(&created_raw)?,
                    })
                })())
            },
        )?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }
}

fn goal_from_row(row: &Row<'_>) -> rusqlite::Result<Result<Goal, DbError>> {
    let id: String = row.get(0)?;
    let project_id: String = row.get(1)?;
    let title: String = row.get(2)?;
    let objective: String = row.get(3)?;
    let verify_cmd: String = row.get(4)?;
    let heldout_verify_cmd: Option<String> = row.get(5)?;
    let agent: String = row.get(6)?;
    let model: String = row.get(7)?;
    let status_raw: String = row.get(8)?;
    let budget_raw: String = row.get(9)?;
    let state_version: i64 = row.get(10)?;
    let resume_epoch: i64 = row.get(11)?;
    let current_iteration: i64 = row.get(12)?;
    let consecutive_failures: i64 = row.get(13)?;
    let heldout_failures: i64 = row.get(14)?;
    let lease_owner: Option<String> = row.get(15)?;
    let worktree_path: Option<String> = row.get(16)?;
    let pre_run_base_sha: Option<String> = row.get(17)?;
    let verified_tree_hash: Option<String> = row.get(18)?;
    let protected_manifest_json: String = row.get(19)?;
    let pending_question: Option<String> = row.get(20)?;
    let stop_reason: Option<String> = row.get(21)?;
    let created_raw: String = row.get(22)?;
    let updated_raw: String = row.get(23)?;

    Ok((|| {
        let budget: LoopBudgetPolicy = serde_json::from_str(&budget_raw).unwrap_or_default();
        Ok(Goal {
            id,
            project_id,
            title,
            objective,
            verify_cmd,
            heldout_verify_cmd,
            agent,
            model,
            status: GoalStatus::from_str(&status_raw)?,
            budget,
            state_version,
            resume_epoch,
            current_iteration: u32::try_from(current_iteration).unwrap_or(0),
            consecutive_failures: u32::try_from(consecutive_failures).unwrap_or(0),
            heldout_failures: u32::try_from(heldout_failures).unwrap_or(0),
            lease_owner,
            worktree_path,
            pre_run_base_sha,
            verified_tree_hash,
            protected_manifest_json,
            pending_question,
            stop_reason,
            created_at: parse_utc(&created_raw)?,
            updated_at: parse_utc(&updated_raw)?,
        })
    })())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_cas_and_lease_fencing_reject_stale_state_and_illegal_approvals() {
        let db = Database::open_in_memory().expect("db");
        let mut goal = Goal::new(
            "proj-1",
            "Ship parser",
            "Make parser tests pass",
            "cargo test",
            "agy",
            "",
        );
        db.insert_goal(&goal).expect("insert");

        // Lease acquisition & fencing
        assert!(db.acquire_goal_lease(&goal.id, "runner-a").expect("acq a"));
        assert!(!db.acquire_goal_lease(&goal.id, "runner-b").expect("acq b"));

        goal.status = GoalStatus::AwaitingClarification;
        goal.verified_tree_hash = Some("tree-1".to_string());
        assert!(!db.update_goal_fenced(&goal, "runner-b").expect("fenced b"));
        assert!(db.update_goal_fenced(&goal, "runner-a").expect("fenced a"));

        let loaded = db.get_goal(&goal.id).expect("get").expect("some");
        assert_eq!(loaded.state_version, 2);

        // Approve from AwaitingClarification MUST be rejected
        let illegal = db
            .transition_goal_cas(&GoalTransitionRequest {
                goal_id: &goal.id,
                expected_state_version: loaded.state_version,
                expected_tree_hash: Some("tree-1"),
                new_status: GoalStatus::VerifiedComplete,
                bump_resume_epoch: false,
                actor: "human",
                action: "approve",
                detail: "should fail",
            })
            .expect("cas");
        assert!(illegal.is_none());

        // Move to AwaitingFinalSignOff via fenced write
        goal.status = GoalStatus::AwaitingFinalSignOff;
        assert!(db.update_goal_fenced(&goal, "runner-a").expect("signoff"));
        let ready = db.get_goal(&goal.id).expect("get").expect("some");
        assert_eq!(ready.state_version, 3);

        // Stale state_version or wrong tree_hash MUST be rejected (ABA-safe)
        assert!(
            db.transition_goal_cas(&GoalTransitionRequest {
                goal_id: &goal.id,
                expected_state_version: 2,
                expected_tree_hash: Some("tree-1"),
                new_status: GoalStatus::VerifiedComplete,
                bump_resume_epoch: false,
                actor: "human",
                action: "approve",
                detail: "stale version",
            })
            .expect("stale")
            .is_none()
        );
        assert!(
            db.transition_goal_cas(&GoalTransitionRequest {
                goal_id: &goal.id,
                expected_state_version: 3,
                expected_tree_hash: Some("tree-wrong"),
                new_status: GoalStatus::VerifiedComplete,
                bump_resume_epoch: false,
                actor: "human",
                action: "approve",
                detail: "wrong tree",
            })
            .expect("wrong hash")
            .is_none()
        );

        // Exact CAS match succeeds and writes audit event
        let approved = db
            .transition_goal_cas(&GoalTransitionRequest {
                goal_id: &goal.id,
                expected_state_version: 3,
                expected_tree_hash: Some("tree-1"),
                new_status: GoalStatus::VerifiedComplete,
                bump_resume_epoch: false,
                actor: "human",
                action: "approve",
                detail: "LGTM",
            })
            .expect("approve")
            .expect("approved goal");
        assert_eq!(approved.status, GoalStatus::VerifiedComplete);
        assert_eq!(approved.state_version, 4);
        let events = db.list_goal_audit_events(&goal.id, 10).expect("audit");
        assert!(events.iter().any(|e| e.action == "approve"));
    }

    #[test]
    fn migrations_are_idempotent_on_existing_db() {
        let dir = std::env::temp_dir().join(aiboard_core::new_id("db-mig"));
        std::fs::create_dir_all(&dir).expect("create dir");
        let path = dir.join("aiboard.db");
        let db1 = Database::open(&path).expect("open 1");
        db1.ensure_default_project("demo", "/tmp").expect("proj");
        drop(db1);
        let db2 = Database::open(&path).expect("open 2");
        assert_eq!(
            db2.get_project_default_agent(aiboard_core::DEFAULT_PROJECT_ID)
                .expect("default agent"),
            "agy"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
