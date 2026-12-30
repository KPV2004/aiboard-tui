# Plan — Goal-Driven RSI Mode (ADR-001)

Spec: `SPEC.md` (status: proposed)

| Slice | ACs | Scope | Target Crates | Risk | Verification Command | Done |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| S1 | AC1, AC2, AC3, AC10 | Core Goal/Guardrail contracts, additive SQLite schema + CAS/lease fencing, and 4 audited bug fixes | `aiboard-core`, `aiboard-db`, `aiboard-rsi`, `aiboard-tui` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S2 | AC4, AC5, AC6, AC10 | Hardened `SubprocessRunner`, `VerificationRunner` + Phase 5a integrity gate, VaG `MemoryAdmissionGate`, bounded `eval.rs` + symlink guard | `aiboard-runner`, `aiboard-memory`, `aiboard-rsi` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S3 | AC7, AC8, AC10 | Single-verification `GoalLoopEngine`, promotion hardening (`AIBOARD_WORKER_SUBPROCESS=1` + golden hash), and `aiboard goal` CLI | `aiboard-rsi`, `aiboard-tui` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S4 | AC9, AC10 | Non-blocking TUI `GoalLoopEvent` channel, Goal banner + pinned human decision modals, and background Shadow A/B Eval | `aiboard-tui` | medium | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S5 | AC11, AC10 | Chat Background Job Manager (`jobs.rs`), `/term`, `/subagent`, `/jobs`, `/kill`, `[ACTION:SPAWN_SUBAGENT]`, and confirmation-gated `[ACTION:RUN_TERM]` | `aiboard-tui` | medium | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S6 | AC12, AC10 | Toggleable (`M`) Live Jobs Monitor panel in `5 Chat` with live output stream, selection, and kill controls | `aiboard-tui` | low | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S7 | Short-term context | Persist task briefs, read bounded run tails, and route clarification to its source project | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S8 | Chat composer | Multiline editing, cursor-following viewport, and focus hints | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S9 | Context visibility | Hide internal context by default and expose raw output with a shortcut | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S10 | Live run status | Show measured activity in Chat and Task Output | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S11 | Inline output and Goal approval | Show task transcript in Board and open sign-off as a compact panel | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui` | [x] |
| S12 | AC13 / R1 | Task transcript attempt picker and approval scoped to latest eligible attempt | `aiboard-tui`, `aiboard-db` | medium | `cargo test --offline --workspace run_history` | [x] |
| S13 | AC14 / R2 | Attention queue with source IDs, draft retention, and pinned approvals | `aiboard-tui` | medium | `cargo test --offline -p aiboard-tui attention_queue` | [x] |
| S14 | AC15 / R3 | Additive Chat thread migration, picker, and asynchronous routing | `aiboard-db`, `aiboard-tui` | high | `cargo test --offline --workspace chat_threads` | [x] |
| S15 | Chat Threads sidebar | Move the thread picker into Chat and preserve keyboard focus and drafts | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui chat_threads_sidebar` | [x] |
| S16 | Shared sidebar shortcuts | Align focus, list actions, and tab navigation in Board and Chat | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui sidebar` | [x] |
| S17 | Approval and recovery | Approval parity, durable drafts and questions, older chat history | `aiboard-db`, `aiboard-tui` | high | Workspace tests | [x] |
| S18 | Command Palette | Search actions and navigate to project data | `aiboard-tui` | low | Workspace tests | [x] |
| S19 | Task Diff Review | Attempt-specific diff and revision feedback | `aiboard-db`, `aiboard-tui` | medium | Workspace tests | [x] |
| S20 | Global Activity | Cross-project questions, runs and sign-offs | `aiboard-tui` | medium | Workspace tests | [x] |
| S21 | Thread organization | Rename, pin, archive and search | `aiboard-db`, `aiboard-tui` | high | Workspace tests | [x] |
| S22 | Task dependencies and queue | Persistent queue and cycle-safe dependency checks | `aiboard-db`, `aiboard-tui` | high | Workspace tests | [x] |
| S23 | Isolated parallel runs | Bounded execution and review in Git worktrees | `aiboard-db`, `aiboard-tui` | high | Workspace tests | [x] |
| S24 | Provider limits | Compact, non-blocking 5-hour and weekly CLI quota lookup | `aiboard-tui` | low | Provider fixtures and workspace tests | [x] |
| S25 | Inline provider limits | Surface cached limits in Chat, Task and Goal | `aiboard-tui` | low | TUI rendering and workspace tests | [x] |
| S26 | AC16 R4 | Provider routing | aiboard-tui, aiboard-db | high | `cargo test --locked --offline --workspace routing` | [x] |
| S27 | AC17 R5 | Activity timeline | aiboard-tui, aiboard-runner | high | `cargo test --locked --offline --workspace timeline` | [x] |
| S28 | AC18 R6 | Context inspector | aiboard-tui | high | `cargo test --locked --offline --workspace context_inspector` | [x] |
| S29 | AC19 R7 | Notification center | aiboard-tui | high | `cargo test --locked --offline --workspace notifications` | [x] |
| S30 | AC20 R8 | Plan mode | aiboard-tui, aiboard-db, aiboard-runner | high | `cargo test --locked --offline --workspace plan_mode` | [x] |
| S31 | AC21 R9 | Multi-agent review | aiboard-tui, aiboard-db, aiboard-runner | high | `cargo test --locked --offline --workspace agent_review` | [x] |
| S32 | AC22 R10 | Project memory and wiki | aiboard-tui, aiboard-db, aiboard-memory | high | `cargo test --locked --offline --workspace wiki_proposal` | [x] |
| S33 | AC23 | Shared 2-column Diff UI (`diff_view.rs`: File List + Unified/Side-by-Side + line numbers + hunk jump) for Task Diff & Goal Diff | `aiboard-tui` | medium | `cargo test --offline -p aiboard-tui diff_view` | [x] |
| S34 | AC24 | Tab `6 Files` + lazy Project File Tree (`file_tree.rs`) with git status badges, expand/collapse, `/` filter, and `s`/`b` sidebar focus | `aiboard-tui` | medium | `cargo test --offline -p aiboard-tui file_tree` | [x] |
| S35 | AC25, AC26 | Hybrid Built-in Code Viewer/Editor (`code_editor.rs`, undo/redo, `Ctrl+S` atomic save, `d` file diff) + `E` external `$EDITOR` handoff | `aiboard-tui` | medium | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S36 | AC27 | Smart Verify Command Auto-Detect (`detect_default_verify_cmd`) for Board New Goal & Chat `/goal` | `aiboard-tui` | low | `cargo test --offline -p aiboard-tui detect_default_verify_cmd` | [x] |
| S37 | AC28 | Pure-Rust Syntax Highlighting + `Ctrl+F` In-File Find (`n`/`N`) + `G` Project-Wide Grep jump-to-line in `6 Files` | `aiboard-tui` | medium | `cargo test --offline -p aiboard-tui files_search` | [x] |
| S38 | AC29 | Code → Chat (`@`) and Code → New Task (`T`) handoff from `6 Files` preserving `file:line` + attachment | `aiboard-tui` | low | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
