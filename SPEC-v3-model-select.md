---
id: ai-board-tui-model-select-v3
status: done
owner: kong
updated: 2026-12-28
---

# Spec Delta: Per-Task Agent & Model Selection — V3

Base specs: `SPEC.md` (V1), `SPEC-v2-rsi.md` (V2)

## Goal
Allow users to choose and persist the AI **Agent** (`claude`, `codex`, `agy`) and **Model** (built-in presets per agent or custom model ID) for each task directly in the TUI and CLI, pass `--model <model>` when spawning the agent CLI, and record `model` on every SQLite `runs` row for RSI Metrics visibility.

## Non-Goals
- Fetching remote model catalogs or billing rates over the network.
- Automatic model-switching without human approval (remains part of `[RSI]` routing proposals).

## Current Behavior
Tasks created in the TUI always default to `assigned_agent = "claude"` with no `model` field, and `AgentCommandSpec::for_agent` spawns `claude -p <prompt>` / `codex exec <prompt>` / `agy <prompt>` without `--model`.

## Acceptance Criteria
- [ ] **AC16 — Additive SQLite `model` Column (`tasks` & `runs`):** Add `model: String` (empty string `""` = CLI default) to `Task` and `RunRecord`, with idempotent `ensure_column` migrations (`ALTER TABLE tasks ADD COLUMN model TEXT NOT NULL DEFAULT ''` and `ALTER TABLE runs ADD COLUMN model TEXT NOT NULL DEFAULT ''`) preserving existing V1/V2 databases, plus `Database::update_task_agent_model(task_id, agent, model)`.
- [ ] **AC17 — CLI `--model` Injection (`aiboard-runner`):** When `model` is non-empty, `AgentCommandSpec::for_agent_with_model(agent, model, prompt)` passes `--model <model>` cleanly (`claude --model <m> -p <prompt>`, `codex exec --model <m> <prompt>`, `agy --model <m> <prompt>`). When `model` is empty, existing default flags remain unchanged.
- [ ] **AC18 — TUI Agent Switch (`A`) & Model Picker Modal (`m`):**
  - On `1: Board`, pressing `A` cycles the selected task's `assigned_agent` (`claude` -> `codex` -> `agy` -> `claude`) and resets `model` to that agent's default preset (persisted to SQLite).
  - Pressing `m` opens a **Model Picker Modal** listing curated presets for the task's current agent (e.g. `claude`: `(default)`, `sonnet`, `opus`, `haiku`; `codex`: `(default)`, `gpt-5-codex`, `o3`, `gpt-4.1`; `agy`: `(default)`, `gemini-2.5-pro`, `gemini-2.5-flash`) plus a `Custom...` free-text input option. Confirming with `Enter` saves to SQLite; `Esc` cancels cleanly.
  - Task cards and the Task Detail pane display `agent` + `model` (e.g. `(claude:sonnet)` or `(claude)` when default).
- [ ] **AC19 — RSI Metrics & CLI Support:**
  - `runs.model` is captured on every run and surfaced in the `2: RSI & Metrics` Agent/Role table (showing `agent` + `model` or `default`).
  - Add CLI helper `aiboard task set-model <task_id> --agent <agent> --model <model>` for scripted/headless workflows.
- [ ] **AC20 — Deterministic Automated Tests:** Unit & `TestBackend` tests cover V2→V3 `model` column migration, `--model` CLI arg construction for `claude`/`codex`/`agy` (empty vs non-empty), TUI `A` agent cycling, `m` model picker selection + custom model typing, and Board/Metrics rendering.

## Blast Radius
Additive changes across existing crates:
- `crates/aiboard-core/src/lib.rs` — `model: String` on `Task`, `RunRecord`, `AgentMetricsRow`; `default_models_for_agent(agent)` presets helper
- `crates/aiboard-db/src/lib.rs` — idempotent `ensure_column` for `tasks.model` & `runs.model`, `update_task_agent_model`, metrics grouping including `model`
- `crates/aiboard-runner/src/lib.rs` — `AgentCommandSpec::for_agent_with_model` passing `--model <model>`
- `crates/aiboard-tui/src/{app.rs,ui.rs,main.rs}` — `A` agent cycle, `m` Model Picker modal (preset list + custom input), card/detail/metrics display, CLI `task set-model`

## Verify
Exact commands that must pass before Stage 5 review:
- `adlc-gate spec-check --spec SPEC-v3-model-select.md`
- `adlc-gate run --spec SPEC-v3-model-select.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace" --json`

## Rollback
Strictly additive SQLite columns (`ALTER TABLE ... ADD COLUMN model TEXT NOT NULL DEFAULT ''`). Reverting commits with `git revert` restores V2 cleanly without breaking `.aiboard/aiboard.db`.
