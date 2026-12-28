# Constraints

Last reviewed: 2026-12-28 by @kong

## Floor (always enforced, no setup required)

- No new lint or type suppression directives in Rust or Markdown files.
- No unimplemented stubs or empty error-swallowing blocks in production code.
- No ignored, skipped, or focused test annotations without an explicit reason in the commit message.
- No secrets, API keys, or tokens committed in source or harness files.
- No `unwrap()` or `expect()` in non-test production code paths.
- This file must never be weakened to make a failing check pass.
- RSI proposals must never target test files, `CONSTRAINTS.md`, or gate threshold configs.

## Enforced with numbers

| Dimension | Rule | Checked by | Runs at |
| :--- | :--- | :--- | :--- |
| Formatting | Zero formatting diffs | `cargo fmt --all -- --check` | every edit, task end, CI |
| Lint & Types | Zero compiler or clippy warnings | `cargo clippy --workspace --all-targets -- -D warnings` | every edit, task end, CI |
| Unit & Integration Tests | 100% passing, zero ignored tests | `cargo test --workspace` | task end, CI |
| Spec & Diff Floor Gate | Exit 0 on spec and diff floor checks | `adlc-gate run --spec SPEC.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace" --json` | task end, review |
| Security Diff Scan | Zero high/critical findings (or explicit skipped if tool absent) | `adlc-gate security --base origin/main --json` | review, CI |

## Measured, not yet enforced

| Metric | Today | Direction |
| :--- | :--- | :--- |
| Workspace test count | 34 (V1–V8 + P1/P2 hardening) | must not fall |
| TUI render latency (80x24) | unmeasured | keep under 16ms per frame |
| Release binary size | unmeasured | track on release |

## Exceptions

| ID | Rule | Path | Reason | Owner | Expires |
| :--- | :--- | :--- | :--- | :--- | :--- |
| _(none)_ | — | — | — | — | — |
