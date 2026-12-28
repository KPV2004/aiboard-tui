---
id: ai-board-tui-ux-projects-v4
status: done
owner: kong
updated: 2026-12-28
---

# Spec Delta: Live Streaming Output UX, Output Viewer & Multi-Project Sidebar — V4

Base specs: `SPEC.md` (V1), `SPEC-v2-rsi.md` (V2), `SPEC-v3-model-select.md` (V3)

## Goal
Make agent execution progress immediately visible and readable (live streaming auto-scroll, animated spinner + elapsed timer, persistent full log files, and scrollable full-screen Output Viewer) and add a **Multi-Project Sidebar** with **New Project** creation so users can switch between projects and always see which project is active.

## Non-Goals
- Editing files directly inside the TUI.
- Global cross-machine project syncing (projects are tracked locally in `.aiboard/aiboard.db`).

## Current Behavior
- The bottom output pane in `1: Board` shows only the top ~8 lines without auto-scrolling, scrolling controls, or an animated running indicator.
- Output is kept only in memory during a run (`runs.log_excerpt` keeps only 1,000 chars); selecting another task or restarting the TUI does not show the full last output.
- The TUI manages only a single implicit workspace with no project switcher or sidebar.

## Acceptance Criteria
- [ ] **AC21 — Multi-Project SQLite Schema (Additive Migration):** Add `projects (id, name, root_path, created_at)` table and `tasks.project_id TEXT NOT NULL DEFAULT 'proj-default'` (idempotent `ensure_column` migration preserving all existing V1–V3 tasks under the default project). Seed `'proj-default'` automatically from the current working directory name/path on startup.
- [ ] **AC22 — Project Sidebar & New Project Modal:**
  - Render a left **Projects Sidebar** on `1: Board` listing all registered projects, clearly highlighting the currently active project (`▶ <name>`) and showing the active project name + path in the top Header.
  - Pressing `s` toggles keyboard focus between the **Projects Sidebar** and the **Kanban Board** (in Sidebar: `j`/`k` navigates projects, `Enter` switches active project and reloads its tasks).
  - Pressing `P` opens a **New Project** modal (enter project name, then path defaulting to `<root>/<name>`), creates the directory if missing, registers the project in SQLite, and switches to it. Agent runs (`r`) execute with `cwd = active_project.root_path`.
- [ ] **AC23 — Live Streaming Progress & Auto-Scroll:**
  - While an agent CLI is running, stream chunks smoothly into the output pane, auto-scroll to the latest lines, and display an animated braille spinner (`⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏`) + elapsed time (`mm:ss`) + live byte/line count in the pane title so the user can tell immediately that the agent is still working.
  - Strip ANSI escape codes cleanly for readable display in Ratatui.
- [ ] **AC24 — Persistent Full Logs & Scrollable Output Viewer (`Enter` / `o`):**
  - Save the full output of every completed run to `.aiboard/logs/<run_id>.log` (already gitignored).
  - Selecting any task on the Board loads its latest saved output into the bottom preview pane when no run is active.
  - Pressing `Enter` or `o` on a task opens a **Full-Screen Output Viewer Modal** with keyboard scrolling (`j`/`k`, `PgUp`/`PgDn`, `g` top, `G` bottom, `Esc` close).
- [ ] **AC25 — Deterministic Automated Tests:** Cover V3→V4 `projects` / `tasks.project_id` migration, creating & switching projects in SQLite and TUI, ANSI stripping, full log file persistence + reload, spinner/elapsed rendering, and Output Viewer modal scrolling in `TestBackend` tests.

## Blast Radius
Additive changes across existing crates:
- `crates/aiboard-core/src/lib.rs` — `Project` struct, `project_id: String` on `Task`
- `crates/aiboard-db/src/lib.rs` — `projects` table, `tasks.project_id` additive migration, `insert_project`, `list_projects`, `list_tasks_for_project`
- `crates/aiboard-tui/src/{app.rs,ui.rs}` — Projects Sidebar focus (`s`), New Project modal (`P`), live streaming auto-scroll + spinner + elapsed timer, ANSI stripper, `.aiboard/logs/<run_id>.log` writer/reader, Full-Screen Output Viewer modal (`Enter`/`o`)

## Verify
Exact commands that must pass before Stage 5 review:
- `adlc-gate spec-check --spec SPEC-v4-ux-projects.md`
- `adlc-gate run --spec SPEC-v4-ux-projects.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace" --json`

## Rollback
All schema changes are strictly additive (`CREATE TABLE IF NOT EXISTS projects` + `ALTER TABLE tasks ADD COLUMN project_id`). Reverting commits with `git revert` restores V3 cleanly without losing data.
