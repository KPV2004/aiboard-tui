use std::str::FromStr;

use aiboard_core::{
    A2aVerdict, CriterionVerifyMethod, Goal, GoalAuditEvent, GoalCriterion, GoalRevision,
    GoalStatus, GoalVerification, LoopBudgetPolicy, Task,
};
use chrono::Utc;
use rusqlite::{OptionalExtension, Row, Transaction, TransactionBehavior, params};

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

CREATE TABLE IF NOT EXISTS goal_revisions (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    goal_id      TEXT NOT NULL REFERENCES rsi_goals(id) ON DELETE CASCADE,
    revision     INTEGER NOT NULL,
    objective    TEXT NOT NULL DEFAULT '',
    scope        TEXT NOT NULL DEFAULT '',
    out_of_scope TEXT NOT NULL DEFAULT '',
    verify_cmd   TEXT NOT NULL DEFAULT '',
    reason       TEXT NOT NULL DEFAULT '',
    created_at   TEXT NOT NULL,
    UNIQUE(goal_id, revision)
);

CREATE TABLE IF NOT EXISTS goal_criteria (
    id            TEXT PRIMARY KEY,
    goal_id       TEXT NOT NULL REFERENCES rsi_goals(id) ON DELETE CASCADE,
    revision      INTEGER NOT NULL,
    title         TEXT NOT NULL,
    verify_method TEXT NOT NULL DEFAULT 'automated',
    required      INTEGER NOT NULL DEFAULT 1,
    evidence_hint TEXT NOT NULL DEFAULT '',
    position      INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_rsi_goals_project ON rsi_goals(project_id, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_goal_verifications_goal ON goal_verifications(goal_id, resume_epoch, iteration_index);
CREATE INDEX IF NOT EXISTS idx_goal_audit_goal ON goal_audit_events(goal_id, id DESC);
CREATE INDEX IF NOT EXISTS idx_goal_revisions_goal ON goal_revisions(goal_id, revision DESC);
CREATE INDEX IF NOT EXISTS idx_goal_criteria_goal_rev ON goal_criteria(goal_id, revision, position ASC);
"#;

pub struct GoalSpecUpdate<'a> {
    pub goal_id: &'a str,
    pub title: &'a str,
    pub objective: &'a str,
    pub scope: &'a str,
    pub out_of_scope: &'a str,
    pub verify_cmd: &'a str,
    pub reason: &'a str,
}

pub struct GoalPlan {
    pub revision: i64,
    pub cards: Vec<GoalPlanCard>,
}

pub struct GoalPlanCard {
    pub criterion: GoalCriterion,
    pub task_id: Option<String>,
    pub created: bool,
}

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

/// Reserves the SQLite writer while Git applies an approved snapshot.
/// Dropping the guard rolls back any uncommitted state or audit writes.
pub struct GoalApprovalLock<'a>(rusqlite::Transaction<'a>);
impl GoalApprovalLock<'_> {
    pub fn commit(self) -> Result<(), DbError> {
        self.0.commit()?;
        Ok(())
    }
}

impl Database {
    pub fn begin_goal_approval(&self) -> Result<GoalApprovalLock<'_>, DbError> {
        Ok(GoalApprovalLock(rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?))
    }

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

        // Goal System V2 additive columns (backward-compatible with v0.2.2 DBs)
        self.ensure_column(
            "rsi_goals",
            "goal_revision",
            "ALTER TABLE rsi_goals ADD COLUMN goal_revision INTEGER NOT NULL DEFAULT 1",
        )?;
        self.ensure_column(
            "rsi_goals",
            "scope",
            "ALTER TABLE rsi_goals ADD COLUMN scope TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "rsi_goals",
            "out_of_scope",
            "ALTER TABLE rsi_goals ADD COLUMN out_of_scope TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "goal_verifications",
            "goal_revision",
            "ALTER TABLE goal_verifications ADD COLUMN goal_revision INTEGER NOT NULL DEFAULT 1",
        )?;
        self.ensure_column(
            "goal_verifications",
            "stale",
            "ALTER TABLE goal_verifications ADD COLUMN stale INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "goal_verifications",
            "manual_pending",
            "ALTER TABLE goal_verifications ADD COLUMN manual_pending INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "goal_verifications",
            "tests_run",
            "ALTER TABLE goal_verifications ADD COLUMN tests_run INTEGER",
        )?;
        self.ensure_column(
            "goal_verifications",
            "tests_failed",
            "ALTER TABLE goal_verifications ADD COLUMN tests_failed INTEGER",
        )?;

        self.conn.execute(
            "INSERT OR IGNORE INTO goal_revisions
                (goal_id, revision, objective, scope, out_of_scope, verify_cmd, reason, created_at)
             SELECT id, goal_revision, objective, scope, out_of_scope, verify_cmd, 'migration', created_at
             FROM rsi_goals WHERE NOT EXISTS
             (SELECT 1 FROM goal_revisions WHERE goal_id=rsi_goals.id AND revision=rsi_goals.goal_revision)",
            [],
        )?;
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
        let Some(current) = self.get_goal(goal_id)? else {
            return Ok(());
        };
        self.update_goal_spec_at_version(
            &GoalSpecUpdate {
                goal_id,
                title,
                objective,
                scope: &current.scope,
                out_of_scope: &current.out_of_scope,
                verify_cmd,
                reason: "edit_details",
            },
            current.state_version,
        )?;
        Ok(())
    }

    pub fn update_goal_spec(&self, req: &GoalSpecUpdate<'_>) -> Result<Option<Goal>, DbError> {
        let Some(current) = self.get_goal(req.goal_id)? else {
            return Ok(None);
        };
        self.update_goal_spec_at_version(req, current.state_version)
    }

    pub fn update_goal_spec_at_version(
        &self,
        req: &GoalSpecUpdate<'_>,
        expected_state_version: i64,
    ) -> Result<Option<Goal>, DbError> {
        self.write_goal_revision(req, None, expected_state_version)
    }

    fn write_goal_revision(
        &self,
        req: &GoalSpecUpdate<'_>,
        criteria: Option<&[GoalCriterion]>,
        expected_state_version: i64,
    ) -> Result<Option<Goal>, DbError> {
        let tx = self.conn.unchecked_transaction()?;
        let Some(current) = self.get_goal(req.goal_id)? else {
            return Ok(None);
        };
        if current.state_version != expected_state_version || current.lease_owner.is_some() {
            return Err(DbError::GoalEditConflict);
        }
        let now = Utc::now().to_rfc3339();
        let spec_changed = criteria.is_some()
            || current.objective != req.objective
            || current.scope != req.scope
            || current.out_of_scope != req.out_of_scope
            || current.verify_cmd != req.verify_cmd;

        if !spec_changed {
            self.conn.execute(
                "UPDATE rsi_goals SET title = ?2, updated_at = ?3, state_version = state_version + 1 WHERE id = ?1",
                params![req.goal_id, req.title, now],
            )?;
            let updated = self.get_goal(req.goal_id)?;
            tx.commit()?;
            return Ok(updated);
        }

        let next_rev = current.goal_revision + 1;
        let next_status = if matches!(
            current.status,
            GoalStatus::AwaitingFinalSignOff | GoalStatus::PendingMerge
        ) {
            GoalStatus::Pending
        } else {
            current.status
        };
        let existing;
        let criteria = match criteria {
            Some(c) => c,
            None => {
                existing = self.list_goal_criteria(req.goal_id, current.goal_revision)?;
                &existing
            }
        };
        self.conn.execute(
            "UPDATE rsi_goals
             SET title = ?2,
                 objective = ?3,
                 scope = ?4,
                 out_of_scope = ?5,
                 verify_cmd = ?6,
                 goal_revision = ?7,
                 state_version = state_version + 1,
                 status = ?8,
                 verified_tree_hash = NULL,
                 updated_at = ?9
             WHERE id = ?1",
            params![
                req.goal_id,
                req.title,
                req.objective,
                req.scope,
                req.out_of_scope,
                req.verify_cmd,
                next_rev,
                next_status.as_str(),
                now
            ],
        )?;
        self.conn.execute(
            "UPDATE goal_verifications SET stale = 1 WHERE goal_id = ?1",
            params![req.goal_id],
        )?;
        self.conn.execute(
            "INSERT INTO goal_revisions (
                goal_id, revision, objective, scope, out_of_scope, verify_cmd, reason, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                req.goal_id,
                next_rev,
                req.objective,
                req.scope,
                req.out_of_scope,
                req.verify_cmd,
                req.reason,
                now
            ],
        )?;
        for (idx, c) in criteria.iter().enumerate() {
            let cid = aiboard_core::new_id("crit");
            self.conn.execute(
                "INSERT INTO goal_criteria (
                    id, goal_id, revision, title, verify_method, required, evidence_hint, position
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    cid,
                    req.goal_id,
                    next_rev,
                    c.title,
                    c.verify_method.as_str(),
                    i64::from(c.required),
                    c.evidence_hint,
                    idx as i64,
                ],
            )?;
        }
        let updated = self.get_goal(req.goal_id)?;
        tx.commit()?;
        Ok(updated)
    }

    pub fn list_goal_revisions(&self, goal_id: &str) -> Result<Vec<GoalRevision>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, goal_id, revision, objective, scope, out_of_scope, verify_cmd, reason, created_at
             FROM goal_revisions WHERE goal_id = ?1 ORDER BY revision DESC",
        )?;
        let rows = stmt.query_map(params![goal_id], |row| {
            let id: i64 = row.get(0)?;
            let goal_id: String = row.get(1)?;
            let revision: i64 = row.get(2)?;
            let objective: String = row.get(3)?;
            let scope: String = row.get(4)?;
            let out_of_scope: String = row.get(5)?;
            let verify_cmd: String = row.get(6)?;
            let reason: String = row.get(7)?;
            let created_raw: String = row.get(8)?;
            Ok((|| -> Result<GoalRevision, DbError> {
                Ok(GoalRevision {
                    id,
                    goal_id,
                    revision,
                    objective,
                    scope,
                    out_of_scope,
                    verify_cmd,
                    reason,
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

    pub fn list_goal_criteria(
        &self,
        goal_id: &str,
        revision: i64,
    ) -> Result<Vec<GoalCriterion>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, goal_id, revision, title, verify_method, required, evidence_hint, position
             FROM goal_criteria
             WHERE goal_id = ?1 AND revision = ?2
             ORDER BY position ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![goal_id, revision], |row| {
            let id: String = row.get(0)?;
            let goal_id: String = row.get(1)?;
            let revision: i64 = row.get(2)?;
            let title: String = row.get(3)?;
            let method_raw: String = row.get(4)?;
            let required: i64 = row.get(5)?;
            let evidence_hint: String = row.get(6)?;
            let position: i64 = row.get(7)?;
            Ok((|| -> Result<GoalCriterion, DbError> {
                Ok(GoalCriterion {
                    id,
                    goal_id,
                    revision,
                    title,
                    verify_method: CriterionVerifyMethod::from_str(&method_raw)?,
                    required: required != 0,
                    evidence_hint,
                    position,
                })
            })())
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r??);
        }
        Ok(out)
    }

    /// Preview the current criteria, or atomically apply the explicitly selected revision.
    pub fn goal_plan(
        &self,
        goal_id: &str,
        apply_revision: Option<i64>,
    ) -> Result<Option<GoalPlan>, DbError> {
        let tx = Transaction::new_unchecked(
            &self.conn,
            if apply_revision.is_some() {
                TransactionBehavior::Immediate
            } else {
                TransactionBehavior::Deferred
            },
        )?;
        let Some(goal) = self.get_goal(goal_id)? else {
            return Ok(None);
        };
        let revision = goal.goal_revision;
        if apply_revision.is_some_and(|expected| expected != revision) {
            return Err(DbError::InvalidPlan(format!(
                "Goal revision changed to {revision}. Preview the current plan before applying."
            )));
        }
        if revision < 1 {
            return Err(DbError::InvalidPlan("invalid Goal revision".into()));
        }

        let mut cards = Vec::new();
        for (index, criterion) in self
            .list_goal_criteria(goal_id, revision)?
            .into_iter()
            .enumerate()
        {
            let key = format!("goal-plan:{revision}:{}", criterion.id);
            let mut task_id = self
                .conn
                .query_row(
                    "SELECT id FROM tasks WHERE goal_id = ?1 AND idempotency_key = ?2",
                    params![goal_id, key],
                    |row| row.get(0),
                )
                .optional()?;
            let created = apply_revision.is_some() && task_id.is_none();
            if created {
                let description = format!(
                    "Goal {} ({}), revision {revision}\n\nObjective\n{}\n\nScope\n{}\n\nOut of scope\n{}\n\nAcceptance criterion {} ({}, {})\n{}\n\nEvidence hint\n{}",
                    goal.title,
                    goal.id,
                    goal.objective,
                    goal.scope,
                    goal.out_of_scope,
                    criterion.id,
                    criterion.verify_method.as_str(),
                    if criterion.required {
                        "required"
                    } else {
                        "optional"
                    },
                    criterion.title,
                    criterion.evidence_hint,
                );
                let mut task = Task::new(&criterion.title, description, &goal.agent, "implementer");
                task.project_id.clone_from(&goal.project_id);
                task.model.clone_from(&goal.model);
                self.insert_task(&task)?;
                // Planning rows share Goal linkage but occupy negative epochs. Worker
                // attempts reserve nonnegative resume epochs in the unique index.
                self.conn.execute(
                    "UPDATE tasks SET goal_id = ?2, resume_epoch = ?3, iteration_index = ?4, idempotency_key = ?5
                     WHERE id = ?1",
                    params![task.id, goal_id, -revision, index as i64, key],
                )?;
                task_id = Some(task.id);
            }
            cards.push(GoalPlanCard {
                criterion,
                task_id,
                created,
            });
        }
        tx.commit()?;
        Ok(Some(GoalPlan { revision, cards }))
    }

    pub fn replace_goal_criteria(
        &self,
        goal_id: &str,
        criteria: &[GoalCriterion],
        reason: &str,
    ) -> Result<Option<Goal>, DbError> {
        let Some(current) = self.get_goal(goal_id)? else {
            return Ok(None);
        };
        self.replace_goal_criteria_at_version(goal_id, criteria, reason, current.state_version)
    }

    pub fn replace_goal_criteria_at_version(
        &self,
        goal_id: &str,
        criteria: &[GoalCriterion],
        reason: &str,
        expected_state_version: i64,
    ) -> Result<Option<Goal>, DbError> {
        let Some(current) = self.get_goal(goal_id)? else {
            return Ok(None);
        };
        self.write_goal_revision(
            &GoalSpecUpdate {
                goal_id,
                title: &current.title,
                objective: &current.objective,
                scope: &current.scope,
                out_of_scope: &current.out_of_scope,
                verify_cmd: &current.verify_cmd,
                reason,
            },
            Some(criteria),
            expected_state_version,
        )
    }

    pub fn delete_goal(&self, goal_id: &str) -> Result<(), DbError> {
        self.conn.execute(
            "DELETE FROM goal_criteria WHERE goal_id = ?1",
            params![goal_id],
        )?;
        self.conn.execute(
            "DELETE FROM goal_revisions WHERE goal_id = ?1",
            params![goal_id],
        )?;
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
        let tx = self.conn.unchecked_transaction()?;
        let budget_json = serde_json::to_string(&goal.budget)?;
        self.conn.execute(
            "INSERT INTO rsi_goals (
                id, project_id, title, objective, scope, out_of_scope, verify_cmd, heldout_verify_cmd,
                agent, model, status, budget_json, goal_revision, state_version, resume_epoch,
                current_iteration, consecutive_failures, heldout_failures,
                lease_owner, worktree_path, pre_run_base_sha, verified_tree_hash,
                protected_manifest_json, pending_question, stop_reason, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                ?16, ?17, ?18,
                ?19, ?20, ?21, ?22,
                ?23, ?24, ?25, ?26, ?27
             )",
            params![
                goal.id,
                goal.project_id,
                goal.title,
                goal.objective,
                goal.scope,
                goal.out_of_scope,
                goal.verify_cmd,
                goal.heldout_verify_cmd,
                goal.agent,
                goal.model,
                goal.status.as_str(),
                budget_json,
                goal.goal_revision,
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
        self.conn.execute(
            "INSERT OR IGNORE INTO goal_revisions (
                goal_id, revision, objective, scope, out_of_scope, verify_cmd, reason, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'initial', ?7)",
            params![
                goal.id,
                goal.goal_revision,
                goal.objective,
                goal.scope,
                goal.out_of_scope,
                goal.verify_cmd,
                goal.created_at.to_rfc3339(),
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
        tx.commit()?;
        Ok(())
    }

    pub fn get_goal(&self, id: &str) -> Result<Option<Goal>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, objective, verify_cmd, heldout_verify_cmd,
                    agent, model, status, budget_json, state_version, resume_epoch,
                    current_iteration, consecutive_failures, heldout_failures,
                    lease_owner, worktree_path, pre_run_base_sha, verified_tree_hash,
                    protected_manifest_json, pending_question, stop_reason, created_at, updated_at,
                    goal_revision, scope, out_of_scope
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
                    protected_manifest_json, pending_question, stop_reason, created_at, updated_at,
                    goal_revision, scope, out_of_scope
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
        // Approval may already own an immediate transaction across Git and CAS.
        let tx = self
            .conn
            .is_autocommit()
            .then(|| self.conn.unchecked_transaction())
            .transpose()?;
        let Some(current) = self.get_goal(req.goal_id)? else {
            return Ok(None);
        };
        if current.state_version != req.expected_state_version {
            return Ok(None);
        }
        if req.new_status == GoalStatus::VerifiedComplete
            && !(current.status.can_approve() || current.status.can_complete_merge())
        {
            return Ok(None);
        }
        if req.new_status == GoalStatus::PendingMerge && !current.status.can_approve() {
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
        // The human confirmation and its audit event must be committed together.
        if req.new_status == GoalStatus::VerifiedComplete && current.verify_config().is_manual() {
            let signed = self.conn.execute(
                "UPDATE goal_verifications SET verify_passed = 1, manual_pending = 0,
                    summary = 'Manually approved'
                 WHERE id = (SELECT id FROM goal_verifications WHERE goal_id=?1
                 AND resume_epoch=?2 AND goal_revision=?3 AND stale=0
                 ORDER BY iteration_index DESC, id DESC LIMIT 1)
                 AND manual_pending=1 AND tree_hash=?4 AND iteration_index>0
                 AND COALESCE(heldout_passed, 1)=1",
                params![
                    current.id,
                    current.resume_epoch,
                    current.goal_revision,
                    current.verified_tree_hash
                ],
            )?;
            if signed != 1 {
                return Ok(None);
            }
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
        let updated = self.get_goal(req.goal_id)?;
        if let Some(tx) = tx {
            tx.commit()?;
        }
        Ok(updated)
    }

    pub fn insert_goal_verification(&self, v: &GoalVerification) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO goal_verifications (
                goal_id, goal_revision, resume_epoch, iteration_index, verify_passed, heldout_passed,
                a2a_verdict, tree_hash, error_sig, summary, duration_ms, stale, tests_run, tests_failed, created_at, manual_pending
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                v.goal_id,
                v.goal_revision,
                v.resume_epoch,
                i64::from(v.iteration_index),
                i64::from(v.verify_passed),
                v.heldout_passed.map(i64::from),
                v.a2a_verdict.as_str(),
                v.tree_hash,
                v.error_sig,
                v.summary,
                v.duration_ms,
                i64::from(v.stale),
                v.tests_run,
                v.tests_failed,
                v.created_at.to_rfc3339(),
                v.manual_pending,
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
                    a2a_verdict, tree_hash, error_sig, summary, duration_ms, created_at,
                    goal_revision, stale, tests_run, tests_failed, manual_pending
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
            let goal_revision: i64 = row.get(12)?;
            let stale: i64 = row.get(13)?;
            let tests_run: Option<i64> = row.get(14)?;
            let tests_failed: Option<i64> = row.get(15)?;
            let manual_pending = row.get(16)?;
            Ok((|| -> Result<GoalVerification, DbError> {
                Ok(GoalVerification {
                    id,
                    goal_id,
                    goal_revision,
                    resume_epoch,
                    iteration_index: u32::try_from(iteration_index).unwrap_or(0),
                    verify_passed: verify_passed != 0,
                    manual_pending,
                    heldout_passed: heldout_passed.map(|n| n != 0),
                    a2a_verdict: A2aVerdict::from_str(&a2a_raw)?,
                    tree_hash,
                    error_sig,
                    summary,
                    duration_ms,
                    stale: stale != 0,
                    tests_run,
                    tests_failed,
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
    let goal_revision: i64 = row.get(24)?;
    let scope: String = row.get(25)?;
    let out_of_scope: String = row.get(26)?;

    Ok((|| {
        let budget: LoopBudgetPolicy = serde_json::from_str(&budget_raw).unwrap_or_default();
        Ok(Goal {
            id,
            project_id,
            title,
            objective,
            scope,
            out_of_scope,
            verify_cmd,
            heldout_verify_cmd,
            agent,
            model,
            status: GoalStatus::from_str(&status_raw)?,
            budget,
            goal_revision,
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

    #[test]
    fn goal_plan_previews_and_applies_idempotently_at_current_revision() {
        let db = Database::open_in_memory().expect("db");
        let mut goal = Goal::new(
            "plan-project",
            "Goal",
            "Objective",
            "manual",
            "codex",
            "model",
        );
        goal.scope = "Allowed scope".into();
        goal.out_of_scope = "Excluded scope".into();
        db.insert_goal(&goal).expect("goal");
        let criteria = [
            GoalCriterion::new(
                &goal.id,
                1,
                "First",
                CriterionVerifyMethod::Manual,
                true,
                "Hint",
                0,
            ),
            GoalCriterion::new(
                &goal.id,
                1,
                "Second",
                CriterionVerifyMethod::Behavioral,
                false,
                "",
                1,
            ),
        ];
        let current = db
            .replace_goal_criteria(&goal.id, &criteria, "edit")
            .expect("criteria")
            .expect("goal");

        let preview = db
            .goal_plan(&goal.id, None)
            .expect("preview")
            .expect("goal");
        assert_eq!(preview.cards.len(), 2);
        assert!(
            preview
                .cards
                .iter()
                .all(|card| card.task_id.is_none() && !card.created)
        );
        assert!(db.list_tasks().expect("tasks").is_empty());
        assert!(db.goal_plan(&goal.id, Some(goal.goal_revision)).is_err());

        db.conn
            .execute_batch(
                "CREATE TRIGGER reject_second_plan_task BEFORE INSERT ON tasks
             WHEN NEW.title = 'Second' BEGIN SELECT RAISE(ABORT, 'injected failure'); END;",
            )
            .expect("setup");
        assert!(db.goal_plan(&goal.id, Some(current.goal_revision)).is_err());
        assert!(db.list_tasks().expect("tasks after failure").is_empty());
        db.conn
            .execute_batch("DROP TRIGGER reject_second_plan_task")
            .expect("remove trigger");

        let applied = db
            .goal_plan(&goal.id, Some(current.goal_revision))
            .expect("apply")
            .expect("goal");
        assert!(applied.cards.iter().all(|card| card.created));
        let reapplied = db
            .goal_plan(&goal.id, Some(current.goal_revision))
            .expect("retry")
            .expect("goal");
        assert!(reapplied.cards.iter().all(|card| !card.created));
        assert_eq!(applied.cards[0].task_id, reapplied.cards[0].task_id);
        let tasks = db.list_tasks_for_project(&goal.project_id).expect("tasks");
        assert_eq!(tasks.len(), 2);
        assert!(
            tasks
                .iter()
                .all(|task| task.status == aiboard_core::TaskStatus::Backlog
                    && task.assigned_agent == goal.agent
                    && task.model == goal.model)
        );
        assert!(
            tasks
                .iter()
                .any(|task| task.description.contains("Allowed scope")
                    && task.description.contains("Excluded scope")
                    && task.description.contains("Hint"))
        );
    }

    #[test]
    fn goal_spec_revision_marks_verifications_stale_and_title_edit_preserves_objective() {
        let db = Database::open_in_memory().expect("db");
        let mut goal = Goal::new(
            "proj-1",
            "Google Login",
            "Allow users to sign in with Google OAuth",
            "cargo test",
            "agy",
            "",
        );
        goal.status = GoalStatus::AwaitingFinalSignOff;
        goal.verified_tree_hash = Some("tree-abc".into());
        db.insert_goal(&goal).expect("insert");

        db.insert_goal_verification(&GoalVerification {
            id: 0,
            goal_id: goal.id.clone(),
            goal_revision: 1,
            resume_epoch: 0,
            iteration_index: 1,
            verify_passed: true,
            manual_pending: false,
            heldout_passed: None,
            a2a_verdict: A2aVerdict::Skipped,
            tree_hash: "tree-abc".into(),
            error_sig: String::new(),
            summary: "ok".into(),
            duration_ms: 100,
            stale: false,
            tests_run: Some(12),
            tests_failed: Some(0),
            created_at: Utc::now(),
        })
        .expect("insert verification");

        // Editing title ONLY does not bump revision, does not overwrite objective, does not stale verification
        let renamed = db
            .update_goal_spec(&GoalSpecUpdate {
                goal_id: &goal.id,
                title: "Google OAuth Login",
                objective: "Allow users to sign in with Google OAuth",
                scope: "",
                out_of_scope: "",
                verify_cmd: "cargo test",
                reason: "rename",
            })
            .expect("rename")
            .expect("exists");
        assert_eq!(renamed.title, "Google OAuth Login");
        assert_eq!(
            renamed.objective,
            "Allow users to sign in with Google OAuth"
        );
        assert_eq!(renamed.goal_revision, 1);
        assert_eq!(renamed.verified_tree_hash.as_deref(), Some("tree-abc"));

        // Editing verify_cmd bumps goal_revision, clears verified_tree_hash, marks verification stale, exits AwaitingFinalSignOff
        let revised = db
            .update_goal_spec(&GoalSpecUpdate {
                goal_id: &goal.id,
                title: "Google OAuth Login",
                objective: "Allow users to sign in with Google OAuth",
                scope: "auth/",
                out_of_scope: "billing/",
                verify_cmd: "cargo test --workspace",
                reason: "expand_verify",
            })
            .expect("revise")
            .expect("exists");
        assert_eq!(revised.goal_revision, 2);
        assert_eq!(revised.status, GoalStatus::Pending);
        assert_eq!(revised.verified_tree_hash, None);
        let verifs = db.list_goal_verifications(&goal.id, 0).expect("verifs");
        assert!(verifs[0].stale);
        assert_eq!(db.list_goal_revisions(&goal.id).expect("revs").len(), 2);

        // Replacing criteria bumps revision to 3
        let c1 = GoalCriterion::new(
            &goal.id,
            3,
            "OAuth callback signs user in",
            CriterionVerifyMethod::Integration,
            true,
            "callback test",
            0,
        );
        let after_crit = db
            .replace_goal_criteria(&goal.id, &[c1], "add_criteria")
            .expect("replace")
            .expect("exists");
        assert_eq!(after_crit.goal_revision, 3);
        let loaded_crit = db.list_goal_criteria(&goal.id, 3).expect("crit");
        assert_eq!(loaded_crit.len(), 1);
        assert_eq!(
            loaded_crit[0].verify_method,
            CriterionVerifyMethod::Integration
        );
    }

    #[test]
    fn migrates_v022_goal_and_preserves_history_on_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("legacy.db");
        let old = rusqlite::Connection::open(&path).expect("legacy db");
        old.execute_batch(include_str!("../tests/fixtures/goals-v022.sql"))
            .expect("legacy schema");
        let now = Utc::now().to_rfc3339();
        old.execute("INSERT INTO rsi_goals (id,title,objective,verify_cmd,budget_json,created_at,updated_at) VALUES ('legacy','title','objective','cargo test',?1,?2,?2)",params![serde_json::to_string(&LoopBudgetPolicy::default()).expect("json"),now]).expect("legacy goal");
        old.execute("INSERT INTO goal_verifications (goal_id,summary,created_at) VALUES ('legacy','old failure',?1)",params![now]).expect("legacy result");
        drop(old);
        for _ in 0..2 {
            let db = Database::open(&path).expect("migrate");
            let goal = db.get_goal("legacy").expect("goal").expect("present");
            assert_eq!(goal.goal_revision, 1);
            let revisions = db.list_goal_revisions("legacy").expect("history");
            assert_eq!(revisions.len(), 1);
            assert_eq!(revisions[0].objective, "objective");
            let results = db.list_goal_verifications("legacy", 0).expect("results");
            assert_eq!(results[0].summary, "old failure");
            assert_eq!(results[0].tests_run, None);
        }
    }

    #[test]
    fn failed_revision_write_rolls_back_entire_goal() {
        let db = Database::open_in_memory().expect("db");
        let goal = Goal::new("p", "title", "old", "cargo test", "agy", "");
        db.insert_goal(&goal).expect("insert");
        db.conn.execute_batch("CREATE TRIGGER fail_revision BEFORE INSERT ON goal_revisions BEGIN SELECT RAISE(ABORT, 'injected'); END;").expect("trigger");
        assert!(
            db.update_goal_details(&goal.id, "updated", "new", "cargo check")
                .is_err()
        );
        let after = db.get_goal(&goal.id).expect("read").expect("present");
        assert_eq!(after.objective, "old");
        assert_eq!(after.goal_revision, goal.goal_revision);
        assert_eq!(after.state_version, goal.state_version);
    }

    #[test]
    fn stale_criteria_editor_cannot_replace_newer_revision() {
        let db = Database::open_in_memory().expect("db");
        let goal = Goal::new("p", "title", "objective", "cargo test", "agy", "");
        db.insert_goal(&goal).expect("insert");
        db.update_goal_details(&goal.id, "title", "new", "cargo test")
            .expect("edit");
        assert!(matches!(
            db.replace_goal_criteria_at_version(&goal.id, &[], "stale", goal.state_version),
            Err(DbError::GoalEditConflict)
        ));
        assert_eq!(db.list_goal_revisions(&goal.id).expect("history").len(), 2);
    }

    #[test]
    fn approval_serializes_concurrent_edits_and_releases_lock_on_failure() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("approval.db");
        let db = Database::open(&path).expect("db");
        let editor = Database::open(&path).expect("editor");
        editor
            .conn
            .busy_timeout(std::time::Duration::ZERO)
            .expect("timeout");
        let goal = Goal::new("p", "title", "old", "cargo test", "agy", "");
        db.insert_goal(&goal).expect("insert");
        let lock = db.begin_goal_approval().expect("approval");
        let edit = || editor.update_goal_details(&goal.id, "title", "new", "cargo test");
        assert!(
            matches!(edit(),Err(DbError::Sqlite(rusqlite::Error::SqliteFailure(e,_))) if e.code==rusqlite::ErrorCode::DatabaseBusy)
        );
        drop(lock);
        edit().expect("retry");
        assert_eq!(
            db.get_goal(&goal.id)
                .expect("read")
                .expect("present")
                .objective,
            "new"
        );
    }
}
