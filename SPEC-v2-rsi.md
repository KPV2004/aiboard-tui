---
id: ai-board-tui-rsi-v2
status: done
owner: kong
updated: 2026-12-28
---

# Spec Delta: AI Board TUI + Full RSI Loop — V2

Base spec: `SPEC.md` (V1, status: done)

## Goal
Extend AI Board V1 with a **Shadow A/B Replay Eval & Metric Gate**, **Agent Routing Scoreboard**, and **Auto-Quarantine** so every `[RSI]` proposal is empirically proven "no regression" before human approval and bad promotions are immediately flagged for one-key rollback.

## Non-Goals
- Remote cloud eval runners or LLM-as-a-judge API calls during `cargo test` (all V2 evals use deterministic local commands / `AgentRunner` trait).
- Autonomous rollback or autonomous promotion without human visibility/confirmation (Auto-Quarantine flags a red banner and recommends `u` rollback; human still triggers promotion/rollback).
- Multi-user sync or web dashboard.

## Current Behavior
V1 (`SPEC.md`) captures runs/events in SQLite, detects `>= 2` recurring failures, queues `[RSI]` proposals with unified diffs, enforces 3 guardrails, promotes approved changes to git-versioned `.aiboard/harness/`, and supports one-key rollback (`u`). Proposals cannot yet be A/B replayed against historical golden tasks, agents are not ranked on a routing scoreboard, and post-promotion failure spikes are not automatically quarantined.

## Acceptance Criteria
- [ ] **AC10 — Golden Tasks Registry (SQLite + Immutability):** Add `golden_tasks` and `eval_runs` tables (idempotent migration preserving V1 DBs) plus `quarantined` flag on `harness_versions` and `eval_status` on `rsi_proposals`. Users can register golden tasks (title, verify command, failure tag) from CLI (`aiboard golden add`) or from failed tasks. RSI proposals remain strictly blocked from mutating golden tasks or eval suites.
- [ ] **AC11 — Shadow A/B Replay Eval (Isolated Worktree):** Running Shadow Eval (`e` in Proposals tab or `aiboard eval <proposal_id>`) checks out `.aiboard/harness/` into two isolated temporary git worktrees — **Version A (active baseline)** and **Version B (candidate with proposal applied)** — and executes all matching `golden_tasks` deterministically via `AgentRunner`, recording pass rate, retry count, duration, and cost for both A and B in `eval_runs`.
- [ ] **AC12 — No-Regression Metric Gate:** An eval run marks the proposal `eval_status = 'passed'` iff `pass_rate_b >= pass_rate_a`, `avg_retries_b <= avg_retries_a`, and `avg_cost_b <= avg_cost_a * 1.05`; otherwise `eval_status = 'regressed'`. `approve_and_promote` rejects proposals whose `eval_status == 'regressed'` (Guardrail enforcement).
- [ ] **AC13 — Agent Routing Scoreboard:** Compute per-role agent rankings (`score = first_pass_rate * 100 - avg_retries * 15`) from SQLite `runs` and display the **Routing Scoreboard** (Recommended Agent per Role) in the TUI `2: RSI & Metrics` tab.
- [ ] **AC14 — Auto-Quarantine Detector:** After each run recorded under an active harness version `vN` (`proposal_id IS NOT NULL`), evaluate post-promotion health: if `>= 2` consecutive failed runs OR failure rate `>= 50%` across `>= 3` runs occur on `vN`, automatically set `harness_versions.quarantined = 1` and surface a prominent red `[QUARANTINED — press u to rollback]` warning banner in the TUI header and status bar.
- [ ] **AC15 — TUI Proposals Eval Integration & Deterministic Tests:** In `3: Proposals`, display each proposal's `eval_status` badge (`[eval: pass]` / `[eval: regressed]` / `[eval: not_run]`) and latest A vs B delta table, and bind `e` to run Shadow Replay Eval. Full `cargo test --workspace` covers V2 migrations, A/B worktree replay (both passing and regressed candidates), metric gate blocking, routing scoreboard ranking, auto-quarantine triggering & clearing on rollback, and `TestBackend` TUI rendering.

## SQLite Schema Delta (V2)
```sql
CREATE TABLE IF NOT EXISTS golden_tasks (
    id              TEXT PRIMARY KEY,
    title           TEXT NOT NULL,
    verify_cmd      TEXT NOT NULL,
    failure_tag     TEXT CHECK (failure_tag IN (
                        'wrong_assumption', 'missing_context', 'bad_prompt',
                        'stale_doc', 'test_flaky', 'agent_loop', 'wrong_agent_choice'
                    )),
    created_at      TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS eval_runs (
    id                  TEXT PRIMARY KEY,
    proposal_id         TEXT NOT NULL REFERENCES rsi_proposals(id) ON DELETE CASCADE,
    golden_count        INTEGER NOT NULL,
    pass_rate_a         REAL NOT NULL,
    pass_rate_b         REAL NOT NULL,
    avg_retries_a       REAL NOT NULL,
    avg_retries_b       REAL NOT NULL,
    avg_duration_ms_a   REAL NOT NULL,
    avg_duration_ms_b   REAL NOT NULL,
    avg_cost_a          REAL NOT NULL,
    avg_cost_b          REAL NOT NULL,
    verdict             TEXT NOT NULL CHECK (verdict IN ('passed', 'regressed')),
    created_at          TEXT NOT NULL
);

-- Additive columns migrated safely via PRAGMA table_info check:
-- ALTER TABLE rsi_proposals ADD COLUMN eval_status TEXT NOT NULL DEFAULT 'not_run';
-- ALTER TABLE harness_versions ADD COLUMN quarantined INTEGER NOT NULL DEFAULT 0;
```

## Blast Radius
Existing V1 crates touched (all additive, backwards-compatible with V1 SQLite DBs):
- `crates/aiboard-core/src/lib.rs` — `GoldenTask`, `EvalRun`, `EvalStatus`, `RoutingScoreRow`, `QuarantinePolicy`
- `crates/aiboard-core/src/guardrails.rs` — `GuardrailError::EvalRegressed` + check in `validate_promotion`
- `crates/aiboard-db/src/lib.rs` — idempotent V2 schema migration, `golden_tasks`/`eval_runs` CRUD, routing scoreboard query, quarantine flag helpers
- `crates/aiboard-rsi/src/eval.rs` (new) — isolated git worktree A/B replay runner & no-regression metric gate
- `crates/aiboard-rsi/src/quarantine.rs` (new) — post-promotion failure spike detector
- `crates/aiboard-rsi/src/harness.rs` — clear/preserve quarantine on rollback
- `crates/aiboard-tui/src/{app.rs,ui.rs,main.rs}` — `e` key for Replay Eval, A/B diff summary, Routing Scoreboard panel, red Quarantine banner, CLI `aiboard golden add` & `aiboard eval`

## Verify
Exact commands that must pass before Stage 5 review:
- `adlc-gate spec-check --spec SPEC-v2-rsi.md`
- `adlc-gate run --spec SPEC-v2-rsi.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace" --json`
- Security: `adlc-gate security --base HEAD --json`

## Rollback
All V2 SQLite migrations are strictly additive (`CREATE TABLE IF NOT EXISTS` + guarded `ALTER TABLE ADD COLUMN`). Reverting V2 commits with `git revert` cleanly restores V1 behavior without corrupting `.aiboard/aiboard.db`.
