---
id: ai-board-tui-file-attachments-v8
status: done
owner: kong
updated: 2026-12-28
---

# Spec Delta: File Attachments for Chat & Tasks with Chat→Task Handoff — V8

Base specs: `SPEC.md` (V1) through `SPEC-v7-task-skills-chat.md` (V7)

## Goal
Allow users to attach files to both **Chat** and **Kanban Tasks** (via `f` Attach File modal, `/attach <path>`, or inline `@path` mentions), automatically inject attached file contents into agent runs (`r`), and let the Chat AI Orchestrator forward relevant chat attachments onto newly created tasks.

## Non-Goals
- Binary file parsing (PDF/images/office docs are referenced by path; text/UTF-8 files have bounded content injected).
- Uploading files to external cloud storage.

## Acceptance Criteria
- [ ] **AC41 — Additive `tasks.attachments` SQLite Column:** Add `attachments: Vec<String>` to `Task`, persisted as JSON array in `tasks.attachments TEXT NOT NULL DEFAULT '[]'` via idempotent `ensure_column` migration + `Database::update_task_attachments(task_id, attachments)`.
- [ ] **AC42 — Attach Files to Tasks (`f` on Board) & Prompt Injection on Run (`r`):**
  - On `1: Board`, pressing `f` opens an **Attach File to Task** modal (cursor-editable path input; validates file exists relative to active project root or absolute path) and displays `📎 N` on the task card + full file list in Task Detail.
  - When running a task (`r`), read each attached UTF-8 text file (bounded to 6,000 chars per file, max 24,000 chars total) and prepend `[ATTACHED FILES]` context to the prompt sent to `claude` / `agy` / `codex`.
- [ ] **AC43 — Attach Files in Chat (`f`, `/attach <path>`, `@path`) & Chat→Task Handoff:**
  - On `5: Chat`, users can attach files via `f` modal, `/attach <path>`, or inline `@path/to/file` in any message; current chat attachments are displayed above/in the Chat input area (`/clear-files` clears them).
  - The Chat AI Orchestrator receives the attached file list + bounded excerpts and can forward relevant files to created tasks via `[ACTION:CREATE_TASK] <title> | <skill> | <agent> | <model> | <file1, file2>`.
  - `execute_agent_actions` attaches those forwarded files directly to the created task's `attachments` in SQLite.
- [ ] **AC44 — Deterministic Automated Tests:** Cover `tasks.attachments` SQLite persistence, `@path` extraction, bounded file content loading, `[ACTION:CREATE_TASK]` attachment handoff from Chat to Task, and TUI `f` attach modal `TestBackend` rendering.

### S19 — Attach several files in one action

The Board and Chat attachment dialogs and the Chat `/attach` command accept a comma-separated list. A valid single path takes precedence to preserve existing filenames that contain commas. Validate the whole list before adding anything and keep repeated paths out of the attachment list.

## Blast Radius
- `crates/aiboard-core/src/lib.rs` — `Task.attachments`, `load_attachments_prompt_block(root, paths)`
- `crates/aiboard-db/src/lib.rs` — `tasks.attachments` additive migration + `update_task_attachments`
- `crates/aiboard-rsi/src/retro.rs` — `attachments: Vec::new()` on `[RSI]` task card
- `crates/aiboard-tui/src/{chat.rs,app.rs,ui.rs}` — `f` attach modal, `@path` & `/attach` in Chat, Chat→Task attachment handoff, `📎` badges

## Verify
- `adlc-gate spec-check --spec SPEC-v8-file-attachments.md`
- `adlc-gate run --spec SPEC-v8-file-attachments.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace" --json`

## Rollback
Strictly additive `tasks.attachments` column (`DEFAULT '[]'`). Reverting commits with `git revert` restores V7 cleanly.
