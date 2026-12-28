---
id: ai-board-tui-rsi-v1
status: done
owner: kong
updated: 2026-12-28
---

# Spec: AI Board TUI + Recursive Self-Improvement (RSI) — V1

## Goal
Build a local-first Rust (`ratatui`) TUI Kanban board for orchestrating real coding agent CLIs (`claude`, `codex`, `agy`) with a human-governed Recursive Self-Improvement (RSI) closed loop (`Trace -> Diagnose -> Propose -> Human Approve -> Promote/Rollback`) backed by SQLite and git-versioned harness configs.

## Non-Goals (Out of Scope — Deferred to V2)
- **Shadow Replay Eval & Golden Benchmark Suite** — re-running historical failed tasks in isolated git worktrees to compare Version A vs B (V2).
- **Automated A/B Metric Gate** — automated pass-rate/retry/cost regression gating before proposal queueing (V2).
- **Auto-Quarantine & Automated Rollback Triggers** — automatically flagging and proposing rollback when gate failures spike (V2).
- **Dynamic Agent Routing Scoreboard Auto-Switch** — automatic routing policy mutation based on multi-task statistical confidence (V2; V1 supports manual/proposed routing rules only).
- **Multi-user sync / remote server / web UI** — V1 is strictly local single-user TUI.

## Acceptance Criteria
- [ ] **AC1 — AI Board TUI Navigation & Task Lifecycle:** Launching `aiboard` renders a responsive `ratatui` TUI with 3 top-level tabs (`1: Board`, `2: RSI & Metrics`, `3: Proposals`), supports creating/editing/moving Kanban tasks (`Backlog`, `In Progress`, `Review`, `Done`) and special `[RSI]` cards via keyboard shortcuts (`j/k`, `h/l`, `n`, `r`, `Enter`, `u`, `q`), and persists all state in `.aiboard/aiboard.db` (SQLite WAL mode).
- [ ] **AC2 — Real Agent CLI Runner (PTY/Subprocess):** Selecting a task and triggering Run (`r`) spawns the configured local agent CLI (`claude`, `codex`, `agy`, or custom command adapter) via PTY/subprocess with live streaming output captured to the task detail pane, graceful cancellation (`Ctrl+C` / `x`), timeout enforcement, and a clear `unavailable` status (no panic) if the binary is not installed on `PATH`.
- [ ] **AC3 — Failure & Run Trace Capture:** Every task run records a `runs` row (agent, role, status, attempt count, duration_ms, token/cost fields when reported, exit code) and structured `run_events` (`tool_error`, `gate_fail`, `retry`, `timeout`, `human_reject`, `diff_reverted`) with root-cause tags (`wrong_assumption`, `missing_context`, `bad_prompt`, `stale_doc`, `test_flaky`, `agent_loop`, `wrong_agent_choice`) stored in SQLite; also supports importing existing `.adlc/traces.jsonl` events.
- [ ] **AC4 — Pattern Detector & Retrospective Engine:** When a task fails repeatedly or the user runs Retro (`R`), the analyzer inspects `run_events` in SQLite, detects failure patterns recurring `>= 2` times (enforcing a cooldown window and per-run proposal cap), and generates draft `[RSI]` proposals targeting `.aiboard/harness/` prompts/skills/routing rules, `AGENTS.md`, or `~/wiki` drafts — never mutating target files directly.
- [ ] **AC5 — Improvement Proposal Queue & Diff Panel:** The `Proposals` tab lists pending/approved/rejected `[RSI]` cards, displays the unified diff of the proposed change alongside linked trace evidence IDs (`run_events` references), and lets the human press `a` (Approve & Promote) or `d` (Reject with reason).
- [ ] **AC6 — Versioned Harness & One-Key Rollback:** Approving a proposal targeting `.aiboard/harness/` (prompts, skills, checklists, routing policies) writes the change, records a `harness_versions` snapshot with git commit hash / tag inside `.aiboard/harness/`, and lets the user press `u` to roll back cleanly to the previous harness version.
- [ ] **AC7 — RSI & Metrics TUI Tab:** The `RSI & Metrics` tab displays live SQLite aggregations: First-pass rate per Agent/Role, average retries per task, average duration/cost, and Top failure root-cause tags, rendered cleanly at standard terminal widths (`>= 80x24`).
- [ ] **AC8 — RSI Safety Guardrails (Hard Enforcement):**
  1. **Immutable Eval & Gate:** Proposal validation rejects any diff touching test suites (`tests/`, `*_test.rs`), `CONSTRAINTS.md`, or gate threshold configs.
  2. **Human Approval Mandatory:** No proposal can transition to `promoted` without an explicit human approval action recorded with timestamp.
  3. **Cooldown & Scope Cap:** Pattern detector skips emitting duplicate proposals for the same `(failure_tag, target_path)` within the cooldown period (default 24h) or when recurrence count `< 2`.
- [ ] **AC9 — Deterministic Automated Verification:** All core logic (SQLite migrations/queries, trace capture, pattern detector, guardrail validator, harness versioning/rollback, fake-command runner, and `ratatui::backend::TestBackend` UI rendering) is covered by `cargo test` with zero external network/LLM calls.

### Board review and editing (S18)

- On a regular Review card, `a` approves the selected task and persists Done. Offer the same shortcut while reviewing that card's saved output. Keep RSI approval in Proposals.
- On a regular card, `e` edits its existing title and description. Enter advances and then saves both fields together. Reject a blank title. Esc cancels both edits. Preserve the task ID, status, run history, settings and attachments.

### Output rendering

Reuse formatted output while its text and viewport width stay the same. Draw only visible rows and use visual rows for scrolling, including wrapped lines. Test against a long Markdown log at 80×24.

## Tech Stack
- **Language:** Rust (edition 2024, MSRV `1.96.0`)
- **TUI:** `ratatui` + `crossterm`
- **Database:** `rusqlite` (with `bundled` SQLite + WAL mode)
- **Process / PTY:** `portable-pty` (interactive agent CLI execution) + `std::process::Command` (git & non-interactive checks)
- **Serialization & Diff:** `serde`, `serde_json`, `chrono`, `similar` (unified diff generation), `thiserror`, `anyhow`
- **CLI Parsing:** `clap` (subcommands: `aiboard` TUI default, `aiboard ingest-trace`, `aiboard retro`)

## Commands
- **Format check:** `cargo fmt --all -- --check`
- **Lint:** `cargo clippy --workspace --all-targets -- -D warnings`
- **Test:** `cargo test --workspace`
- **Build:** `cargo build --workspace`
- **Run TUI:** `cargo run -p aiboard-tui`
- **Full Verification Gate:** `adlc-gate run --spec SPEC.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace" --json`

## Project Structure (Rust Cargo Workspace)
```text
Cargo.toml                    # Workspace manifest
SPEC.md                       # This specification
CONSTRAINTS.md                # Enforced project quality bar
AGENTS.md                     # Agent working instructions pointing to CONSTRAINTS.md
.aiboard/                     # Runtime workspace data (gitignored except harness templates)
  aiboard.db                  # SQLite database (WAL mode)
  harness/                    # Git-versioned prompts, skills, checklists, routing.toml
crates/
  aiboard-core/               # Domain types (Task, Run, RunEvent, FailureTag, Proposal, Guardrails)
  aiboard-db/                 # SQLite schema, migrations, repositories, metrics aggregations
  aiboard-runner/             # AgentRunner trait, PTY/subprocess adapters (claude, codex, agy), trace capture
  aiboard-rsi/                # Pattern detector, retro engine, unified diff builder, harness versioning & rollback
  aiboard-tui/                # Binary crate: ratatui App state, tabs (Board / RSI Metrics / Proposals), CLI entry
```

## SQLite Schema (V1)
```sql
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;

CREATE TABLE tasks (
    id              TEXT PRIMARY KEY,
    title           TEXT NOT NULL,
    description     TEXT NOT NULL DEFAULT '',
    kind            TEXT NOT NULL CHECK (kind IN ('task', 'rsi')),
    status          TEXT NOT NULL CHECK (status IN ('backlog', 'in_progress', 'review', 'done')),
    assigned_agent  TEXT NOT NULL DEFAULT 'claude',
    role            TEXT NOT NULL DEFAULT 'implementer',
    proposal_id     TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL
);

CREATE TABLE runs (
    id              TEXT PRIMARY KEY,
    task_id         TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    agent           TEXT NOT NULL,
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

CREATE TABLE run_events (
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

CREATE TABLE rsi_proposals (
    id                  TEXT PRIMARY KEY,
    category            TEXT NOT NULL CHECK (category IN ('prompt_tuning', 'skill_update', 'routing_policy', 'gate_rule', 'wiki_draft')),
    title               TEXT NOT NULL,
    rationale           TEXT NOT NULL,
    target_path         TEXT NOT NULL,
    failure_tag         TEXT NOT NULL,
    recurrence_count    INTEGER NOT NULL,
    evidence_event_ids  TEXT NOT NULL, -- JSON array of run_events.id
    proposed_content    TEXT NOT NULL,
    unified_diff        TEXT NOT NULL,
    status              TEXT NOT NULL CHECK (status IN ('pending', 'approved', 'rejected', 'promoted', 'rolled_back')),
    decision_note       TEXT NOT NULL DEFAULT '',
    created_at          TEXT NOT NULL,
    decided_at          TEXT
);

CREATE TABLE harness_versions (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    version_tag     TEXT NOT NULL UNIQUE,
    commit_hash     TEXT NOT NULL,
    proposal_id     TEXT REFERENCES rsi_proposals(id),
    summary         TEXT NOT NULL,
    active          INTEGER NOT NULL DEFAULT 0 CHECK (active IN (0, 1)),
    created_at      TEXT NOT NULL
);

CREATE INDEX idx_runs_task_id ON runs(task_id);
CREATE INDEX idx_runs_agent_role ON runs(agent, role);
CREATE INDEX idx_run_events_tag ON run_events(failure_tag, created_at);
CREATE INDEX idx_proposals_status ON rsi_proposals(status, created_at);
```

## Code Style
- Idiomatic Rust with explicit error types (`thiserror` in library crates, `anyhow` at binary boundary).
- No `unwrap()` / `expect()` in non-test production code paths; propagate errors cleanly to the TUI status bar.
- Pure state-transition functions for TUI event handling so every screen and keybinding is unit-testable without a live terminal.

```rust
pub fn validate_proposal_target(target_path: &str) -> Result<(), GuardrailError> {
    let normalized = target_path.trim_start_matches("./");
    if normalized == "CONSTRAINTS.md"
        || normalized.starts_with("tests/")
        || normalized.ends_with("_test.rs")
    {
        return Err(GuardrailError::ImmutableEvalTarget(target_path.to_string()));
    }
    Ok(())
}
```

## Testing Strategy
- **Unit tests (`aiboard-core`, `aiboard-rsi`):** Guardrail validation, pattern detection thresholds, cooldown logic, unified diff generation, harness version/rollback invariants.
- **Database integration tests (`aiboard-db`):** In-memory SQLite (`Connection::open_in_memory()`) testing schema migrations, CRUD, and SQL metrics queries (first-pass rate, retries/task, top failure tags).
- **Runner tests (`aiboard-runner`):** Deterministic local shell commands (e.g. `sh -c "echo ok"`, `sh -c "exit 1"`, nonexistent binary) verifying PTY/subprocess output capture, timeout, cancellation, and `unavailable` handling without calling real LLM APIs.
- **TUI render & interaction tests (`aiboard-tui`):** `ratatui::backend::TestBackend` tests verifying all 3 tabs render without panic at `80x24` and `120x40`, plus keybinding state transitions (create task, switch tab, approve/reject proposal, rollback).

## Boundaries
- **Always:**
  - Follow `CONSTRAINTS.md` and pass `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, and `adlc-gate run`.
  - Keep `.aiboard/aiboard.db` out of git commits (`.gitignore`).
  - Enforce the 3 RSI Guardrails (immutable eval/gate, mandatory human approval, cooldown & scope cap).
- **Ask first:**
  - Adding heavy external dependencies or changing the SQLite schema after V1 ships.
  - Writing approved `[RSI]` drafts directly into `~/wiki` or global skill directories.
- **Never:**
  - Allow an AI agent or automated retro engine to mutate tests, `CONSTRAINTS.md`, or gate thresholds.
  - Promote an `[RSI]` proposal without an explicit human approval action.
  - Silence compiler/clippy/test failures with suppression attributes or skipped tests.

## Blast Radius
Greenfield repository (`/Users/kong/Documents/Project/adls-loop-test/ratatui`); no existing downstream consumers. Initial crates to be created:
- `Cargo.toml` — workspace manifest
- `crates/aiboard-core/` — domain models & guardrail validator
- `crates/aiboard-db/` — SQLite schema & metrics repository
- `crates/aiboard-runner/` — PTY/subprocess agent CLI runner & `.adlc/traces.jsonl` importer
- `crates/aiboard-rsi/` — pattern detector, proposal generator, git-versioned harness manager
- `crates/aiboard-tui/` — `ratatui` TUI application & CLI entry point

## Verify
Exact commands that must pass before Stage 5 review:
- `adlc-gate spec-check --spec SPEC.md`
- `adlc-gate run --spec SPEC.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace" --json`
- Security: `adlc-gate security --base origin/main --json`

## Rollback
Because V1 is a greenfield repository, rollback of any slice is a clean `git revert <commit>` (or resetting to the prior slice tag). At runtime, rolling back an approved RSI harness change uses the TUI `u` shortcut (`aiboard-rsi::harness::rollback`), which restores the previous commit in `.aiboard/harness/` and flips `active = 1` on the prior `harness_versions` row.
