---
id: ai-board-tui-graph-memory-v5
status: done
owner: kong
updated: 2026-12-28
---

# Spec Delta: Embedded Rust Graph Memory (`petgraph` + SQLite) for RSI — V5

Base specs: `SPEC.md` (V1), `SPEC-v2-rsi.md` (V2), `SPEC-v3-model-select.md` (V3), `SPEC-v4-ux-projects.md` (V4)

## Goal
Embed a local-first pure-Rust **Graph Memory** engine (`petgraph` in-memory traversal + SQLite WAL persistence in `.aiboard/aiboard.db`) so AI Board automatically links Projects, Tasks, Failure Tags, Error Signatures, Lessons, Proposals, and Agent/Models — enabling k-hop context injection before agent runs and graph-backed root-cause diagnosis during RSI Retrospectives.

## Research & Tool Selection (Rust)
- **Selected: `petgraph` (pure Rust) + `rusqlite` (existing SQLite WAL)** — Zero C++/RocksDB build overhead, sub-second compile, ACID persistence in the existing `.aiboard/aiboard.db`, and native `DiGraph` BFS/DFS, k-hop neighborhood expansion, and degree-centrality hub ranking.
- **Alternatives evaluated & deferred:**
  - `cozo` / `cozo-ng` (Datalog + HNSW embedded DB): powerful for vector+Datalog GraphRAG, but heavy compile footprint and separate storage engine; revisit only if semantic vector search becomes mandatory.
  - `oxigraph` (RDF/SPARQL + RocksDB): W3C semantic-web triplestore; heavier RocksDB dependency and less natural than property graphs for RSI run traces.

## Non-Goals
- External graph database servers (Neo4j, Memgraph) or remote embedding API calls.
- Automatic mutation of `CONSTRAINTS.md` or test suites from graph memory (Guardrail #1 remains strictly enforced).

## Acceptance Criteria
- [ ] **AC26 — Graph Memory SQLite Schema (`memory_nodes` & `memory_edges`):** Add idempotent tables `memory_nodes (id, project_id, kind, key, label, weight, metadata_json, created_at, updated_at)` and `memory_edges (id, from_node_id, to_node_id, relation, weight, evidence_ref, created_at)` in `aiboard-db` with upsert & adjacency query methods.
- [ ] **AC27 — `aiboard-memory` Crate (`petgraph` Engine):** Create a dedicated workspace crate `crates/aiboard-memory` backed by `petgraph::graph::DiGraph` supporting:
  - Loading the graph for a project (or global cross-project view) from SQLite.
  - Recording RSI graph facts (`record_run_outcome`, `record_lesson`, `record_proposal_outcome`) with automatic edge weighting (`FAILED_WITH`, `CAUSED_BY`, `FIXED_BY`, `REGRESSED_ON`, `LEARNED_FROM`).
  - `retrieve_context(project_id, query, max_hops, max_items)` — 2-hop graph traversal + keyword seed matching returning a bounded, high-signal **Memory Context Pack** (top relevant lessons, recurring gotchas, and effective agent/model notes) to inject into agent prompts before `r` runs.
  - `top_hubs(limit)` — degree-weighted hub ranking for RSI pattern diagnosis.
- [ ] **AC28 — RSI & Runner Closed-Loop Integration:**
  - When a run finishes (`poll_runner` or `run_and_record`), automatically upsert `Task -> FAILED_WITH -> FailureTag` / `ErrorSig` or `AgentModel -> EXCELS_AT -> Role` edges into Graph Memory.
  - When a proposal is promoted or rolled back, record `Proposal -> FIXED_BY / REGRESSED_ON -> FailureTag` so future Retrospectives surface prior fix history.
  - Before spawning an agent CLI (`r`), prepend the bounded Graph Memory Context Pack (when non-empty) to the prompt.
- [ ] **AC29 — TUI `4: Memory` Tab & CLI Inspection:**
  - Add tab `4: Memory` showing Graph stats (nodes/edges count), Top Knowledge Hubs, and recent Learned Lessons/Edges for the active project.
  - Add CLI `aiboard memory query "<topic>"` and `aiboard memory hubs` for headless inspection.
- [ ] **AC30 — Deterministic Automated Tests:** Cover `memory_nodes`/`memory_edges` SQLite persistence, `petgraph` 2-hop retrieval, hub ranking, prompt context-pack injection, and `4: Memory` tab `TestBackend` rendering.

## Blast Radius
- `Cargo.toml` — add `petgraph = "0.8"` and workspace member `crates/aiboard-memory`
- `crates/aiboard-core/src/lib.rs` — `MemoryNode`, `MemoryEdge`, `MemoryNodeKind`, `MemoryRelation`, `MemoryContextPack`
- `crates/aiboard-db/src/lib.rs` — `memory_nodes` & `memory_edges` tables + upsert/query methods
- `crates/aiboard-memory/` (new crate) — `petgraph` graph loader, 2-hop context retriever, hub ranker, prompt formatter
- `crates/aiboard-rsi/src/{harness.rs,retro.rs}` — write promotion/rollback outcomes to graph memory
- `crates/aiboard-tui/src/{app.rs,ui.rs,main.rs}` — `4: Memory` tab, prompt context injection on `r`, CLI `aiboard memory`

## Verify
- `adlc-gate spec-check --spec SPEC-v5-graph-memory.md`
- `adlc-gate run --spec SPEC-v5-graph-memory.md --base HEAD --cmd "cargo fmt --all -- --check && cargo clippy --offline --workspace --all-targets -- -D warnings && cargo test --offline --workspace" --json`

## Rollback
Strictly additive SQLite tables (`memory_nodes`, `memory_edges`) and an isolated `aiboard-memory` crate. Reverting with `git revert` restores V4 cleanly without touching existing task/run/proposal tables.
