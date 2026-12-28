use std::collections::{HashMap, HashSet, VecDeque};

use aiboard_core::{
    FailureTag, MemoryContextPack, MemoryEdge, MemoryHub, MemoryNode, MemoryNodeKind,
    MemoryRelation, RsiProposal, RunRecord, RunStatus, Task,
};
use aiboard_db::{Database, DbError};
use petgraph::Direction;
use petgraph::graph::{DiGraph, NodeIndex};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum MemoryError {
    #[error("database error: {0}")]
    Db(#[from] DbError),
}

/// Pure-Rust in-memory graph view (`petgraph::DiGraph`) hydrated from SQLite `memory_nodes`/`memory_edges`.
pub struct GraphMemory {
    graph: DiGraph<MemoryNode, MemoryEdge>,
    id_to_idx: HashMap<String, NodeIndex>,
}

impl GraphMemory {
    pub fn load(db: &Database, project_id: Option<&str>) -> Result<Self, MemoryError> {
        let nodes = db.list_memory_nodes(project_id)?;
        let edges = db.list_memory_edges()?;

        let mut graph = DiGraph::new();
        let mut id_to_idx = HashMap::with_capacity(nodes.len());
        for node in nodes {
            let id = node.id.clone();
            let idx = graph.add_node(node);
            id_to_idx.insert(id, idx);
        }

        for edge in edges {
            if let (Some(&from), Some(&to)) = (
                id_to_idx.get(&edge.from_node_id),
                id_to_idx.get(&edge.to_node_id),
            ) {
                graph.add_edge(from, to, edge);
            }
        }

        Ok(Self { graph, id_to_idx })
    }

    pub fn node_count(&self) -> usize {
        self.graph.node_count()
    }

    pub fn edge_count(&self) -> usize {
        self.graph.edge_count()
    }

    /// Ranks knowledge hubs by total degree * node weight (highest connectivity first).
    pub fn top_hubs(&self, limit: usize) -> Vec<MemoryHub> {
        let mut hubs: Vec<MemoryHub> = self
            .graph
            .node_indices()
            .map(|idx| {
                let node = self.graph[idx].clone();
                let in_deg = self.graph.edges_directed(idx, Direction::Incoming).count();
                let out_deg = self.graph.edges_directed(idx, Direction::Outgoing).count();
                let degree = in_deg + out_deg;
                let weighted_score = (degree as f64 + 1.0) * node.weight;
                MemoryHub {
                    node,
                    degree,
                    weighted_score,
                }
            })
            .collect();

        hubs.sort_by(|a, b| {
            b.weighted_score
                .partial_cmp(&a.weighted_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.degree.cmp(&a.degree))
        });
        hubs.truncate(limit);
        hubs
    }

    /// 2-hop BFS graph traversal seeded by keyword match on node keys/labels.
    /// Returns a bounded `MemoryContextPack` of relevant lessons, gotchas, and fix history.
    pub fn retrieve_context(
        &self,
        query: &str,
        max_hops: usize,
        max_items: usize,
    ) -> MemoryContextPack {
        let tokens: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .map(str::to_ascii_lowercase)
            .filter(|t| t.len() >= 2)
            .collect();

        let mut seeds: Vec<NodeIndex> = Vec::new();
        for idx in self.graph.node_indices() {
            let node = &self.graph[idx];
            let hay = format!("{} {}", node.key, node.label).to_ascii_lowercase();
            if tokens.iter().any(|tok| hay.contains(tok)) {
                seeds.push(idx);
            }
        }

        // If no direct keyword hits, fall back to top hubs so the agent still gets high-signal gotchas.
        if seeds.is_empty() {
            for hub in self.top_hubs(3) {
                if let Some(&idx) = self.id_to_idx.get(&hub.node.id) {
                    seeds.push(idx);
                }
            }
        }

        let mut visited: HashSet<NodeIndex> = HashSet::new();
        let mut queue: VecDeque<(NodeIndex, usize)> = VecDeque::new();
        for seed in seeds {
            if visited.insert(seed) {
                queue.push_back((seed, 0));
            }
        }

        let mut ranked: Vec<(f64, String)> = Vec::new();
        while let Some((curr, depth)) = queue.pop_front() {
            let node = &self.graph[curr];
            if matches!(
                node.kind,
                MemoryNodeKind::Lesson
                    | MemoryNodeKind::FailureTag
                    | MemoryNodeKind::Proposal
                    | MemoryNodeKind::ErrorSig
            ) {
                let hop_decay = 1.0 / ((depth as f64) + 1.0);
                ranked.push((
                    node.weight * hop_decay,
                    format!("[{}] {}", node.kind.as_str(), node.label),
                ));
            }

            if depth < max_hops {
                for neighbor in self.graph.neighbors_undirected(curr) {
                    if visited.insert(neighbor) {
                        queue.push_back((neighbor, depth + 1));
                    }
                }
            }
        }

        ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut seen_text = HashSet::new();
        let mut items = Vec::new();
        for (_, text) in ranked {
            if seen_text.insert(text.clone()) {
                items.push(text);
                if items.len() >= max_items {
                    break;
                }
            }
        }

        MemoryContextPack { items }
    }
}

/// Persists a completed run's graph facts (`Task`, `AgentModel`, `FailureTag`, `ErrorSig`) into SQLite.
pub fn record_run_to_memory(
    db: &Database,
    task: &Task,
    run: &RunRecord,
    failure_tag: Option<FailureTag>,
    error_sig: &str,
) -> Result<(), MemoryError> {
    let pid = &task.project_id;
    let task_node = db.upsert_memory_node(pid, MemoryNodeKind::Task, &task.id, &task.title, 0.5)?;
    let agent_key = if run.model.is_empty() {
        run.agent.clone()
    } else {
        format!("{}:{}", run.agent, run.model)
    };
    let agent_node = db.upsert_memory_node(
        pid,
        MemoryNodeKind::AgentModel,
        &agent_key,
        &format!("{agent_key} ({})", run.role),
        0.5,
    )?;

    if run.status == RunStatus::Passed {
        db.insert_memory_edge(
            &agent_node.id,
            &task_node.id,
            MemoryRelation::ExcelsAt,
            1.0,
            &run.id,
        )?;
        // Share completed task findings into Project Graph Memory so other agents
        // (`claude`, `agy`, `codex`) in the same project receive them via 2-hop retrieval.
        let finding = summarize_output_for_memory(&task.title, &run.log_excerpt);
        if !finding.is_empty() {
            let finding_node = db.upsert_memory_node(
                pid,
                MemoryNodeKind::Lesson,
                &format!("finding:{}", task.id),
                &finding,
                1.8,
            )?;
            let proj_node = db.upsert_memory_node(pid, MemoryNodeKind::Project, pid, pid, 0.5)?;
            db.insert_memory_edge(
                &task_node.id,
                &finding_node.id,
                MemoryRelation::LearnedFrom,
                1.5,
                &run.id,
            )?;
            db.insert_memory_edge(
                &finding_node.id,
                &proj_node.id,
                MemoryRelation::AppliesTo,
                1.5,
                &run.id,
            )?;
        }
    } else if let Some(tag) = failure_tag {
        let tag_node = db.upsert_memory_node(
            pid,
            MemoryNodeKind::FailureTag,
            tag.as_str(),
            &format!("Recurring failure: {}", tag.as_str()),
            1.0,
        )?;
        db.insert_memory_edge(
            &task_node.id,
            &tag_node.id,
            MemoryRelation::FailedWith,
            1.0,
            &run.id,
        )?;
        if !error_sig.trim().is_empty() {
            let sig_node = db.upsert_memory_node(
                pid,
                MemoryNodeKind::ErrorSig,
                error_sig,
                &format!("Error signature: {error_sig}"),
                0.8,
            )?;
            db.insert_memory_edge(
                &tag_node.id,
                &sig_node.id,
                MemoryRelation::CausedBy,
                1.0,
                &run.id,
            )?;
        }
    }
    Ok(())
}

fn summarize_output_for_memory(task_title: &str, output: &str) -> String {
    let condensed: String = output
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("```"))
        .take(6)
        .collect::<Vec<_>>()
        .join(" | ");
    if condensed.is_empty() {
        return String::new();
    }
    let snippet: String = condensed.chars().take(420).collect();
    format!("[{task_title}] {snippet}")
}

/// Persists a promoted or rolled-back RSI proposal as a `Lesson`/`Proposal` node linked to its `FailureTag`.
pub fn record_proposal_to_memory(
    db: &Database,
    project_id: &str,
    proposal: &RsiProposal,
    promoted: bool,
) -> Result<(), MemoryError> {
    let prop_node = db.upsert_memory_node(
        project_id,
        MemoryNodeKind::Proposal,
        &proposal.id,
        &format!("{} ({})", proposal.title, proposal.target_path),
        if promoted { 1.5 } else { 0.5 },
    )?;
    let tag_node = db.upsert_memory_node(
        project_id,
        MemoryNodeKind::FailureTag,
        proposal.failure_tag.as_str(),
        &format!("Recurring failure: {}", proposal.failure_tag.as_str()),
        0.5,
    )?;
    let relation = if promoted {
        MemoryRelation::FixedBy
    } else {
        MemoryRelation::RegressedOn
    };
    db.insert_memory_edge(&tag_node.id, &prop_node.id, relation, 1.5, &proposal.id)?;

    if promoted {
        let lesson_node = db.upsert_memory_node(
            project_id,
            MemoryNodeKind::Lesson,
            &format!("lesson:{}", proposal.id),
            &format!("{}: {}", proposal.title, proposal.rationale),
            2.0,
        )?;
        db.insert_memory_edge(
            &lesson_node.id,
            &tag_node.id,
            MemoryRelation::LearnedFrom,
            1.5,
            &proposal.id,
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_core::{DEFAULT_PROJECT_ID, EvalStatus, ProposalCategory, ProposalStatus, new_id};
    use chrono::Utc;

    #[test]
    fn petgraph_memory_records_facts_ranks_hubs_and_retrieves_2_hop_context() {
        let db = Database::open_in_memory().expect("db");
        let task = Task::new(
            "Fix SQLite migration",
            "Add column safely",
            "claude",
            "implementer",
        );
        let now = Utc::now();
        let run = RunRecord {
            id: new_id("run"),
            task_id: task.id.clone(),
            agent: "claude".to_string(),
            model: "sonnet".to_string(),
            role: "implementer".to_string(),
            attempt: 1,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: Some(1),
            duration_ms: 500,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: Some("v1".to_string()),
            log_excerpt: "missing schema".to_string(),
            started_at: now,
            finished_at: Some(now),
        };
        record_run_to_memory(&db, &task, &run, Some(FailureTag::MissingContext), "E0425")
            .expect("record run");

        let prop = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::SkillUpdate,
            title: "Check schema before migration".to_string(),
            rationale: "Avoid missing_context on SQLite alters".to_string(),
            target_path: ".aiboard/harness/skills/context-checklist.md".to_string(),
            failure_tag: FailureTag::MissingContext,
            recurrence_count: 2,
            evidence_event_ids: vec![1, 2],
            proposed_content: "- Check schema".to_string(),
            unified_diff: "+- Check schema".to_string(),
            status: ProposalStatus::Promoted,
            eval_status: EvalStatus::Passed,
            decision_note: "LGTM".to_string(),
            created_at: now,
            decided_at: Some(now),
        };
        record_proposal_to_memory(&db, DEFAULT_PROJECT_ID, &prop, true).expect("record proposal");

        let graph = GraphMemory::load(&db, Some(DEFAULT_PROJECT_ID)).expect("load graph");
        assert!(graph.node_count() >= 5);
        assert!(graph.edge_count() >= 4);

        let hubs = graph.top_hubs(3);
        assert!(!hubs.is_empty());
        assert_eq!(hubs[0].node.kind, MemoryNodeKind::FailureTag);

        // Query "migration" -> seed Task -> 1 hop FailureTag -> 2 hops Lesson!
        let ctx = graph.retrieve_context("migration", 2, 5);
        let prompt_prefix = ctx.format_prompt_prefix();
        assert!(prompt_prefix.contains("Check schema before migration"));
        assert!(prompt_prefix.contains("missing_context"));

        // Passed task shares findings into project Graph Memory for other agents
        let task2 = Task::new("Research Zontes 150X specs", "", "agy", "researcher");
        let run2 = RunRecord {
            id: new_id("run"),
            task_id: task2.id.clone(),
            agent: "agy".to_string(),
            model: "helium".to_string(),
            role: "researcher".to_string(),
            attempt: 1,
            status: RunStatus::Passed,
            first_pass: true,
            exit_code: Some(0),
            duration_ms: 400,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: Some("v1".to_string()),
            log_excerpt: "Zontes 150X uses 150cc liquid-cooled engine, 16 HP, ABS dual-channel."
                .to_string(),
            started_at: now,
            finished_at: Some(now),
        };
        record_run_to_memory(&db, &task2, &run2, None, "").expect("record shared finding");

        let shared_graph = GraphMemory::load(&db, Some(DEFAULT_PROJECT_ID)).expect("reload");
        let shared_ctx = shared_graph.retrieve_context("Zontes 150X report", 2, 5);
        assert!(
            shared_ctx
                .format_prompt_prefix()
                .contains("150cc liquid-cooled engine")
        );
    }
}
