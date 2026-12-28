mod app;
mod chat;
mod clipboard;
mod markdown;
mod theme;
mod ui;

use std::env;
use std::io;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use aiboard_core::guardrails::GuardrailPolicy;
use aiboard_core::{FailureTag, GoldenTask};
use aiboard_db::Database;
use aiboard_memory::GraphMemory;
use aiboard_rsi::eval::run_shadow_eval;
use aiboard_rsi::harness::{init_harness, rollback_harness};
use aiboard_rsi::retro::run_retrospective;
use aiboard_runner::traces::import_adlc_traces;
use anyhow::Result;
use clap::{Parser, Subcommand};
use crossterm::event::{
    self, DisableBracketedPaste, EnableBracketedPaste, Event, KeyCode, KeyEventKind,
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
    let project_root = match cli.root {
        Some(path) => path,
        None => env::current_dir()?,
    };
    let db_path = project_root.join(".aiboard/aiboard.db");
    let mut db = Database::open(&db_path)?;

    match cli.command {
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
        None => run_tui(project_root, db),
    }
}

fn run_tui(project_root: PathBuf, db: Database) -> Result<()> {
    let mut app = App::new(project_root, db)?;

    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = Terminal::new(backend)?;

    let run_result = run_event_loop(&mut terminal, &mut app);

    disable_raw_mode()?;
    execute!(
        terminal.backend_mut(),
        DisableBracketedPaste,
        LeaveAlternateScreen
    )?;
    terminal.show_cursor()?;

    run_result
}

fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> Result<()> {
    while !app.should_quit {
        app.tick();
        app.poll_runner();
        terminal.draw(|frame| ui::draw(frame, app))?;

        if event::poll(Duration::from_millis(50))? {
            match event::read()? {
                Event::Key(key)
                    if key.kind == KeyEventKind::Press
                        || (key.kind == KeyEventKind::Repeat
                            && matches!(
                                app.input_mode,
                                InputMode::ViewOutput | InputMode::ViewLiveOutput
                            )
                            && matches!(
                                key.code,
                                KeyCode::Up
                                    | KeyCode::Down
                                    | KeyCode::PageUp
                                    | KeyCode::PageDown
                                    | KeyCode::Char('k' | 'j')
                            )) =>
                {
                    app.handle_key(key);
                }
                Event::Paste(text) => {
                    app.handle_paste(&text);
                }
                _ => {}
            }
        }
    }
    Ok(())
}
