-- Goal tables from v0.2.2 (9cc2db7)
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
