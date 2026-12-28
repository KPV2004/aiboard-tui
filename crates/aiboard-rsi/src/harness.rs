use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use aiboard_core::guardrails::validate_promotion;
use aiboard_core::{HarnessVersion, ProposalStatus, TaskStatus};
use aiboard_db::Database;
use chrono::Utc;

use crate::RsiError;

pub const HARNESS_REL_DIR: &str = ".aiboard/harness";
const HARNESS_REL_PREFIX: &str = ".aiboard/harness/";

pub fn harness_dir(project_root: &Path) -> PathBuf {
    project_root.join(HARNESS_REL_DIR)
}

fn is_harness_target(target_path: &str) -> bool {
    target_path
        .trim()
        .trim_start_matches("./")
        .starts_with(HARNESS_REL_PREFIX)
}

fn run_git(dir: &Path, args: &[&str]) -> Result<String, RsiError> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "aiboard-rsi")
        .env("GIT_AUTHOR_EMAIL", "rsi@aiboard.local")
        .env("GIT_COMMITTER_NAME", "aiboard-rsi")
        .env("GIT_COMMITTER_EMAIL", "rsi@aiboard.local")
        .output()?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(RsiError::Git(format!(
            "git {} failed: {}",
            args.join(" "),
            stderr.trim()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Initializes `.aiboard/harness/` with a dedicated git repository and seeds baseline files (`v1`).
pub fn init_harness(project_root: &Path, db: &mut Database) -> Result<HarnessVersion, RsiError> {
    if let Some(active) = db.active_harness_version()? {
        return Ok(active);
    }

    let dir = harness_dir(project_root);
    fs::create_dir_all(dir.join("prompts"))?;
    fs::create_dir_all(dir.join("skills"))?;
    fs::create_dir_all(dir.join("wiki-drafts"))?;

    let default_prompt = dir.join("prompts/implementer.md");
    if !default_prompt.exists() {
        fs::write(
            &default_prompt,
            "# Implementer Prompt\n\nFollow SPEC.md and CONSTRAINTS.md strictly.\n",
        )?;
    }

    let default_checklist = dir.join("skills/context-checklist.md");
    if !default_checklist.exists() {
        fs::write(
            &default_checklist,
            "# Context Checklist\n\n- Read SPEC.md before making edits.\n",
        )?;
    }

    let default_routing = dir.join("routing.toml");
    if !default_routing.exists() {
        fs::write(
            &default_routing,
            "# Default Agent Routing Policy\nui = \"agy\"\nrefactor = \"codex\"\nreview = \"claude\"\n",
        )?;
    }

    let default_models = dir.join("models.toml");
    if !default_models.exists() {
        fs::write(
            &default_models,
            "# Configurable model presets per agent (editable)\nclaude = sonnet, opus, haiku\ncodex = gpt-5-codex, o3, gpt-4.1\nagy = gemini-2.5-pro, gemini-2.5-flash\n",
        )?;
    }

    if !dir.join(".git").exists() {
        run_git(&dir, &["init", "-b", "main"])?;
    }
    run_git(&dir, &["add", "."])?;
    if !run_git(&dir, &["status", "--porcelain"])?.is_empty() {
        run_git(&dir, &["commit", "-m", "chore(harness): baseline v1"])?;
    }
    let commit_hash = run_git(&dir, &["rev-parse", "HEAD"])?;
    run_git(&dir, &["tag", "-f", "v1"])?;

    let version =
        db.record_harness_version("v1", &commit_hash, None, "Initial harness baseline")?;
    Ok(version)
}

/// Records mandatory human approval, enforces RSI guardrails, writes the proposed file,
/// versions `.aiboard/harness/` in git, and marks the proposal `promoted`.
pub fn approve_and_promote(
    project_root: &Path,
    db: &mut Database,
    proposal_id: &str,
    decision_note: &str,
) -> Result<Option<HarnessVersion>, RsiError> {
    crate::loop_engine::ensure_not_worker_subprocess()?;
    let mut proposal = db
        .get_proposal(proposal_id)?
        .ok_or_else(|| RsiError::ProposalNotFound(proposal_id.to_string()))?;

    if proposal.status != ProposalStatus::Pending {
        return Err(RsiError::ProposalNotPending(proposal_id.to_string()));
    }

    let now = Utc::now();
    proposal.status = ProposalStatus::Approved;
    proposal.decision_note = decision_note.to_string();
    proposal.decided_at = Some(now);

    // Enforce Guardrails #1 (immutable eval/gate + allowlist) and #2 (human approval).
    validate_promotion(&proposal)?;

    let targets_harness = is_harness_target(&proposal.target_path);
    // Ensure baseline v1 is committed BEFORE writing promoted content into `.aiboard/harness/`.
    if targets_harness {
        let _ = init_harness(project_root, db)?;
    }

    db.update_proposal_decision(proposal_id, ProposalStatus::Approved, decision_note, now)?;

    let normalized_target = proposal.target_path.trim().trim_start_matches("./");
    let canon_root = project_root
        .canonicalize()
        .unwrap_or_else(|_| project_root.to_path_buf());
    // Validate every existing ancestor and leaf component BEFORE creating directories or writing
    let mut cursor = project_root.to_path_buf();
    for comp in Path::new(normalized_target).components() {
        cursor.push(comp);
        if let Ok(meta) = fs::symlink_metadata(&cursor)
            && meta.file_type().is_symlink()
        {
            return Err(RsiError::Guardrail(
                aiboard_core::guardrails::GuardrailError::UnsafeTargetPath(
                    proposal.target_path.clone(),
                ),
            ));
        }
    }
    let target_full = project_root.join(normalized_target);
    if let Some(parent) = target_full.parent() {
        fs::create_dir_all(parent)?;
        let canon_parent = parent.canonicalize()?;
        if !canon_parent.starts_with(&canon_root) {
            return Err(RsiError::Guardrail(
                aiboard_core::guardrails::GuardrailError::UnsafeTargetPath(
                    proposal.target_path.clone(),
                ),
            ));
        }
    }
    fs::write(&target_full, &proposal.proposed_content)?;

    let harness_version = if targets_harness {
        let dir = harness_dir(project_root);
        run_git(&dir, &["add", "."])?;
        if !run_git(&dir, &["status", "--porcelain"])?.is_empty() {
            let msg = format!("rsi({}): {}", proposal.id, proposal.title);
            run_git(&dir, &["commit", "-m", &msg])?;
            let commit_hash = run_git(&dir, &["rev-parse", "HEAD"])?;
            let next_num = db.list_harness_versions()?.len() + 1;
            let version_tag = format!("v{next_num}");
            run_git(&dir, &["tag", "-f", &version_tag])?;
            Some(db.record_harness_version(
                &version_tag,
                &commit_hash,
                Some(&proposal.id),
                &proposal.title,
            )?)
        } else {
            db.active_harness_version()?
        }
    } else {
        None
    };

    db.update_proposal_decision(proposal_id, ProposalStatus::Promoted, decision_note, now)?;

    // Move linked [RSI] board card to Done if present.
    for task in db.list_tasks()? {
        if task.proposal_id.as_deref() == Some(proposal_id) {
            db.update_task_status(&task.id, TaskStatus::Done)?;
        }
    }

    Ok(harness_version)
}

/// Records human rejection of an RSI proposal without modifying any files.
pub fn reject_proposal(
    db: &Database,
    proposal_id: &str,
    decision_note: &str,
) -> Result<(), RsiError> {
    let proposal = db
        .get_proposal(proposal_id)?
        .ok_or_else(|| RsiError::ProposalNotFound(proposal_id.to_string()))?;
    if proposal.status != ProposalStatus::Pending {
        return Err(RsiError::ProposalNotPending(proposal_id.to_string()));
    }
    db.update_proposal_decision(
        proposal_id,
        ProposalStatus::Rejected,
        decision_note,
        Utc::now(),
    )?;
    Ok(())
}

/// One-key rollback (`u`): restores `.aiboard/harness/` to its actual git parent commit (`HEAD~1`)
/// and activates the matching `harness_versions` row in SQLite.
pub fn rollback_harness(
    project_root: &Path,
    db: &mut Database,
) -> Result<HarnessVersion, RsiError> {
    let versions = db.list_harness_versions()?;
    let current = versions
        .iter()
        .find(|v| v.active)
        .ok_or(RsiError::NoRollbackTarget)?
        .clone();

    let dir = harness_dir(project_root);
    let parent_commit =
        run_git(&dir, &["rev-parse", "HEAD~1"]).map_err(|_| RsiError::NoRollbackTarget)?;

    let previous = versions
        .iter()
        .find(|v| v.commit_hash == parent_commit)
        .ok_or(RsiError::NoRollbackTarget)?
        .clone();

    run_git(&dir, &["reset", "--hard", &previous.commit_hash])?;
    db.set_active_harness_version(previous.id)?;

    if let Some(prop_id) = &current.proposal_id {
        db.update_proposal_decision(
            prop_id,
            ProposalStatus::RolledBack,
            &format!("Rolled back harness to {}", previous.version_tag),
            Utc::now(),
        )?;
    }

    Ok(previous)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::retro::run_retrospective;
    use aiboard_core::guardrails::GuardrailPolicy;
    use aiboard_core::{
        FailureTag, ProposalCategory, RsiProposal, RunEvent, RunEventType, RunRecord, RunStatus,
        Task, new_id,
    };
    use tempfile::TempDir;

    fn seed_failures(db: &Database, tag: FailureTag, count: usize) {
        let task = Task::new("Fix migration", "Update schema", "claude", "implementer");
        db.insert_task(&task).expect("insert task");
        let now = Utc::now();
        let run = RunRecord {
            id: new_id("run"),
            task_id: task.id.clone(),
            agent: "claude".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            attempt: 1,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: Some(1),
            duration_ms: 400,
            tokens_in: 100,
            tokens_out: 50,
            cost_usd: 0.01,
            harness_version: Some("v1".to_string()),
            log_excerpt: "missing context".to_string(),
            started_at: now,
            finished_at: Some(now),
        };
        db.insert_run(&run).expect("insert run");

        for i in 0..count {
            let ev = RunEvent {
                id: 0,
                run_id: run.id.clone(),
                task_id: task.id.clone(),
                event_type: RunEventType::GateFail,
                failure_tag: Some(tag),
                summary: format!("failure #{i}"),
                error_sig: "E01".to_string(),
                created_at: now,
            };
            db.insert_run_event(&ev).expect("insert event");
        }
    }

    #[test]
    fn full_rsi_closed_loop_retro_approve_promote_and_rollback() {
        let tmp = TempDir::new().expect("tempdir");
        let mut db = Database::open_in_memory().expect("db");

        let v1 = init_harness(tmp.path(), &mut db).expect("init harness");
        assert_eq!(v1.version_tag, "v1");

        let target = tmp
            .path()
            .join(".aiboard/harness/skills/context-checklist.md");
        let baseline_content = fs::read_to_string(&target).expect("baseline");

        // 1 failure should NOT emit a proposal (< 2 threshold)
        seed_failures(&db, FailureTag::MissingContext, 1);
        let first_retro =
            run_retrospective(tmp.path(), &db, GuardrailPolicy::default()).expect("retro 1");
        assert!(first_retro.is_empty());

        // Add another failure -> now 2 occurrences -> emits proposal
        seed_failures(&db, FailureTag::MissingContext, 1);
        let second_retro =
            run_retrospective(tmp.path(), &db, GuardrailPolicy::default()).expect("retro 2");
        assert_eq!(second_retro.len(), 1);
        let prop = &second_retro[0];
        assert!(
            prop.unified_diff
                .contains("+++ b/.aiboard/harness/skills/context-checklist.md")
        );

        // Immediate third retro is blocked by 24h cooldown
        let third_retro =
            run_retrospective(tmp.path(), &db, GuardrailPolicy::default()).expect("retro 3");
        assert!(third_retro.is_empty());

        // Approve & promote -> creates v2 and writes file
        let v2 = approve_and_promote(tmp.path(), &mut db, &prop.id, "Approved by human")
            .expect("promote")
            .expect("harness version");
        assert_eq!(v2.version_tag, "v2");
        let updated_content = fs::read_to_string(&target).expect("updated");
        assert_ne!(updated_content, baseline_content);
        assert!(updated_content.contains("adlc-gate context"));

        // One-key rollback -> restores baseline content and activates v1
        let restored = rollback_harness(tmp.path(), &mut db).expect("rollback");
        assert_eq!(restored.version_tag, "v1");
        let after_rollback = fs::read_to_string(&target).expect("after rollback");
        assert_eq!(after_rollback, baseline_content);

        let prop_after = db.get_proposal(&prop.id).expect("get").expect("exists");
        assert_eq!(prop_after.status, ProposalStatus::RolledBack);
    }

    #[test]
    fn approve_rejects_immutable_target_even_if_inserted() {
        let tmp = TempDir::new().expect("tempdir");
        let mut db = Database::open_in_memory().expect("db");
        let bad = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::GateRule,
            title: "Weaken constraints".to_string(),
            rationale: "bad".to_string(),
            target_path: "CONSTRAINTS.md".to_string(),
            failure_tag: FailureTag::BadPrompt,
            recurrence_count: 3,
            evidence_event_ids: vec![1, 2, 3],
            proposed_content: "no rules".to_string(),
            unified_diff: "+no rules".to_string(),
            status: ProposalStatus::Pending,
            eval_status: aiboard_core::EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: Utc::now(),
            decided_at: None,
        };
        db.insert_proposal(&bad).expect("insert");
        let err = approve_and_promote(tmp.path(), &mut db, &bad.id, "try")
            .expect_err("must reject CONSTRAINTS.md");
        assert!(matches!(err, RsiError::Guardrail(_)));
    }

    #[test]
    fn multi_step_rollback_restores_git_parent_not_previously_rolled_back_version() {
        let tmp = TempDir::new().expect("tempdir");
        let mut db = Database::open_in_memory().expect("db");

        // Promote v2 directly (even before explicit init_harness -> init runs first!)
        let p2 = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::PromptTuning,
            title: "Prompt v2".to_string(),
            rationale: "test".to_string(),
            target_path: ".aiboard/harness/prompts/implementer.md".to_string(),
            failure_tag: FailureTag::BadPrompt,
            recurrence_count: 2,
            evidence_event_ids: vec![1, 2],
            proposed_content: "Prompt version 2\n".to_string(),
            unified_diff: "+Prompt version 2".to_string(),
            status: ProposalStatus::Pending,
            eval_status: aiboard_core::EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: Utc::now(),
            decided_at: None,
        };
        db.insert_proposal(&p2).expect("insert p2");
        let v2 = approve_and_promote(tmp.path(), &mut db, &p2.id, "ok")
            .expect("promote v2")
            .expect("v2");
        assert_eq!(v2.version_tag, "v2");

        // Re-promoting already-promoted proposal must fail
        assert!(matches!(
            approve_and_promote(tmp.path(), &mut db, &p2.id, "again"),
            Err(RsiError::ProposalNotPending(_))
        ));

        // Rollback v2 -> v1
        let back_to_v1 = rollback_harness(tmp.path(), &mut db).expect("rollback to v1");
        assert_eq!(back_to_v1.version_tag, "v1");

        // Rolling back at v1 fails with NoRollbackTarget
        assert!(matches!(
            rollback_harness(tmp.path(), &mut db),
            Err(RsiError::NoRollbackTarget)
        ));

        // Promote v3 from v1, then rollback -> must restore v1 (NOT rolled-back v2!)
        let p3 = RsiProposal {
            id: new_id("rsi"),
            proposed_content: "Prompt version 3\n".to_string(),
            ..p2
        };
        db.insert_proposal(&p3).expect("insert p3");
        let v3 = approve_and_promote(tmp.path(), &mut db, &p3.id, "ok v3")
            .expect("promote v3")
            .expect("v3");
        assert_eq!(v3.version_tag, "v3");

        let restored = rollback_harness(tmp.path(), &mut db).expect("rollback v3 -> v1");
        assert_eq!(restored.version_tag, "v1");
        let disk = fs::read_to_string(tmp.path().join(".aiboard/harness/prompts/implementer.md"))
            .expect("disk");
        assert!(disk.contains("Follow SPEC.md"));

        // Rejecting a pending proposal works and prevents subsequent promotion
        let p4 = RsiProposal {
            id: new_id("rsi"),
            proposed_content: "Prompt version 4\n".to_string(),
            ..p3
        };
        db.insert_proposal(&p4).expect("insert p4");
        reject_proposal(&db, &p4.id, "not needed").expect("reject");
        assert!(matches!(
            approve_and_promote(tmp.path(), &mut db, &p4.id, "try"),
            Err(RsiError::ProposalNotPending(_))
        ));
    }
}
