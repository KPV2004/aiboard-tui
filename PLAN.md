# Plan — Goal-Driven RSI Mode (ADR-001)

Spec: `SPEC.md` (status: proposed)

| Slice | ACs | Scope | Target Crates | Risk | Verification Command | Done |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| S1 | AC1, AC2, AC3, AC10 | Core Goal/Guardrail contracts, additive SQLite schema + CAS/lease fencing, and 4 audited bug fixes | `aiboard-core`, `aiboard-db`, `aiboard-rsi`, `aiboard-tui` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [x] |
| S2 | AC4, AC5, AC6, AC10 | Hardened `SubprocessRunner`, `VerificationRunner` + Phase 5a integrity gate, VaG `MemoryAdmissionGate`, bounded `eval.rs` + symlink guard | `aiboard-runner`, `aiboard-memory`, `aiboard-rsi` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [ ] |
| S3 | AC7, AC8, AC10 | Single-verification `GoalLoopEngine`, promotion hardening (`AIBOARD_WORKER_SUBPROCESS=1` + golden hash), and `aiboard goal` CLI | `aiboard-rsi`, `aiboard-tui` | high | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [ ] |
| S4 | AC9, AC10 | Non-blocking TUI `GoalLoopEvent` channel, Goal banner + pinned human decision modals, and background Shadow A/B Eval | `aiboard-tui` | medium | `cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace` | [ ] |
