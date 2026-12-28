# Goal-Driven RSI Mode (ADR-001 — Hardened Spec v3)

Status: proposed
Baseline: `7a634d5`

## Objectives

Add a safe, bounded **Goal-Driven RSI Mode** (inner-loop autonomous goal execution strictly separated from the existing outer-loop harness RSI) across 4 vertical slices while fixing 4 audited production gotchas in AI Board (`aiboard-core`, `aiboard-db`, `aiboard-runner`, `aiboard-memory`, `aiboard-rsi`, `aiboard-tui`).

## Scope

1. **Slice 1 — Core Domain Contracts, Pure Guardrails, DB Schema & Audit Bug Fixes:**
   - Add `Goal`, `GoalStatus` (`Pending`, `Active`, `PausedUser`, `PausedBudget`, `PausedStuck`, `AwaitingClarification`, `AwaitingFinalSignOff`, `VerifiedComplete`, `Failed`, `Cancelled`), `LoopStopReason`, `LoopBudgetPolicy` (fail-closed on `max_cost_usd: Some(_)`), `GoalVerification`, `A2aVerdict`, and `FollowUpProposalInput` in `aiboard-core`.
   - Implement pure `evaluate_loop_guards` and `validate_follow_up_proposal` (case-insensitive + ancestor-symlink check + immutable denylist).
   - Add SQLite tables `rsi_goals`, `goal_verifications`, `goal_audit_events`; additive columns on `tasks` (`goal_id`, `resume_epoch`, `iteration_index`, `attempt`, `fingerprint`, `idempotency_key`, `payload_hash`), `projects` (`default_agent`, `default_model`), and `run_events`/`rsi_proposals`/`harness_versions`/`golden_tasks` (`project_id`); ABA-safe CAS transitions (`state_version`, `verified_tree_hash`) and `lease_owner` fencing.
   - Fix 4 audit gotchas: project-scoped `run_retrospective`, load task skills from task `run_cwd`, persist `ClarifyTask` answers via `update_task_text`, and use `project.default_agent` fallback in `chat.rs`.
2. **Slice 2 — Sanitized Verifier, Worktree Integrity Gate & VaG Memory Gate:**
   - Harden `SubprocessRunner` with process-group termination (`process_group(0)` + group kill), credential/injection env scrubbing, `AIBOARD_WORKER_SUBPROCESS=1` tagging, and bounded tail buffer.
   - Add `VerificationRunner`, normalized diagnostic `error_sig`, content-accurate `git_workspace_fingerprint` (ignoring index-only staging), and Phase 5a post-run kernel integrity + `CONSTRAINTS.md` floor check diffing against `pre_run_base_sha` + untracked files.
   - Remove raw-stdout auto-dumping in `aiboard-memory::record_run_to_memory`; implement `MemoryAdmissionGate` (Goal lessons admitted only on `VerifiedComplete`, harmlessness filter, Jaccard `< 0.80` dedup, max 3/goal) and project-scoped `list_memory_edges_for_project`.
   - Route `aiboard-rsi::eval::run_golden_suite` through bounded-timeout `SubprocessRunner` and add canonical parent-dir symlink check in `harness.rs`.
3. **Slice 3 — Inner-Loop Engine, Promotion Hardening & Headless CLI:**
   - Implement `aiboard-rsi::loop_engine::GoalLoopEngine` (Single-Verification-Per-Iteration: Phase 0 lease/worktree/manifest/baseline → Phase 2 guards → Phase 3 planner/dedup → Phase 4 worker with clean revert on cancel/timeout → Phase 5a integrity → Phase 5b single verify → loop).
   - Harden `aiboard-rsi::harness` promotion with `AIBOARD_WORKER_SUBPROCESS=1` refusal, golden-suite hash check, and `--confirm-diff-hash` verification.
   - Add headless `aiboard goal create|run|status|pause|resume|answer|approve|request-changes|reject|cancel` CLI subcommands (mutating subcommands refuse when `AIBOARD_WORKER_SUBPROCESS=1`).
4. **Slice 4 — TUI Async Integration, Human Approval UX & Background Shadow Eval:**
   - Wire non-blocking `GoalLoopEvent` channel in `App` + Goal status banner, Goal creation modal, and pinned `(goal_id, state_version, verified_tree_hash)` human decision modals (`PausedStuck`, `PausedBudget`, `AwaitingClarification`, `AwaitingFinalSignOff`).
   - Move `run_shadow_eval` onto a background thread so the TUI never blocks during golden-suite execution.
5. **Slice 5 — Chat Background Job Manager (Sub-Agents & Terminal Commands):**
   - Add non-blocking `ChatJobManager` supporting parallel background `SubAgent` and `Terminal` jobs with streaming output, process-group kill (`x` / `/kill`), and completion summaries posted back to Chat.
   - Support `/term <cmd>` (`/sh <cmd>`), `/subagent <agent> <prompt>` (`/spawn <prompt>`), `/jobs`, `/kill <id>`, `[ACTION:SPAWN_SUBAGENT]`, and human-confirmed `[ACTION:RUN_TERM]` (never runs AI-proposed shell commands without confirmation).
6. **Slice 6 — Live Jobs Monitor Panel in `5 Chat`:**
   - Add toggleable (`M`, auto-shown when jobs are active) Live Jobs Monitor side panel inside `5 Chat` with job list (`SUB`/`TERM`, spinner, elapsed timer, status badge), live streaming output pane, `j`/`k` selection, `x` kill, and `Tab`/`M` focus switching.

## Acceptance Criteria

- **AC1 (Domain & Pure Guardrails):** `aiboard-core` defines `Goal`, `GoalStatus`, `LoopStopReason`, `LoopBudgetPolicy` (rejecting `max_cost_usd: Some(_)`), `evaluate_loop_guards`, and `validate_follow_up_proposal` blocking immutable/symlink targets case-insensitively.
- **AC2 (Additive DB Schema & CAS/Lease Fencing):** `aiboard-db` migrates existing databases idempotently, persists `rsi_goals`, `goal_verifications`, `goal_audit_events`, and rejects stale `state_version`, mismatched `verified_tree_hash`, or wrong `lease_owner`.
- **AC3 (4 Audit Bug Fixes):** `run_retrospective` scopes `[RSI]` cards to `project_id`, `build_enriched_task_request` loads skills from `run_cwd`, `ClarifyTask` persists answers to SQLite, and `chat.rs` uses `project.default_agent` fallback.
- **AC4 (Hardened Runner & Phase 5a Integrity):** `SubprocessRunner` kills process groups cleanly, tags `AIBOARD_WORKER_SUBPROCESS=1`, computes content-accurate `git_workspace_fingerprint` (unaffected by `git add`), and detects protected-file or `CONSTRAINTS.md` tampering against `pre_run_base_sha`.
- **AC5 (VaG Memory Gate):** `record_run_to_memory` no longer dumps raw stdout as `Lesson`; `MemoryAdmissionGate` admits lessons only on `VerifiedComplete`, rejects constraint-weakening text, deduplicates (`< 0.80`), and caps at 3 per goal; `list_memory_edges_for_project` filters by project.
- **AC6 (Bounded Shadow Eval & Symlink Guard):** `run_golden_suite` uses bounded-timeout `SubprocessRunner` and `harness.rs` rejects symlink escapes on target parent directories.
- **AC7 (Single-Verification Goal Loop Engine):** `GoalLoopEngine` executes Phase 0 → 2 → 3 → 4 → 5a → 5b → 2 in `.aiboard/worktrees/<goal_id>` without double-verifying, reverts cleanly on cancel/timeout, and rejects `approve` from `AwaitingClarification`.
- **AC8 (Headless `aiboard goal` CLI & Subprocess Guard):** `aiboard goal` supports `create|run|status|pause|resume|answer|approve|request-changes|reject|cancel` and refuses mutating actions when `AIBOARD_WORKER_SUBPROCESS=1`.
- **AC9 (Non-Blocking TUI Goal Mode & Background Shadow Eval):** TUI renders Goal status banner, pinned human decision modals rejecting stale `state_version`/`verified_tree_hash`, and runs Shadow A/B Eval asynchronously on a background thread.
- **AC10 (Quality Floor):** `cargo fmt --all -- --check`, `cargo clippy --offline --workspace --all-targets -- -D warnings`, and `cargo test --offline --workspace` pass with zero warnings and zero regressions.
- **AC11 (Chat Sub-Agents & Terminal Jobs):** `/term`, `/subagent`, `/jobs`, `/kill`, `[ACTION:SPAWN_SUBAGENT]`, and confirmation-gated `[ACTION:RUN_TERM]` spawn/manage parallel background jobs without blocking the TUI and kill process groups cleanly.
- **AC12 (Live Jobs Monitor UI):** `5 Chat` renders a toggleable (`M`) Live Jobs Monitor panel showing active/completed `SUB` and `TERM` jobs, elapsed time, live output tail, and kill/scroll controls.

### Short-term context for Chat and task retries

- Tasks created by the Chat agent persist a brief with the goal, agreed constraints, and completion checks in the task description. Existing five-field task actions still work.
- Retries include the prior outcome, exit code, retry reason, and a bounded tail from the saved log. Use the stored excerpt when the log is unavailable.
- Chat clarification answers use the project that originated the question, including its working directory, model settings, and history. Keep the active project's attachments out of a reply to another project.

### Context visibility

- Chat and Task Output hide prompt context sections and protocol directives by default. Keep the assistant's answer, action summaries, and errors visible.
- Press `v` while browsing Chat or viewing task output to see the raw content. Running Chat and tasks show progress. Open the raw view for incremental CLI output.

### Chat composer

- Preserve newline keys and multiline clipboard text while composing. Enter sends.
- Up, Down, Home, and End navigate the draft. Keep the caret visible when the draft grows beyond the composer viewport.
- Tab or Esc returns focus to the transcript and keeps the draft. Show composer shortcuts while typing.

## Non-Goals

- OS-level container / `sandbox-exec` isolation (deferred to v2; v1 documents the same-UID workstation threat model).
- Dollar-denominated `max_cost_usd` enforcement before CLI JSON usage telemetry exists (fails closed in v1).
- Allowing the inner loop to edit `.aiboard/harness/` or call `harness::promote`.

## Risks & Guardrails

- All production Rust code must avoid panicking unwrap/expect calls and lint suppressions.
- All schema migrations must be strictly additive (`CREATE TABLE IF NOT EXISTS` / `ensure_column`) so existing `.aiboard/aiboard.db` files upgrade seamlessly.
- Human approval remains mandatory for both `AwaitingFinalSignOff` and outer-loop `[RSI]` harness promotion.

## Blast Radius

- `crates/aiboard-core/src/{lib.rs,guardrails.rs}`: additive Goal domain types and pure guardrail validators.
- `crates/aiboard-db/src/lib.rs`: additive SQLite tables (`rsi_goals`, `goal_verifications`, `goal_audit_events`) and columns (`project_id`, task goal metadata, project default agent/model).
- `crates/aiboard-runner/src/lib.rs`: process-group cleanup, env scrubbing, `VerificationRunner`, workspace fingerprint, and Phase 5a integrity gate.
- `crates/aiboard-memory/src/lib.rs`: VaG `MemoryAdmissionGate` and project-scoped edge queries.
- `crates/aiboard-rsi/src/{lib.rs,loop_engine.rs,retro.rs,eval.rs,harness.rs}`: `GoalLoopEngine`, project-scoped retro, bounded eval, and promotion hardening.
- `crates/aiboard-tui/src/{main.rs,app.rs,ui.rs,chat.rs}`: headless `aiboard goal` CLI, async Goal UI + background Shadow Eval, and audit fixes.

## Verify

- Every slice runs `DEVELOPER_DIR=/Library/Developer/CommandLineTools cargo fmt --all -- --check && DEVELOPER_DIR=/Library/Developer/CommandLineTools cargo clippy --offline --workspace --all-targets -- -D warnings && DEVELOPER_DIR=/Library/Developer/CommandLineTools cargo test --offline --workspace`.
- Stage 4 runs `adlc-gate run --spec SPEC.md --base HEAD --cmd "..." --json` and `adlc-gate security --base origin/main --json`.
- Stage 5 runs a fresh-context `research` subagent code review against `SPEC.md` and `git diff`.

## Rollback Plan

- Because all SQLite tables and columns are additive and existing Kanban/Chat/outer-loop paths remain unchanged, rolling back requires only reverting the commits (`git revert`) and pruning any `.aiboard/worktrees/<goal_id>` directories via `git worktree remove`.
