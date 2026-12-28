---
id: ai-board-tui-control-chat-v6
status: done
owner: kong
updated: 2026-12-28
---

# Spec Delta: Project Control Chat (Direct Commands + AI Orchestrator Actions) — V6

Base specs: `SPEC.md` (V1) through `SPEC-v5-graph-memory.md` (V5)

## Goal
Add an interactive **Project Control Chat** (`5: Chat` tab + quick-focus `c`) that lets the user control the active project conversationally — creating tasks, updating/querying `petgraph` Graph Memory, running RSI Retrospectives, or delegating complex planning to the configured Agent CLI with structured safe action execution.

## Non-Goals
- Bypassing RSI Guardrails from chat (chat actions can create tasks, add memory lessons, or run retro, but can NEVER silently promote `.aiboard/harness/` changes or mutate `CONSTRAINTS.md` / test suites).
- External web/cloud chat backends (runs locally via built-in deterministic commands + local agent CLIs).

## Acceptance Criteria
- [ ] **AC31 — Persistent `chat_messages` SQLite Table (Additive Migration):** Add `chat_messages (id, project_id, role, content, created_at)` in `aiboard-db` scoped per `project_id`, with `insert_chat_message` and `list_chat_messages_for_project`.
- [ ] **AC32 — Instant Built-in Project Control Commands (Offline & Deterministic):** Typing in Chat supports instant local commands (both `/slash` and common Thai/English prefixes):
  - `/task <title>` / `สร้าง task <title>` — creates a new task in the active project.
  - `/project <name> [path]` / `สร้าง project <name>` — creates and switches to a new project.
  - `/remember <lesson>` / `/memory add <lesson>` / `จำไว้ว่า <lesson>` — adds a `Lesson` node to the active project's Graph Memory.
  - `/memory query <topic>` / `/memory hubs` — runs 2-hop `petgraph` retrieval or hub ranking and prints results in chat.
  - `/retro` — runs the RSI Retrospective Engine and reports queued `[RSI]` proposals.
  - `/status` — summarizes active project tasks, active harness version, and Graph Memory stats.
  - `/help` — prints available control commands.
- [ ] **AC33 — AI Agent Orchestrator Mode + Safe Action Protocol:** For free-form prompts that are not built-in commands, spawns the configured local agent CLI (`claude`/`agy`/`codex`) with active project state + 2-hop Graph Memory context + a structured action protocol (`[ACTION:CREATE_TASK] <title>`, `[ACTION:ADD_MEMORY] <lesson>`, `[ACTION:RUN_RETRO]`), streams live response with spinner, parses and executes emitted safe actions on completion, and appends a summary of executed actions.
- [ ] **AC34 — `5: Chat` TUI Tab & Markdown Rendering:**
  - Add tab `5: Chat` (accessible via `5`, `Tab`, or `c` shortcut) styled with the Slate/Tokyo-Night theme (`theme.rs`).
  - Render chat transcript with full Markdown support (`markdown.rs`: tables, headings, bold, code), auto-scroll to latest message, and manual scroll (`PgUp`/`PgDn`), plus an inline message input box (`i` or `Enter` to type, `Enter` to send, `Esc` to exit typing).
- [ ] **AC35 — Deterministic Automated Tests:** Cover `chat_messages` SQLite persistence, built-in `/task`, `/remember`, `/memory query`, `/project`, `/retro`, `/status` commands, `[ACTION:...]` parser execution, and `5: Chat` `TestBackend` rendering.

## Blast Radius
- `crates/aiboard-core/src/lib.rs` — `ChatRole`, `ChatMessage`
- `crates/aiboard-db/src/lib.rs` — `chat_messages` table + CRUD
- `crates/aiboard-tui/src/chat.rs` (new) — local command dispatcher + `[ACTION:...]` parser & executor
- `crates/aiboard-tui/src/{app.rs,ui.rs}` — `ActiveTab::Chat`, `InputMode::ChatInput`, live AI chat streaming, `5: Chat` renderer

## Verify
- `adlc-gate spec-check --spec SPEC-v6-control-chat.md`
- `adlc-gate run --spec SPEC-v6-control-chat.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace" --json`

## Rollback
Strictly additive `chat_messages` table and isolated `chat.rs` module. Reverting commits with `git revert` restores V5 cleanly.
