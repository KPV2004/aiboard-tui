mod agent_review;
mod chat_threads;
pub mod goals;
mod plan_mode;
mod task_queue;
pub use agent_review::{AgentReviewAttempt, AgentReviewSettings};
pub use chat_threads::{ChatThread, SavedChatDraft};
pub use goals::{GoalAuditInput, GoalSpecUpdate, GoalTransitionRequest};
pub use plan_mode::{PlanDraft, PlanTask};

use std::fs;
use std::path::Path;
use std::str::FromStr;

use aiboard_core::{
    AgentMetricsRow, ChatMessage, ChatRole, DEFAULT_PROJECT_ID, EvalRun, EvalStatus, FailureTag,
    FailureTagCount, GoldenTask, HarnessVersion, MemoryEdge, MemoryNode, MemoryNodeKind,
    MemoryRelation, ParseEnumError, Project, ProposalCategory, ProposalStatus, RoutingScoreRow,
    RsiMetricsSummary, RsiProposal, RunEvent, RunEventType, RunRecord, RunStatus, Task, TaskKind,
    TaskStatus,
};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use thiserror::Error;

const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS wiki_drafts (run_id TEXT PRIMARY KEY, body TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS projects (
    id              TEXT PRIMARY KEY,
    name            TEXT NOT NULL,
    root_path       TEXT NOT NULL,
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
    id              TEXT PRIMARY KEY,
    project_id      TEXT NOT NULL DEFAULT 'proj-default',
    title           TEXT NOT NULL,
    description     TEXT NOT NULL DEFAULT '',
    kind            TEXT NOT NULL CHECK (kind IN ('task', 'rsi')),
    status          TEXT NOT NULL CHECK (status IN ('backlog', 'in_progress', 'review', 'done')),
    assigned_agent  TEXT NOT NULL DEFAULT 'claude',
    model           TEXT NOT NULL DEFAULT '',
    skill           TEXT NOT NULL DEFAULT '',
    attachments     TEXT NOT NULL DEFAULT '[]',
    role            TEXT NOT NULL DEFAULT 'implementer',
    proposal_id     TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS runs (
    id              TEXT PRIMARY KEY,
    task_id         TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    agent           TEXT NOT NULL,
    model           TEXT NOT NULL DEFAULT '',
    role            TEXT NOT NULL,
    attempt         INTEGER NOT NULL DEFAULT 1,
    status          TEXT NOT NULL CHECK (status IN ('running', 'passed', 'failed', 'timeout', 'cancelled', 'unavailable')),
    first_pass      INTEGER NOT NULL DEFAULT 0 CHECK (first_pass IN (0, 1)),
    exit_code       INTEGER,
    duration_ms     INTEGER NOT NULL DEFAULT 0,
    tokens_in       INTEGER NOT NULL DEFAULT 0,
    tokens_out      INTEGER NOT NULL DEFAULT 0,
    cost_usd        REAL NOT NULL DEFAULT 0.0,
    harness_version TEXT,
    log_excerpt     TEXT NOT NULL DEFAULT '',
    started_at      TEXT NOT NULL,
    finished_at     TEXT
);

CREATE TABLE IF NOT EXISTS run_events (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id          TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    task_id         TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    event_type      TEXT NOT NULL CHECK (event_type IN ('tool_error', 'gate_fail', 'retry', 'timeout', 'human_reject', 'diff_reverted')),
    failure_tag     TEXT CHECK (failure_tag IN (
                        'wrong_assumption', 'missing_context', 'bad_prompt',
                        'stale_doc', 'test_flaky', 'agent_loop', 'wrong_agent_choice'
                    )),
    summary         TEXT NOT NULL,
    error_sig       TEXT NOT NULL DEFAULT '',
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS rsi_proposals (
    id                  TEXT PRIMARY KEY,
    category            TEXT NOT NULL CHECK (category IN ('prompt_tuning', 'skill_update', 'routing_policy', 'gate_rule', 'wiki_draft')),
    title               TEXT NOT NULL,
    rationale           TEXT NOT NULL,
    target_path         TEXT NOT NULL,
    failure_tag         TEXT NOT NULL,
    recurrence_count    INTEGER NOT NULL,
    evidence_event_ids  TEXT NOT NULL,
    proposed_content    TEXT NOT NULL,
    unified_diff        TEXT NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'rejected', 'promoted', 'rolled_back')),
    eval_status         TEXT NOT NULL DEFAULT 'not_run' CHECK (eval_status IN ('not_run', 'passed', 'regressed')),
    decision_note       TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    decided_at          TEXT
);

CREATE TABLE IF NOT EXISTS harness_versions (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    version_tag     TEXT NOT NULL UNIQUE,
    commit_hash     TEXT NOT NULL,
    proposal_id     TEXT REFERENCES rsi_proposals(id),
    summary         TEXT NOT NULL,
    active          INTEGER NOT NULL DEFAULT 0 CHECK (active IN (0, 1)),
    quarantined     INTEGER NOT NULL DEFAULT 0 CHECK (quarantined IN (0, 1)),
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS golden_tasks (
    id              TEXT PRIMARY KEY,
    title           TEXT NOT NULL,
    verify_cmd      TEXT NOT NULL,
    failure_tag     TEXT CHECK (failure_tag IN (
                        'wrong_assumption', 'missing_context', 'bad_prompt',
                        'stale_doc', 'test_flaky', 'agent_loop', 'wrong_agent_choice'
                    )),
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS eval_runs (
    id                  TEXT PRIMARY KEY,
    proposal_id         TEXT NOT NULL REFERENCES rsi_proposals(id) ON DELETE CASCADE,
    golden_count        INTEGER NOT NULL,
    pass_rate_a         REAL NOT NULL,
    pass_rate_b         REAL NOT NULL,
    avg_retries_a       REAL NOT NULL,
    avg_retries_b       REAL NOT NULL,
    avg_duration_ms_a   REAL NOT NULL,
    avg_duration_ms_b   REAL NOT NULL,
    avg_cost_a          REAL NOT NULL,
    avg_cost_b          REAL NOT NULL,
    verdict             TEXT NOT NULL CHECK (verdict IN ('passed', 'regressed')),
    created_at          TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS memory_nodes (
    id              TEXT PRIMARY KEY,
    project_id      TEXT NOT NULL DEFAULT 'proj-default',
    kind            TEXT NOT NULL,
    key             TEXT NOT NULL,
    label           TEXT NOT NULL,
    weight          REAL NOT NULL DEFAULT 1.0,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    UNIQUE(project_id, kind, key)
);

CREATE TABLE IF NOT EXISTS memory_edges (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    from_node_id    TEXT NOT NULL REFERENCES memory_nodes(id) ON DELETE CASCADE,
    to_node_id      TEXT NOT NULL REFERENCES memory_nodes(id) ON DELETE CASCADE,
    relation        TEXT NOT NULL,
    weight          REAL NOT NULL DEFAULT 1.0,
    evidence_ref    TEXT NOT NULL DEFAULT '',
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS chat_messages (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id      TEXT NOT NULL DEFAULT 'proj-default',
    role            TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'system')),
    content         TEXT NOT NULL,
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS pending_questions (
    id TEXT PRIMARY KEY,
    payload TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS agent_review_settings (
    project_id TEXT PRIMARY KEY REFERENCES projects(id) ON DELETE CASCADE,
    enabled INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
    planner_agent TEXT NOT NULL DEFAULT 'codex',
    planner_model TEXT NOT NULL DEFAULT '',
    implementer_agent TEXT NOT NULL DEFAULT 'claude',
    implementer_model TEXT NOT NULL DEFAULT '',
    reviewer_agent TEXT NOT NULL DEFAULT 'codex',
    reviewer_model TEXT NOT NULL DEFAULT '',
    max_revisions INTEGER NOT NULL DEFAULT 2 CHECK (max_revisions BETWEEN 0 AND 2),
    timeout_secs INTEGER NOT NULL DEFAULT 300 CHECK (timeout_secs BETWEEN 1 AND 3600)
);

CREATE TABLE IF NOT EXISTS agent_review_attempts (
    attempt_id TEXT PRIMARY KEY REFERENCES runs(id) ON DELETE CASCADE,
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    diff_hash TEXT NOT NULL,
    status TEXT NOT NULL,
    planner_output TEXT NOT NULL DEFAULT '',
    reviewer_output TEXT NOT NULL DEFAULT '',
    findings_json TEXT NOT NULL DEFAULT '[]',
    revisions INTEGER NOT NULL DEFAULT 0 CHECK (revisions BETWEEN 0 AND 2),
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_runs_task_id ON runs(task_id);
CREATE INDEX IF NOT EXISTS idx_runs_agent_role ON runs(agent, role);
CREATE INDEX IF NOT EXISTS idx_runs_harness_ver ON runs(harness_version, started_at);
CREATE INDEX IF NOT EXISTS idx_run_events_tag ON run_events(failure_tag, created_at);
CREATE INDEX IF NOT EXISTS idx_proposals_status ON rsi_proposals(status, created_at);
CREATE INDEX IF NOT EXISTS idx_eval_runs_proposal ON eval_runs(proposal_id, created_at);
CREATE INDEX IF NOT EXISTS idx_memory_nodes_proj ON memory_nodes(project_id, kind);
CREATE INDEX IF NOT EXISTS idx_memory_edges_from ON memory_edges(from_node_id);
CREATE INDEX IF NOT EXISTS idx_memory_edges_to ON memory_edges(to_node_id);
CREATE INDEX IF NOT EXISTS idx_chat_messages_proj ON chat_messages(project_id, id);
"#;

#[derive(Debug, Clone)]
pub struct ProjectRunRow {
    pub run: RunRecord,
    pub task_title: String,
    pub failure_tag: Option<String>,
}

#[derive(Debug, Error)]
pub enum DbError {
    #[error("Goal changed or is being run. Reopen it before editing.")]
    GoalEditConflict,
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid enum in database: {0}")]
    ParseEnum(#[from] ParseEnumError),
    #[error("invalid timestamp in database: {0}")]
    ParseTimestamp(#[from] chrono::ParseError),
    #[error("task dependency {0} must be a regular task in this project")]
    InvalidTaskDependency(String),
    #[error("task dependency would create a cycle")]
    TaskDependencyCycle,
    #[error("invalid plan: {0}")]
    InvalidPlan(String),
    #[error("chat thread title cannot be empty")]
    EmptyChatThreadTitle,
    #[error("chat thread {thread_id} is unavailable in project {project_id}")]
    UnknownChatThread {
        project_id: String,
        thread_id: String,
    },
}

pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self, DbError> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        let db = Self { conn };
        db.init_pragmas_and_schema(true)?;
        Ok(db)
    }

    /// Open an existing database for reporting without creating or migrating it.
    pub fn open_read_only(path: &Path) -> Result<Self, DbError> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        Ok(Self { conn })
    }

    pub fn open_in_memory() -> Result<Self, DbError> {
        let conn = Connection::open_in_memory()?;
        let db = Self { conn };
        db.init_pragmas_and_schema(false)?;
        Ok(db)
    }

    fn init_pragmas_and_schema(&self, enable_wal: bool) -> Result<(), DbError> {
        if enable_wal {
            self.conn.pragma_update(None, "journal_mode", "WAL")?;
        }
        self.conn.pragma_update(None, "busy_timeout", 5000)?;
        self.conn.pragma_update(None, "foreign_keys", "ON")?;
        self.conn.execute_batch(SCHEMA_SQL)?;
        self.ensure_column(
            "rsi_proposals",
            "eval_status",
            "ALTER TABLE rsi_proposals ADD COLUMN eval_status TEXT NOT NULL DEFAULT 'not_run'",
        )?;
        self.ensure_column(
            "harness_versions",
            "quarantined",
            "ALTER TABLE harness_versions ADD COLUMN quarantined INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "tasks",
            "model",
            "ALTER TABLE tasks ADD COLUMN model TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "tasks",
            "skill",
            "ALTER TABLE tasks ADD COLUMN skill TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "tasks",
            "attachments",
            "ALTER TABLE tasks ADD COLUMN attachments TEXT NOT NULL DEFAULT '[]'",
        )?;
        self.ensure_column(
            "tasks",
            "project_id",
            "ALTER TABLE tasks ADD COLUMN project_id TEXT NOT NULL DEFAULT 'proj-default'",
        )?;
        self.ensure_column(
            "tasks",
            "parent_task_id",
            "ALTER TABLE tasks ADD COLUMN parent_task_id TEXT",
        )?;
        self.ensure_column(
            "tasks",
            "subtask_order",
            "ALTER TABLE tasks ADD COLUMN subtask_order INTEGER NOT NULL DEFAULT 0",
        )?;
        self.conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_tasks_parent ON tasks(parent_task_id, subtask_order)",
            [],
        )?;
        self.ensure_column(
            "runs",
            "model",
            "ALTER TABLE runs ADD COLUMN model TEXT NOT NULL DEFAULT ''",
        )?;
        self.init_goal_migrations()?;
        self.init_chat_thread_migrations()?;
        self.init_task_queue()?;
        self.init_plan_mode()?;
        self.init_agent_review()?;
        Ok(())
    }

    fn ensure_column(&self, table: &str, col: &str, alter_sql: &str) -> Result<(), DbError> {
        let mut stmt = self.conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let exists = stmt
            .query_map([], |row| row.get::<_, String>(1))?
            .filter_map(Result::ok)
            .any(|name| name == col);
        if !exists {
            self.conn.execute(alter_sql, [])?;
        }
        Ok(())
    }

    pub fn ensure_default_project(&self, name: &str, root_path: &str) -> Result<Project, DbError> {
        if let Some(existing) = self.get_project(DEFAULT_PROJECT_ID)? {
            return Ok(existing);
        }
        let proj = Project {
            id: DEFAULT_PROJECT_ID.to_string(),
            name: name.to_string(),
            root_path: root_path.to_string(),
            created_at: Utc::now(),
        };
        self.insert_project(&proj)?;
        Ok(proj)
    }

    pub fn insert_project(&self, project: &Project) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO projects (id, name, root_path, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![
                project.id,
                project.name,
                project.root_path,
                project.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_projects(&self) -> Result<Vec<Project>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, root_path, created_at FROM projects ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_project)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn get_project(&self, id: &str) -> Result<Option<Project>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, name, root_path, created_at FROM projects WHERE id = ?1")?;
        let row = stmt.query_row(params![id], row_to_project).optional()?;
        match row {
            Some(parsed) => Ok(Some(parsed?)),
            None => Ok(None),
        }
    }

    pub fn insert_task(&self, task: &Task) -> Result<(), DbError> {
        let attachments_json = serde_json::to_string(&task.attachments)?;
        self.conn.execute(
            "INSERT INTO tasks (id, project_id, title, description, kind, status, assigned_agent, model, skill, attachments, role, proposal_id, parent_task_id, subtask_order, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                task.id,
                task.project_id,
                task.title,
                task.description,
                task.kind.as_str(),
                task.status.as_str(),
                task.assigned_agent,
                task.model,
                task.skill,
                attachments_json,
                task.role,
                task.proposal_id,
                task.parent_task_id,
                task.subtask_order,
                task.created_at.to_rfc3339(),
                task.updated_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_tasks(&self) -> Result<Vec<Task>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, description, kind, status, assigned_agent, model, skill, attachments, role, proposal_id, parent_task_id, subtask_order, created_at, updated_at
             FROM tasks
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_task)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn list_tasks_for_project(&self, project_id: &str) -> Result<Vec<Task>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, description, kind, status, assigned_agent, model, skill, attachments, role, proposal_id, parent_task_id, subtask_order, created_at, updated_at
             FROM tasks
             WHERE project_id = ?1
             ORDER BY subtask_order ASC, created_at ASC",
        )?;
        let rows = stmt.query_map(params![project_id], row_to_task)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn list_subtasks(&self, parent_task_id: &str) -> Result<Vec<Task>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, description, kind, status, assigned_agent, model, skill, attachments, role, proposal_id, parent_task_id, subtask_order, created_at, updated_at
             FROM tasks
             WHERE parent_task_id = ?1
             ORDER BY subtask_order ASC, created_at ASC",
        )?;
        let rows = stmt.query_map(params![parent_task_id], row_to_task)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn next_subtask_order(&self, parent_task_id: &str) -> Result<i64, DbError> {
        let next: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(subtask_order) + 1, 0) FROM tasks WHERE parent_task_id = ?1",
            params![parent_task_id],
            |row| row.get(0),
        )?;
        Ok(next)
    }

    /// Attaches an existing task as an ordered sub-task under `parent_task_id`.
    /// Rejects self-attachment, cross-project attachment, or nesting deeper than 1 level.
    pub fn attach_subtask(
        &self,
        parent_task_id: &str,
        subtask_id: &str,
        order: Option<i64>,
    ) -> Result<bool, DbError> {
        if parent_task_id == subtask_id {
            return Ok(false);
        }
        let Some(parent) = self.get_task(parent_task_id)? else {
            return Ok(false);
        };
        let Some(child) = self.get_task(subtask_id)? else {
            return Ok(false);
        };
        if parent.project_id != child.project_id || parent.parent_task_id.is_some() {
            return Ok(false);
        }
        if !self.list_subtasks(subtask_id)?.is_empty() {
            return Ok(false);
        }
        let target_order = match order {
            Some(o) if o >= 0 => o,
            _ => self.next_subtask_order(parent_task_id)?,
        };
        let changed = self.conn.execute(
            "UPDATE tasks SET parent_task_id = ?1, subtask_order = ?2, updated_at = ?3 WHERE id = ?4",
            params![
                parent_task_id,
                target_order,
                Utc::now().to_rfc3339(),
                subtask_id
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn reorder_subtask(
        &self,
        parent_task_id: &str,
        subtask_id: &str,
        move_up: bool,
    ) -> Result<bool, DbError> {
        let mut siblings = self.list_subtasks(parent_task_id)?;
        let Some(pos) = siblings.iter().position(|t| t.id == subtask_id) else {
            return Ok(false);
        };
        let target = if move_up {
            if pos == 0 {
                return Ok(false);
            }
            pos - 1
        } else {
            if pos + 1 >= siblings.len() {
                return Ok(false);
            }
            pos + 1
        };
        siblings.swap(pos, target);
        let now = Utc::now().to_rfc3339();
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        for (idx, sub) in siblings.iter().enumerate() {
            tx.execute(
                "UPDATE tasks SET subtask_order = ?1, updated_at = ?2 WHERE id = ?3",
                params![i64::try_from(idx).unwrap_or(0), &now, &sub.id],
            )?;
        }
        tx.commit()?;
        Ok(true)
    }

    pub fn get_task(&self, id: &str) -> Result<Option<Task>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, description, kind, status, assigned_agent, model, skill, attachments, role, proposal_id, parent_task_id, subtask_order, created_at, updated_at
             FROM tasks WHERE id = ?1",
        )?;
        let row = stmt.query_row(params![id], row_to_task).optional()?;
        match row {
            Some(parsed) => Ok(Some(parsed?)),
            None => Ok(None),
        }
    }

    pub fn approve_review_task(&self, id: &str) -> Result<bool, DbError> {
        match self.latest_run_for_task(id)? {
            Some(run) => self.approve_review_run(id, &run.id),
            None => Ok(false),
        }
    }

    pub fn save_pending_question(&self, id: &str, payload: &str) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO pending_questions (id, payload) VALUES (?1, ?2)",
            params![id, payload],
        )?;
        Ok(())
    }

    pub fn remove_pending_question(&self, id: &str) -> Result<bool, DbError> {
        Ok(self
            .conn
            .execute("DELETE FROM pending_questions WHERE id = ?1", [id])?
            == 1)
    }

    pub fn list_pending_questions(&self) -> Result<Vec<String>, DbError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM pending_questions ORDER BY rowid")?;
        Ok(stmt
            .query_map([], |row| row.get(0))?
            .collect::<Result<_, _>>()?)
    }

    pub fn approve_review_run(&self, task_id: &str, run_id: &str) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE tasks SET status = 'done', updated_at = ?1
             WHERE id = ?2 AND kind = 'task' AND status = 'review'
               AND EXISTS (
                   SELECT 1 FROM runs WHERE id = ?3 AND status = 'passed'
                     AND id = (SELECT id FROM runs WHERE task_id = ?2
                               ORDER BY attempt DESC, rowid DESC LIMIT 1)
               )",
            params![Utc::now().to_rfc3339(), task_id, run_id],
        )?;
        Ok(changed == 1)
    }

    pub fn approve_review_run_with<E: From<DbError>>(
        &self,
        task_id: &str,
        run_id: &str,
        apply: impl FnOnce() -> Result<(), E>,
    ) -> Result<bool, E> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(DbError::from)?;
        let ready: bool = tx.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM tasks WHERE id = ?1 AND kind = 'task' AND status = 'review'
                  AND ?2 = (SELECT id FROM runs WHERE task_id = ?1 ORDER BY attempt DESC, rowid DESC LIMIT 1)
                  AND EXISTS (SELECT 1 FROM runs WHERE id = ?2 AND status = 'passed')
             )",
            params![task_id, run_id],
            |row| row.get(0),
        ).map_err(DbError::from)?;
        if !ready {
            return Ok(false);
        }
        apply()?;
        let changed = self.approve_review_run(task_id, run_id)?;
        tx.commit().map_err(DbError::from)?;
        Ok(changed)
    }

    pub fn request_task_revision(
        &self,
        task_id: &str,
        run_id: &str,
        feedback: &str,
    ) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE tasks SET status = 'backlog', updated_at = ?1,
                description = description || ?4
             WHERE id = ?2 AND kind = 'task' AND status = 'review'
               AND ?3 = (SELECT id FROM runs WHERE task_id = ?2
                         ORDER BY attempt DESC, rowid DESC LIMIT 1)",
            params![
                Utc::now().to_rfc3339(),
                task_id,
                run_id,
                format!("\n\nReview feedback for attempt {run_id}:\n{feedback}")
            ],
        )?;
        Ok(changed == 1)
    }

    pub fn update_task_text(
        &self,
        id: &str,
        title: &str,
        description: &str,
    ) -> Result<bool, DbError> {
        let changed = self.conn.execute(
            "UPDATE tasks SET title = ?1, description = ?2, updated_at = ?3
             WHERE id = ?4 AND kind = 'task'",
            params![title, description, Utc::now().to_rfc3339(), id],
        )?;
        Ok(changed == 1)
    }

    pub fn update_task_status(&self, id: &str, status: TaskStatus) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tasks SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status.as_str(), Utc::now().to_rfc3339(), id],
        )?;
        Ok(())
    }

    pub fn update_task_agent_model(
        &self,
        id: &str,
        agent: &str,
        model: &str,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tasks SET assigned_agent = ?1, model = ?2, updated_at = ?3 WHERE id = ?4",
            params![agent, model, Utc::now().to_rfc3339(), id],
        )?;
        Ok(())
    }

    pub fn update_task_skill(&self, id: &str, skill: &str) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE tasks SET skill = ?1, updated_at = ?2 WHERE id = ?3",
            params![skill, Utc::now().to_rfc3339(), id],
        )?;
        Ok(())
    }

    pub fn update_task_attachments(&self, id: &str, attachments: &[String]) -> Result<(), DbError> {
        let json = serde_json::to_string(attachments)?;
        self.conn.execute(
            "UPDATE tasks SET attachments = ?1, updated_at = ?2 WHERE id = ?3",
            params![json, Utc::now().to_rfc3339(), id],
        )?;
        Ok(())
    }

    pub fn delete_task(&self, id: &str) -> Result<(), DbError> {
        let tx = rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        tx.execute("DELETE FROM tasks WHERE parent_task_id = ?1", params![id])?;
        tx.execute("DELETE FROM tasks WHERE id = ?1", params![id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn next_attempt_for_task(&self, task_id: &str) -> Result<u32, DbError> {
        let max_attempt: i64 = self.conn.query_row(
            "SELECT COALESCE(MAX(attempt), 0) FROM runs WHERE task_id = ?1",
            params![task_id],
            |row| row.get(0),
        )?;
        Ok(u32::try_from(max_attempt.saturating_add(1)).unwrap_or(1))
    }

    pub fn insert_run(&self, run: &RunRecord) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO runs (
                id, task_id, agent, model, role, attempt, status, first_pass, exit_code,
                duration_ms, tokens_in, tokens_out, cost_usd, harness_version,
                log_excerpt, started_at, finished_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
            params![
                run.id,
                run.task_id,
                run.agent,
                run.model,
                run.role,
                i64::from(run.attempt),
                run.status.as_str(),
                if run.first_pass { 1_i64 } else { 0_i64 },
                run.exit_code,
                i64::try_from(run.duration_ms).unwrap_or(i64::MAX),
                i64::try_from(run.tokens_in).unwrap_or(i64::MAX),
                i64::try_from(run.tokens_out).unwrap_or(i64::MAX),
                run.cost_usd,
                run.harness_version,
                run.log_excerpt,
                run.started_at.to_rfc3339(),
                run.finished_at.map(|dt| dt.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    pub fn list_runs_for_task(&self, task_id: &str) -> Result<Vec<RunRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task_id, agent, model, role, attempt, status, first_pass, exit_code,
                    duration_ms, tokens_in, tokens_out, cost_usd, harness_version,
                    log_excerpt, started_at, finished_at
             FROM runs WHERE task_id = ?1 ORDER BY attempt ASC, rowid ASC",
        )?;
        let rows = stmt.query_map(params![task_id], row_to_run)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn latest_run_for_task(&self, task_id: &str) -> Result<Option<RunRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task_id, agent, model, role, attempt, status, first_pass, exit_code,
                    duration_ms, tokens_in, tokens_out, cost_usd, harness_version,
                    log_excerpt, started_at, finished_at
             FROM runs WHERE task_id = ?1 ORDER BY attempt DESC, rowid DESC LIMIT 1",
        )?;
        let row = stmt.query_row(params![task_id], row_to_run).optional()?;
        match row {
            Some(parsed) => Ok(Some(parsed?)),
            None => Ok(None),
        }
    }

    pub fn list_runs_for_harness_version(
        &self,
        harness_version: &str,
    ) -> Result<Vec<RunRecord>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, task_id, agent, model, role, attempt, status, first_pass, exit_code,
                    duration_ms, tokens_in, tokens_out, cost_usd, harness_version,
                    log_excerpt, started_at, finished_at
             FROM runs WHERE harness_version = ?1 ORDER BY started_at DESC, rowid DESC",
        )?;
        let rows = stmt.query_map(params![harness_version], row_to_run)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn list_recent_runs_for_project(
        &self,
        project_id: &str,
        limit: usize,
    ) -> Result<Vec<ProjectRunRow>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT r.id, r.task_id, r.agent, r.model, r.role, r.attempt, r.status, r.first_pass,
                    r.exit_code, r.duration_ms, r.tokens_in, r.tokens_out, r.cost_usd,
                    r.harness_version, r.log_excerpt, r.started_at, r.finished_at,
                    t.title,
                    (SELECT re.failure_tag FROM run_events re
                     WHERE re.run_id = r.id AND re.failure_tag != ''
                     ORDER BY re.id DESC LIMIT 1)
             FROM runs r
             INNER JOIN tasks t ON t.id = r.task_id
             WHERE t.project_id = ?1
             ORDER BY r.started_at DESC, r.rowid DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![project_id, i64::try_from(limit).unwrap_or(40)],
            |row| {
                let run = row_to_run(row)?;
                let task_title: String = row.get(17)?;
                let failure_tag: Option<String> = row.get(18)?;
                Ok((run, task_title, failure_tag))
            },
        )?;
        let mut out = Vec::new();
        for item in rows {
            let (run_res, task_title, failure_tag) = item?;
            out.push(ProjectRunRow {
                run: run_res?,
                task_title,
                failure_tag: failure_tag.filter(|s| !s.trim().is_empty()),
            });
        }
        Ok(out)
    }

    pub fn insert_run_event(&self, event: &RunEvent) -> Result<i64, DbError> {
        self.conn.execute(
            "INSERT INTO run_events (run_id, task_id, event_type, failure_tag, summary, error_sig, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                event.run_id,
                event.task_id,
                event.event_type.as_str(),
                event.failure_tag.map(FailureTag::as_str),
                event.summary,
                event.error_sig,
                event.created_at.to_rfc3339(),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn run_event_exists(
        &self,
        created_at: DateTime<Utc>,
        error_sig: &str,
        summary: &str,
    ) -> Result<bool, DbError> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM run_events
             WHERE created_at = ?1 AND error_sig = ?2 AND summary = ?3",
            params![created_at.to_rfc3339(), error_sig, summary],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub fn list_run_events(&self, limit: usize) -> Result<Vec<RunEvent>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, run_id, task_id, event_type, failure_tag, summary, error_sig, created_at
             FROM run_events
             ORDER BY created_at DESC, id DESC
             LIMIT ?1",
        )?;
        let limit_i64 = i64::try_from(limit).unwrap_or(i64::MAX);
        let rows = stmt.query_map(params![limit_i64], row_to_run_event)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn list_run_events_by_tag(&self, tag: FailureTag) -> Result<Vec<RunEvent>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, run_id, task_id, event_type, failure_tag, summary, error_sig, created_at
             FROM run_events
             WHERE failure_tag = ?1
             ORDER BY created_at DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![tag.as_str()], row_to_run_event)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn insert_proposal(&self, proposal: &RsiProposal) -> Result<(), DbError> {
        let evidence_json = serde_json::to_string(&proposal.evidence_event_ids)?;
        self.conn.execute(
            "INSERT INTO rsi_proposals (
                id, category, title, rationale, target_path, failure_tag,
                recurrence_count, evidence_event_ids, proposed_content, unified_diff,
                status, eval_status, decision_note, created_at, decided_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            params![
                proposal.id,
                proposal.category.as_str(),
                proposal.title,
                proposal.rationale,
                proposal.target_path,
                proposal.failure_tag.as_str(),
                i64::try_from(proposal.recurrence_count).unwrap_or(i64::MAX),
                evidence_json,
                proposal.proposed_content,
                proposal.unified_diff,
                proposal.status.as_str(),
                proposal.eval_status.as_str(),
                proposal.decision_note,
                proposal.created_at.to_rfc3339(),
                proposal.decided_at.map(|dt| dt.to_rfc3339()),
            ],
        )?;
        Ok(())
    }

    pub fn list_proposals(&self) -> Result<Vec<RsiProposal>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, category, title, rationale, target_path, failure_tag,
                    recurrence_count, evidence_event_ids, proposed_content, unified_diff,
                    status, eval_status, decision_note, created_at, decided_at
             FROM rsi_proposals
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map([], row_to_proposal)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn get_proposal(&self, id: &str) -> Result<Option<RsiProposal>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, category, title, rationale, target_path, failure_tag,
                    recurrence_count, evidence_event_ids, proposed_content, unified_diff,
                    status, eval_status, decision_note, created_at, decided_at
             FROM rsi_proposals WHERE id = ?1",
        )?;
        let row = stmt.query_row(params![id], row_to_proposal).optional()?;
        match row {
            Some(parsed) => Ok(Some(parsed?)),
            None => Ok(None),
        }
    }

    pub fn update_proposal_eval_status(
        &self,
        id: &str,
        eval_status: EvalStatus,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE rsi_proposals SET eval_status = ?1 WHERE id = ?2",
            params![eval_status.as_str(), id],
        )?;
        Ok(())
    }

    pub fn last_proposal_timestamp(
        &self,
        tag: FailureTag,
        target_path: &str,
    ) -> Result<Option<DateTime<Utc>>, DbError> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT created_at FROM rsi_proposals
                 WHERE failure_tag = ?1 AND target_path = ?2
                 ORDER BY created_at DESC LIMIT 1",
                params![tag.as_str(), target_path],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(s) => Ok(Some(parse_utc(&s)?)),
            None => Ok(None),
        }
    }

    pub fn update_proposal_decision(
        &self,
        id: &str,
        status: ProposalStatus,
        note: &str,
        decided_at: DateTime<Utc>,
    ) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE rsi_proposals SET status = ?1, decision_note = ?2, decided_at = ?3 WHERE id = ?4",
            params![status.as_str(), note, decided_at.to_rfc3339(), id],
        )?;
        Ok(())
    }

    pub fn record_harness_version(
        &mut self,
        version_tag: &str,
        commit_hash: &str,
        proposal_id: Option<&str>,
        summary: &str,
    ) -> Result<HarnessVersion, DbError> {
        let now = Utc::now();
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE harness_versions SET active = 0", [])?;
        tx.execute(
            "INSERT INTO harness_versions (version_tag, commit_hash, proposal_id, summary, active, created_at)
             VALUES (?1, ?2, ?3, ?4, 1, ?5)",
            params![version_tag, commit_hash, proposal_id, summary, now.to_rfc3339()],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        Ok(HarnessVersion {
            id,
            version_tag: version_tag.to_string(),
            commit_hash: commit_hash.to_string(),
            proposal_id: proposal_id.map(ToString::to_string),
            summary: summary.to_string(),
            active: true,
            quarantined: false,
            created_at: now,
        })
    }

    pub fn list_harness_versions(&self) -> Result<Vec<HarnessVersion>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, version_tag, commit_hash, proposal_id, summary, active, quarantined, created_at
             FROM harness_versions
             ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], row_to_harness_version)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn active_harness_version(&self) -> Result<Option<HarnessVersion>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, version_tag, commit_hash, proposal_id, summary, active, quarantined, created_at
             FROM harness_versions
             WHERE active = 1
             ORDER BY id DESC LIMIT 1",
        )?;
        let row = stmt.query_row([], row_to_harness_version).optional()?;
        match row {
            Some(parsed) => Ok(Some(parsed?)),
            None => Ok(None),
        }
    }

    pub fn set_active_harness_version(&mut self, id: i64) -> Result<(), DbError> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE harness_versions SET active = 0", [])?;
        tx.execute(
            "UPDATE harness_versions SET active = 1 WHERE id = ?1",
            params![id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn set_harness_quarantined(&self, id: i64, quarantined: bool) -> Result<(), DbError> {
        self.conn.execute(
            "UPDATE harness_versions SET quarantined = ?1 WHERE id = ?2",
            params![if quarantined { 1_i64 } else { 0_i64 }, id],
        )?;
        Ok(())
    }

    pub fn insert_golden_task(&self, golden: &GoldenTask) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO golden_tasks (id, title, verify_cmd, failure_tag, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                golden.id,
                golden.title,
                golden.verify_cmd,
                golden.failure_tag.map(FailureTag::as_str),
                golden.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn list_golden_tasks(&self) -> Result<Vec<GoldenTask>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, title, verify_cmd, failure_tag, created_at
             FROM golden_tasks
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], row_to_golden_task)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn insert_eval_run(&self, eval: &EvalRun) -> Result<(), DbError> {
        self.conn.execute(
            "INSERT INTO eval_runs (
                id, proposal_id, golden_count, pass_rate_a, pass_rate_b,
                avg_retries_a, avg_retries_b, avg_duration_ms_a, avg_duration_ms_b,
                avg_cost_a, avg_cost_b, verdict, created_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                eval.id,
                eval.proposal_id,
                i64::try_from(eval.golden_count).unwrap_or(i64::MAX),
                eval.pass_rate_a,
                eval.pass_rate_b,
                eval.avg_retries_a,
                eval.avg_retries_b,
                eval.avg_duration_ms_a,
                eval.avg_duration_ms_b,
                eval.avg_cost_a,
                eval.avg_cost_b,
                eval.verdict.as_str(),
                eval.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    pub fn latest_eval_run_for_proposal(
        &self,
        proposal_id: &str,
    ) -> Result<Option<EvalRun>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, proposal_id, golden_count, pass_rate_a, pass_rate_b,
                    avg_retries_a, avg_retries_b, avg_duration_ms_a, avg_duration_ms_b,
                    avg_cost_a, avg_cost_b, verdict, created_at
             FROM eval_runs
             WHERE proposal_id = ?1
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )?;
        let row = stmt
            .query_row(params![proposal_id], row_to_eval_run)
            .optional()?;
        match row {
            Some(parsed) => Ok(Some(parsed?)),
            None => Ok(None),
        }
    }

    pub fn wiki_draft(&self, run: &str) -> Result<Option<String>, DbError> {
        Ok(self
            .conn
            .query_row(
                "SELECT body FROM wiki_drafts WHERE run_id=?1",
                [run],
                |row| row.get(0),
            )
            .optional()?)
    }
    pub fn save_wiki_draft(&self, run: &str, body: &str) -> Result<(), DbError> {
        self.conn.execute("INSERT INTO wiki_drafts VALUES (?1, ?2) ON CONFLICT(run_id) DO UPDATE SET body=excluded.body",[run,body])?;
        Ok(())
    }
    pub fn upsert_memory_node(
        &self,
        project_id: &str,
        kind: MemoryNodeKind,
        key: &str,
        label: &str,
        weight_delta: f64,
    ) -> Result<MemoryNode, DbError> {
        let now = Utc::now();
        let existing: Option<(String, f64, String)> = self
            .conn
            .query_row(
                "SELECT id, weight, created_at FROM memory_nodes
                 WHERE project_id = ?1 AND kind = ?2 AND key = ?3",
                params![project_id, kind.as_str(), key],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;

        if let Some((id, weight, created_raw)) = existing {
            let new_weight = (weight + weight_delta).max(0.1);
            self.conn.execute(
                "UPDATE memory_nodes SET label = ?1, weight = ?2, updated_at = ?3 WHERE id = ?4",
                params![label, new_weight, now.to_rfc3339(), id],
            )?;
            Ok(MemoryNode {
                id,
                project_id: project_id.to_string(),
                kind,
                key: key.to_string(),
                label: label.to_string(),
                weight: new_weight,
                created_at: parse_utc(&created_raw)?,
                updated_at: now,
            })
        } else {
            let id = aiboard_core::new_id("mnode");
            let init_weight = weight_delta.max(1.0);
            self.conn.execute(
                "INSERT INTO memory_nodes (id, project_id, kind, key, label, weight, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                params![
                    id,
                    project_id,
                    kind.as_str(),
                    key,
                    label,
                    init_weight,
                    now.to_rfc3339(),
                    now.to_rfc3339(),
                ],
            )?;
            Ok(MemoryNode {
                id,
                project_id: project_id.to_string(),
                kind,
                key: key.to_string(),
                label: label.to_string(),
                weight: init_weight,
                created_at: now,
                updated_at: now,
            })
        }
    }

    pub fn insert_memory_edge(
        &self,
        from_node_id: &str,
        to_node_id: &str,
        relation: MemoryRelation,
        weight: f64,
        evidence_ref: &str,
    ) -> Result<i64, DbError> {
        let now = Utc::now();
        self.conn.execute(
            "INSERT INTO memory_edges (from_node_id, to_node_id, relation, weight, evidence_ref, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                from_node_id,
                to_node_id,
                relation.as_str(),
                weight,
                evidence_ref,
                now.to_rfc3339(),
            ],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_memory_nodes(&self, project_id: Option<&str>) -> Result<Vec<MemoryNode>, DbError> {
        let mut out = Vec::new();
        if let Some(pid) = project_id {
            let mut stmt = self.conn.prepare(
                "SELECT id, project_id, kind, key, label, weight, created_at, updated_at
                 FROM memory_nodes WHERE project_id = ?1 ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map(params![pid], row_to_memory_node)?;
            for row in rows {
                out.push(row??);
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT id, project_id, kind, key, label, weight, created_at, updated_at
                 FROM memory_nodes ORDER BY updated_at DESC",
            )?;
            let rows = stmt.query_map([], row_to_memory_node)?;
            for row in rows {
                out.push(row??);
            }
        }
        Ok(out)
    }

    pub fn list_memory_edges(&self) -> Result<Vec<MemoryEdge>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, from_node_id, to_node_id, relation, weight, evidence_ref, created_at
             FROM memory_edges ORDER BY id DESC",
        )?;
        let rows = stmt.query_map([], row_to_memory_edge)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn list_memory_edges_for_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<MemoryEdge>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT e.id, e.from_node_id, e.to_node_id, e.relation, e.weight, e.evidence_ref, e.created_at
             FROM memory_edges e
             JOIN memory_nodes n1 ON n1.id = e.from_node_id
             JOIN memory_nodes n2 ON n2.id = e.to_node_id
             WHERE n1.project_id = ?1 AND n2.project_id = ?1
             ORDER BY e.id DESC",
        )?;
        let rows = stmt.query_map(params![project_id], row_to_memory_edge)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row??);
        }
        Ok(out)
    }

    pub fn delete_memory_node(&self, id: &str) -> Result<(), DbError> {
        self.conn
            .execute("DELETE FROM memory_nodes WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn insert_chat_message(
        &self,
        project_id: &str,
        role: ChatRole,
        content: &str,
    ) -> Result<ChatMessage, DbError> {
        self.insert_chat_message_for_thread(project_id, None, role, content)
    }

    pub fn list_chat_messages_for_project(
        &self,
        project_id: &str,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, DbError> {
        self.list_chat_messages_for_thread(project_id, None, limit)
    }

    pub fn metrics_summary(&self) -> Result<RsiMetricsSummary, DbError> {
        let mut agent_stmt = self.conn.prepare(
            "SELECT
                agent,
                model,
                role,
                COUNT(*) AS total_runs,
                SUM(first_pass) AS first_pass_runs,
                AVG(attempt) AS avg_attempts,
                AVG(duration_ms) AS avg_duration_ms,
                AVG(cost_usd) AS avg_cost_usd
             FROM runs
             GROUP BY agent, model, role
             ORDER BY total_runs DESC, agent ASC",
        )?;

        let mut by_agent = Vec::new();
        let agent_rows = agent_stmt.query_map([], |row| {
            let total_runs: i64 = row.get(3)?;
            let first_pass_runs: i64 = row.get(4)?;
            let total_u64 = u64::try_from(total_runs).unwrap_or(0);
            let fp_u64 = u64::try_from(first_pass_runs).unwrap_or(0);
            let rate = if total_u64 > 0 {
                (fp_u64 as f64) / (total_u64 as f64)
            } else {
                0.0
            };
            Ok(AgentMetricsRow {
                agent: row.get(0)?,
                model: row.get(1)?,
                role: row.get(2)?,
                total_runs: total_u64,
                first_pass_runs: fp_u64,
                first_pass_rate: rate,
                avg_attempts: row.get(5)?,
                avg_duration_ms: row.get(6)?,
                avg_cost_usd: row.get(7)?,
            })
        })?;
        for row in agent_rows {
            by_agent.push(row?);
        }

        let mut tag_stmt = self.conn.prepare(
            "SELECT failure_tag, COUNT(*) AS cnt
             FROM run_events
             WHERE failure_tag IS NOT NULL
             GROUP BY failure_tag
             ORDER BY cnt DESC, failure_tag ASC",
        )?;
        let mut top_failures = Vec::new();
        let tag_rows = tag_stmt.query_map([], |row| {
            let tag_str: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            Ok((tag_str, count))
        })?;
        for row in tag_rows {
            let (tag_str, count) = row?;
            let failure_tag = FailureTag::from_str(&tag_str)?;
            top_failures.push(FailureTagCount {
                failure_tag,
                count: u64::try_from(count).unwrap_or(0),
            });
        }

        let total_runs: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))?;
        let avg_retries_per_task: f64 = self.conn.query_row(
            "SELECT COALESCE(AVG(retries), 0.0)
             FROM (
                SELECT task_id, MAX(attempt) - 1 AS retries
                FROM runs
                GROUP BY task_id
             )",
            [],
            |row| row.get(0),
        )?;

        let routing_scoreboard = build_routing_scoreboard(&by_agent);

        Ok(RsiMetricsSummary {
            by_agent,
            top_failures,
            routing_scoreboard,
            total_runs: u64::try_from(total_runs).unwrap_or(0),
            avg_retries_per_task,
        })
    }
}

fn parse_utc(raw: &str) -> Result<DateTime<Utc>, DbError> {
    Ok(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc))
}

fn row_to_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Project, DbError>> {
    let id: String = row.get(0)?;
    let name: String = row.get(1)?;
    let root_path: String = row.get(2)?;
    let created_raw: String = row.get(3)?;
    Ok((|| {
        Ok(Project {
            id,
            name,
            root_path,
            created_at: parse_utc(&created_raw)?,
        })
    })())
}

fn row_to_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Task, DbError>> {
    let id: String = row.get(0)?;
    let project_id: String = row.get(1)?;
    let title: String = row.get(2)?;
    let description: String = row.get(3)?;
    let kind_raw: String = row.get(4)?;
    let status_raw: String = row.get(5)?;
    let assigned_agent: String = row.get(6)?;
    let model: String = row.get(7)?;
    let skill: String = row.get(8)?;
    let attachments_raw: String = row.get(9)?;
    let role: String = row.get(10)?;
    let proposal_id: Option<String> = row.get(11)?;
    let parent_task_id: Option<String> = row.get(12)?;
    let subtask_order: i64 = row.get(13)?;
    let created_raw: String = row.get(14)?;
    let updated_raw: String = row.get(15)?;

    Ok((|| {
        let attachments: Vec<String> = serde_json::from_str(&attachments_raw).unwrap_or_default();
        Ok(Task {
            id,
            project_id,
            title,
            description,
            kind: TaskKind::from_str(&kind_raw)?,
            status: TaskStatus::from_str(&status_raw)?,
            assigned_agent,
            model,
            skill,
            attachments,
            role,
            proposal_id,
            parent_task_id,
            subtask_order,
            created_at: parse_utc(&created_raw)?,
            updated_at: parse_utc(&updated_raw)?,
        })
    })())
}

fn row_to_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<RunRecord, DbError>> {
    let id: String = row.get(0)?;
    let task_id: String = row.get(1)?;
    let agent: String = row.get(2)?;
    let model: String = row.get(3)?;
    let role: String = row.get(4)?;
    let attempt: i64 = row.get(5)?;
    let status_raw: String = row.get(6)?;
    let first_pass: i64 = row.get(7)?;
    let exit_code: Option<i32> = row.get(8)?;
    let duration_ms: i64 = row.get(9)?;
    let tokens_in: i64 = row.get(10)?;
    let tokens_out: i64 = row.get(11)?;
    let cost_usd: f64 = row.get(12)?;
    let harness_version: Option<String> = row.get(13)?;
    let log_excerpt: String = row.get(14)?;
    let started_raw: String = row.get(15)?;
    let finished_raw: Option<String> = row.get(16)?;

    Ok((|| {
        Ok(RunRecord {
            id,
            task_id,
            agent,
            model,
            role,
            attempt: u32::try_from(attempt).unwrap_or(1),
            status: RunStatus::from_str(&status_raw)?,
            first_pass: first_pass != 0,
            exit_code,
            duration_ms: u64::try_from(duration_ms).unwrap_or(0),
            tokens_in: u64::try_from(tokens_in).unwrap_or(0),
            tokens_out: u64::try_from(tokens_out).unwrap_or(0),
            cost_usd,
            harness_version,
            log_excerpt,
            started_at: parse_utc(&started_raw)?,
            finished_at: match finished_raw {
                Some(raw) => Some(parse_utc(&raw)?),
                None => None,
            },
        })
    })())
}

fn row_to_run_event(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<RunEvent, DbError>> {
    let id: i64 = row.get(0)?;
    let run_id: String = row.get(1)?;
    let task_id: String = row.get(2)?;
    let event_type_raw: String = row.get(3)?;
    let failure_tag_raw: Option<String> = row.get(4)?;
    let summary: String = row.get(5)?;
    let error_sig: String = row.get(6)?;
    let created_raw: String = row.get(7)?;

    Ok((|| {
        let failure_tag = match failure_tag_raw {
            Some(raw) => Some(FailureTag::from_str(&raw)?),
            None => None,
        };
        Ok(RunEvent {
            id,
            run_id,
            task_id,
            event_type: RunEventType::from_str(&event_type_raw)?,
            failure_tag,
            summary,
            error_sig,
            created_at: parse_utc(&created_raw)?,
        })
    })())
}

fn build_routing_scoreboard(by_agent: &[AgentMetricsRow]) -> Vec<RoutingScoreRow> {
    let mut rows: Vec<RoutingScoreRow> = by_agent
        .iter()
        .map(|row| {
            let avg_retries = (row.avg_attempts - 1.0).max(0.0);
            let score = row.first_pass_rate * 100.0 - avg_retries * 15.0;
            RoutingScoreRow {
                role: row.role.clone(),
                agent: row.agent.clone(),
                total_runs: row.total_runs,
                first_pass_rate: row.first_pass_rate,
                avg_retries,
                score,
                recommended: false,
            }
        })
        .collect();

    rows.sort_by(|a, b| {
        a.role
            .cmp(&b.role)
            .then_with(|| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| b.total_runs.cmp(&a.total_runs))
    });

    let mut seen_role: Option<String> = None;
    for row in &mut rows {
        if seen_role.as_deref() != Some(row.role.as_str()) {
            row.recommended = true;
            seen_role = Some(row.role.clone());
        }
    }
    rows
}

fn row_to_proposal(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<RsiProposal, DbError>> {
    let id: String = row.get(0)?;
    let category_raw: String = row.get(1)?;
    let title: String = row.get(2)?;
    let rationale: String = row.get(3)?;
    let target_path: String = row.get(4)?;
    let failure_tag_raw: String = row.get(5)?;
    let recurrence_count: i64 = row.get(6)?;
    let evidence_raw: String = row.get(7)?;
    let proposed_content: String = row.get(8)?;
    let unified_diff: String = row.get(9)?;
    let status_raw: String = row.get(10)?;
    let eval_status_raw: String = row.get(11)?;
    let decision_note: String = row.get(12)?;
    let created_raw: String = row.get(13)?;
    let decided_raw: Option<String> = row.get(14)?;

    Ok((|| {
        Ok(RsiProposal {
            id,
            category: ProposalCategory::from_str(&category_raw)?,
            title,
            rationale,
            target_path,
            failure_tag: FailureTag::from_str(&failure_tag_raw)?,
            recurrence_count: usize::try_from(recurrence_count).unwrap_or(0),
            evidence_event_ids: serde_json::from_str(&evidence_raw)?,
            proposed_content,
            unified_diff,
            status: ProposalStatus::from_str(&status_raw)?,
            eval_status: EvalStatus::from_str(&eval_status_raw)?,
            decision_note,
            created_at: parse_utc(&created_raw)?,
            decided_at: match decided_raw {
                Some(raw) => Some(parse_utc(&raw)?),
                None => None,
            },
        })
    })())
}

fn row_to_harness_version(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<HarnessVersion, DbError>> {
    let id: i64 = row.get(0)?;
    let version_tag: String = row.get(1)?;
    let commit_hash: String = row.get(2)?;
    let proposal_id: Option<String> = row.get(3)?;
    let summary: String = row.get(4)?;
    let active: i64 = row.get(5)?;
    let quarantined: i64 = row.get(6)?;
    let created_raw: String = row.get(7)?;

    Ok((|| {
        Ok(HarnessVersion {
            id,
            version_tag,
            commit_hash,
            proposal_id,
            summary,
            active: active != 0,
            quarantined: quarantined != 0,
            created_at: parse_utc(&created_raw)?,
        })
    })())
}

fn row_to_golden_task(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<GoldenTask, DbError>> {
    let id: String = row.get(0)?;
    let title: String = row.get(1)?;
    let verify_cmd: String = row.get(2)?;
    let failure_tag_raw: Option<String> = row.get(3)?;
    let created_raw: String = row.get(4)?;

    Ok((|| {
        let failure_tag = match failure_tag_raw {
            Some(raw) => Some(FailureTag::from_str(&raw)?),
            None => None,
        };
        Ok(GoldenTask {
            id,
            title,
            verify_cmd,
            failure_tag,
            created_at: parse_utc(&created_raw)?,
        })
    })())
}

fn row_to_memory_node(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<MemoryNode, DbError>> {
    let id: String = row.get(0)?;
    let project_id: String = row.get(1)?;
    let kind_raw: String = row.get(2)?;
    let key: String = row.get(3)?;
    let label: String = row.get(4)?;
    let weight: f64 = row.get(5)?;
    let created_raw: String = row.get(6)?;
    let updated_raw: String = row.get(7)?;
    Ok((|| {
        Ok(MemoryNode {
            id,
            project_id,
            kind: MemoryNodeKind::from_str(&kind_raw)?,
            key,
            label,
            weight,
            created_at: parse_utc(&created_raw)?,
            updated_at: parse_utc(&updated_raw)?,
        })
    })())
}

fn row_to_memory_edge(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<MemoryEdge, DbError>> {
    let id: i64 = row.get(0)?;
    let from_node_id: String = row.get(1)?;
    let to_node_id: String = row.get(2)?;
    let rel_raw: String = row.get(3)?;
    let weight: f64 = row.get(4)?;
    let evidence_ref: String = row.get(5)?;
    let created_raw: String = row.get(6)?;
    Ok((|| {
        Ok(MemoryEdge {
            id,
            from_node_id,
            to_node_id,
            relation: MemoryRelation::from_str(&rel_raw)?,
            weight,
            evidence_ref,
            created_at: parse_utc(&created_raw)?,
        })
    })())
}

fn row_to_chat_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ChatMessage, DbError>> {
    let id: i64 = row.get(0)?;
    let project_id: String = row.get(1)?;
    let role_raw: String = row.get(2)?;
    let content: String = row.get(3)?;
    let created_raw: String = row.get(4)?;
    Ok((|| {
        Ok(ChatMessage {
            id,
            project_id,
            role: ChatRole::from_str(&role_raw)?,
            content,
            created_at: parse_utc(&created_raw)?,
        })
    })())
}

fn row_to_eval_run(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<EvalRun, DbError>> {
    let id: String = row.get(0)?;
    let proposal_id: String = row.get(1)?;
    let golden_count: i64 = row.get(2)?;
    let pass_rate_a: f64 = row.get(3)?;
    let pass_rate_b: f64 = row.get(4)?;
    let avg_retries_a: f64 = row.get(5)?;
    let avg_retries_b: f64 = row.get(6)?;
    let avg_duration_ms_a: f64 = row.get(7)?;
    let avg_duration_ms_b: f64 = row.get(8)?;
    let avg_cost_a: f64 = row.get(9)?;
    let avg_cost_b: f64 = row.get(10)?;
    let verdict_raw: String = row.get(11)?;
    let created_raw: String = row.get(12)?;

    Ok((|| {
        Ok(EvalRun {
            id,
            proposal_id,
            golden_count: usize::try_from(golden_count).unwrap_or(0),
            pass_rate_a,
            pass_rate_b,
            avg_retries_a,
            avg_retries_b,
            avg_duration_ms_a,
            avg_duration_ms_b,
            avg_cost_a,
            avg_cost_b,
            verdict: EvalStatus::from_str(&verdict_raw)?,
            created_at: parse_utc(&created_raw)?,
        })
    })())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_core::new_id;

    #[test]
    fn task_run_event_and_metrics_aggregations() {
        let db = Database::open_in_memory().expect("in-memory db");
        let task1 = Task::new(
            "Implement auth",
            "Add token checks",
            "claude",
            "implementer",
        );
        let task2 = Task::new("Fix TUI layout", "Handle 80x24 width", "agy", "ui");
        db.insert_task(&task1).expect("insert task1");
        db.insert_task(&task2).expect("insert task2");

        let now = Utc::now();
        let run1 = RunRecord {
            id: new_id("run"),
            task_id: task1.id.clone(),
            agent: "claude".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            attempt: 1,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: Some(1),
            duration_ms: 1200,
            tokens_in: 500,
            tokens_out: 200,
            cost_usd: 0.02,
            harness_version: Some("v1".to_string()),
            log_excerpt: "clippy failed".to_string(),
            started_at: now,
            finished_at: Some(now),
        };
        let run2 = RunRecord {
            id: new_id("run"),
            task_id: task1.id.clone(),
            agent: "claude".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            attempt: 2,
            status: RunStatus::Passed,
            first_pass: false,
            exit_code: Some(0),
            duration_ms: 900,
            tokens_in: 400,
            tokens_out: 150,
            cost_usd: 0.01,
            harness_version: Some("v1".to_string()),
            log_excerpt: "passed".to_string(),
            started_at: now,
            finished_at: Some(now),
        };
        let run3 = RunRecord {
            id: new_id("run"),
            task_id: task2.id.clone(),
            agent: "agy".to_string(),
            model: String::new(),
            role: "ui".to_string(),
            attempt: 1,
            status: RunStatus::Passed,
            first_pass: true,
            exit_code: Some(0),
            duration_ms: 500,
            tokens_in: 300,
            tokens_out: 100,
            cost_usd: 0.005,
            harness_version: Some("v1".to_string()),
            log_excerpt: "ok".to_string(),
            started_at: now,
            finished_at: Some(now),
        };
        db.insert_run(&run1).expect("insert run1");
        db.insert_run(&run2).expect("insert run2");
        db.insert_run(&run3).expect("insert run3");
        assert_eq!(db.next_attempt_for_task(&task1.id).expect("attempt"), 3);

        for idx in 0..2 {
            let ev = RunEvent {
                id: 0,
                run_id: run1.id.clone(),
                task_id: task1.id.clone(),
                event_type: RunEventType::GateFail,
                failure_tag: Some(FailureTag::MissingContext),
                summary: format!("missing schema context #{idx}"),
                error_sig: "E0425".to_string(),
                created_at: now,
            };
            db.insert_run_event(&ev).expect("insert event");
        }

        let metrics = db.metrics_summary().expect("metrics");
        assert_eq!(metrics.total_runs, 3);
        assert_eq!(metrics.by_agent.len(), 2);
        assert!((metrics.avg_retries_per_task - 0.5).abs() < 1e-6);
        assert_eq!(metrics.top_failures.len(), 1);
        assert_eq!(
            metrics.top_failures[0].failure_tag,
            FailureTag::MissingContext
        );
        assert_eq!(metrics.top_failures[0].count, 2);
    }

    #[test]
    fn proposals_and_harness_versions_roundtrip() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let now = Utc::now();
        let proposal = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::SkillUpdate,
            title: "Check schema constraints first".to_string(),
            rationale: "Recurring missing_context".to_string(),
            target_path: ".aiboard/harness/skills/db-checklist.md".to_string(),
            failure_tag: FailureTag::MissingContext,
            recurrence_count: 2,
            evidence_event_ids: vec![1, 2],
            proposed_content: "- Always inspect schema".to_string(),
            unified_diff: "+- Always inspect schema".to_string(),
            status: ProposalStatus::Pending,
            eval_status: EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: now,
            decided_at: None,
        };
        db.insert_proposal(&proposal).expect("insert proposal");
        assert!(
            db.last_proposal_timestamp(FailureTag::MissingContext, &proposal.target_path)
                .expect("ts")
                .is_some()
        );

        db.update_proposal_decision(&proposal.id, ProposalStatus::Approved, "LGTM", now)
            .expect("approve");
        let loaded = db.get_proposal(&proposal.id).expect("get").expect("exists");
        assert_eq!(loaded.status, ProposalStatus::Approved);
        assert_eq!(loaded.decision_note, "LGTM");

        let v1 = db
            .record_harness_version("v1", "abc111", None, "initial")
            .expect("v1");
        let v2 = db
            .record_harness_version("v2", "def222", Some(&proposal.id), "promote checklist")
            .expect("v2");
        assert_eq!(
            db.active_harness_version()
                .expect("active")
                .expect("some")
                .id,
            v2.id
        );
        db.set_active_harness_version(v1.id).expect("rollback");
        assert_eq!(
            db.active_harness_version()
                .expect("active")
                .expect("some")
                .id,
            v1.id
        );
    }

    #[test]
    fn golden_tasks_eval_runs_quarantine_and_routing_scoreboard() {
        let mut db = Database::open_in_memory().expect("in-memory db");
        let golden = GoldenTask::new(
            "Schema checklist check",
            "test -f \"$AIBOARD_HARNESS_DIR/skills/context-checklist.md\"",
            Some(FailureTag::MissingContext),
        );
        db.insert_golden_task(&golden).expect("insert golden");
        assert_eq!(db.list_golden_tasks().expect("list golden").len(), 1);

        let now = Utc::now();
        let proposal = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::SkillUpdate,
            title: "Checklist".to_string(),
            rationale: "test".to_string(),
            target_path: ".aiboard/harness/skills/context-checklist.md".to_string(),
            failure_tag: FailureTag::MissingContext,
            recurrence_count: 2,
            evidence_event_ids: vec![1, 2],
            proposed_content: "updated".to_string(),
            unified_diff: "+updated".to_string(),
            status: ProposalStatus::Pending,
            eval_status: EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: now,
            decided_at: None,
        };
        db.insert_proposal(&proposal).expect("insert proposal");

        let eval = EvalRun {
            id: new_id("eval"),
            proposal_id: proposal.id.clone(),
            golden_count: 1,
            pass_rate_a: 0.5,
            pass_rate_b: 1.0,
            avg_retries_a: 1.0,
            avg_retries_b: 0.0,
            avg_duration_ms_a: 500.0,
            avg_duration_ms_b: 450.0,
            avg_cost_a: 0.01,
            avg_cost_b: 0.01,
            verdict: EvalStatus::Passed,
            created_at: now,
        };
        db.insert_eval_run(&eval).expect("insert eval");
        db.update_proposal_eval_status(&proposal.id, EvalStatus::Passed)
            .expect("update eval status");

        let latest = db
            .latest_eval_run_for_proposal(&proposal.id)
            .expect("latest")
            .expect("some");
        assert_eq!(latest.verdict, EvalStatus::Passed);

        let v1 = db
            .record_harness_version("v1", "abc", Some(&proposal.id), "v1")
            .expect("v1");
        db.set_harness_quarantined(v1.id, true).expect("quarantine");
        assert!(
            db.active_harness_version()
                .expect("active")
                .expect("some")
                .quarantined
        );

        // Routing scoreboard: agy (100% first pass) should outrank claude (0% first pass) for implementer
        let t1 = Task::new("T1", "", "claude", "implementer");
        let t2 = Task::new("T2", "", "agy", "implementer");
        db.insert_task(&t1).expect("t1");
        db.insert_task(&t2).expect("t2");
        db.insert_run(&RunRecord {
            id: new_id("run"),
            task_id: t1.id,
            agent: "claude".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            attempt: 2,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: Some(1),
            duration_ms: 1000,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.02,
            harness_version: Some("v1".to_string()),
            log_excerpt: String::new(),
            started_at: now,
            finished_at: Some(now),
        })
        .expect("run claude");
        db.insert_run(&RunRecord {
            id: new_id("run"),
            task_id: t2.id,
            agent: "agy".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            attempt: 1,
            status: RunStatus::Passed,
            first_pass: true,
            exit_code: Some(0),
            duration_ms: 400,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.01,
            harness_version: Some("v1".to_string()),
            log_excerpt: String::new(),
            started_at: now,
            finished_at: Some(now),
        })
        .expect("run agy");

        let summary = db.metrics_summary().expect("summary");
        assert_eq!(summary.routing_scoreboard.len(), 2);
        assert_eq!(summary.routing_scoreboard[0].agent, "agy");
        assert!(summary.routing_scoreboard[0].recommended);
        assert!(!summary.routing_scoreboard[1].recommended);
    }

    #[test]
    fn v1_database_migrates_additively_to_v2_without_losing_rows() {
        let dir = std::env::temp_dir().join(new_id("aiboard-mig"));
        fs::create_dir_all(&dir).expect("mkdir");
        let db_path = dir.join("v1.db");

        // Create legacy V1 tables WITHOUT eval_status or quarantined columns.
        {
            let raw = Connection::open(&db_path).expect("raw open");
            raw.execute_batch(
                "CREATE TABLE rsi_proposals (
                    id TEXT PRIMARY KEY,
                    category TEXT NOT NULL,
                    title TEXT NOT NULL,
                    rationale TEXT NOT NULL,
                    target_path TEXT NOT NULL,
                    failure_tag TEXT NOT NULL,
                    recurrence_count INTEGER NOT NULL,
                    evidence_event_ids TEXT NOT NULL,
                    proposed_content TEXT NOT NULL,
                    unified_diff TEXT NOT NULL,
                    status TEXT NOT NULL,
                    decision_note TEXT NOT NULL DEFAULT '',
                    created_at TEXT NOT NULL,
                    decided_at TEXT
                );
                CREATE TABLE harness_versions (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    version_tag TEXT NOT NULL UNIQUE,
                    commit_hash TEXT NOT NULL,
                    proposal_id TEXT,
                    summary TEXT NOT NULL,
                    active INTEGER NOT NULL DEFAULT 0,
                    created_at TEXT NOT NULL
                );
                INSERT INTO rsi_proposals (
                    id, category, title, rationale, target_path, failure_tag,
                    recurrence_count, evidence_event_ids, proposed_content, unified_diff,
                    status, decision_note, created_at, decided_at
                ) VALUES (
                    'rsi-legacy', 'prompt_tuning', 'Legacy', 'r', '.aiboard/harness/prompts/implementer.md',
                    'bad_prompt', 2, '[1,2]', 'body', '+body', 'pending', '', '2026-12-28T00:00:00Z', NULL
                );
                INSERT INTO harness_versions (
                    version_tag, commit_hash, proposal_id, summary, active, created_at
                ) VALUES ('v1', 'deadbeef', NULL, 'baseline', 1, '2026-12-28T00:00:00Z');",
            )
            .expect("seed v1");
        }

        // Opening with V2 Database::open must run ensure_column migrations cleanly.
        let db = Database::open(&db_path).expect("open v2");
        let prop = db
            .get_proposal("rsi-legacy")
            .expect("get legacy")
            .expect("exists");
        assert_eq!(prop.eval_status, EvalStatus::NotRun);

        let active = db
            .active_harness_version()
            .expect("active")
            .expect("exists");
        assert!(!active.quarantined);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn subtasks_crud_reordering_and_cascade_delete() {
        let db = Database::open_in_memory().expect("db");
        let parent = Task::new("Build Auth Epic", "End-to-end auth", "codex", "reviewer");
        db.insert_task(&parent).expect("insert parent");

        let s1 = Task::new_subtask(&parent, "Create users table", "schema", 0);
        let s2 = Task::new_subtask(&parent, "Add login endpoint", "api", 1);
        let s3 = Task::new_subtask(&parent, "Build login UI", "ui", 2);
        db.insert_task(&s1).expect("s1");
        db.insert_task(&s2).expect("s2");
        db.insert_task(&s3).expect("s3");

        assert_eq!(db.next_subtask_order(&parent.id).expect("next"), 3);
        let list = db.list_subtasks(&parent.id).expect("list");
        let titles: Vec<&str> = list.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            titles,
            vec!["Create users table", "Add login endpoint", "Build login UI"]
        );

        // Move #3 up -> becomes #2
        assert!(db.reorder_subtask(&parent.id, &s3.id, true).expect("up"));
        let list2 = db.list_subtasks(&parent.id).expect("list2");
        let titles2: Vec<&str> = list2.iter().map(|t| t.title.as_str()).collect();
        assert_eq!(
            titles2,
            vec!["Create users table", "Build login UI", "Add login endpoint"]
        );

        // Deleting parent cascades to all sub-tasks
        db.delete_task(&parent.id).expect("delete parent");
        assert!(db.list_subtasks(&parent.id).expect("after del").is_empty());
        assert!(db.get_task(&s1.id).expect("s1 gone").is_none());
    }
}
