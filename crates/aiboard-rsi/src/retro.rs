use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use aiboard_core::guardrails::{GuardrailPolicy, validate_emission};
use aiboard_core::{
    FailureTag, ProposalCategory, ProposalStatus, RsiProposal, RunEvent, Task, TaskKind,
    TaskStatus, new_id,
};
use aiboard_db::Database;
use chrono::Utc;
use similar::TextDiff;

use crate::RsiError;

struct TagTemplate {
    category: ProposalCategory,
    target_path: &'static str,
    title: &'static str,
    lesson_block: &'static str,
}

fn template_for_tag(tag: FailureTag) -> TagTemplate {
    match tag {
        FailureTag::MissingContext => TagTemplate {
            category: ProposalCategory::SkillUpdate,
            target_path: ".aiboard/harness/skills/context-checklist.md",
            title: "Require schema & symbol lookup before editing",
            lesson_block: "- Before editing code, inspect related schema definitions, imports, and call sites (`adlc-gate context --file <target> --depth 1`).",
        },
        FailureTag::BadPrompt => TagTemplate {
            category: ProposalCategory::PromptTuning,
            target_path: ".aiboard/harness/prompts/implementer.md",
            title: "Clarify acceptance criteria & output format in implementer prompt",
            lesson_block: "- Always restate the active slice acceptance criteria and exact verify command before writing code.",
        },
        FailureTag::WrongAgentChoice => TagTemplate {
            category: ProposalCategory::RoutingPolicy,
            target_path: ".aiboard/harness/routing.toml",
            title: "Update agent routing fallback when CLI binary is unavailable",
            lesson_block: "# RSI routing rule: verify agent binary availability and fall back to claude/agy when codex is unavailable.\nfallback_agent = \"claude\"",
        },
        FailureTag::WrongAssumption => TagTemplate {
            category: ProposalCategory::SkillUpdate,
            target_path: ".aiboard/harness/skills/verification-checklist.md",
            title: "Verify assumptions with a failing test before patching",
            lesson_block: "- Write a minimal reproducing test or command check before changing production code to confirm assumptions.",
        },
        FailureTag::StaleDoc => TagTemplate {
            category: ProposalCategory::WikiDraft,
            target_path: ".aiboard/harness/wiki-drafts/stale-doc-lesson.md",
            title: "Draft wiki & AGENTS.md update for stale documentation",
            lesson_block: "- Audit referenced API/CLI flags against installed versions and update project docs / `~/wiki`.",
        },
        FailureTag::AgentLoop => TagTemplate {
            category: ProposalCategory::PromptTuning,
            target_path: ".aiboard/harness/prompts/loop-breaker.md",
            title: "Enforce stop-and-replan rule on repeated timeouts",
            lesson_block: "- If the same command times out or fails twice consecutively, stop patching and escalate to spec/plan review.",
        },
        FailureTag::TestFlaky => TagTemplate {
            category: ProposalCategory::SkillUpdate,
            target_path: ".aiboard/harness/skills/flaky-test-playbook.md",
            title: "Isolate nondeterministic timing in tests",
            lesson_block: "- Replace wall-clock sleeps with deterministic synchronization or generous timeout margins in integration tests.",
        },
    }
}

pub fn build_unified_diff(target_path: &str, old_content: &str, new_content: &str) -> String {
    TextDiff::from_lines(old_content, new_content)
        .unified_diff()
        .context_radius(3)
        .header(&format!("a/{target_path}"), &format!("b/{target_path}"))
        .to_string()
}

/// Scans `run_events` in SQLite, detects recurring failure patterns (`>= policy.min_recurrence`),
/// enforces guardrails (immutable targets, cooldown, scope cap), and queues `[RSI]` proposals
/// along with `[RSI]` cards on the board. Never mutates target files directly.
pub fn run_retrospective(
    project_root: &Path,
    db: &Database,
    policy: GuardrailPolicy,
) -> Result<Vec<RsiProposal>, RsiError> {
    run_retrospective_for_project(project_root, db, aiboard_core::DEFAULT_PROJECT_ID, policy)
}

/// Project-scoped retrospective: queues `[RSI]` proposals and attaches `[RSI]` cards to `project_id`.
pub fn run_retrospective_for_project(
    project_root: &Path,
    db: &Database,
    project_id: &str,
    policy: GuardrailPolicy,
) -> Result<Vec<RsiProposal>, RsiError> {
    let events = db.list_run_events(500)?;
    let mut grouped: BTreeMap<String, (FailureTag, Vec<RunEvent>)> = BTreeMap::new();
    for event in events {
        if let Some(tag) = event.failure_tag {
            grouped
                .entry(tag.as_str().to_string())
                .or_insert_with(|| (tag, Vec::new()))
                .1
                .push(event);
        }
    }

    let now = Utc::now();
    let mut created = Vec::new();

    for (_key, (tag, tag_events)) in grouped {
        let tpl = template_for_tag(tag);
        let last_at = db.last_proposal_timestamp(tag, tpl.target_path)?;
        if validate_emission(
            policy,
            tag,
            tpl.target_path,
            tag_events.len(),
            last_at,
            now,
            created.len(),
        )
        .is_err()
        {
            continue;
        }

        let full_target = project_root.join(tpl.target_path);
        let existing = fs::read_to_string(&full_target).unwrap_or_default();

        let evidence_ids: Vec<i64> = tag_events.iter().map(|e| e.id).collect();
        let evidence_line = format!(
            "<!-- RSI evidence: tag={} occurrences={} events={:?} -->",
            tag.as_str(),
            tag_events.len(),
            evidence_ids
        );

        let proposed_content = if existing.contains(tpl.lesson_block) {
            format!("{existing}\n{evidence_line}\n")
        } else if existing.is_empty() {
            format!(
                "# {}\n\n{}\n{}\n",
                tpl.title, tpl.lesson_block, evidence_line
            )
        } else {
            format!(
                "{}\n\n{}\n{}\n",
                existing.trim_end(),
                tpl.lesson_block,
                evidence_line
            )
        };

        let unified_diff = build_unified_diff(tpl.target_path, &existing, &proposed_content);
        let rationale = format!(
            "Detected {} occurrences of `{}` across recent runs (events: {:?}).",
            tag_events.len(),
            tag.as_str(),
            evidence_ids
        );

        let proposal = RsiProposal {
            id: new_id("rsi"),
            category: tpl.category,
            title: tpl.title.to_string(),
            rationale,
            target_path: tpl.target_path.to_string(),
            failure_tag: tag,
            recurrence_count: tag_events.len(),
            evidence_event_ids: evidence_ids,
            proposed_content,
            unified_diff,
            status: ProposalStatus::Pending,
            eval_status: aiboard_core::EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: now,
            decided_at: None,
        };
        db.insert_proposal(&proposal)?;

        let rsi_card = Task {
            id: new_id("task"),
            project_id: project_id.to_string(),
            title: format!("[RSI] {}", proposal.title),
            description: proposal.rationale.clone(),
            kind: TaskKind::Rsi,
            status: TaskStatus::Review,
            assigned_agent: "human".to_string(),
            model: String::new(),
            skill: String::new(),
            attachments: Vec::new(),
            role: "reviewer".to_string(),
            proposal_id: Some(proposal.id.clone()),
            parent_task_id: None,
            subtask_order: 0,
            created_at: now,
            updated_at: now,
        };
        db.insert_task(&rsi_card)?;

        created.push(proposal);
    }

    Ok(created)
}
