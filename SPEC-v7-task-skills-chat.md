---
id: ai-board-tui-task-skills-chat-v7
status: done
owner: kong
updated: 2026-12-28
---

# Spec Delta: Per-Task Skill Picker & Natural AI Chat Task Creation — V7

Base specs: `SPEC.md` (V1) through `SPEC-v6-control-chat.md` (V6)

## Goal
Let users attach any local or installed skill (`SKILL.md` / `.aiboard/harness/skills/*.md`) to a Kanban task (via `S` Skill Picker modal or naturally through Project Control Chat) so running the task (`r`) automatically injects that skill's instructions into the agent prompt, and improve natural-language AI Chat task creation so users never need to type `/task` manually.

## Non-Goals
- Editing or overwriting global `~/.agents/skills/` files from AI Board (read-only discovery only).
- Remote skill marketplace downloads.

## Acceptance Criteria
- [ ] **AC36 — Additive `tasks.skill` Column:** Add `skill: String` to `Task` with idempotent SQLite `ensure_column` migration (`ALTER TABLE tasks ADD COLUMN skill TEXT NOT NULL DEFAULT ''`) and `Database::update_task_skill(task_id, skill)`.
- [ ] **AC37 — Skill Discovery (`aiboard-core`):** Discover available skills (read-only) from `.aiboard/harness/skills/*.md`, `~/.agents/skills/*/SKILL.md`, and `~/.gemini/antigravity-cli/skills/*/SKILL.md`, returning `(name, path)` pairs sorted cleanly with local project skills first.
- [ ] **AC38 — TUI Skill Picker (`S`) & Automatic Skill Injection on Run (`r`):**
  - On `1: Board`, pressing `S` opens a **Skill Picker Modal** (`(none)` + discovered skills, `j`/`k` + `Enter` to save, `Esc` to cancel) and displays the assigned skill badge on the task card.
  - When running a task (`r`), if `task.skill` is set, load the skill file content (bounded to a safe size) and prepend `[ACTIVE SKILL: <name>]` instructions to the prompt sent to `claude` / `agy` / `codex`.
- [ ] **AC39 — Natural AI Chat Task Creation with Skill Support:**
  - In `5: Chat`, natural Thai/English prompts like `"สร้าง task ให้ฉันหน่อยเรื่อง ..."` delegate directly to the AI Orchestrator with the list of discovered skills in context.
  - `[ACTION:CREATE_TASK] <title>` and `[ACTION:CREATE_TASK] <title> | <skill>` both parse cleanly and automatically create tasks (with optional skill attached) on the Board.
  - Allow switching Chat model (`m`) in addition to Agent (`A`) on `5: Chat`.
- [ ] **AC40 — Deterministic Automated Tests:** Cover `tasks.skill` migration/persistence, skill discovery from a temp dir, skill prompt injection, `[ACTION:CREATE_TASK] <title> | <skill>` parsing, and `S` Skill Picker `TestBackend` rendering.

## Blast Radius
- `crates/aiboard-core/src/lib.rs` — `Task.skill`, `SkillEntry`, `discover_skills(project_root)`
- `crates/aiboard-db/src/lib.rs` — `tasks.skill` additive migration + `update_task_skill`
- `crates/aiboard-tui/src/{chat.rs,app.rs,ui.rs}` — `S` Skill Picker modal, skill injection in `spawn_selected_task`, `[ACTION:CREATE_TASK] <title> | <skill>` parser, Chat model picker (`m`)

## Verify
- `adlc-gate spec-check --spec SPEC-v7-task-skills-chat.md`
- `adlc-gate run --spec SPEC-v7-task-skills-chat.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace" --json`

## Rollback
Strictly additive `tasks.skill` column (`DEFAULT ''`). Reverting with `git revert` restores V6 cleanly.
