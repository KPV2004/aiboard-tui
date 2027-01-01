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
- Press `v` while browsing Chat or viewing task output to see the raw content. Running Chat shows progress. Task Output streams readable lines with a live status and offers raw output on demand.

### Live run status

- Show elapsed time, waiting for first output, recent or quiet output, and pending cancellation for Task and Chat. Measure quiet time from the most recent received output, or from launch before the first output. Mark 30 seconds without output as quiet without inferring a stall.
- Show a stopped status if a runner disconnects without sending its result. Keep raw output and cancellation controls accessible from the live viewer.

### Inline task output and Goal approval

- Stream readable task output inside Board. Enter focuses the transcript for scrolling and Esc returns to the cards. Keep injected context in the optional raw view.
- Open Goal sign-off in a compact panel with the verification command and merge action. Use `v` for the full report and files. Keep the existing pinned approval checks.

### Chat composer

- Preserve newline keys and multiline clipboard text while composing. Enter sends.
- Up, Down, Home, and End navigate the draft. Keep the caret visible when the draft grows beyond the composer viewport.
- Tab or Esc returns focus to the transcript and keeps the draft. Show composer shortcuts while typing.

### Run History, Attention, and Chat Threads

- [x] AC13 — Run History. Open a compact attempt picker from the Board transcript. Show attempt number, status, agent/model, and duration. Opening an older attempt changes the displayed log for the pinned task only. A missing log uses its own stored excerpt. Approval from the transcript requires the latest successful attempt and a regular task still in Review. Recheck the attempt and task state at approval time.
- [x] AC14 — Attention queue. Queue outstanding Task, Chat, and Goal questions and existing confirmation requests in arrival order. Show their project and source. Open actionable Review cards and Goal sign-offs from the same view using their existing approval paths. Preserve the active draft and keep queued items dismissible. Route an answer by the item's original IDs, and recheck current state for confirmations and approvals before acting. Keep pending prompts in memory for the first slice.
- [x] AC15 — Chat Threads. Create and switch named threads within each project. Preserve all existing messages in that project's Main thread through an additive SQLite migration. Keep named thread history after restart and scope transcript, context, attachments, drafts, clarification, and asynchronous completion to the originating project and thread. The Task Brief remains the handoff to a card, with no implicit context from another thread.

R1 uses the existing completed run records rather than starting a second run ledger. R2 uses a queue because the current UI has a single pending prompt slot. R3 uses an additive thread table and a nullable thread reference so existing messages stay in Main and existing project-only callers can retain their Main behavior. See `RESEARCH.tsv` for the hypotheses and checks.

### Chat Threads sidebar

- Show the current project's Threads alongside the Chat transcript. Keep each thread's draft and distinguish the open thread from the keyboard selection.
- In Board and Chat, use `s` to toggle sidebar focus and reopen a hidden sidebar, and `b` to collapse or restore it. From a focused sidebar, use arrows or `j`/`k` to select, Enter to open, `n` to create an item, and Esc or Right to return to the main pane. Tab switching works from either sidebar. Keep `P` for projects and `T` for Threads as shortcuts.

### PilotBoard workflow roadmap

- Use the same latest-passed-attempt guard for regular Task approval from every entry point. Restore drafts and valid pending questions after restart, and load older messages in bounded pages.
- Open a searchable Command Palette to navigate to commands, projects, tasks and Threads.
- Review a saved Task attempt's file changes and send a revision brief back into its next run. Scope changes to the selected attempt.
- Extend Attention across projects to show running work, questions and sign-offs. Opening an item selects its source project and work.
- Manage long-lived Threads with names, pinning, archiving, and search while retaining access to history.
- Queue tasks explicitly with dependency checks. Release a queued task when its prerequisites are Done. Reject cycles and preserve queue state across restart.
- Support bounded parallel regular Task runs in isolated Git worktrees. Retain independently reviewable results and require explicit approval for integration. Preserve the existing serial path for other tasks.

### Provider limits

- Open a compact quota panel for the selected Task or Chat provider from the Command Palette or with `Ctrl+U`. Closing it restores the previous focus and draft.
- Fetch Codex and Antigravity limits asynchronously through their local CLI. Display remaining percentage and reset time for 5-hour and weekly windows when reported. Keep Antigravity model groups distinct and show unavailable windows as such.
- Read the latest Claude Code quota from an opt-in status-line hook that stores only the two windows and report time. Show when Claude reported the numbers and offer native `/usage` when no snapshot exists. No provider lookup sends a model prompt or reads credential files directly.
- Show a compact 5-hour and weekly remaining balance on the Chat input border, selected Task preview and transcript, and Goal banner and inspector. Reuse asynchronous snapshots and refresh visible providers at most once per minute on the automatic path. For Antigravity, match recognized models to their group and label the lowest available values when the model group is unknown.

### Assisted workflows S26–S32 (high risk, pending human review)

The working tree at e86f1a8 already has project-scoped task context, a latest-run approval guard and cross-project Activity in `app.rs`. Extend these paths to keep identity checks consistent. The runner currently decodes Claude and AGY streams while Codex defaults to plain text. Treat provider capabilities and quota freshness as runtime checks. Use additive SQLite migrations for durable state, including project settings, plan revisions and proposals. Keep existing workflows available with automation disabled.

- [x] AC16 (R4) — **Provider routing**. Default to manual recovery. Allow project opt-in to ordered provider/model pairs below 10% remaining in either fresh, model-specific window. Show the destination before dispatch and retain the brief and retry context. Never reroute an active run or change defaults.
- [x] AC17 (R5) — **Activity timeline**. Show foldable Read, Search, Edit, Write and Run events with elapsed time in Task and Chat. Use provider events where available and a plain output fallback. Preserve raw output and the 30-second quiet indicator.
- [x] AC18 (R6) — **Context inspector**. Use one assembly path for preview and launch. Show instructions, brief, history, memory, files and retry summary with source and estimated tokens. Allow optional sections to be excluded per request. Keep mandatory constraints locked.
- [x] AC19 (R7) — **Notification center**. Extend Activity with deduplicated completion, failure, question, review and low-quota notices. Jump to the originating project and item. Offer opt-in macOS alerts with generic text and preserve TUI delivery on OS failure.
- [x] AC20 (R8) — **Plan mode**. Offer Chat, Plan and Execute. Keep editable plan revisions scoped to a thread across restart. Use enforced read-only planning or refuse unsupported providers. Ignore action directives. Require explicit approval of the current version before atomic conversion to tasks with validated dependencies and separate execution.
- [x] AC21 (R9) — **Multi-agent review**. Opt in to planner, implementer and independent read-only reviewer roles. Pin findings to the attempt and diff. Limit revisions to two, with cancellation and finite timeouts. Stop on failure or budget exhaustion. Keep latest-passed human sign-off mandatory.
- [x] AC22 (R10) — **Project memory and wiki**. After task approval offer an editable project-local proposal citing task, attempt and files. Require separate confirmation before adding to project memory and local Markdown wiki. Deduplicate and validate paths and content. Keep global wiki and RSI promotion separate.

### Upgraded Diff UI, Project File Tree, and Hybrid Code Editor (S33–S35)

- [x] AC23 — **Upgraded 2-Column Diff UI (`diff_view.rs`)**. Parse unified patches into structured per-file entries (`path`, `+N`/`-M`, hunks with old/new line numbers). Render a 2-column layout (Changed Files list on the left, Diff viewer on the right) with `h`/`l` or `Tab` pane focus, `]`/`[` hunk navigation, and `s` to toggle **Unified** vs **Side-by-Side** (auto-falling back to Unified below 96 columns). Use this shared view in both **Task Diff Review (`D`)** and **Goal Inspector Code Diff (`d`)**.
- [x] AC24 — **Tab `6 Files` — Project File Tree (`file_tree.rs`)**. Add `ActiveTab::Files` (`6`, `Tab`/`Shift+Tab`, clickable tab, and `Ctrl+P` entry) with a lazy, bounded file tree for the active project root (skipping `.git`, `target`, `node_modules`, `.aiboard/worktrees`, and rejecting symlink escapes outside project root). Support `↑`/`↓`/`j`/`k` navigation, `Enter`/`→` expand or open, `←`/`h` collapse/parent, `/` live filename filter, `s`/`b` shared sidebar focus/collapse, `r` refresh, and git status badges (`M`/`A`/`?`/`D`).
- [x] AC25 — **Hybrid Built-in Code Viewer/Editor (`code_editor.rs`) + External `$EDITOR`**. Render the selected file in the right pane with line numbers, smooth scroll, binary/large-file (> 512 KB) guard, and `d` to toggle live `git diff` for that file. Press `i` to edit in-app with cursor movement, newline, `Tab` indent, undo (`Ctrl+Z`), redo (`Ctrl+Y`), dirty indicator (`● modified`), and `Ctrl+S` atomic save (blocking symlink escapes and `.aiboard/harness/` writes). Press `E` to cleanly suspend Ratatui, launch `$VISUAL`/`$EDITOR` on the file, restore Ratatui on exit, and reload file content + git status.
- [x] AC26 — **Quality Floor**. `cargo fmt --all -- --check`, `cargo clippy --offline --workspace --all-targets -- -D warnings`, and `cargo test --offline --workspace` pass with 0 warnings, zero production `unwrap()`/`expect()`/`#[allow]`, and Ratatui TestBackend tests covering Diff UI (Unified + Side-by-Side + file switch), Project Tree (expand/collapse/filter + symlink guard), and Built-in Editor (edit, undo/redo, atomic save, protected path rejection).

### Files Productivity Pack & Smart Verify Auto-Detect (S36–S38)

- [x] AC27 — **Smart Verify Command Auto-Detect**. Detect the active project's default Goal verify command from its root files (`Cargo.toml` → `cargo test --offline --workspace`, `pnpm-lock.yaml` + `package.json` → `pnpm test`, `package.json` → `npm test`, `pyproject.toml`/`pytest.ini` → `pytest`, `go.mod` → `go test ./...`, non-code/research folders → `true`). Use this default in both Board New Goal (`G`) and Chat `[ACTION:CREATE_GOAL]` / `/goal` when no explicit verify command is given.
- [x] AC28 — **Syntax Highlighting, In-File Find (`Ctrl+F`), and Project Grep (`G`) in `6 Files`**. Highlight keywords, strings, comments, numbers, and Markdown/TOML/JSON tokens in `6 Files` viewer/editor (pure Rust, zero external runtime). Support `Ctrl+F` in-file search (highlighting matches + `n`/`N` jump next/prev match) and `G` project-wide bounded text search (skipping `.git`/`.aiboard`/`target`/`node_modules` and symlinks escaping root) with `Enter` jumping directly to `file:line` in the editor.
- [x] AC29 — **Code → Chat / Task Handoff (`@` / `T`) in `6 Files`**. Press `@` on any opened or selected file in `6 Files` to attach that file to Chat, pre-fill `file:line` reference into the Chat draft, and jump to Chat input. Press `T` on an opened/selected file to open New Task pre-seeded with the file attached and `file:line` context.

### UX Redesign — Navigation, Visual Plan Editor, & Guided Workflows (S39–S45)

- [x] AC30 (S39) — **Shared Navigation, Single-Source Hints, & Responsive Layout**. Footer and scrollable Help (`?`) read from one shared command registry filtered by active tab, focus, and modal state (footer shows ≤ 4 actionable hints; status communicated with both text and color; focused pane highlighted). Outside text inputs, `↑`/`↓`/`j`/`k` select, `Enter` opens, `Esc` backs out one level preserving prior focus/selection, `s` focuses Sidebar, `b` toggles Sidebar, `Tab` switches tabs; inside text inputs, all typed characters (including Thai & multi-line paste) are text only. At 80×24, detail views replace list panes temporarily; at 120×40, list and detail render side-by-side based on remaining width after Sidebar; confirmation modals size to content; provider/model and 5h/1w quota appear in one place near the composer.
- [x] AC31 (S40) — **Chat & Visual Plan Entry**. Add a Chat / Plan mode toggle beside the Chat composer and `Open plan` in `Ctrl+P`, display plan title and status badge in the Thread list, move long welcome copy to Help, and compact attachments to short names + count. Returning from Plan to Chat preserves draft, caret, and attachments; switching threads while an AI reply is in flight routes the result back to the originating thread. If the active provider does not support read-only planning, prompt the user to either author the plan manually or explicitly confirm switching to Codex while preserving the original request (never silently switch providers).
- [x] AC32 (S41) — **List-Based Plan Editor (No Raw JSON Required)**. Open any plan step to edit title, description, and `"Wait for"` prerequisites via a checklist of step titles; support add, delete, duplicate, and reorder (`↑`/`↓` move) with inline per-row validation errors. Keep stable step IDs inside the editor and convert back to index-based `depends_on` only on save, validating acyclic graph integrity on both save and task creation. If AI plan output is malformed, allow viewing raw text, manual editing, or requesting reformat while strictly ignoring any `[ACTION:...]` directives inside plan content. Keep legacy `/plan` slash commands working.
- [x] AC33 (S42) — **Plan Review, Revision Fencing, & Atomic Task Creation**. Show ready count, waiting count, project, and provider, separating `Approve plan` → `Create N tasks in Backlog` → `Open N tasks on Board` (never auto-running tasks). Expose `executed_revision` on `PlanDraft` and add an additive `chat_plan_tasks` SQLite table mapping `(project_id, thread_id, plan_id, revision, step_index, task_id)` inside the same transaction as task creation (older plans without mappings open the project's Board without guessing by title or duplicating). Fence edit, save, approve, and create operations against the opened revision; if a newer revision exists in DB (or a late AI response arrives), preserve local edits and offer Reload / Compare instead of overwriting; repeated clicks or dual windows cannot duplicate tasks and errors roll back atomically.
- [x] AC34 (S43) — **Task Quick Create, Details Panel, & Clearer States**. Keep `n` + `Enter` one-step quick create, and add an optional `Details` toggle before saving to edit brief, attachments, provider, and dependencies using the same panel as Edit (preserving handoff data from `6 Files`). Backlog shows `Run` or the blocking prerequisite reason with jump-to-prerequisite; Running shows latest event, elapsed time, and `"No output for 30s"` after 30s quiet (without declaring hung); Review shows Diff, Request changes, Approve, and attempt count (still enforcing latest-passed-attempt sign-off); Done offers a separate `Write wiki note` action.
- [x] AC35 (S44) — **Goal Unified Form & Status-Driven Inspector**. Add a Board entry for Goals using existing `L` (list) and `V` (inspector). Combine objective, auto-detected verify command, and agent into one form with explicit `Save goal` (does not spawn process) vs `Save & start` showing the resolved command and directory. Inspector displays iteration count, latest verification result, stop reason, and state-appropriate next actions (`Answer`, `Resume`, `Review diff`, `Approve & merge`), always re-checking `state_version` and `verified_tree_hash` before merge.
- [x] AC36 (S45) — **Memory Search, Provenance, & Confirmed Destructive/Promotion Actions**. Add search and kind filter in `4 Memory`; list rows show title and provenance (keeping graph scores in detail view), link to source Task/Run when available, and clearly label legacy nodes without provenance. Separate project-local Wiki note saving from rule/harness promotion proposals, showing diff and impact scope before queuing into Proposals; require explicit confirmation naming the item before deleting or promoting so a single `a`/`d` keypress never deletes data or mutates rules, and `Esc` cancels with zero file writes.

### Goal System V2 — Milestone 1 (`v0.3.0`: Phase 1, Phase 2, & Phase 4A)

- [x] AC37 (S46 / Phase 1a) — **No Silent `true` Verify Default & Explicit Verification Config**. Remove `"true"` as an automatic verify command fallback in both Board New Goal (`G`) and Chat (`/goal`, `[ACTION:CREATE_GOAL]`). When auto-detection finds no project test runner, mark verify config as `Not configured` (empty/explicitly unset) so the Goal can be saved as a draft (`Pending`) with explicit options to configure a shell command or select manual human verification, and can never auto-pass verification without an explicit check.
- [x] AC38 (S47 / Phase 1b) — **Goal Revisions, Criteria Schema, & Stale-Verification Invalidation**. Add additive SQLite tables `goal_revisions` (storing `goal_revision`, `objective`, `scope`, `out_of_scope`, `verify_cmd`, `reason`) and `goal_criteria` (storing per-revision acceptance criteria with `required`, `verify_method`: `automated`/`integration`/`behavioral`/`manual`/`regression`, and `evidence_hint`), plus additive `goal_revision` and `stale` columns on `rsi_goals`/`goal_verifications` (migrating cleanly on `v0.2.2` DBs while preserving legacy Goals). Editing a Goal's objective, criteria, or verify command bumps `goal_revision`, marks prior verifications `stale`, and clears `verified_tree_hash`; before approving, always re-read DB state and recompute the live workspace fingerprint so stale windows or post-verify file edits cannot approve.
- [x] AC39 (S48 / Phase 1c) — **Safe Git Approval & `PendingMerge` Separation (TUI & CLI)**. Add `GoalStatus::PendingMerge` and `GoalMergeOutcome`. In `approve_and_merge_goal`, validate DB CAS + live workspace fingerprint + check every Git step (`add`, `commit`, `branch`, `cherry-pick`) *before* marking `VerifiedComplete`. Preserve the worktree untouched whenever `git add`/`commit` fails (returning path + recovery steps); if main checkout is dirty or `cherry-pick` conflicts, save work on `goal/<goal_id>` and transition to `PendingMerge` (never `VerifiedComplete` and never admitting success Memory lessons until merged); for non-git folders, explicitly warn before start that edits apply directly with no merge step. Support resuming/completing a `PendingMerge` Goal cleanly after reopening the app.
- [x] AC40 (S49 / Phase 2) — **Natural-Language Goal Authoring & Editable Criteria**. Separate `Title`, `Objective`, `Scope`, and `Out of Scope` when creating or editing a Goal (editing Title never overwrites Objective); support structured editable acceptance criteria (add/edit/toggle required/method) and optional AI drafting with manual fallback when AI is unavailable. Show Agent, Model, and known 5h/1w quota (keeping iteration/wall-clock budgets in Advanced), separate Save Draft from Start cleanly, and route clarification answers back to the originating Goal/Project even after switching projects.
- [x] AC41 (S50 / Phase 4A) — **Preflight Readiness Checks & Baseline Capture**. Run deterministic `GoalPreflightReport` before starting a Goal (checking Project dir, Git state/non-git warning, Agent CLI availability, Model, Verify configuration, known quota as warning `Unknown` when absent, and concurrent active work) separating blocking `errors` from non-blocking `warnings`. Run baseline verification via existing `VerificationRunner` before iteration 1 starts, storing parsed test counts / failure summary and `goal_revision` on the baseline `GoalVerification` record so pre-existing failures are distinguished from regressions.
- [x] AC42 (S46–S50) — **Quality Floor & Migration Safety**. `cargo fmt --all -- --check`, `cargo clippy --offline --workspace --all-targets -- -D warnings`, and `cargo test --offline --workspace` pass with zero production `unwrap()`/`expect()`/`#[allow]`, regression tests covering missing verify cmd, post-verify edits, git commit failure, merge conflict -> `PendingMerge` resume, `v0.2.2` DB migration, and 80×24 / 120×40 TestBackend rendering.

### Hierarchical Sub-Tasks & Sequential Supervised Pipeline (`S51–S53`)

- [x] AC43 (S51) — **Additive Parent/Sub-Task Schema & Ordered CRUD**. Add `parent_task_id: Option<String>` and `subtask_order: i64` columns to `tasks` (additive `ensure_column` migration preserving all existing tasks as top-level). Support listing sub-tasks ordered by `subtask_order ASC`, creating sub-tasks under a parent, reordering (`swap`/`move_up`/`move_down`), and cascading delete when a parent task is deleted.
- [x] AC44 (S52) — **Sequential Supervised Execution Pipeline (Per-Step Gate + Final Integration Review)**. Running a parent task with sub-tasks executes unfinished sub-tasks strictly one at a time in `subtask_order` inside the shared workspace (zero file collisions). After each sub-task finishes, the parent task's agent/model runs a Per-Step Supervisor Review (`PASS` → mark sub-task `Done` and advance; `CHANGES_REQUESTED` → re-run that sub-task with feedback up to 2 revisions before pausing for human inspection). After all sub-tasks reach `Done`, the parent agent runs a Final Integration Review and moves the parent task to `Review` for human approval (`a`). Pressing `x` cancels cleanly while preserving completed sub-tasks so `r` resumes from the next unfinished step.
- [x] AC45 (S53) — **Sub-Tasks Manager Modal (`T`) & Parent Card Progress Badge**. On Board, top-level cards hide their sub-tasks from cluttering columns and display a `↳ done/total` progress badge (plus active step indicator while running). Pressing `T` opens the Sub-tasks Manager modal (`a`/`n` add, `e` edit, `d` delete, `K`/`J` reorder, `A`/`m` agent/model, `r` run supervised pipeline, `Enter` view output, `Esc` close), responsive at 80×24 and 120×40.

## Goal integration with ADLC Loop

- Read-only reports expose versioned verification metadata without commands or raw logs. Plan creation requires a matching revision and reuses existing cards on retry.
- Primary and held-out verification require the installed restricted verifier. Reject unavailable isolation and workspace fingerprint changes across checks.
- With operator evidence enabled, sign-off and pending merge completion require current passing attestations. Retain human approval and existing tree and version checks.

## Non-Goals

- Full isolation of interactive agents, resource quotas and signed evidence. Restricted execution applies to Goal verification commands only.
- Dollar-denominated `max_cost_usd` enforcement before CLI JSON usage telemetry exists (fails closed in v1).
- Allowing the inner loop to edit `.aiboard/harness/` or call `harness::promote`.

## Risks & Guardrails

- All production Rust code must avoid panicking unwrap/expect calls and lint suppressions.
- All schema migrations must be strictly additive (`CREATE TABLE IF NOT EXISTS` / `ensure_column`) so existing `.aiboard/aiboard.db` files upgrade seamlessly.
- Human approval remains mandatory for both `AwaitingFinalSignOff` and outer-loop `[RSI]` harness promotion.

## Blast Radius

- `crates/aiboard-core/src/{lib.rs,guardrails.rs}`: additive Goal domain types and pure guardrail validators.
- `crates/aiboard-db/src/{lib.rs,plan_mode.rs}`: additive SQLite tables (`rsi_goals`, `goal_verifications`, `goal_audit_events`, `chat_plan_tasks`), `executed_revision` exposure, revision-fenced plan updates, and additive columns (`project_id`, task goal metadata, project default agent/model).
- `crates/aiboard-runner/src/lib.rs`: process-group cleanup, env scrubbing, `VerificationRunner`, workspace fingerprint, and Phase 5a integrity gate.
- `crates/aiboard-memory/src/lib.rs`: VaG `MemoryAdmissionGate` and project-scoped edge queries.
- `crates/aiboard-rsi/src/{lib.rs,loop_engine.rs,retro.rs,eval.rs,harness.rs}`: `GoalLoopEngine`, project-scoped retro, bounded eval, and promotion hardening.
- `crates/aiboard-tui/src/{main.rs,app.rs,ui.rs,chat.rs,plan_mode.rs,goal_ui.rs,command_palette.rs,chat_workspace.rs,wiki_proposal.rs}`: headless `aiboard goal` CLI, shared key/help registry, visual list-based Plan editor & review flow, Task details panel, unified Goal form, and Memory search/confirmation modals.

## Verify

- Every slice runs `DEVELOPER_DIR=/Library/Developer/CommandLineTools cargo fmt --all -- --check && DEVELOPER_DIR=/Library/Developer/CommandLineTools cargo clippy --offline --workspace --all-targets -- -D warnings && DEVELOPER_DIR=/Library/Developer/CommandLineTools cargo test --offline --workspace`.
- Stage 4 runs `adlc-gate run --spec SPEC.md --base HEAD --cmd "..." --json` and `adlc-gate security --base origin/main --json`.
- Stage 5 runs a fresh-context `research` subagent code review against `SPEC.md` and `git diff`.

## Rollback Plan

- Because all SQLite tables and columns are additive and existing Kanban/Chat/outer-loop paths remain unchanged, rolling back requires only reverting the commits (`git revert`) and pruning any `.aiboard/worktrees/<goal_id>` directories via `git worktree remove`.
