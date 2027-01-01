mod app;
mod chat;
mod chat_suggest;
mod clipboard;
mod code_editor;
mod diff_view;
mod file_tree;
mod goal_preflight;
mod goal_ui;
mod jobs;
mod key_registry;
mod markdown;
mod plan_editor;
mod plan_mode;
mod plan_ui;
mod routing;
mod subtask_pipeline;
mod task_queue;
mod task_review;
mod theme;
mod ui;

use std::env;
use std::io;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use aiboard_core::guardrails::GuardrailPolicy;
use aiboard_core::{DEFAULT_PROJECT_ID, FailureTag, Goal, GoalStatus, GoldenTask};
use aiboard_db::{Database, GoalTransitionRequest};
use aiboard_memory::GraphMemory;
use aiboard_rsi::eval::run_shadow_eval;
use aiboard_rsi::harness::{init_harness, rollback_harness};
use aiboard_rsi::loop_engine::{
    GoalControlFlags, GoalLoopEngine, approve_and_merge_goal, complete_pending_merge_goal,
    ensure_not_worker_subprocess, transition_goal_human,
};
use aiboard_rsi::retro::run_retrospective;
use aiboard_runner::SubprocessRunner;
use aiboard_runner::traces::import_adlc_traces;
use anyhow::Result;
use clap::{Parser, Subcommand};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{App, InputMode};

#[derive(Debug, Parser)]
#[command(
    name = "aiboard",
    version,
    about = "AI Board TUI + Recursive Self-Improvement (RSI)"
)]
struct Cli {
    /// Path to project root (defaults to current working directory).
    #[arg(long)]
    root: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Capture only account quota fields from Claude Code's status-line JSON.
    CaptureClaudeLimits,
    /// Import failure records from `.adlc/traces.jsonl` into `.aiboard/aiboard.db`.
    IngestTrace {
        #[arg(long, default_value = ".adlc/traces.jsonl")]
        path: PathBuf,
    },
    /// Run the Retrospective pattern detector and print queued [RSI] proposals.
    Retro,
    /// Roll back `.aiboard/harness/` to the previous versioned commit.
    Rollback,
    /// Manage Golden Replay Benchmark tasks.
    Golden {
        #[command(subcommand)]
        action: GoldenAction,
    },
    /// Run Shadow A/B Replay Eval in isolated worktrees for a proposal.
    Eval {
        /// Proposal ID to evaluate.
        proposal_id: String,
    },
    /// Manage task agent & model assignment.
    Task {
        #[command(subcommand)]
        action: TaskAction,
    },
    /// Query or inspect the embedded petgraph RSI Graph Memory.
    Memory {
        #[command(subcommand)]
        action: MemoryAction,
    },
    /// Run and manage Goal-Driven RSI Mode (inner loop).
    Goal {
        #[command(subcommand)]
        action: GoalAction,
    },
}

#[derive(Debug, Subcommand)]
enum GoalAction {
    /// Create a new Goal-Driven RSI objective.
    Create {
        #[arg(long)]
        title: String,
        #[arg(long, default_value = "")]
        objective: String,
        #[arg(long)]
        verify_cmd: String,
        #[arg(long)]
        heldout_cmd: Option<String>,
        #[arg(long, default_value = "agy")]
        agent: String,
        #[arg(long, default_value = "")]
        model: String,
        #[arg(long, default_value_t = 8)]
        max_iterations: u32,
    },
    /// Run the single-verification RSI loop for a goal ID.
    Run { goal_id: String },
    /// Show status and verification history for a goal (or list all goals).
    Status { goal_id: Option<String> },
    /// Show a read-only ADLC evidence report for a goal.
    Report {
        goal_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Preview Goal criteria as tasks, or create Backlog cards for a pinned revision.
    Plan {
        goal_id: String,
        #[arg(long, requires = "revision")]
        apply: bool,
        #[arg(long, requires = "apply")]
        revision: Option<i64>,
    },
    /// Pause an active/pending goal.
    Pause { goal_id: String },
    /// Resume a paused goal (bumps resume_epoch).
    Resume { goal_id: String },
    /// Answer a clarification prompt (`AwaitingClarification`) and resume.
    Answer {
        goal_id: String,
        #[arg(long)]
        text: String,
    },
    /// Approve a goal in `AwaitingFinalSignOff` (requires matching state_version & tree_hash).
    Approve {
        goal_id: String,
        #[arg(long)]
        version: i64,
        #[arg(long)]
        tree_hash: String,
        #[arg(long, default_value = "Approved via CLI")]
        note: String,
    },
    /// Request changes on a goal in `AwaitingFinalSignOff` and return to Active.
    RequestChanges {
        goal_id: String,
        #[arg(long)]
        note: String,
    },
    /// Reject and fail a goal.
    Reject {
        goal_id: String,
        #[arg(long, default_value = "Rejected via CLI")]
        note: String,
    },
    /// Cancel a goal.
    Cancel { goal_id: String },
}

#[derive(Debug, Subcommand)]
enum MemoryAction {
    /// Retrieve a 2-hop Graph Memory context pack for a topic.
    Query {
        topic: String,
        #[arg(long, default_value_t = 2)]
        hops: usize,
        #[arg(long, default_value_t = 6)]
        limit: usize,
    },
    /// Print top knowledge hubs ranked by weighted degree.
    Hubs {
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
}

#[derive(Debug, Subcommand)]
enum TaskAction {
    /// List top-level tasks and their ordered sub-tasks.
    List,
    /// Create a new ordered sub-task under an existing parent task.
    AddSubtask {
        parent_id: String,
        title: String,
        #[arg(long, default_value = "")]
        desc: String,
        #[arg(long)]
        agent: Option<String>,
        #[arg(long)]
        model: Option<String>,
    },
    /// Attach an existing top-level task as an ordered sub-task under a parent task.
    AttachSubtask {
        parent_id: String,
        task_id: String,
        #[arg(long)]
        order: Option<i64>,
    },
    /// Set the agent and model for a task.
    SetModel {
        task_id: String,
        #[arg(long)]
        agent: String,
        #[arg(long, default_value = "")]
        model: String,
    },
}

#[derive(Debug, Subcommand)]
enum GoldenAction {
    /// Register a new immutable golden benchmark task.
    Add {
        #[arg(long)]
        title: String,
        #[arg(long)]
        cmd: String,
        #[arg(long)]
        tag: Option<String>,
    },
    /// List registered golden benchmark tasks.
    List,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    if matches!(cli.command, Some(Commands::CaptureClaudeLimits)) {
        return app::provider_limits::capture_claude_limits();
    }
    let project_root = match cli.root {
        Some(path) => path,
        None => env::current_dir()?,
    };
    let db_path = project_root.join(".aiboard/aiboard.db");
    let mut db = if matches!(
        &cli.command,
        Some(Commands::Goal {
            action: GoalAction::Report { .. } | GoalAction::Plan { apply: false, .. },
        })
    ) {
        Database::open_read_only(&db_path)?
    } else {
        Database::open(&db_path)?
    };

    match cli.command {
        Some(Commands::CaptureClaudeLimits) => app::provider_limits::capture_claude_limits(),
        Some(Commands::IngestTrace { path }) => {
            let full = if path.is_absolute() {
                path
            } else {
                project_root.join(path)
            };
            let count = import_adlc_traces(&full, &db)?;
            println!("Imported {count} trace event(s) from {}", full.display());
            Ok(())
        }
        Some(Commands::Retro) => {
            let _ = init_harness(&project_root, &mut db)?;
            let created = run_retrospective(&project_root, &db, GuardrailPolicy::default())?;
            println!("Created {} [RSI] proposal(s).", created.len());
            for prop in created {
                println!(
                    "- [{}] {} -> {} ({}x {})",
                    prop.id,
                    prop.title,
                    prop.target_path,
                    prop.recurrence_count,
                    prop.failure_tag.as_str()
                );
            }
            Ok(())
        }
        Some(Commands::Rollback) => {
            let restored = rollback_harness(&project_root, &mut db)?;
            println!(
                "Rolled back harness to {} ({})",
                restored.version_tag, restored.commit_hash
            );
            Ok(())
        }
        Some(Commands::Golden { action }) => match action {
            GoldenAction::Add { title, cmd, tag } => {
                let parsed_tag = match tag {
                    Some(raw) => Some(FailureTag::from_str(&raw)?),
                    None => None,
                };
                let golden = GoldenTask::new(title, cmd, parsed_tag);
                db.insert_golden_task(&golden)?;
                println!("Added golden task [{}] {}", golden.id, golden.title);
                Ok(())
            }
            GoldenAction::List => {
                let tasks = db.list_golden_tasks()?;
                println!("Golden tasks ({}):", tasks.len());
                for task in tasks {
                    let tag = task
                        .failure_tag
                        .map(|t| t.as_str().to_string())
                        .unwrap_or_else(|| "all".to_string());
                    println!(
                        "- [{}] ({tag}) {} -> `{}`",
                        task.id, task.title, task.verify_cmd
                    );
                }
                Ok(())
            }
        },
        Some(Commands::Eval { proposal_id }) => {
            let eval = run_shadow_eval(&project_root, &mut db, &proposal_id)?;
            println!(
                "Shadow A/B Eval [{}] verdict={}: golden={} | pass A={:.0}% -> B={:.0}% | retries A={:.2} -> B={:.2}",
                eval.id,
                eval.verdict.as_str(),
                eval.golden_count,
                eval.pass_rate_a * 100.0,
                eval.pass_rate_b * 100.0,
                eval.avg_retries_a,
                eval.avg_retries_b
            );
            Ok(())
        }
        Some(Commands::Task { action }) => match action {
            TaskAction::List => {
                let tasks = db.list_tasks()?;
                for task in tasks.iter().filter(|t| t.parent_task_id.is_none()) {
                    let subs = db.list_subtasks(&task.id)?;
                    println!(
                        "- [{}] {} ({}, {}) — {} sub-task(s)",
                        task.status.as_str(),
                        task.id,
                        task.title,
                        task.assigned_agent,
                        subs.len()
                    );
                    for (idx, sub) in subs.iter().enumerate() {
                        println!(
                            "    {}. [{}] {} ({}, {})",
                            idx + 1,
                            sub.status.as_str(),
                            sub.id,
                            sub.title,
                            sub.assigned_agent
                        );
                    }
                }
                Ok(())
            }
            TaskAction::AddSubtask {
                parent_id,
                title,
                desc,
                agent,
                model,
            } => {
                let Some(parent) = db.get_task(&parent_id)? else {
                    anyhow::bail!("parent task not found: {parent_id}");
                };
                if parent.parent_task_id.is_some() {
                    anyhow::bail!("cannot nest sub-tasks deeper than 1 level");
                }
                let order = db.next_subtask_order(&parent.id)?;
                let mut sub = aiboard_core::Task::new_subtask(&parent, title, desc, order);
                if let Some(a) = agent {
                    sub.assigned_agent = a;
                }
                if let Some(m) = model {
                    sub.model = m;
                }
                db.insert_task(&sub)?;
                println!(
                    "Created sub-task #{} [{}] `{}` under [{}]",
                    order + 1,
                    sub.id,
                    sub.title,
                    parent.id
                );
                Ok(())
            }
            TaskAction::AttachSubtask {
                parent_id,
                task_id,
                order,
            } => {
                if !db.attach_subtask(&parent_id, &task_id, order)? {
                    anyhow::bail!(
                        "could not attach [{task_id}] under [{parent_id}] (check IDs, project match, and nesting)"
                    );
                }
                println!("Attached [{task_id}] as sub-task under [{parent_id}]");
                Ok(())
            }
            TaskAction::SetModel {
                task_id,
                agent,
                model,
            } => {
                if db.get_task(&task_id)?.is_none() {
                    anyhow::bail!("task not found: {task_id}");
                }
                db.update_task_agent_model(&task_id, &agent, &model)?;
                let label = if model.is_empty() {
                    "default"
                } else {
                    model.as_str()
                };
                println!("Updated task [{task_id}] -> {agent}:{label}");
                Ok(())
            }
        },
        Some(Commands::Memory { action }) => match action {
            MemoryAction::Query { topic, hops, limit } => {
                let graph = GraphMemory::load(&db, None)?;
                let pack = graph.retrieve_context(&topic, hops, limit);
                if pack.items.is_empty() {
                    println!("No graph memory matches for `{topic}`.");
                } else {
                    print!("{}", pack.format_prompt_prefix());
                }
                Ok(())
            }
            MemoryAction::Hubs { limit } => {
                let graph = GraphMemory::load(&db, None)?;
                println!(
                    "Graph Memory: {} node(s), {} edge(s)",
                    graph.node_count(),
                    graph.edge_count()
                );
                for hub in graph.top_hubs(limit) {
                    println!(
                        "- [{}] {} (deg={}, score={:.1})",
                        hub.node.kind.as_str(),
                        hub.node.label,
                        hub.degree,
                        hub.weighted_score
                    );
                }
                Ok(())
            }
        },
        Some(Commands::Goal { action }) => handle_goal_cli(&project_root, &db, action),
        None => run_tui(project_root, db),
    }
}

fn handle_goal_cli(
    project_root: &std::path::Path,
    db: &Database,
    action: GoalAction,
) -> Result<()> {
    // A CLI-only workspace may never have initialized the TUI's default project.
    if matches!(
        &action,
        GoalAction::Create { .. }
            | GoalAction::Run { .. }
            | GoalAction::Resume { .. }
            | GoalAction::Approve { .. }
    ) {
        ensure_not_worker_subprocess()?;
        let root = project_root.canonicalize()?;
        let name = root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Project");
        db.ensure_default_project(name, &root.to_string_lossy())?;
    }
    match action {
        GoalAction::Report { goal_id, json } => {
            let report = aiboard_rsi::adlc::goal_report(db, &goal_id)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report.json)?);
            } else {
                println!("{}", report.summary);
            }
            Ok(())
        }
        GoalAction::Plan {
            goal_id,
            apply,
            revision,
        } => {
            if apply {
                ensure_not_worker_subprocess()?;
            }
            let plan = db
                .goal_plan(&goal_id, revision)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            println!(
                "Goal {goal_id} revision {} · {} criteria",
                plan.revision,
                plan.cards.len()
            );
            for card in plan.cards {
                let state = match (card.created, card.task_id.as_deref()) {
                    (true, Some(id)) => format!("Created {id}"),
                    (false, Some(id)) => format!("Existing {id}"),
                    _ => "Draft".to_string(),
                };
                println!(
                    "  {state} · {} [{}] · {} · {}",
                    card.criterion.title.escape_debug(),
                    card.criterion.id,
                    card.criterion.verify_method.as_str(),
                    if card.criterion.required {
                        "required"
                    } else {
                        "optional"
                    }
                );
            }
            Ok(())
        }
        GoalAction::Status { goal_id } => {
            if let Some(id) = goal_id {
                let goal = db
                    .get_goal(&id)?
                    .ok_or_else(|| anyhow::anyhow!("goal not found: {id}"))?;
                println!(
                    "Goal {} [{}] v{} epoch={} iter={}/{}",
                    goal.id,
                    goal.status.as_str(),
                    goal.state_version,
                    goal.resume_epoch,
                    goal.current_iteration,
                    goal.budget.max_iterations
                );
                println!("  Title:      {}", goal.title);
                println!("  Verify cmd: {}", goal.verify_cmd);
                if let Some(hash) = &goal.verified_tree_hash {
                    println!("  Tree hash:  {hash}");
                }
                if let Some(q) = &goal.pending_question {
                    println!("  Question:   {q}");
                }
                if let Some(r) = &goal.stop_reason {
                    println!("  Stop:       {r}");
                }
                let vers = db.list_goal_verifications(&goal.id, goal.resume_epoch)?;
                for v in vers {
                    println!(
                        "  - iter {}: {} sig={} {}",
                        v.iteration_index,
                        if v.stale {
                            "STALE"
                        } else if v.manual_pending {
                            "MANUAL"
                        } else if v.verify_passed && v.heldout_passed != Some(false) {
                            "PASS"
                        } else if goal.verify_config().is_manual()
                            && v.iteration_index == 0
                            && v.heldout_passed != Some(false)
                        {
                            "BASELINE"
                        } else {
                            "FAIL"
                        },
                        v.error_sig,
                        v.summary
                    );
                }
            } else {
                let goals = db.list_goals_for_project(DEFAULT_PROJECT_ID)?;
                if goals.is_empty() {
                    println!("No goals registered.");
                } else {
                    for g in goals {
                        println!(
                            "- {} [{}] v{} iter={}/{} — {}",
                            g.id,
                            g.status.as_str(),
                            g.state_version,
                            g.current_iteration,
                            g.budget.max_iterations,
                            g.title
                        );
                    }
                }
            }
            Ok(())
        }
        GoalAction::Create {
            title,
            objective,
            verify_cmd,
            heldout_cmd,
            agent,
            model,
            max_iterations,
        } => {
            ensure_not_worker_subprocess()?;
            let mut goal = Goal::new(
                DEFAULT_PROJECT_ID,
                title,
                objective,
                verify_cmd,
                agent,
                model,
            );
            goal.heldout_verify_cmd = heldout_cmd;
            goal.budget.max_iterations = max_iterations;
            goal.budget
                .validate()
                .map_err(|e| anyhow::anyhow!("invalid budget: {e}"))?;
            db.insert_goal(&goal)?;
            println!("Created goal {} ({})", goal.id, goal.title);
            Ok(())
        }
        GoalAction::Run { goal_id } => {
            ensure_not_worker_subprocess()?;
            let goal = db
                .get_goal(&goal_id)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            let root = goal_preflight::cli(db, &goal)?;
            let runner = SubprocessRunner;
            let final_goal = GoalLoopEngine::run_goal(
                &root,
                db,
                &goal_id,
                &runner,
                GoalControlFlags::default(),
                |ev| println!("{ev:?}"),
            )?;
            println!(
                "Goal {} stopped in status `{}` (v{}, tree={:?})",
                final_goal.id,
                final_goal.status.as_str(),
                final_goal.state_version,
                final_goal.verified_tree_hash
            );
            Ok(())
        }
        GoalAction::Pause { goal_id } => {
            let g = db
                .get_goal(&goal_id)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            let updated = transition_goal_human(
                db,
                &GoalTransitionRequest {
                    goal_id: &goal_id,
                    expected_state_version: g.state_version,
                    expected_tree_hash: None,
                    new_status: GoalStatus::PausedUser,
                    bump_resume_epoch: false,
                    actor: "human",
                    action: "pause",
                    detail: "Paused via CLI",
                },
            )?;
            println!("Paused {} (v{})", updated.id, updated.state_version);
            Ok(())
        }
        GoalAction::Resume { goal_id } => {
            let g = db
                .get_goal(&goal_id)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            goal_preflight::cli(db, &g)?;
            let updated = transition_goal_human(
                db,
                &GoalTransitionRequest {
                    goal_id: &goal_id,
                    expected_state_version: g.state_version,
                    expected_tree_hash: None,
                    new_status: GoalStatus::Active,
                    bump_resume_epoch: true,
                    actor: "human",
                    action: "resume",
                    detail: "Resumed via CLI",
                },
            )?;
            println!(
                "Resumed {} (v{}, epoch={})",
                updated.id, updated.state_version, updated.resume_epoch
            );
            Ok(())
        }
        GoalAction::Answer { goal_id, text } => {
            let g = db
                .get_goal(&goal_id)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            let updated = transition_goal_human(
                db,
                &GoalTransitionRequest {
                    goal_id: &goal_id,
                    expected_state_version: g.state_version,
                    expected_tree_hash: None,
                    new_status: GoalStatus::Active,
                    bump_resume_epoch: true,
                    actor: "human",
                    action: "answer",
                    detail: &text,
                },
            )?;
            println!(
                "Recorded answer for {} (v{})",
                updated.id, updated.state_version
            );
            Ok(())
        }
        GoalAction::Approve {
            goal_id,
            version,
            tree_hash,
            note,
        } => {
            let existing = db
                .get_goal(&goal_id)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            let resolved_root = goal_preflight::root(db, &existing)?;
            let outcome = if existing.status.can_complete_merge() {
                complete_pending_merge_goal(&resolved_root, db, &goal_id, version, "human", &note)?
            } else {
                approve_and_merge_goal(
                    &resolved_root,
                    db,
                    &goal_id,
                    version,
                    &tree_hash,
                    "human",
                    &note,
                )?
            };
            println!(
                "Approved {} -> {} (v{}) — {}",
                outcome.goal.id,
                outcome.goal.status.as_str(),
                outcome.goal.state_version,
                outcome.merge_summary
            );
            Ok(())
        }
        GoalAction::RequestChanges { goal_id, note } => {
            let g = db
                .get_goal(&goal_id)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            let updated = transition_goal_human(
                db,
                &GoalTransitionRequest {
                    goal_id: &goal_id,
                    expected_state_version: g.state_version,
                    expected_tree_hash: None,
                    new_status: GoalStatus::Active,
                    bump_resume_epoch: true,
                    actor: "human",
                    action: "request_changes",
                    detail: &note,
                },
            )?;
            println!(
                "Requested changes on {} (v{}, epoch={})",
                updated.id, updated.state_version, updated.resume_epoch
            );
            Ok(())
        }
        GoalAction::Reject { goal_id, note } => {
            let g = db
                .get_goal(&goal_id)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            let updated = transition_goal_human(
                db,
                &GoalTransitionRequest {
                    goal_id: &goal_id,
                    expected_state_version: g.state_version,
                    expected_tree_hash: None,
                    new_status: GoalStatus::Failed,
                    bump_resume_epoch: false,
                    actor: "human",
                    action: "reject",
                    detail: &note,
                },
            )?;
            println!("Rejected {} (v{})", updated.id, updated.state_version);
            Ok(())
        }
        GoalAction::Cancel { goal_id } => {
            let g = db
                .get_goal(&goal_id)?
                .ok_or_else(|| anyhow::anyhow!("goal not found: {goal_id}"))?;
            let updated = transition_goal_human(
                db,
                &GoalTransitionRequest {
                    goal_id: &goal_id,
                    expected_state_version: g.state_version,
                    expected_tree_hash: None,
                    new_status: GoalStatus::Cancelled,
                    bump_resume_epoch: false,
                    actor: "human",
                    action: "cancel",
                    detail: "Cancelled via CLI",
                },
            )?;
            println!("Cancelled {} (v{})", updated.id, updated.state_version);
            Ok(())
        }
    }
}

fn run_tui(project_root: PathBuf, db: Database) -> Result<()> {
    let mut app = App::new(project_root, db)?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableBracketedPaste,
        crossterm::event::EnableMouseCapture
    )?;
    // Enable Kitty keyboard protocol disambiguation so Shift+Enter / Cmd+A work on modern macOS terminals.
    let enhanced_keys = execute!(
        stdout,
        PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
    )
    .is_ok();
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let run_result = run_event_loop(&mut terminal, &mut app, enhanced_keys);
    let draft_result = app.flush_chat_draft();

    disable_raw_mode()?;
    if enhanced_keys {
        let _ = execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags);
    }
    execute!(
        terminal.backend_mut(),
        crossterm::event::DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;

    run_result?;
    draft_result?;
    Ok(())
}

fn is_repeatable_key(app: &App, code: KeyCode) -> bool {
    if matches!(app.input_mode, InputMode::ChatInput | InputMode::FileEdit) {
        return matches!(
            code,
            KeyCode::Left
                | KeyCode::Right
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::Backspace
                | KeyCode::Delete
        );
    }
    matches!(
        code,
        KeyCode::Up
            | KeyCode::Down
            | KeyCode::Left
            | KeyCode::Right
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Char('j' | 'k' | 'J' | 'K')
            | KeyCode::Backspace
            | KeyCode::Delete
    )
}

const ACTIVE_POLL_INTERVAL: Duration = Duration::from_millis(16);
const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(100);
const LIVE_TICK_REDRAW_INTERVAL: Duration = Duration::from_millis(125);

fn dispatch_terminal_event(app: &mut App, ev: Event) -> bool {
    match ev {
        Event::Key(key)
            if key.kind == KeyEventKind::Press
                || (key.kind == KeyEventKind::Repeat && is_repeatable_key(app, key.code)) =>
        {
            app.handle_key(key);
            true
        }
        Event::Mouse(mouse) => app.handle_mouse(mouse),
        Event::Paste(text) => {
            app.handle_paste(&text);
            true
        }
        Event::Resize(_, _) => true,
        _ => false,
    }
}

fn next_poll_interval(has_live_activity: bool) -> Duration {
    if has_live_activity {
        ACTIVE_POLL_INTERVAL
    } else {
        IDLE_POLL_INTERVAL
    }
}

fn launch_external_editor(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    path: &std::path::Path,
    enhanced_keys: bool,
) -> Result<()> {
    disable_raw_mode()?;
    if enhanced_keys {
        let _ = execute!(terminal.backend_mut(), PopKeyboardEnhancementFlags);
    }
    execute!(
        terminal.backend_mut(),
        crossterm::event::DisableMouseCapture,
        DisableBracketedPaste,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;

    let editor_cmd = env::var("VISUAL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| env::var("EDITOR").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad".to_string()
            } else {
                "vi".to_string()
            }
        });
    let mut parts = editor_cmd.split_whitespace();
    let outcome = if let Some(program) = parts.next() {
        let mut cmd = std::process::Command::new(program);
        for arg in parts {
            cmd.arg(arg);
        }
        cmd.arg(path);
        cmd.status()
            .map(|st| {
                if st.success() {
                    format!("Returned from `{program}`")
                } else {
                    format!("`{program}` exited with status {st}")
                }
            })
            .unwrap_or_else(|err| format!("Error launching `{program}`: {err}"))
    } else {
        "Error: $EDITOR is empty".to_string()
    };

    enable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        crossterm::event::EnableMouseCapture
    )?;
    if enhanced_keys {
        let _ = execute!(
            terminal.backend_mut(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        );
    }
    terminal.clear()?;
    app.reload_after_external_editor(path, outcome);
    Ok(())
}

fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    enhanced_keys: bool,
) -> Result<()> {
    let mut dirty = true;
    let mut last_draw = std::time::Instant::now();

    while !app.should_quit {
        if let Some(path) = app.pending_external_editor.take() {
            launch_external_editor(terminal, app, &path, enhanced_keys)?;
            dirty = true;
        }
        let had_live = app.has_live_activity();
        let prev_sig = app.live_change_signature();
        app.tick();
        app.poll_runner();
        let has_live = app.has_live_activity();

        if app.live_change_signature() != prev_sig || had_live != has_live {
            dirty = true;
        }
        if has_live && last_draw.elapsed() >= LIVE_TICK_REDRAW_INTERVAL {
            dirty = true;
        }

        if dirty {
            terminal.draw(|frame| ui::draw(frame, app))?;
            let now = std::time::Instant::now();
            app.routes.rendered(now);
            last_draw = now;
            dirty = false;
        }

        if event::poll(next_poll_interval(has_live))? {
            let first = event::read()?;
            if dispatch_terminal_event(app, first) {
                dirty = true;
            }
            // Drain queued scroll/key events before redrawing so trackpad & key-repeat scrolling stays 60fps smooth.
            for _ in 0..32 {
                if app.should_quit || !event::poll(Duration::ZERO)? {
                    break;
                }
                let next = event::read()?;
                if dispatch_terminal_event(app, next) {
                    dirty = true;
                }
            }
        }
    }
    Ok(())
}
