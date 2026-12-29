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
