mod task_execution;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Instant;

use aiboard_core::guardrails::{GuardrailPolicy, validate_proposal_target};
use aiboard_core::{
    ChatMessage, ChatRole, DEFAULT_PROJECT_ID, EvalRun, EvalStatus, FailureTag, Goal, GoalStatus,
    GoalVerification, GoldenTask, HarnessVersion, MemoryEdge, MemoryHub, MemoryNode,
    MemoryNodeKind, Project, ProposalCategory, ProposalStatus, QuarantinePolicy, RsiMetricsSummary,
    RsiProposal, RunEvent, RunRecord, RunStatus, SkillEntry, Task, TaskKind, TaskStatus,
    discover_skills, load_attachments_prompt_block, load_models_for_agent, load_skill_instructions,
    new_id, next_agent,
};
use aiboard_db::{AgentReviewAttempt, AgentReviewSettings};
use aiboard_db::{Database, GoalSpecUpdate, GoalTransitionRequest};
use aiboard_memory::{GraphMemory, record_proposal_to_memory, record_run_to_memory};
use aiboard_rsi::eval::run_shadow_eval;
use aiboard_rsi::harness::{approve_and_promote, init_harness, reject_proposal, rollback_harness};
use aiboard_rsi::loop_engine::{
    GoalControlFlags, GoalLoopEngine, GoalLoopEvent, approve_and_merge_goal,
    complete_pending_merge_goal, transition_goal_human,
};
use aiboard_rsi::quarantine::evaluate_quarantine;
use aiboard_rsi::retro::{build_unified_diff, run_retrospective_for_project};
use aiboard_runner::{
    AgentCommandSpec, AgentErrorKind, AgentRunner, PtyAgentRunner, RunRequest, SubprocessRunner,
    build_recovery_options, classify_agent_error, classify_failure,
};
use anyhow::Result;
use chrono::{DateTime, Utc};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::chat::{
    ChatDispatch, attachment_batch, dispatch_chat_input_filtered, execute_agent_actions,
    extend_attachments, parse_chat_job_actions,
};
use crate::clipboard::{ClipboardPayload, extract_existing_paths, read_clipboard};
use crate::goal_ui::PinnedGoalDecision;
use crate::jobs::{ChatJobManager, JobStatus};
use crate::plan_mode::dispatch_plan_command;

#[path = "chat_workspace.rs"]
mod chat_workspace;
#[path = "command_palette.rs"]
mod command_palette;
#[path = "context_inspector.rs"]
pub(crate) mod context_inspector;
#[path = "notifications.rs"]
mod notifications;
#[path = "provider_limits.rs"]
pub(crate) mod provider_limits;
#[path = "wiki_proposal.rs"]
mod wiki_proposal;

use command_palette::CommandPalette;
use provider_limits::ProviderLimits;

/// Screen hit regions populated on each frame for mouse click-to-focus,
/// selection, and hover-aware scrolling.
#[derive(Debug, Default, Clone)]
pub struct UiHitMap {
    pub header_tabs: Vec<(ActiveTab, ratatui::layout::Rect)>,
    pub projects_sidebar: Option<ratatui::layout::Rect>,
    pub project_rows: Vec<(usize, ratatui::layout::Rect)>,
    pub board_columns: [Option<ratatui::layout::Rect>; 4],
    pub board_cards: Vec<(usize, usize, ratatui::layout::Rect)>,
    pub board_output_preview: Option<ratatui::layout::Rect>,
    pub chat_threads_sidebar: Option<ratatui::layout::Rect>,
    pub chat_thread_rows: Vec<(usize, ratatui::layout::Rect)>,
    pub chat_transcript: Option<ratatui::layout::Rect>,
    pub chat_input: Option<ratatui::layout::Rect>,
    pub chat_jobs_monitor: Option<ratatui::layout::Rect>,
}

impl UiHitMap {
    pub fn clear(&mut self) {
        self.header_tabs.clear();
        self.projects_sidebar = None;
        self.project_rows.clear();
        self.board_columns = [None; 4];
        self.board_cards.clear();
        self.board_output_preview = None;
        self.chat_threads_sidebar = None;
        self.chat_thread_rows.clear();
        self.chat_transcript = None;
        self.chat_input = None;
        self.chat_jobs_monitor = None;
    }
}

fn rect_contains(rect: ratatui::layout::Rect, col: u16, row: u16) -> bool {
    col >= rect.x
        && col < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Board,
    RsiMetrics,
    Proposals,
    Memory,
    Chat,
    Files,
}

impl ActiveTab {
    pub const fn next(self) -> Self {
        match self {
            Self::Board => Self::RsiMetrics,
            Self::RsiMetrics => Self::Proposals,
            Self::Proposals => Self::Memory,
            Self::Memory => Self::Chat,
            Self::Chat => Self::Files,
            Self::Files => Self::Board,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Board => Self::Files,
            Self::RsiMetrics => Self::Board,
            Self::Proposals => Self::RsiMetrics,
            Self::Memory => Self::Proposals,
            Self::Chat => Self::Memory,
            Self::Files => Self::Chat,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Normal,
    NewTaskTitle,
    EditTaskTitle,
    EditTaskDescription,
    ConfirmDeleteTask,
    EditTaskDependencies,
    SubtasksManager,
    NewSubtaskTitle,
    NewSubtaskDescription,
    EditSubtaskTitle,
    EditSubtaskDescription,
    ConfirmDeleteSubtask,
    SelectModel,
    CustomModelInput,
    SelectSkill,
    NewProjectName,
    NewProjectPath,
    ViewOutput,
    TaskDiff,
    TaskRevision,
    RunHistory,
    ViewLiveOutput,
    Help,
    ChatInput,
    ChatThreads,
    NewChatThread,
    RenameChatThread,
    SearchChatThreads,
    AskUserChoice,
    Wiki,
    Attention,
    AskUserOtherInput,
    ViewMemoryDetail,
    MemorySearch,
    ConfirmDeleteMemory,
    ConfirmPromoteMemory,
    AttachFileInput,
    NewProposalCategory,
    NewProposalTitle,
    NewProposalRule,
    NewGoldenTitle,
    NewGoldenPrompt,
    NewGoalTitle,
    NewGoalObjective,
    NewGoalScope,
    NewGoalOutOfScope,
    NewGoalVerifyCmd,
    EditGoalTitle,
    EditGoalObjective,
    EditGoalScope,
    EditGoalOutOfScope,
    EditGoalVerifyCmd,
    ConfirmDeleteGoal,
    GoalList,
    GoalDecision,
    GoalCriteria,
    GoalCriterionAdd,
    FilesFilter,
    FileEdit,
    FileFind,
    FilesGrep,
    PlanEditor,
    PlanStepEdit,
    CommandPalette,
    ProviderLimits,
    ContextInspector,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProposalFilter {
    All,
    Pending,
    Promoted,
    Rejected,
}

impl ProposalFilter {
    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Pending,
            Self::Pending => Self::Promoted,
            Self::Promoted => Self::Rejected,
            Self::Rejected => Self::All,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Pending => "Pending",
            Self::Promoted => "Promoted",
            Self::Rejected => "Rejected",
        }
    }
}

pub const PROPOSAL_CATEGORIES: &[(ProposalCategory, &str, &str)] = &[
    (
        ProposalCategory::PromptTuning,
        "Prompt / Role Tuning",
        ".aiboard/harness/prompts/implementer.md",
    ),
    (
        ProposalCategory::SkillUpdate,
        "Skill / Checklist Update",
        ".aiboard/harness/skills/rsi-checklist.md",
    ),
    (
        ProposalCategory::RoutingPolicy,
        "Agent Routing Policy",
        ".aiboard/harness/routing.toml",
    ),
    (
        ProposalCategory::GateRule,
        "Gate / Verification Checklist",
        ".aiboard/harness/skills/gate-checklist.md",
    ),
    (
        ProposalCategory::WikiDraft,
        "Project Lesson (AGENTS.md)",
        "AGENTS.md",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AskUserKind {
    SelectModelForRetry {
        task_id: String,
        agent: String,
    },
    ClarifyTask {
        task_id: String,
    },
    ClarifyChat {
        project_id: String,
        thread_id: Option<String>,
        attachments: Vec<String>,
    },
    SelectModelForGoal {
        goal_id: String,
        agent: String,
    },
    ClarifyGoal {
        goal_id: String,
    },
    RecoverGoal {
        goal_id: String,
        current_agent: String,
    },
    RecoverTask {
        task_id: String,
        current_agent: String,
    },
    ConfirmTerminalCmd {
        project_id: String,
        thread_id: Option<String>,
        command: String,
    },
    PlanProviderChoice {
        project_id: String,
        thread_id: Option<String>,
        request: String,
        #[serde(default)]
        attachments: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AskUserPrompt {
    pub title: String,
    pub question: String,
    pub options: Vec<String>,
    pub kind: AskUserKind,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct QueuedPrompt {
    id: String,
    prompt: AskUserPrompt,
    project_id: String,
    source: String,
    task_version: Option<DateTime<Utc>>,
    goal_version: Option<i64>,
}

#[derive(Clone)]
enum AttentionTarget {
    Limits(String),
    Prompt(usize),
    Task {
        project_id: String,
        id: String,
    },
    Goal {
        project_id: String,
        pinned: PinnedGoalDecision,
    },
    Chat {
        project_id: String,
        thread_id: Option<String>,
    },
    Job {
        project_id: String,
        id: String,
    },
}

#[derive(Clone)]
pub struct AttentionEntry {
    pub label: String,
    target: AttentionTarget,
}

/// Parses `error: invalid model selection ... Available models:\n  Model A\n  Model B`
/// into an interactive `AskUserPrompt`.
#[cfg(test)]
pub fn parse_invalid_model_prompt(
    output: &str,
    task_id: &str,
    agent: &str,
    fallback_models: Vec<String>,
) -> Option<AskUserPrompt> {
    let lower = output.to_ascii_lowercase();
    if !lower.contains("invalid model") && !lower.contains("is not recognized as a known model") {
        return None;
    }

    let mut options: Vec<String> = Vec::new();
    let mut in_list = false;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed
            .to_ascii_lowercase()
            .starts_with("available models:")
        {
            in_list = true;
            continue;
        }
        if in_list {
            if trimmed.is_empty() {
                if !options.is_empty() {
                    break;
                }
                continue;
            }
            options.push(trimmed.to_string());
        }
    }

    if options.is_empty() {
        options = fallback_models
            .into_iter()
            .filter(|m| !m.is_empty())
            .collect();
    }

    Some(AskUserPrompt {
        title: format!(" Invalid Model for `{agent}` — Pick a Valid Model "),
        question: format!(
            "Model selection failed for `{agent}`. Choose a model below (or Other) to update & retry:"
        ),
        options,
        kind: AskUserKind::SelectModelForRetry {
            task_id: task_id.to_string(),
            agent: agent.to_string(),
        },
    })
}

/// Parses `[ASK_USER] <question> | <opt1> | <opt2> ...` emitted by a blocked agent.
pub fn parse_ask_user_directive(output: &str, kind: AskUserKind) -> Option<AskUserPrompt> {
    let mut in_fence = false;
    for raw_line in output.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let line = trimmed.trim_start_matches("- ").trim();
        if let Some(payload) = line.strip_prefix("[ASK_USER]") {
            let parts: Vec<String> = payload
                .split('|')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if let Some((question, opts)) = parts.split_first() {
                if question.starts_with('<') && question.ends_with('>') {
                    continue;
                }
                return Some(AskUserPrompt {
                    title: " Agent Needs Your Input ".to_string(),
                    question: question.clone(),
                    options: opts.to_vec(),
                    kind,
                });
            }
        }
    }
    None
}

pub enum ChatRunnerMessage {
    Chunk(String),
    Finished {
        project_id: String,
        thread_id: Option<String>,
        attachments: Vec<String>,
        outcome: Result<aiboard_runner::RunOutcome, String>,
    },
}

pub enum EvalRunnerMessage {
    Finished {
        proposal_title: String,
        outcome: Result<EvalRun, String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardFocus {
    Board,
    Sidebar,
}

const SPINNER_FRAMES: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Strips ANSI CSI/OSC escape sequences and normalizes carriage returns for clean TUI display.
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek() {
                Some('[') => {
                    let _ = chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    let _ = chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\x07' {
                            break;
                        }
                        if next == '\x1b' && chars.peek() == Some(&'\\') {
                            let _ = chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else if c != '\r' {
            out.push(c);
        }
    }
    out
}

pub enum RunnerMessage {
    Chunk(String),
    Finished(Box<FinishedTaskRun>),
}

pub struct FinishedTaskRun {
    run_id: String,
    task_id: String,
    agent: String,
    model: String,
    role: String,
    harness_version: Option<String>,
    started_at: DateTime<Utc>,
    outcome: Result<aiboard_runner::RunOutcome, String>,
    review_patch: Option<Vec<u8>>,
    agent_review: Option<aiboard_runner::agent_review::ReviewResult>,
    isolated: bool,
}

struct ParallelTaskRun {
    receiver: Receiver<RunnerMessage>,
    cancel: Arc<AtomicBool>,
    started: Instant,
    last_output: Option<Instant>,
    output: String,
    output_context: crate::markdown::OutputContext,
}

#[derive(Default)]
struct ChatDraft {
    text: String,
    cursor: usize,
    attachments: Vec<String>,
    scroll: Option<u16>,
}

pub struct App {
    pub project_root: PathBuf,
    pub db: Database,
    pub active_tab: ActiveTab,
    pub board_focus: BoardFocus,
    pub sidebar_collapsed: bool,
    pub input_mode: InputMode,
    command_palette: Option<CommandPalette>,
    provider_limits: HashMap<String, ProviderLimits>,
    pub(crate) context_inspector: context_inspector::ContextInspector,
    pub(crate) context_task: Option<(Task, String)>,
    context_chat_request: Option<(String, String, Option<String>)>,
    context_return_mode: InputMode,
    limits_provider: String,
    pub input_buffer: String,
    pub input_cursor: usize,
    pub input_select_all: bool,
    editing_task: Option<Task>,
    editing_task_is_new: bool,
    pub new_goal_start_immediately: bool,
    pub pending_project_name: String,
    pub projects: Vec<Project>,
    pub active_project_id: String,
    pub selected_project_idx: usize,
    pub model_options: Vec<String>,
    pub selected_model_idx: usize,
    pub model_picker_for_chat: bool,
    pub skill_options: Vec<SkillEntry>,
    pub selected_skill_idx: usize,
    pub active_ask: Option<AskUserPrompt>,
    active_ask_pin: Option<QueuedPrompt>,
    active_ask_position: usize,
    pending_questions: VecDeque<QueuedPrompt>,
    wiki: Option<wiki_proposal::Proposal>,
    notifications: notifications::Notifications,
    pub attention_entries: Vec<AttentionEntry>,
    pub attention_index: usize,
    attention_return: InputMode,
    pub selected_ask_idx: usize,
    pub tasks: Vec<Task>,
    pub selected_col: usize,
    pub selected_row: usize,
    pub proposals: Vec<RsiProposal>,
    pub selected_proposal: usize,
    pub proposal_filter: ProposalFilter,
    pub proposal_diff_scroll: u16,
    pub harness_versions: Vec<HarnessVersion>,
    pub golden_tasks: Vec<GoldenTask>,
    pub goals: Vec<Goal>,
    pub goal_verifications: Vec<GoalVerification>,
    pub goal_live_phase: Option<String>,
    pub goal_live_output: String,
    pub goal_worktree_diff: String,
    pub goal_worktree_patch: String,
    pub goal_show_code_diff: bool,
    pub goal_diff_state: crate::diff_view::DiffViewState,
    pub task_diff_parsed: crate::diff_view::ParsedDiff,
    pub task_diff_state: crate::diff_view::DiffViewState,
    pub files_tree: crate::file_tree::ProjectFileTree,
    pub files_editor: crate::code_editor::CodeEditor,
    pub files_sidebar_focused: bool,
    pub files_sidebar_collapsed: bool,
    pub files_grep_results: Vec<crate::file_tree::GrepMatch>,
    pub files_grep_selected: usize,
    pub pending_handoff_attachment: Option<String>,
    pub pending_external_editor: Option<PathBuf>,
    pub goal_started: Option<Instant>,
    pub goal_modal_scroll: u16,
    pub show_goal_details: bool,
    pub pinned_goal_decision: Option<PinnedGoalDecision>,
    pub pending_goal_title: String,
    pub pending_goal_objective: String,
    pub pending_goal_scope: String,
    pub pending_goal_out_of_scope: String,
    pub editing_goal_id: Option<String>,
    pub deleting_goal_id: Option<String>,
    pub goal_criteria_goal_id: Option<String>,
    pub goal_criteria_draft: Vec<aiboard_core::GoalCriterion>,
    pub goal_criteria_selected: usize,
    pub(crate) goal_criterion_editing: bool,
    pub selected_goal_idx: usize,
    pub selected_goal_id: Option<String>,
    pub selected_proposal_category_idx: usize,
    pub pending_proposal_category: ProposalCategory,
    pub pending_proposal_title: String,
    pub pending_golden_title: String,
    pub latest_evals: HashMap<String, EvalRun>,
    pub metrics: RsiMetricsSummary,
    pub metrics_recent_runs: Vec<aiboard_db::ProjectRunRow>,
    pub metrics_selected_run: usize,
    pub metrics_failed_only: bool,
    pub memory_node_count: usize,
    pub memory_edge_count: usize,
    pub memory_hubs: Vec<MemoryHub>,
    pub memory_edges: Vec<MemoryEdge>,
    pub memory_lessons: Vec<MemoryNode>,
    pub selected_memory_idx: usize,
    pub memory_detail_scroll: u16,
    pub memory_filter: String,
    pub memory_kind_filter: Option<MemoryNodeKind>,
    pub memory_confirm_return: InputMode,
    pub help_scroll: u16,
    pub help_return_mode: InputMode,
    pub chat_messages: Vec<ChatMessage>,
    pub chat_streaming: String,
    pub timeline_open: bool,
    pub show_raw_chat: bool,
    pub chat_plan_mode: bool,
    allow_unsandboxed_plan_once: bool,
    pub plan_editor: Option<crate::plan_editor::PlanEditorState>,
    pub thread_plan_badges: HashMap<Option<String>, String>,
    pub(crate) chat_run_project: Option<String>,
    chat_run_is_plan: bool,
    chat_notice_id: String,
    pub routes: crate::routing::RouteAnnouncements,
    chat_run_thread: Option<String>,
    pub active_chat_thread: Option<String>,
    pub chat_threads: Vec<aiboard_db::ChatThread>,
    pub chat_thread_index: usize,
    pub chat_sidebar_collapsed: bool,
    pub chat_thread_filter: String,
    chat_thread_history_matches: Vec<String>,
    pub show_archived_chat_threads: bool,
    chat_rename_thread_id: Option<String>,
    chat_history_pages: Vec<i64>,
    pub chat_has_older_messages: bool,
    chat_draft_dirty_since: Option<Instant>,
    chat_drafts: HashMap<(String, Option<String>), ChatDraft>,
    chat_job_threads: HashMap<String, String>,
    pub chat_scroll: Option<u16>,
    pub chat_max_scroll: std::cell::Cell<u16>,
    pub chat_transcript_cache: RefCell<crate::markdown::ChatTranscriptCache>,
    pub ui_hit_map: RefCell<UiHitMap>,
    pub mouse_selection: Option<((u16, u16), (u16, u16))>,
    pub selected_screen_text: RefCell<String>,
    pub chat_draft: String,
    pub chat_draft_cursor: usize,
    pub chat_suggest: Option<crate::chat_suggest::ActiveSuggest>,
    pub chat_suggest_selected: usize,
    pub chat_suggest_dismissed: bool,
    chat_file_cache_root: Option<PathBuf>,
    chat_file_cache: Vec<String>,
    pub chat_attachments: Vec<String>,
    pub attach_for_chat: bool,
    pub chat_agent: String,
    pub chat_model: String,
    pub job_manager: ChatJobManager,
    pub show_jobs_monitor: bool,
    pub jobs_monitor_focused: bool,
    pub active_harness: Option<HarnessVersion>,
    pub live_output: String,
    pub selected_task_output: String,
    pub output_scroll: usize,
    pub show_raw_output: bool,
    pub output_view_task_title: String,
    output_view_task_id: Option<String>,
    pub output_view_run: Option<RunRecord>,
    pub run_history: Vec<RunRecord>,
    pub run_history_index: usize,
    output_view_is_latest: bool,
    pub task_review_diff: String,
    pub task_review_lines: Vec<std::ops::Range<usize>>,
    pub task_review_summary: String,
    pub task_review_scroll: usize,
    pub live_output_context: crate::markdown::OutputContext,
    pub output_layout: RefCell<crate::markdown::OutputLayout>,
    pub output_last_scroll: Cell<usize>,
    pub output_follow_tail: bool,
    pub tick_count: u64,
    pub running_task_id: Option<String>,
    pub running_started: Option<Instant>,
    pub subtask_parent_id: Option<String>,
    pub subtask_selected: usize,
    pub pending_subtask_title: String,
    pub active_subtask_pipeline: Option<crate::subtask_pipeline::ActiveSubtaskPipeline>,
    task_last_output: Option<Instant>,
    interrupted_task_output: Option<(String, String)>,
    pub chat_started: Option<Instant>,
    chat_last_output: Option<Instant>,
    pub status_message: String,
    pub should_quit: bool,
    running_rx: Option<Receiver<RunnerMessage>>,
    parallel_tasks: HashMap<String, ParallelTaskRun>,
    queued_tasks: Vec<String>,
    queue_polled: Option<Instant>,
    dependency_task_id: Option<String>,
    pub dependency_index: usize,
    pub dependency_selection: Vec<String>,
    cancel_flag: Option<Arc<AtomicBool>>,
    pub(crate) chat_rx: Option<Receiver<ChatRunnerMessage>>,
    chat_cancel_flag: Option<Arc<AtomicBool>>,
    eval_rx: Option<Receiver<EvalRunnerMessage>>,
    goal_rx: Option<Receiver<GoalLoopEvent>>,
    goal_flags: Option<GoalControlFlags>,
    pub(crate) running_goal_id: Option<String>,
}

impl App {
    pub fn new(project_root: PathBuf, mut db: Database) -> Result<Self> {
        let init_status = match init_harness(&project_root, &mut db) {
            Ok(_) => "Ready — 1/2/3 Tabs | s Sidebar | P New Project | n New Task | r Run | Enter/o View Output".to_string(),
            Err(err) => format!("Ready (harness init warning: {err})"),
        };
        let default_name = project_root
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string();
        let _ = db.ensure_default_project(&default_name, &project_root.to_string_lossy());

        let mut app = Self {
            project_root,
            db,
            active_tab: ActiveTab::Board,
            board_focus: BoardFocus::Board,
            sidebar_collapsed: false,
            input_mode: InputMode::Normal,
            command_palette: None,
            provider_limits: HashMap::new(),
            context_inspector: context_inspector::ContextInspector::default(),
            context_task: None,
            context_chat_request: None,
            context_return_mode: InputMode::Normal,
            limits_provider: String::new(),
            input_buffer: String::new(),
            input_cursor: 0,
            input_select_all: false,
            editing_task: None,
            editing_task_is_new: false,
            new_goal_start_immediately: false,
            pending_project_name: String::new(),
            projects: Vec::new(),
            active_project_id: DEFAULT_PROJECT_ID.to_string(),
            selected_project_idx: 0,
            model_options: Vec::new(),
            selected_model_idx: 0,
            model_picker_for_chat: false,
            skill_options: Vec::new(),
            selected_skill_idx: 0,
            active_ask: None,
            active_ask_pin: None,
            active_ask_position: 0,
            pending_questions: VecDeque::new(),
            wiki: None,
            notifications: Default::default(),
            attention_entries: Vec::new(),
            attention_index: 0,
            attention_return: InputMode::Normal,
            selected_ask_idx: 0,
            tasks: Vec::new(),
            selected_col: 0,
            selected_row: 0,
            proposals: Vec::new(),
            selected_proposal: 0,
            proposal_filter: ProposalFilter::All,
            proposal_diff_scroll: 0,
            harness_versions: Vec::new(),
            golden_tasks: Vec::new(),
            goals: Vec::new(),
            goal_verifications: Vec::new(),
            goal_live_phase: None,
            goal_live_output: String::new(),
            goal_worktree_diff: String::new(),
            goal_worktree_patch: String::new(),
            goal_show_code_diff: false,
            goal_diff_state: crate::diff_view::DiffViewState::default(),
            task_diff_parsed: crate::diff_view::ParsedDiff::default(),
            task_diff_state: crate::diff_view::DiffViewState::default(),
            files_tree: crate::file_tree::ProjectFileTree::default(),
            files_editor: crate::code_editor::CodeEditor::default(),
            files_sidebar_focused: true,
            files_sidebar_collapsed: false,
            files_grep_results: Vec::new(),
            files_grep_selected: 0,
            pending_handoff_attachment: None,
            pending_external_editor: None,
            goal_started: None,
            goal_modal_scroll: 0,
            show_goal_details: false,
            pinned_goal_decision: None,
            pending_goal_title: String::new(),
            pending_goal_objective: String::new(),
            pending_goal_scope: String::new(),
            pending_goal_out_of_scope: String::new(),
            editing_goal_id: None,
            deleting_goal_id: None,
            goal_criteria_goal_id: None,
            goal_criteria_draft: Vec::new(),
            goal_criteria_selected: 0,
            goal_criterion_editing: false,
            selected_goal_idx: 0,
            selected_goal_id: None,
            selected_proposal_category_idx: 0,
            pending_proposal_category: ProposalCategory::SkillUpdate,
            pending_proposal_title: String::new(),
            pending_golden_title: String::new(),
            latest_evals: HashMap::new(),
            metrics: RsiMetricsSummary::default(),
            metrics_recent_runs: Vec::new(),
            metrics_selected_run: 0,
            metrics_failed_only: false,
            memory_node_count: 0,
            memory_edge_count: 0,
            memory_hubs: Vec::new(),
            memory_edges: Vec::new(),
            memory_lessons: Vec::new(),
            selected_memory_idx: 0,
            memory_detail_scroll: 0,
            memory_filter: String::new(),
            memory_kind_filter: None,
            memory_confirm_return: InputMode::Normal,
            help_scroll: 0,
            help_return_mode: InputMode::Normal,
            chat_messages: Vec::new(),
            chat_streaming: String::new(),
            timeline_open: false,
            show_raw_chat: false,
            chat_plan_mode: false,
            allow_unsandboxed_plan_once: false,
            plan_editor: None,
            thread_plan_badges: HashMap::new(),
            chat_run_project: None,
            chat_run_is_plan: false,
            chat_notice_id: new_id("chat"),
            routes: Default::default(),
            chat_run_thread: None,
            active_chat_thread: None,
            chat_threads: Vec::new(),
            chat_thread_index: 0,
            chat_sidebar_collapsed: false,
            chat_thread_filter: String::new(),
            chat_thread_history_matches: Vec::new(),
            show_archived_chat_threads: false,
            chat_rename_thread_id: None,
            chat_history_pages: Vec::new(),
            chat_has_older_messages: false,
            chat_draft_dirty_since: None,
            chat_drafts: HashMap::new(),
            chat_job_threads: HashMap::new(),
            chat_scroll: None,
            chat_max_scroll: std::cell::Cell::new(0),
            chat_transcript_cache: RefCell::default(),
            ui_hit_map: RefCell::default(),
            mouse_selection: None,
            selected_screen_text: RefCell::new(String::new()),
            chat_draft: String::new(),
            chat_draft_cursor: 0,
            chat_suggest: None,
            chat_suggest_selected: 0,
            chat_suggest_dismissed: false,
            chat_file_cache_root: None,
            chat_file_cache: Vec::new(),
            chat_attachments: Vec::new(),
            attach_for_chat: false,
            chat_agent: "claude".to_string(),
            chat_model: String::new(),
            job_manager: ChatJobManager::default(),
            show_jobs_monitor: false,
            jobs_monitor_focused: false,
            active_harness: None,
            live_output: String::new(),
            selected_task_output: String::new(),
            output_scroll: 0,
            show_raw_output: false,
            output_view_task_title: String::new(),
            output_view_task_id: None,
            output_view_run: None,
            run_history: Vec::new(),
            run_history_index: 0,
            output_view_is_latest: true,
            task_review_diff: String::new(),
            task_review_lines: Vec::new(),
            task_review_summary: String::new(),
            task_review_scroll: 0,
            live_output_context: crate::markdown::OutputContext::default(),
            output_layout: RefCell::default(),
            output_last_scroll: Cell::default(),
            output_follow_tail: false,
            tick_count: 0,
            running_task_id: None,
            running_started: None,
            subtask_parent_id: None,
            subtask_selected: 0,
            pending_subtask_title: String::new(),
            active_subtask_pipeline: None,
            task_last_output: None,
            interrupted_task_output: None,
            chat_started: None,
            chat_last_output: None,
            status_message: init_status,
            should_quit: false,
            running_rx: None,
            parallel_tasks: HashMap::new(),
            queued_tasks: Vec::new(),
            queue_polled: None,
            dependency_task_id: None,
            dependency_index: 0,
            dependency_selection: Vec::new(),
            cancel_flag: None,
            chat_rx: None,
            chat_cancel_flag: None,
            eval_rx: None,
            goal_rx: None,
            goal_flags: None,
            running_goal_id: None,
        };
        app.reload()?;
        app.load_persisted_chat_draft()?;
        for payload in app.db.list_pending_questions()? {
            match serde_json::from_str::<QueuedPrompt>(&payload) {
                Ok(queued) if app.question_is_current(&queued) => {
                    app.pending_questions.push_back(queued)
                }
                Ok(queued) => {
                    app.db.remove_pending_question(&queued.id)?;
                }
                Err(err) => app.status_message = format!("Error restoring question: {err}"),
            }
        }
        Ok(app)
    }

    pub fn active_project(&self) -> Option<&Project> {
        self.projects
            .iter()
            .find(|p| p.id == self.active_project_id)
            .or_else(|| self.projects.first())
    }

    pub fn spinner_frame(&self) -> &'static str {
        let idx = usize::try_from(self.tick_count).unwrap_or(0) % SPINNER_FRAMES.len();
        SPINNER_FRAMES[idx]
    }

    pub fn elapsed_label(&self) -> String {
        let secs = self
            .selected_parallel_task()
            .map(|run| run.started)
            .or(self.running_started)
            .or_else(|| self.parallel_tasks.values().map(|run| run.started).min())
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }

    pub fn chat_elapsed_secs(&self) -> u64 {
        self.chat_started
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0)
    }

    pub fn chat_elapsed_label(&self) -> String {
        let secs = self.chat_elapsed_secs();
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }

    pub fn pulse_bar(&self) -> &'static str {
        const FRAMES: &[&str] = &[
            "▰▱▱▱▱▱",
            "▱▰▱▱▱▱",
            "▱▱▰▱▱▱",
            "▱▱▱▰▱▱",
            "▱▱▱▱▰▱",
            "▱▱▱▱▱▰",
            "▱▱▱▱▰▱",
            "▱▱▱▰▱▱",
            "▱▱▰▱▱▱",
            "▱▰▱▱▱▱",
        ];
        let idx = usize::try_from(self.tick_count / 2).unwrap_or(0) % FRAMES.len();
        FRAMES[idx]
    }

    pub fn chat_activity_label(&self) -> String {
        run_activity_label(
            self.chat_started,
            self.chat_last_output,
            self.chat_cancel_flag.as_deref(),
        )
    }

    pub fn task_activity_label(&self) -> String {
        if let Some(run) = self.selected_parallel_task() {
            return run_activity_label(Some(run.started), run.last_output, Some(&run.cancel));
        }
        run_activity_label(
            self.running_started,
            self.task_last_output,
            self.cancel_flag.as_deref(),
        )
    }

    pub fn is_selected_task_running(&self) -> bool {
        if self.selected_parallel_task().is_some() {
            return true;
        }
        self.running_rx.is_some()
            && match (&self.running_task_id, self.output_task_id()) {
                (Some(running_id), Some(selected)) => running_id == selected,
                (None, _) => true,
                _ => false,
            }
    }

    fn output_task_id(&self) -> Option<&str> {
        if matches!(
            self.input_mode,
            InputMode::ViewOutput | InputMode::RunHistory | InputMode::ViewLiveOutput
        ) {
            self.output_view_task_id.as_deref()
        } else {
            self.selected_task().map(|task| task.id.as_str())
        }
    }

    fn interrupted_output_for_view(&self) -> Option<&str> {
        if matches!(
            self.input_mode,
            InputMode::ViewOutput | InputMode::RunHistory
        ) && !self.output_view_is_latest
        {
            return None;
        }
        self.interrupted_task_output
            .as_ref()
            .and_then(|(task_id, output)| {
                (self.output_task_id() == Some(task_id)
                    || (self.input_mode == InputMode::ViewLiveOutput
                        && self.output_view_task_id.is_none()))
                .then_some(output.as_str())
            })
    }

    pub fn active_output_text(&self) -> &str {
        if !matches!(
            self.input_mode,
            InputMode::ViewOutput | InputMode::RunHistory
        ) && let Some(run) = self.selected_parallel_task()
        {
            return &run.output;
        }
        if let Some(output) = self.interrupted_output_for_view() {
            return output;
        }
        if self.input_mode == InputMode::ViewLiveOutput
            || !matches!(
                self.input_mode,
                InputMode::ViewOutput | InputMode::RunHistory
            ) && self.is_selected_task_running()
        {
            &self.live_output
        } else {
            &self.selected_task_output
        }
    }

    pub fn active_output_context(&self) -> Option<&crate::markdown::OutputContext> {
        if !matches!(
            self.input_mode,
            InputMode::ViewOutput | InputMode::RunHistory
        ) && let Some(run) = self.selected_parallel_task()
        {
            return Some(&run.output_context);
        }
        (self.interrupted_output_for_view().is_some()
            || self.is_running()
                && (self.input_mode == InputMode::ViewLiveOutput
                    || !matches!(
                        self.input_mode,
                        InputMode::ViewOutput | InputMode::RunHistory
                    ) && self.is_selected_task_running()))
        .then_some(&self.live_output_context)
    }

    pub fn tick(&mut self) {
        self.tick_count = self.tick_count.wrapping_add(1);
        self.persist_idle_chat_draft();
        self.poll_provider_limits();
        self.refresh_visible_provider_limits();
    }

    /// Returns `true` when any background work, live streaming, draft debounce,
    /// provider quota fetch, or route announcement is active.
    pub fn has_live_activity(&self) -> bool {
        self.running_rx.is_some()
            || self.chat_rx.is_some()
            || self.goal_rx.is_some()
            || self.eval_rx.is_some()
            || !self.parallel_tasks.is_empty()
            || !self.queued_tasks.is_empty()
            || self.job_manager.running_count() > 0
            || self.routes.current().is_some()
            || self.chat_draft_dirty_since.is_some()
            || self
                .provider_limits
                .values()
                .any(|limits| limits.is_pending())
    }

    /// Cheap, allocation-free snapshot of async state used by the event loop
    /// to trigger an immediate redraw whenever background runners update state.
    pub fn live_change_signature(&self) -> (usize, usize, usize, usize, usize, usize, usize, bool) {
        let limits_ready = self
            .provider_limits
            .values()
            .filter(|limits| limits.has_result())
            .count();
        (
            self.live_output.len(),
            self.chat_streaming.len(),
            self.chat_messages.len(),
            self.goal_live_output.len(),
            self.tasks.len(),
            self.job_manager.running_count() + limits_ready,
            self.status_message.len(),
            self.routes.current().is_some(),
        )
    }

    pub fn clear_input(&mut self) {
        self.input_buffer.clear();
        self.input_cursor = 0;
        self.input_select_all = false;
    }

    pub fn set_input(&mut self, value: String) {
        self.input_cursor = value.chars().count();
        self.input_buffer = value;
        self.input_select_all = false;
    }

    fn char_to_byte_idx(&self, char_idx: usize) -> usize {
        self.input_buffer
            .char_indices()
            .nth(char_idx)
            .map(|(byte_idx, _)| byte_idx)
            .unwrap_or(self.input_buffer.len())
    }

    /// Handles full cursor-aware text editing (`Left`/`Right`/`Home`/`End`/`Backspace`/`Delete`/Ctrl+A/E/char).
    /// Returns `true` if the key was handled as a text edit or cursor movement.
    pub fn edit_input_key(&mut self, key: KeyEvent) -> bool {
        let len = self.input_buffer.chars().count();
        self.input_cursor = self.input_cursor.min(len);

        if key.modifiers.contains(KeyModifiers::SUPER)
            && matches!(key.code, KeyCode::Char('a' | 'A'))
        {
            self.input_select_all = !self.input_buffer.is_empty();
            self.input_cursor = len;
            return true;
        }

        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('a' | 'A') => {
                    self.input_select_all = !self.input_buffer.is_empty();
                    self.input_cursor = len;
                    return true;
                }
                KeyCode::Char('e') => {
                    self.input_select_all = false;
                    self.input_cursor = len;
                    return true;
                }
                KeyCode::Char('u') => {
                    if self.input_select_all {
                        self.clear_input();
                    } else {
                        let byte_idx = self.char_to_byte_idx(self.input_cursor);
                        self.input_buffer.drain(..byte_idx);
                        self.input_cursor = 0;
                    }
                    return true;
                }
                _ => return false,
            }
        }

        match key.code {
            KeyCode::Left => {
                if self.input_select_all {
                    self.input_select_all = false;
                    self.input_cursor = 0;
                } else {
                    self.input_cursor = self.input_cursor.saturating_sub(1);
                }
                true
            }
            KeyCode::Right => {
                if self.input_select_all {
                    self.input_select_all = false;
                    self.input_cursor = len;
                } else if self.input_cursor < len {
                    self.input_cursor += 1;
                }
                true
            }
            KeyCode::Home => {
                self.input_select_all = false;
                self.input_cursor = 0;
                true
            }
            KeyCode::End => {
                self.input_select_all = false;
                self.input_cursor = len;
                true
            }
            KeyCode::Backspace => {
                if self.input_select_all {
                    self.clear_input();
                } else if self.input_cursor > 0 {
                    let start = self.char_to_byte_idx(self.input_cursor - 1);
                    let end = self.char_to_byte_idx(self.input_cursor);
                    self.input_buffer.drain(start..end);
                    self.input_cursor -= 1;
                }
                true
            }
            KeyCode::Delete => {
                if self.input_select_all {
                    self.clear_input();
                } else if self.input_cursor < len {
                    let start = self.char_to_byte_idx(self.input_cursor);
                    let end = self.char_to_byte_idx(self.input_cursor + 1);
                    self.input_buffer.drain(start..end);
                }
                true
            }
            KeyCode::Char(c) => {
                if self.input_select_all {
                    self.clear_input();
                }
                let byte_idx = self.char_to_byte_idx(self.input_cursor);
                self.input_buffer.insert(byte_idx, c);
                self.input_cursor += 1;
                true
            }
            _ => false,
        }
    }

    pub fn input_with_cursor(&self) -> String {
        let byte_idx = self.char_to_byte_idx(self.input_cursor);
        let (left, right) = self.input_buffer.split_at(byte_idx);
        format!("{left}│{right}")
    }

    pub fn insert_str_at_cursor(&mut self, text: &str) {
        if self.input_select_all {
            self.clear_input();
        }
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        let sanitized = if self.input_mode == InputMode::ChatInput {
            normalized
        } else {
            normalized.replace('\n', " ")
        };
        let byte_idx = self.char_to_byte_idx(self.input_cursor);
        self.input_buffer.insert_str(byte_idx, &sanitized);
        self.input_cursor += sanitized.chars().count();
        if self.input_mode == InputMode::ChatInput {
            self.chat_draft = self.input_buffer.clone();
            self.chat_draft_cursor = self.input_cursor;
            self.mark_chat_draft_dirty();
        }
    }

    /// Handles terminal bracketed paste (`Cmd+V` or dragging a file from Finder into terminal).
    pub fn handle_paste(&mut self, pasted: &str) {
        if self.input_mode == InputMode::ProviderLimits {
            return;
        }
        if let Some(palette) = &mut self.command_palette {
            palette.paste(pasted);
            return;
        }
        if self.input_mode == InputMode::FileEdit {
            self.files_editor.insert_str(pasted);
            return;
        }
        if self.input_mode == InputMode::FilesFilter {
            self.insert_str_at_cursor(pasted);
            self.files_tree.set_filter(self.input_buffer.clone());
            return;
        }
        if self.input_mode == InputMode::MemorySearch {
            self.insert_str_at_cursor(pasted);
            self.memory_filter = self.input_buffer.clone();
            self.selected_memory_idx = 0;
            return;
        }
        if self.input_mode == InputMode::FileFind {
            self.insert_str_at_cursor(pasted);
            self.files_editor.search_query = self.input_buffer.clone();
            return;
        }
        if self.input_mode == InputMode::FilesGrep {
            self.insert_str_at_cursor(pasted);
            let root = self.project_root_for(&self.active_project_id);
            self.files_grep_results =
                crate::file_tree::grep_project(&root, &self.input_buffer, 200);
            self.files_grep_selected = 0;
            return;
        }
        if matches!(
            self.input_mode,
            InputMode::EditTaskTitle
                | InputMode::EditTaskDescription
                | InputMode::NewGoalTitle
                | InputMode::NewGoalObjective
                | InputMode::NewGoalScope
                | InputMode::NewGoalOutOfScope
                | InputMode::NewGoalVerifyCmd
                | InputMode::EditGoalTitle
                | InputMode::EditGoalObjective
                | InputMode::EditGoalScope
                | InputMode::EditGoalOutOfScope
                | InputMode::EditGoalVerifyCmd
                | InputMode::GoalCriterionAdd
                | InputMode::PlanStepEdit
        ) {
            self.insert_str_at_cursor(pasted);
            return;
        }
        let base_dir = self.project_root_for(&self.active_project_id);
        let files = extract_existing_paths(&base_dir, pasted);
        if !files.is_empty() {
            self.attach_paths_to_active_context(&files);
            return;
        }
        if self.input_mode == InputMode::Normal && self.active_tab == ActiveTab::Chat {
            self.enter_chat_input();
        }
        if matches!(
            self.input_mode,
            InputMode::ChatInput
                | InputMode::NewTaskTitle
                | InputMode::NewChatThread
                | InputMode::RenameChatThread
                | InputMode::SearchChatThreads
                | InputMode::CustomModelInput
                | InputMode::NewProjectName
                | InputMode::NewProjectPath
                | InputMode::AttachFileInput
                | InputMode::AskUserOtherInput
        ) {
            self.insert_str_at_cursor(pasted);
        }
    }

    /// Reads image (PNG/TIFF), Finder file, or text directly from the macOS clipboard (`Ctrl+V`).
    pub fn paste_from_os_clipboard(&mut self) {
        let base_dir = self.project_root_for(&self.active_project_id);
        match read_clipboard(&base_dir) {
            Ok(ClipboardPayload::Files(files)) => {
                if matches!(
                    self.input_mode,
                    InputMode::EditTaskTitle | InputMode::EditTaskDescription
                ) {
                    self.insert_str_at_cursor(&files.join(" "));
                } else {
                    self.attach_paths_to_active_context(&files);
                }
            }
            Ok(ClipboardPayload::Text(text)) => {
                if self.input_mode == InputMode::Normal && self.active_tab == ActiveTab::Chat {
                    self.enter_chat_input();
                }
                if matches!(
                    self.input_mode,
                    InputMode::ChatInput
                        | InputMode::NewTaskTitle
                        | InputMode::NewChatThread
                        | InputMode::RenameChatThread
                        | InputMode::SearchChatThreads
                        | InputMode::EditTaskTitle
                        | InputMode::EditTaskDescription
                        | InputMode::CustomModelInput
                        | InputMode::NewProjectName
                        | InputMode::NewProjectPath
                        | InputMode::AttachFileInput
                        | InputMode::AskUserOtherInput
                ) {
                    self.insert_str_at_cursor(&text);
                    self.status_message = "Pasted text from clipboard".to_string();
                } else {
                    self.status_message =
                        "Clipboard has text (enter typing mode or copy an image/file to attach)"
                            .to_string();
                }
            }
            Ok(ClipboardPayload::Empty) => {
                self.status_message = "Clipboard is empty".to_string();
            }
            Err(err) => {
                self.status_message = format!("Clipboard error: {err}");
            }
        }
    }

    pub fn short_attachment_name(path: &str) -> String {
        let base = Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(path);
        let chars: Vec<char> = base.chars().collect();
        if chars.len() <= 22 {
            return base.to_string();
        }
        let head: String = chars[..10].iter().collect();
        let tail: String = chars[chars.len() - 10..].iter().collect();
        format!("{head}…{tail}")
    }

    pub fn format_attachment_chips(paths: &[String], max_shown: usize) -> String {
        if paths.is_empty() {
            return String::new();
        }
        let shown: Vec<String> = paths
            .iter()
            .take(max_shown)
            .map(|p| Self::short_attachment_name(p))
            .collect();
        let extra = paths.len().saturating_sub(max_shown);
        if extra > 0 {
            format!("{} files: {} +{extra} more", paths.len(), shown.join(", "))
        } else if paths.len() > 1 {
            format!("{} files: {}", paths.len(), shown.join(", "))
        } else {
            shown.join(", ")
        }
    }

    fn attach_paths_to_active_context(&mut self, paths: &[String]) {
        let short_list = Self::format_attachment_chips(paths, 2);
        if self.active_tab == ActiveTab::Chat || self.input_mode == InputMode::ChatInput {
            extend_attachments(&mut self.chat_attachments, paths);
            self.mark_chat_draft_dirty();
            self.status_message = format!("Attached to Chat: {short_list}");
        } else if let Some(task) = self.selected_task().cloned() {
            let mut list = task.attachments;
            extend_attachments(&mut list, paths);
            match self.db.update_task_attachments(&task.id, &list) {
                Ok(()) => {
                    self.status_message = format!("Attached to `{}`: {short_list}", task.title);
                    self.reload_or_report();
                }
                Err(err) => self.status_message = format!("DB error attaching file: {err}"),
            }
        } else {
            extend_attachments(&mut self.chat_attachments, paths);
            self.mark_chat_draft_dirty();
            self.status_message = format!("Attached to Chat (`c`): {short_list}");
        }
    }

    fn append_live_output(&mut self, chunk: &str) {
        Self::append_task_output(
            &mut self.live_output,
            &mut self.live_output_context,
            &mut self.task_last_output,
            chunk,
        );
    }

    fn append_task_output(
        output: &mut String,
        context: &mut crate::markdown::OutputContext,
        last_output: &mut Option<Instant>,
        chunk: &str,
    ) {
        const MAX_OUTPUT_BYTES: usize = 65_536;
        let cleaned = strip_ansi(chunk);
        if !cleaned.trim().is_empty() {
            *last_output = Some(Instant::now());
        }
        output.push_str(&cleaned);
        if output.len() > MAX_OUTPUT_BYTES {
            let mut start = output.len() - MAX_OUTPUT_BYTES;
            while start < output.len() && !output.is_char_boundary(start) {
                start += 1;
            }
            // Retain the context of blocks whose opening delimiters rolled out.
            if output.as_bytes().get(start - 1) != Some(&b'\n')
                && let Some(end_of_line) = output[start..].find('\n')
                && end_of_line < 1_024
            {
                start += end_of_line + 1;
            }
            context.advance(&output[..start]);
            output.drain(..start);
        }
    }

    fn log_file_path(&self, run_id: &str) -> PathBuf {
        self.project_root
            .join(".aiboard/logs")
            .join(format!("{run_id}.log"))
    }

    fn save_run_log(&self, run_id: &str, content: &str) {
        let path = self.log_file_path(run_id);
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(path, strip_ansi(content));
    }

    fn load_run_output(&self, run: &RunRecord) -> String {
        fs::read_to_string(self.log_file_path(&run.id))
            .unwrap_or_else(|_| strip_ansi(&run.log_excerpt))
    }

    pub fn refresh_selected_task_output(&mut self) {
        let Some(task_id) = self.output_task_id().map(str::to_owned) else {
            self.selected_task_output.clear();
            return;
        };
        let latest = self.db.latest_run_for_task(&task_id).ok().flatten();
        if matches!(
            self.input_mode,
            InputMode::ViewOutput | InputMode::RunHistory
        ) && let Some(run) = &self.output_view_run
        {
            self.output_view_is_latest = latest.as_ref().is_some_and(|latest| latest.id == run.id);
            self.selected_task_output = self.load_run_output(run);
            return;
        }
        self.selected_task_output = latest
            .as_ref()
            .map(|run| self.load_run_output(run))
            .unwrap_or_default();
    }

    fn open_run_history(&mut self) {
        let Some(task_id) = self.output_view_task_id.as_deref() else {
            return;
        };
        match self.db.list_runs_for_task(task_id) {
            Ok(mut runs) => {
                runs.reverse();
                self.run_history_index = runs
                    .iter()
                    .position(|run| {
                        self.output_view_run
                            .as_ref()
                            .is_some_and(|selected| selected.id == run.id)
                    })
                    .unwrap_or(0);
                self.run_history = runs;
                self.input_mode = InputMode::RunHistory;
            }
            Err(err) => self.status_message = format!("Error loading run history: {err}"),
        }
    }

    fn handle_run_history_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.input_mode = InputMode::ViewOutput,
            KeyCode::Down | KeyCode::Char('j') => {
                self.run_history_index =
                    (self.run_history_index + 1).min(self.run_history.len().saturating_sub(1));
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.run_history_index = self.run_history_index.saturating_sub(1);
            }
            KeyCode::Enter => {
                if let Some(run) = self.run_history.get(self.run_history_index).cloned() {
                    self.output_view_run = Some(run);
                    self.input_mode = InputMode::ViewOutput;
                    self.output_follow_tail = true;
                    self.refresh_selected_task_output();
                }
            }
            _ => {}
        }
    }

    fn reload_or_report(&mut self) {
        if let Err(err) = self.reload() {
            self.status_message = format!("Reload error: {err}");
        }
    }

    pub fn reload(&mut self) -> Result<()> {
        self.projects = self.db.list_projects()?;
        if !self.projects.iter().any(|p| p.id == self.active_project_id)
            && let Some(first) = self.projects.first()
        {
            self.switch_project_context(first.id.clone());
        }
        if self.projects.is_empty() {
            self.selected_project_idx = 0;
        } else if self.selected_project_idx >= self.projects.len() {
            self.selected_project_idx = self.projects.len() - 1;
        }

        self.tasks = self.db.list_tasks_for_project(&self.active_project_id)?;
        self.queued_tasks = self.db.list_queued_tasks()?;
        self.proposals = self.db.list_proposals()?;
        self.latest_evals.clear();
        for prop in &self.proposals {
            if let Some(eval) = self.db.latest_eval_run_for_proposal(&prop.id)? {
                self.latest_evals.insert(prop.id.clone(), eval);
            }
        }
        self.metrics = self.db.metrics_summary()?;
        self.metrics_recent_runs = self
            .db
            .list_recent_runs_for_project(&self.active_project_id, 40)
            .unwrap_or_default();
        let filtered_run_len = self.filtered_metrics_runs().len();
        if self.metrics_selected_run >= filtered_run_len {
            self.metrics_selected_run = filtered_run_len.saturating_sub(1);
        }
        if let Ok(graph) = GraphMemory::load(&self.db, Some(&self.active_project_id)) {
            self.memory_node_count = graph.node_count();
            self.memory_edge_count = graph.edge_count();
            self.memory_hubs = graph.top_hubs(40);
        }
        self.memory_edges = self.db.list_memory_edges()?;
        if self.memory_hubs.is_empty() {
            self.selected_memory_idx = 0;
        } else if self.selected_memory_idx >= self.memory_hubs.len() {
            self.selected_memory_idx = self.memory_hubs.len() - 1;
        }
        self.memory_lessons = self
            .db
            .list_memory_nodes(Some(&self.active_project_id))?
            .into_iter()
            .filter(|n| {
                matches!(
                    n.kind,
                    MemoryNodeKind::Lesson | MemoryNodeKind::Proposal | MemoryNodeKind::FailureTag
                )
            })
            .take(20)
            .collect();
        self.chat_threads = self.db.list_chat_threads(&self.active_project_id)?;
        self.thread_plan_badges.clear();
        if let Ok(drafts) = self
            .db
            .list_plan_drafts_for_project(&self.active_project_id)
        {
            for draft in drafts {
                let badge = crate::plan_editor::plan_badge_for_draft(&draft);
                self.thread_plan_badges.insert(draft.thread_id, badge);
            }
        }
        self.refresh_chat_thread_search()?;
        self.chat_thread_index = self
            .chat_thread_index
            .min(self.visible_chat_threads().len());
        self.refresh_chat_history()?;
        self.active_harness = self.db.active_harness_version()?;
        self.harness_versions = self.db.list_harness_versions()?;
        self.golden_tasks = self.db.list_golden_tasks()?;
        self.goals = self.db.list_goals_for_project(&self.active_project_id)?;
        if let Ok((saved_agent, saved_model)) =
            self.db.get_project_defaults(&self.active_project_id)
        {
            self.chat_agent = saved_agent;
            self.chat_model = saved_model;
        }
        if let Some(g) = self
            .inspector_goal()
            .or_else(|| self.active_goal())
            .cloned()
        {
            self.goal_verifications = self.db.list_goal_verifications(&g.id, g.resume_epoch)?;
        } else {
            self.goal_verifications.clear();
        }

        let col_len = self.tasks_in_col(self.selected_col).len();
        if col_len == 0 {
            self.selected_row = 0;
        } else if self.selected_row >= col_len {
            self.selected_row = col_len - 1;
        }

        let filtered_len = self.filtered_proposals().len();
        if filtered_len == 0 {
            self.selected_proposal = 0;
        } else if self.selected_proposal >= filtered_len {
            self.selected_proposal = filtered_len - 1;
        }
        self.refresh_selected_task_output();
        Ok(())
    }

    pub fn tasks_in_col(&self, col: usize) -> Vec<&Task> {
        self.tasks_matching_column(col).collect()
    }

    fn tasks_matching_column(&self, col: usize) -> impl Iterator<Item = &Task> {
        let status = TaskStatus::ALL
            .get(col)
            .copied()
            .unwrap_or(TaskStatus::Backlog);
        self.tasks
            .iter()
            .filter(move |t| t.status == status && t.parent_task_id.is_none())
    }

    pub fn subtasks_for(&self, parent_id: &str) -> Vec<&Task> {
        let mut subs: Vec<&Task> = self
            .tasks
            .iter()
            .filter(|t| t.parent_task_id.as_deref() == Some(parent_id))
            .collect();
        subs.sort_by(|a, b| {
            a.subtask_order
                .cmp(&b.subtask_order)
                .then_with(|| a.created_at.cmp(&b.created_at))
        });
        subs
    }

    pub fn subtask_counts(&self, parent_id: &str) -> (usize, usize) {
        let subs = self.subtasks_for(parent_id);
        let done = subs.iter().filter(|t| t.status == TaskStatus::Done).count();
        (done, subs.len())
    }

    pub fn selected_subtask(&self) -> Option<&Task> {
        let parent_id = self.subtask_parent_id.as_deref()?;
        self.subtasks_for(parent_id)
            .get(self.subtask_selected)
            .copied()
    }

    pub fn selected_task(&self) -> Option<&Task> {
        self.tasks_matching_column(self.selected_col)
            .nth(self.selected_row)
    }

    pub fn filtered_proposals(&self) -> Vec<&RsiProposal> {
        self.proposals
            .iter()
            .filter(|p| match self.proposal_filter {
                ProposalFilter::All => true,
                ProposalFilter::Pending => p.status == ProposalStatus::Pending,
                ProposalFilter::Promoted => {
                    matches!(
                        p.status,
                        ProposalStatus::Approved | ProposalStatus::Promoted
                    )
                }
                ProposalFilter::Rejected => {
                    matches!(
                        p.status,
                        ProposalStatus::Rejected | ProposalStatus::RolledBack
                    )
                }
            })
            .collect()
    }

    pub fn selected_proposal(&self) -> Option<&RsiProposal> {
        self.filtered_proposals()
            .get(self.selected_proposal)
            .copied()
    }

    pub fn filtered_memory_hubs(&self) -> Vec<&MemoryHub> {
        let query = self.memory_filter.trim().to_ascii_lowercase();
        self.memory_hubs
            .iter()
            .filter(|hub| {
                if let Some(kind) = self.memory_kind_filter
                    && hub.node.kind != kind
                {
                    return false;
                }
                if !query.is_empty()
                    && !hub.node.key.to_ascii_lowercase().contains(&query)
                    && !hub.node.label.to_ascii_lowercase().contains(&query)
                {
                    return false;
                }
                true
            })
            .collect()
    }

    pub fn selected_memory_hub(&self) -> Option<&MemoryHub> {
        self.filtered_memory_hubs()
            .get(self.selected_memory_idx)
            .copied()
    }

    pub fn memory_provenance_label(&self, hub: &MemoryHub) -> String {
        if let Some(rest) = hub.node.key.strip_prefix("task:") {
            return format!("Source: Task {rest}");
        }
        if let Some(edge) = self.memory_edges.iter().find(|e| {
            (e.from_node_id == hub.node.id || e.to_node_id == hub.node.id)
                && !e.evidence_ref.trim().is_empty()
        }) {
            return format!("Source: {}", edge.evidence_ref);
        }
        "Legacy node (no provenance)".to_string()
    }

    pub fn format_selected_memory_detail(&self) -> String {
        let Some(hub) = self.selected_memory_hub() else {
            return "No memory node selected.".to_string();
        };
        let node = &hub.node;
        let mut out = format!(
            "### [{}] {}\n\
             - **Key:** `{}`\n\
             - **Project:** `{}` · **Weight:** `{:.1}` · **Degree:** `{}` · **Score:** `{:.1}`\n\
             - **Updated:** `{}`\n\n\
             ---\n\n\
             {}\n",
            node.kind.as_str(),
            node.key,
            node.key,
            node.project_id,
            node.weight,
            hub.degree,
            hub.weighted_score,
            node.updated_at.format("%Y-%m-%d %H:%M UTC"),
            node.label
        );

        let related: Vec<&MemoryEdge> = self
            .memory_edges
            .iter()
            .filter(|e| e.from_node_id == node.id || e.to_node_id == node.id)
            .collect();
        if !related.is_empty() {
            out.push_str("\n---\n### Connected Graph Edges\n");
            for edge in related.iter().take(15) {
                let dir = if edge.from_node_id == node.id {
                    format!("→ `{}` → `{}`", edge.relation.as_str(), edge.to_node_id)
                } else {
                    format!("← `{}` ← `{}`", edge.relation.as_str(), edge.from_node_id)
                };
                out.push_str(&format!("- {dir} (evidence: `{}`)\n", edge.evidence_ref));
            }
        }
        out
    }

    pub fn is_running(&self) -> bool {
        self.running_rx.is_some() || !self.parallel_tasks.is_empty()
    }

    pub fn is_active_project_chat_running(&self) -> bool {
        self.is_chat_thread_running(self.active_chat_thread.as_deref())
    }

    pub fn is_chat_thread_running(&self, thread_id: Option<&str>) -> bool {
        self.is_chat_running()
            && self.chat_run_thread.as_deref() == thread_id
            && self
                .chat_run_project
                .as_ref()
                .is_none_or(|id| id == &self.active_project_id)
    }

    pub fn is_chat_running(&self) -> bool {
        self.chat_rx.is_some()
    }

    pub fn is_eval_running(&self) -> bool {
        self.eval_rx.is_some()
    }

    pub fn is_goal_running(&self) -> bool {
        self.goal_rx.is_some()
    }

    pub fn goal_elapsed_label(&self) -> String {
        let secs = self
            .goal_started
            .map(|t| t.elapsed().as_secs())
            .unwrap_or(0);
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }

    pub fn refresh_goal_worktree_diff(&mut self) {
        let Some(goal) = self.inspector_goal().or_else(|| self.active_goal()) else {
            self.goal_worktree_diff.clear();
            self.goal_worktree_patch.clear();
            return;
        };
        if goal.pre_run_base_sha.as_deref() == Some("non-git") {
            self.goal_worktree_diff =
                "Non-git project folder (changes are saved directly in the project directory)."
                    .to_string();
            self.goal_worktree_patch.clear();
            return;
        }
        let Some(wt) = goal
            .worktree_path
            .as_deref()
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
        else {
            self.goal_worktree_diff.clear();
            self.goal_worktree_patch.clear();
            return;
        };
        let status_out = std::process::Command::new("git")
            .args(["status", "--short"])
            .current_dir(&wt)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        let stat_out = std::process::Command::new("git")
            .args(["diff", "--stat", "HEAD"])
            .current_dir(&wt)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        let mut combined = String::new();
        if !status_out.trim().is_empty() {
            combined.push_str(status_out.trim_end());
        }
        if !stat_out.trim().is_empty() {
            if !combined.is_empty() {
                combined.push_str("\n\n");
            }
            combined.push_str(stat_out.trim_end());
        }
        self.goal_worktree_diff = combined;

        // Also capture the full unified code diff (plus untracked new files, bounded to 128 KB)
        const MAX_PATCH_BYTES: usize = 128 * 1024;
        let mut patch = std::process::Command::new("git")
            .args(["diff", "--no-color", "HEAD"])
            .current_dir(&wt)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();

        if patch.len() < MAX_PATCH_BYTES {
            let untracked = std::process::Command::new("git")
                .args(["ls-files", "--others", "--exclude-standard"])
                .current_dir(&wt)
                .output()
                .ok()
                .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
                .unwrap_or_default();
            for rel in untracked.lines().map(str::trim).filter(|l| !l.is_empty()) {
                if rel.starts_with(".aiboard/") || patch.len() >= MAX_PATCH_BYTES {
                    continue;
                }
                let full = wt.join(rel);
                if let Ok(content) = fs::read_to_string(&full) {
                    patch.push_str(&format!("\ndiff --git a/{rel} b/{rel}\nnew file: {rel}\n"));
                    for line in content.lines().take(200) {
                        patch.push('+');
                        patch.push_str(line);
                        patch.push('\n');
                        if patch.len() >= MAX_PATCH_BYTES {
                            break;
                        }
                    }
                }
            }
        }
        if patch.len() > MAX_PATCH_BYTES {
            let mut end = MAX_PATCH_BYTES;
            while end > 0 && !patch.is_char_boundary(end) {
                end -= 1;
            }
            patch.truncate(end);
            patch.push_str("\n... (diff truncated at 128 KB)\n");
        }
        self.goal_worktree_patch = patch;
    }

    fn append_goal_live_output(&mut self, text: &str) {
        const MAX_GOAL_LOG_BYTES: usize = 64 * 1024;
        let cleaned = strip_ansi(text);
        self.goal_live_output.push_str(&cleaned);
        if self.goal_live_output.len() > MAX_GOAL_LOG_BYTES {
            let mut start = self.goal_live_output.len() - MAX_GOAL_LOG_BYTES;
            while start < self.goal_live_output.len()
                && !self.goal_live_output.is_char_boundary(start)
            {
                start += 1;
            }
            self.goal_live_output = self.goal_live_output[start..].to_string();
        }
    }

    pub fn active_goal(&self) -> Option<&Goal> {
        if let Some(running_id) = self.running_goal_id.as_deref()
            && let Some(g) = self.goals.iter().find(|g| g.id == running_id)
        {
            return Some(g);
        }
        if let Some(sel_id) = self.selected_goal_id.as_deref()
            && let Some(g) = self.goals.iter().find(|g| g.id == sel_id)
        {
            return Some(g);
        }
        self.goals
            .iter()
            .find(|g| !g.status.is_terminal())
            .or_else(|| self.goals.first())
    }

    pub fn poll_runner(&mut self) {
        self.poll_chat_runner();
        self.poll_chat_jobs();
        self.poll_eval_runner();
        self.poll_goal_runner();
        self.poll_parallel_tasks();
        self.poll_task_queue();
        let Some(rx) = self.running_rx.take() else {
            return;
        };

        let mut finished_msg = None;
        let disconnected = loop {
            match rx.try_recv() {
                Ok(RunnerMessage::Chunk(chunk)) => {
                    self.append_live_output(&chunk);
                }
                Ok(msg @ RunnerMessage::Finished(_)) => {
                    finished_msg = Some(msg);
                    break false;
                }
                Err(err) => break err == mpsc::TryRecvError::Disconnected,
            }
        };

        if disconnected {
            self.cancel_flag = None;
            self.running_started = None;
            self.task_last_output = None;
            let message = "Error: Task runner stopped without a result";
            self.interrupted_task_output = self
                .running_task_id
                .take()
                .map(|task_id| (task_id, format!("{message}\n{}", self.live_output)));
            self.live_output.clear();
            self.status_message = message.into();
            return;
        }

        if let Some(message) = finished_msg {
            self.cancel_flag = None;
            self.running_task_id = None;
            self.running_started = None;
            self.task_last_output = None;
            let isolated = match &message {
                RunnerMessage::Finished(finished) => finished.isolated,
                RunnerMessage::Chunk(_) => false,
            };
            self.finish_task_run(message, isolated, String::new());
        } else {
            self.running_rx = Some(rx);
        }
    }

    fn finish_task_run(&mut self, message: RunnerMessage, isolated: bool, partial_output: String) {
        let RunnerMessage::Finished(finished) = message else {
            return;
        };
        let FinishedTaskRun {
            run_id,
            task_id,
            agent,
            model,
            role,
            harness_version,
            started_at,
            outcome,
            review_patch,
            agent_review,
            isolated: _,
        } = *finished;
        match outcome {
            Ok(out) => {
                let finished_at = Utc::now();
                let attempt = match self.db.next_attempt_for_task(&task_id) {
                    Ok(n) => n,
                    Err(err) => {
                        self.status_message = format!("DB error reading attempt: {err}");
                        self.reload_or_report();
                        return;
                    }
                };
                let cleaned_out = strip_ansi(&out.output);
                let run = RunRecord {
                    id: run_id,
                    task_id: task_id.clone(),
                    agent,
                    model,
                    role,
                    attempt,
                    status: out.status,
                    first_pass: attempt == 1 && out.status == RunStatus::Passed,
                    exit_code: out.exit_code,
                    duration_ms: out.duration_ms,
                    tokens_in: 0,
                    tokens_out: 0,
                    cost_usd: 0.0,
                    harness_version,
                    log_excerpt: cleaned_out.chars().take(16_000).collect(),
                    started_at,
                    finished_at: Some(finished_at),
                };
                self.save_run_log(&run.id, &cleaned_out);
                if self
                    .interrupted_task_output
                    .as_ref()
                    .is_some_and(|(id, _)| id == &task_id)
                {
                    self.interrupted_task_output = None;
                }
                if !isolated {
                    self.live_output.clone_from(&cleaned_out);
                    self.live_output_context = crate::markdown::OutputContext::default();
                }
                if let Err(err) =
                    self.db
                        .insert_task_run_with_artifact(&run, isolated, review_patch.as_deref())
                {
                    self.status_message = format!("DB error saving run: {err}");
                    self.reload_or_report();
                    return;
                }
                if let Some(review) = agent_review {
                    let record = AgentReviewAttempt {
                        attempt_id: run.id.clone(),
                        task_id: task_id.clone(),
                        diff_hash: aiboard_runner::sha256_hex(&review.diff),
                        status: out.status.as_str().to_owned(),
                        planner_output: review.plan,
                        reviewer_output: review.reviewer_output,
                        findings: serde_json::to_value(review.findings)
                            .unwrap_or(serde_json::Value::Null),
                        revisions: review.revisions,
                        updated_at: finished_at.to_rfc3339(),
                    };
                    if let Err(err) = self.db.save_agent_review_attempt(&record) {
                        self.status_message = format!("DB error saving agent review: {err}");
                        self.reload_or_report();
                        return;
                    }
                }
                let mut recorded_tag = None;
                let mut recorded_sig = String::new();
                if let Some((event_type, failure_tag, summary)) = classify_failure(&out) {
                    recorded_tag = Some(failure_tag);
                    recorded_sig = out
                        .exit_code
                        .map(|c| format!("exit:{c}"))
                        .unwrap_or_else(|| out.status.as_str().to_string());
                    let ev = RunEvent {
                        id: 0,
                        run_id: run.id.clone(),
                        task_id: task_id.clone(),
                        event_type,
                        failure_tag: Some(failure_tag),
                        summary,
                        error_sig: recorded_sig.clone(),
                        created_at: finished_at,
                    };
                    if let Err(err) = self.db.insert_run_event(&ev) {
                        self.status_message = format!("DB error saving run event: {err}");
                        self.reload_or_report();
                        return;
                    }
                }
                if let Ok(Some(task_row)) = self.db.get_task(&task_id) {
                    let _ = record_run_to_memory(
                        &self.db,
                        &task_row,
                        &run,
                        recorded_tag,
                        &recorded_sig,
                    );
                }
                if self.active_subtask_pipeline.is_some() {
                    self.advance_subtask_pipeline(&task_id, &run, out.status, &cleaned_out);
                    return;
                }
                if self.input_mode == InputMode::ViewLiveOutput
                    && self.output_view_task_id.as_deref() == Some(task_id.as_str())
                {
                    self.input_mode = InputMode::ViewOutput;
                    self.output_view_run = Some(run.clone());
                    self.output_view_is_latest = true;
                }
                let next_status = if out.status == RunStatus::Passed {
                    TaskStatus::Review
                } else {
                    TaskStatus::InProgress
                };
                if let Err(err) = self.db.update_task_status(&task_id, next_status) {
                    self.status_message = format!("DB error updating task status: {err}");
                    self.reload_or_report();
                    return;
                }

                self.notify_task(
                    &task_id,
                    &run.id,
                    if out.status == RunStatus::Passed {
                        "Finished · Review"
                    } else {
                        out.status.as_str()
                    },
                );
                // Check if agent hit actionable provider/CLI error (invalid model, 429 quota, 503 capacity, 401 auth, unavailable) or `[ASK_USER]`
                let fallback_models = load_models_for_agent(&self.project_root, &run.agent);
                if out.status != RunStatus::Passed
                    && let Some(classified) =
                        classify_agent_error(&run.agent, out.status, &cleaned_out)
                {
                    let options = build_recovery_options(
                        &run.agent,
                        &run.model,
                        &classified,
                        &fallback_models,
                    );
                    let kind = if matches!(classified.kind, AgentErrorKind::InvalidModel { .. }) {
                        AskUserKind::SelectModelForRetry {
                            task_id: task_id.clone(),
                            agent: run.agent.clone(),
                        }
                    } else {
                        AskUserKind::RecoverTask {
                            task_id: task_id.clone(),
                            current_agent: run.agent.clone(),
                        }
                    };
                    self.open_ask_user(AskUserPrompt {
                        title: classified.title,
                        question: classified.summary,
                        options,
                        kind,
                    });
                } else if let Some(prompt) = parse_ask_user_directive(
                    &cleaned_out,
                    AskUserKind::ClarifyTask {
                        task_id: task_id.clone(),
                    },
                ) {
                    self.open_ask_user(prompt);
                }

                match evaluate_quarantine(&self.db, QuarantinePolicy::default()) {
                    Ok(Some(ver)) => {
                        self.status_message = format!(
                            "QUARANTINED: harness {} exceeded failure threshold — press u to rollback!",
                            ver.version_tag
                        );
                    }
                    Ok(None) => {
                        self.status_message = format!(
                            "Run finished: status={} duration={}ms",
                            out.status.as_str(),
                            out.duration_ms
                        );
                    }
                    Err(err) => {
                        self.status_message = format!("Quarantine check error: {err}");
                    }
                }
            }
            Err(err) => {
                self.notify_task(&task_id, &run_id, "Runner failed");
                let partial = if isolated {
                    partial_output
                } else {
                    std::mem::take(&mut self.live_output)
                };
                self.interrupted_task_output = Some((
                    task_id,
                    format!("Error: Task runner stopped without a result\n{partial}"),
                ));
                self.status_message = format!("Error: Task runner failed — {err}");
            }
        }
        self.reload_or_report();
    }

    fn switch_tab(&mut self, tab: ActiveTab) {
        self.active_tab = tab;
        self.board_focus = BoardFocus::Board;
        self.jobs_monitor_focused = false;
        if matches!(
            self.input_mode,
            InputMode::ChatThreads
                | InputMode::FilesFilter
                | InputMode::FileEdit
                | InputMode::FileFind
                | InputMode::FilesGrep
        ) {
            self.input_mode = InputMode::Normal;
            self.files_editor.editing = false;
        }
        if tab == ActiveTab::Files {
            let root = self.project_root_for(&self.active_project_id);
            self.files_tree.refresh(&root);
        }
    }

    pub fn reload_after_external_editor(&mut self, path: &Path, message: String) {
        let root = self.project_root_for(&self.active_project_id);
        self.files_tree.refresh(&root);
        let _ = self.files_editor.open_file(&root, path);
        self.status_message = message;
    }

    fn focus_chat_threads_sidebar(&mut self) {
        self.chat_sidebar_collapsed = false;
        self.jobs_monitor_focused = false;
        self.chat_thread_index = self
            .visible_chat_threads()
            .iter()
            .position(|thread| self.active_chat_thread.as_deref() == Some(thread.id.as_str()))
            .map_or(0, |index| index + 1);
        self.input_mode = InputMode::ChatThreads;
        self.status_message =
            "Threads · ↑↓ select · Enter open · e rename · p pin · a archive · / search"
                .to_string();
    }

    fn scroll_chat_up(&mut self, lines: u16) {
        let max = self.chat_max_scroll.get();
        let cur = self.chat_scroll.unwrap_or(max).min(max);
        self.chat_scroll = Some(cur.saturating_sub(lines));
    }

    fn scroll_chat_down(&mut self, lines: u16) {
        let max = self.chat_max_scroll.get();
        if let Some(cur) = self.chat_scroll {
            let next = cur.saturating_add(lines);
            if next >= max {
                self.chat_scroll = None;
            } else {
                self.chat_scroll = Some(next);
            }
        }
    }

    fn leave_chat_input_preserving_draft(&mut self) {
        if self.input_mode == InputMode::ChatInput {
            self.input_mode = InputMode::Normal;
            self.jobs_monitor_focused = false;
            self.flush_chat_draft_or_report();
        }
    }

    fn handle_mouse_left_click(&mut self, col: u16, row: u16) -> bool {
        if self.timeline_open
            || !matches!(
                self.input_mode,
                InputMode::Normal
                    | InputMode::ChatInput
                    | InputMode::ChatThreads
                    | InputMode::ViewOutput
                    | InputMode::ViewLiveOutput
            )
        {
            return false;
        }
        let hit = self.ui_hit_map.borrow().clone();

        for (tab, rect) in &hit.header_tabs {
            if rect_contains(*rect, col, row) {
                self.leave_chat_input_preserving_draft();
                if matches!(
                    self.input_mode,
                    InputMode::ViewOutput | InputMode::ViewLiveOutput
                ) {
                    self.input_mode = InputMode::Normal;
                }
                self.switch_tab(*tab);
                return true;
            }
        }

        match self.active_tab {
            ActiveTab::Board if self.input_mode == InputMode::Normal => {
                for (idx, rect) in &hit.project_rows {
                    if rect_contains(*rect, col, row) {
                        self.selected_project_idx = *idx;
                        if let Some(proj) = self.projects.get(*idx).cloned() {
                            self.switch_project_context(proj.id);
                            self.live_output.clear();
                            self.board_focus = BoardFocus::Board;
                            self.status_message =
                                format!("Switched to project `{}` ({})", proj.name, proj.root_path);
                            self.reload_or_report();
                        }
                        return true;
                    }
                }
                if hit
                    .projects_sidebar
                    .is_some_and(|rect| rect_contains(rect, col, row))
                {
                    self.board_focus = BoardFocus::Sidebar;
                    return true;
                }
                for (c, r, rect) in &hit.board_cards {
                    if rect_contains(*rect, col, row) {
                        self.board_focus = BoardFocus::Board;
                        self.selected_col = *c;
                        self.selected_row = *r;
                        if !self.is_running() {
                            self.live_output.clear();
                        }
                        self.refresh_selected_task_output();
                        return true;
                    }
                }
                for (c, rect) in hit.board_columns.iter().enumerate() {
                    if rect.is_some_and(|r| rect_contains(r, col, row)) {
                        self.board_focus = BoardFocus::Board;
                        self.selected_col = c;
                        self.clamp_board_row();
                        if !self.is_running() {
                            self.live_output.clear();
                        }
                        self.refresh_selected_task_output();
                        return true;
                    }
                }
                if hit
                    .board_output_preview
                    .is_some_and(|rect| rect_contains(rect, col, row))
                {
                    self.board_focus = BoardFocus::Board;
                    self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                    return true;
                }
            }
            ActiveTab::Chat
                if matches!(
                    self.input_mode,
                    InputMode::Normal | InputMode::ChatInput | InputMode::ChatThreads
                ) =>
            {
                for (thread_idx, rect) in &hit.chat_thread_rows {
                    if rect_contains(*rect, col, row) {
                        self.leave_chat_input_preserving_draft();
                        self.chat_thread_index = *thread_idx;
                        let target = if *thread_idx == 0 {
                            None
                        } else {
                            self.visible_chat_threads()
                                .get(thread_idx - 1)
                                .map(|thread| thread.id.clone())
                        };
                        self.switch_chat_context(self.active_project_id.clone(), target);
                        self.input_mode = InputMode::Normal;
                        self.jobs_monitor_focused = false;
                        self.reload_or_report();
                        return true;
                    }
                }
                if hit
                    .chat_threads_sidebar
                    .is_some_and(|rect| rect_contains(rect, col, row))
                {
                    self.leave_chat_input_preserving_draft();
                    self.focus_chat_threads_sidebar();
                    return true;
                }
                if hit
                    .chat_input
                    .is_some_and(|rect| rect_contains(rect, col, row))
                {
                    self.jobs_monitor_focused = false;
                    if self.input_mode != InputMode::ChatInput {
                        self.enter_chat_input();
                    }
                    return true;
                }
                if hit
                    .chat_jobs_monitor
                    .is_some_and(|rect| rect_contains(rect, col, row))
                {
                    self.leave_chat_input_preserving_draft();
                    self.input_mode = InputMode::Normal;
                    self.jobs_monitor_focused = true;
                    return true;
                }
                if hit
                    .chat_transcript
                    .is_some_and(|rect| rect_contains(rect, col, row))
                {
                    self.leave_chat_input_preserving_draft();
                    self.input_mode = InputMode::Normal;
                    self.jobs_monitor_focused = false;
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    pub fn handle_mouse(&mut self, mouse: crossterm::event::MouseEvent) -> bool {
        use crossterm::event::{MouseButton, MouseEventKind};
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                self.mouse_selection = Some(((mouse.column, mouse.row), (mouse.column, mouse.row)));
                self.selected_screen_text.borrow_mut().clear();
                return self.handle_mouse_left_click(mouse.column, mouse.row);
            }
            MouseEventKind::Drag(MouseButton::Left) => {
                if let Some((anchor, _)) = self.mouse_selection {
                    self.mouse_selection = Some((anchor, (mouse.column, mouse.row)));
                    return true;
                }
                return false;
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if let Some((start, end)) = self.mouse_selection.take() {
                    if start != end {
                        let text = self.selected_screen_text.borrow().clone();
                        if !text.trim().is_empty() {
                            self.yank_to_clipboard("selection", &text);
                        }
                    }
                    self.selected_screen_text.borrow_mut().clear();
                    return true;
                }
                return false;
            }
            _ => {}
        }

        let step: u16 = 3;
        let is_up = match mouse.kind {
            MouseEventKind::ScrollUp => true,
            MouseEventKind::ScrollDown => false,
            _ => return false,
        };

        match self.input_mode {
            InputMode::ViewOutput | InputMode::ViewLiveOutput => {
                let last_scroll = self.output_last_scroll.get();
                if is_up {
                    self.output_follow_tail = false;
                    self.output_scroll = self.output_scroll.saturating_sub(usize::from(step));
                } else {
                    self.output_scroll = self
                        .output_scroll
                        .saturating_add(usize::from(step))
                        .min(last_scroll);
                    if self.output_scroll >= last_scroll {
                        self.output_follow_tail = true;
                    }
                }
                return true;
            }
            InputMode::Help => {
                if is_up {
                    self.help_scroll = self.help_scroll.saturating_sub(step);
                } else {
                    self.help_scroll = self.help_scroll.saturating_add(step);
                }
                return true;
            }
            InputMode::GoalList => {
                if is_up {
                    self.selected_goal_idx = self.selected_goal_idx.saturating_sub(1);
                } else if self.selected_goal_idx + 1 < self.goals.len() {
                    self.selected_goal_idx += 1;
                }
                return true;
            }
            InputMode::FilesGrep => {
                if is_up {
                    self.files_grep_selected = self.files_grep_selected.saturating_sub(1);
                } else if self.files_grep_selected + 1 < self.files_grep_results.len() {
                    self.files_grep_selected += 1;
                }
                return true;
            }
            InputMode::TaskDiff => {
                if self.task_diff_state.focus == crate::diff_view::DiffPaneFocus::Files {
                    if is_up {
                        self.task_diff_state.select_prev_file();
                    } else {
                        self.task_diff_state
                            .select_next_file(self.task_diff_parsed.files.len());
                    }
                } else if is_up {
                    self.task_diff_state.scroll = self
                        .task_diff_state
                        .scroll
                        .saturating_sub(usize::from(step));
                } else {
                    self.task_diff_state.scroll = self
                        .task_diff_state
                        .scroll
                        .saturating_add(usize::from(step));
                }
                return true;
            }
            InputMode::GoalDecision => {
                if self.goal_show_code_diff {
                    if self.goal_diff_state.focus == crate::diff_view::DiffPaneFocus::Files {
                        let count = crate::diff_view::ParsedDiff::parse(&self.goal_worktree_patch)
                            .files
                            .len();
                        if is_up {
                            self.goal_diff_state.select_prev_file();
                        } else {
                            self.goal_diff_state.select_next_file(count);
                        }
                    } else if is_up {
                        self.goal_diff_state.scroll = self
                            .goal_diff_state
                            .scroll
                            .saturating_sub(usize::from(step));
                    } else {
                        self.goal_diff_state.scroll = self
                            .goal_diff_state
                            .scroll
                            .saturating_add(usize::from(step));
                    }
                } else if is_up {
                    self.goal_modal_scroll = self.goal_modal_scroll.saturating_sub(step);
                } else {
                    self.goal_modal_scroll = self.goal_modal_scroll.saturating_add(step);
                }
                return true;
            }
            InputMode::ViewMemoryDetail => {
                if is_up {
                    self.memory_detail_scroll = self.memory_detail_scroll.saturating_sub(step);
                } else {
                    self.memory_detail_scroll = self.memory_detail_scroll.saturating_add(step);
                }
                return true;
            }
            InputMode::ChatInput | InputMode::Normal | InputMode::ChatThreads => {}
            _ => return false,
        }

        let hit = self.ui_hit_map.borrow().clone();
        match self.active_tab {
            ActiveTab::Chat => {
                let over_threads_sidebar = hit
                    .chat_threads_sidebar
                    .is_some_and(|rect| rect_contains(rect, mouse.column, mouse.row));
                let has_named_threads = !self.visible_chat_threads().is_empty();
                if over_threads_sidebar
                    && (self.input_mode == InputMode::ChatThreads || has_named_threads)
                {
                    let total = self.visible_chat_threads().len() + 1;
                    if is_up {
                        self.chat_thread_index = self.chat_thread_index.saturating_sub(1);
                    } else if self.chat_thread_index + 1 < total {
                        self.chat_thread_index += 1;
                    }
                } else if hit
                    .chat_jobs_monitor
                    .is_some_and(|rect| rect_contains(rect, mouse.column, mouse.row))
                    || (self.show_jobs_monitor && self.jobs_monitor_focused)
                {
                    if is_up {
                        self.job_manager.output_scroll =
                            self.job_manager.output_scroll.saturating_sub(step);
                    } else {
                        self.job_manager.output_scroll =
                            self.job_manager.output_scroll.saturating_add(step);
                    }
                } else if is_up {
                    self.scroll_chat_up(step);
                } else {
                    self.scroll_chat_down(step);
                }
                true
            }
            ActiveTab::Proposals => {
                if is_up {
                    self.proposal_diff_scroll = self.proposal_diff_scroll.saturating_sub(step);
                } else {
                    self.proposal_diff_scroll = self.proposal_diff_scroll.saturating_add(step);
                }
                true
            }
            ActiveTab::Board => {
                let over_sidebar = hit
                    .projects_sidebar
                    .is_some_and(|rect| rect_contains(rect, mouse.column, mouse.row));
                if over_sidebar || self.board_focus == BoardFocus::Sidebar {
                    if is_up {
                        self.selected_project_idx = self.selected_project_idx.saturating_sub(1);
                    } else if self.selected_project_idx + 1 < self.projects.len() {
                        self.selected_project_idx += 1;
                    }
                } else if is_up {
                    self.selected_row = self.selected_row.saturating_sub(1);
                    if !self.is_running() {
                        self.live_output.clear();
                    }
                    self.refresh_selected_task_output();
                } else {
                    let len = self.tasks_in_col(self.selected_col).len();
                    if self.selected_row + 1 < len {
                        self.selected_row += 1;
                        if !self.is_running() {
                            self.live_output.clear();
                        }
                        self.refresh_selected_task_output();
                    }
                }
                true
            }
            ActiveTab::Memory => {
                if is_up {
                    self.selected_memory_idx = self.selected_memory_idx.saturating_sub(1);
                } else if self.selected_memory_idx + 1 < self.memory_hubs.len() {
                    self.selected_memory_idx += 1;
                }
                true
            }
            ActiveTab::Files => {
                if self.files_sidebar_focused && !self.files_sidebar_collapsed {
                    if is_up {
                        self.files_tree.select_prev();
                    } else {
                        self.files_tree.select_next();
                    }
                } else if self.files_editor.show_diff {
                    if is_up {
                        self.files_editor.file_diff_state.scroll = self
                            .files_editor
                            .file_diff_state
                            .scroll
                            .saturating_sub(usize::from(step));
                    } else {
                        self.files_editor.file_diff_state.scroll = self
                            .files_editor
                            .file_diff_state
                            .scroll
                            .saturating_add(usize::from(step));
                    }
                } else if is_up {
                    self.files_editor.scroll_row = self
                        .files_editor
                        .scroll_row
                        .saturating_sub(usize::from(step));
                } else {
                    let max_r = self.files_editor.lines.len().saturating_sub(1);
                    self.files_editor.scroll_row = self
                        .files_editor
                        .scroll_row
                        .saturating_add(usize::from(step))
                        .min(max_r);
                }
                true
            }
            ActiveTab::RsiMetrics => {
                let count = self.filtered_metrics_runs().len();
                if is_up {
                    self.metrics_selected_run = self.metrics_selected_run.saturating_sub(1);
                } else if self.metrics_selected_run + 1 < count {
                    self.metrics_selected_run += 1;
                }
                true
            }
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if self.timeline_open {
            self.timeline_open = false;
            if matches!(key.code, KeyCode::Esc | KeyCode::Char('t')) {
                return;
            }
        }
        if key.code == KeyCode::Char('t')
            && key.modifiers.is_empty()
            && matches!(self.active_tab, ActiveTab::Board | ActiveTab::Chat)
            && matches!(
                self.input_mode,
                InputMode::Normal | InputMode::ViewOutput | InputMode::ViewLiveOutput
            )
        {
            self.timeline_open = true;
            return;
        }
        if self.input_mode == InputMode::Wiki {
            if let Err(e) = self.wiki_key(key) {
                self.status_message = e.to_string();
            }
            return;
        }
        if self.input_mode == InputMode::CommandPalette {
            self.handle_command_palette_key(key);
            return;
        }
        if key.code == KeyCode::Char('p')
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(
                self.input_mode,
                InputMode::Normal | InputMode::ChatInput | InputMode::ChatThreads
            )
        {
            self.open_command_palette();
            return;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if self.is_running() {
                self.cancel_active_run();
            } else {
                self.should_quit = true;
            }
            return;
        }

        if self.input_mode == InputMode::ProviderLimits {
            self.handle_provider_limits_key(key);
            return;
        }
        if self.input_mode == InputMode::ContextInspector {
            self.handle_context_inspector_key(key);
            return;
        }
        if key.code == KeyCode::Char('k')
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(
                self.input_mode,
                InputMode::Normal
                    | InputMode::ChatInput
                    | InputMode::ViewOutput
                    | InputMode::ViewLiveOutput
                    | InputMode::RunHistory
            )
        {
            if self.active_tab == ActiveTab::Board {
                let Some(task) = self
                    .output_task_id()
                    .and_then(|id| self.db.get_task(id).ok().flatten())
                else {
                    self.status_message = "Select a task to inspect".into();
                    return;
                };
                self.context_task = Some((task, "User requested a run from the Board".into()));
            } else if self.active_tab != ActiveTab::Chat {
                return;
            }
            self.open_context_inspector();
            return;
        }
        if key.code == KeyCode::Char('u')
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(
                self.input_mode,
                InputMode::Normal
                    | InputMode::ChatInput
                    | InputMode::ChatThreads
                    | InputMode::ViewOutput
                    | InputMode::RunHistory
                    | InputMode::ViewLiveOutput
                    | InputMode::GoalDecision
            )
        {
            self.open_provider_limits(self.input_mode);
            return;
        }
        if key.code == KeyCode::Char('r')
            && key.modifiers == KeyModifiers::CONTROL
            && self.active_tab == ActiveTab::Board
            && self.input_mode == InputMode::Normal
        {
            match self.db.agent_review_settings(&self.active_project_id) {
                Ok(mut settings) => {
                    settings.enabled = !settings.enabled;
                    match self
                        .db
                        .set_agent_review_settings(&self.active_project_id, &settings)
                    {
                        Ok(()) => {
                            self.status_message = if settings.enabled {
                                "Multi-agent review enabled: r runs isolated planner → implementer → Codex reviewer; Ctrl+R disables".into()
                            } else {
                                "Multi-agent review disabled for this project".into()
                            }
                        }
                        Err(err) => {
                            self.status_message = format!("Could not save review settings: {err}")
                        }
                    }
                }
                Err(err) => self.status_message = format!("Could not read review settings: {err}"),
            }
            return;
        }

        // Ctrl+V pastes clipboard image (PNG/TIFF), copied Finder file, or plain text
        if key.code == KeyCode::Char('v') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.paste_from_os_clipboard();
            return;
        }

        if key.code == KeyCode::Char('g')
            && key.modifiers == KeyModifiers::CONTROL
            && matches!(self.input_mode, InputMode::Normal | InputMode::ChatInput)
        {
            self.open_attention();
            return;
        }

        match self.input_mode {
            InputMode::NewTaskTitle => {
                self.handle_input_key(key);
                return;
            }
            InputMode::EditTaskTitle | InputMode::EditTaskDescription => {
                self.handle_edit_task_key(key);
                return;
            }
            InputMode::EditTaskDependencies => {
                self.handle_task_dependencies_key(key);
                return;
            }
            InputMode::ConfirmDeleteTask => {
                self.handle_confirm_delete_task_key(key);
                return;
            }
            InputMode::SelectModel => {
                self.handle_select_model_key(key);
                return;
            }
            InputMode::CustomModelInput => {
                self.handle_custom_model_key(key);
                return;
            }
            InputMode::SelectSkill => {
                self.handle_select_skill_key(key);
                return;
            }
            InputMode::NewProjectName => {
                self.handle_new_project_name_key(key);
                return;
            }
            InputMode::NewProjectPath => {
                self.handle_new_project_path_key(key);
                return;
            }
            InputMode::TaskDiff | InputMode::TaskRevision => {
                self.handle_task_review_key(key);
                return;
            }
            InputMode::RunHistory => {
                self.handle_run_history_key(key);
                return;
            }
            InputMode::ViewOutput | InputMode::ViewLiveOutput => {
                self.handle_view_output_key(key);
                return;
            }
            InputMode::Help => {
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('?') => {
                        self.input_mode = self.help_return_mode;
                    }
                    KeyCode::Char('j') | KeyCode::Down => {
                        self.help_scroll = self.help_scroll.saturating_add(1);
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        self.help_scroll = self.help_scroll.saturating_sub(1);
                    }
                    KeyCode::PageDown => {
                        self.help_scroll = self.help_scroll.saturating_add(8);
                    }
                    KeyCode::PageUp => {
                        self.help_scroll = self.help_scroll.saturating_sub(8);
                    }
                    KeyCode::Char('g') | KeyCode::Home => {
                        self.help_scroll = 0;
                    }
                    _ => {}
                }
                return;
            }
            InputMode::ChatThreads
            | InputMode::NewChatThread
            | InputMode::RenameChatThread
            | InputMode::SearchChatThreads => {
                self.handle_chat_threads_key(key);
                return;
            }
            InputMode::ChatInput => {
                self.handle_chat_input_key(key);
                return;
            }
            InputMode::Attention => {
                self.handle_attention_key(key);
                return;
            }
            InputMode::AskUserChoice => {
                self.handle_ask_user_choice_key(key);
                return;
            }
            InputMode::AskUserOtherInput => {
                self.handle_ask_user_other_key(key);
                return;
            }
            InputMode::ViewMemoryDetail => {
                self.handle_view_memory_detail_key(key);
                return;
            }
            InputMode::MemorySearch => {
                match key.code {
                    KeyCode::Esc => {
                        self.clear_input();
                        self.memory_filter.clear();
                        self.selected_memory_idx = 0;
                        self.input_mode = InputMode::Normal;
                        self.status_message = "Cleared memory search".into();
                    }
                    KeyCode::Enter => {
                        self.memory_filter = self.input_buffer.clone();
                        self.selected_memory_idx = 0;
                        self.input_mode = InputMode::Normal;
                    }
                    _ => {
                        self.edit_input_key(key);
                        self.memory_filter = self.input_buffer.clone();
                        self.selected_memory_idx = 0;
                    }
                }
                return;
            }
            InputMode::ConfirmDeleteMemory => {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                        self.input_mode = InputMode::Normal;
                        self.delete_selected_memory_node();
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        self.input_mode = self.memory_confirm_return;
                        self.status_message = "Cancelled memory deletion".to_string();
                    }
                    _ => {}
                }
                return;
            }
            InputMode::ConfirmPromoteMemory => {
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                        self.input_mode = InputMode::Normal;
                        self.approve_selected_memory_node();
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        self.input_mode = self.memory_confirm_return;
                        self.status_message =
                            "Cancelled memory promotion (no files written)".to_string();
                    }
                    _ => {}
                }
                return;
            }
            InputMode::AttachFileInput => {
                self.handle_attach_file_key(key);
                return;
            }
            InputMode::NewProposalCategory => {
                self.handle_new_proposal_category_key(key);
                return;
            }
            InputMode::NewProposalTitle => {
                self.handle_new_proposal_title_key(key);
                return;
            }
            InputMode::NewProposalRule => {
                self.handle_new_proposal_rule_key(key);
                return;
            }
            InputMode::NewGoldenTitle => {
                self.handle_new_golden_title_key(key);
                return;
            }
            InputMode::NewGoldenPrompt => {
                self.handle_new_golden_prompt_key(key);
                return;
            }
            InputMode::NewGoalTitle => {
                self.handle_new_goal_title_key(key);
                return;
            }
            InputMode::NewGoalObjective => {
                self.handle_goal_authoring_field_key(key, false, 0);
                return;
            }
            InputMode::NewGoalScope => {
                self.handle_goal_authoring_field_key(key, false, 1);
                return;
            }
            InputMode::NewGoalOutOfScope => {
                self.handle_goal_authoring_field_key(key, false, 2);
                return;
            }
            InputMode::NewGoalVerifyCmd => {
                self.handle_new_goal_verify_cmd_key(key);
                return;
            }
            InputMode::EditGoalTitle => {
                self.handle_edit_goal_title_key(key);
                return;
            }
            InputMode::EditGoalObjective => {
                self.handle_goal_authoring_field_key(key, true, 0);
                return;
            }
            InputMode::EditGoalScope => {
                self.handle_goal_authoring_field_key(key, true, 1);
                return;
            }
            InputMode::EditGoalOutOfScope => {
                self.handle_goal_authoring_field_key(key, true, 2);
                return;
            }
            InputMode::EditGoalVerifyCmd => {
                self.handle_edit_goal_verify_cmd_key(key);
                return;
            }
            InputMode::ConfirmDeleteGoal => {
                self.handle_confirm_delete_goal_key(key);
                return;
            }
            InputMode::GoalList => {
                self.handle_goal_list_key(key);
                return;
            }
            InputMode::GoalDecision => {
                self.handle_goal_decision_key(key);
                return;
            }
            InputMode::GoalCriteria => {
                self.handle_goal_criteria_key(key);
                return;
            }
            InputMode::GoalCriterionAdd => {
                self.handle_goal_criterion_add_key(key);
                return;
            }
            InputMode::FilesFilter => {
                self.handle_files_filter_key(key);
                return;
            }
            InputMode::FileEdit => {
                self.handle_file_edit_key(key);
                return;
            }
            InputMode::FileFind => {
                self.handle_file_find_key(key);
                return;
            }
            InputMode::FilesGrep => {
                self.handle_files_grep_key(key);
                return;
            }
            InputMode::SubtasksManager => {
                self.handle_subtasks_manager_key(key);
                return;
            }
            InputMode::NewSubtaskTitle => {
                self.handle_new_subtask_title_key(key);
                return;
            }
            InputMode::NewSubtaskDescription => {
                self.handle_new_subtask_description_key(key);
                return;
            }
            InputMode::EditSubtaskTitle => {
                self.handle_edit_subtask_title_key(key);
                return;
            }
            InputMode::EditSubtaskDescription => {
                self.handle_edit_subtask_description_key(key);
                return;
            }
            InputMode::ConfirmDeleteSubtask => {
                self.handle_confirm_delete_subtask_key(key);
                return;
            }
            InputMode::PlanEditor => {
                self.handle_plan_editor_key(key);
                return;
            }
            InputMode::PlanStepEdit => {
                self.handle_plan_step_edit_key(key);
                return;
            }
            InputMode::Normal => {}
            InputMode::Wiki => return,
            InputMode::CommandPalette | InputMode::ProviderLimits | InputMode::ContextInspector => {
                return;
            }
        }

        match key.code {
            KeyCode::Char('!') => self.open_attention(),
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('?') => {
                self.help_return_mode = self.input_mode;
                self.help_scroll = 0;
                self.input_mode = InputMode::Help;
            }
            KeyCode::Char('1') => self.switch_tab(ActiveTab::Board),
            KeyCode::Char('2') => self.switch_tab(ActiveTab::RsiMetrics),
            KeyCode::Char('3') => self.switch_tab(ActiveTab::Proposals),
            KeyCode::Char('4') => self.switch_tab(ActiveTab::Memory),
            KeyCode::Char('5') => self.switch_tab(ActiveTab::Chat),
            KeyCode::Char('6') => self.switch_tab(ActiveTab::Files),
            KeyCode::Char('c') => {
                self.switch_tab(ActiveTab::Chat);
                self.enter_chat_input();
            }
            KeyCode::Tab => self.switch_tab(self.active_tab.next()),
            KeyCode::BackTab => self.switch_tab(self.active_tab.prev()),
            KeyCode::Char('P') => self.open_new_project_modal(),
            KeyCode::Char('R') => self.trigger_retro(),
            KeyCode::Char('u') => self.trigger_rollback(),
            KeyCode::Char('x') if self.active_tab == ActiveTab::Board => self.cancel_task_run(),
            KeyCode::Char('x') if self.active_tab == ActiveTab::Chat => {
                if self.show_jobs_monitor && self.jobs_monitor_focused {
                    self.handle_chat_tab_key(key);
                } else if self.is_active_project_chat_running() {
                    self.cancel_chat_run();
                }
            }
            KeyCode::Char('x') => self.cancel_active_run(),
            _ => match self.active_tab {
                ActiveTab::Board => self.handle_board_key(key),
                ActiveTab::Proposals => self.handle_proposals_key(key),
                ActiveTab::Chat => self.handle_chat_tab_key(key),
                ActiveTab::Memory => self.handle_memory_tab_key(key),
                ActiveTab::Files => self.handle_files_tab_key(key),
                ActiveTab::RsiMetrics => self.handle_metrics_tab_key(key),
            },
        }
    }

    fn handle_input_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.pending_handoff_attachment = None;
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled new task".to_string();
            }
            KeyCode::Tab => {
                let title = self.input_buffer.trim().to_string();
                if title.is_empty() {
                    self.status_message = "Type a task title before opening Details".into();
                    return;
                }
                let handoff_file = self.pending_handoff_attachment.take();
                let (def_agent, def_model) = self
                    .db
                    .get_project_defaults(&self.active_project_id)
                    .unwrap_or_else(|_| (self.chat_agent.clone(), self.chat_model.clone()));
                let mut task = Task::new(title, "", def_agent, "implementer");
                task.model = def_model;
                task.project_id = self.active_project_id.clone();
                if let Some(rel_path) = handoff_file {
                    task.attachments.push(rel_path);
                }
                self.editing_task = Some(task);
                self.editing_task_is_new = true;
                self.clear_input();
                self.input_mode = InputMode::EditTaskDescription;
                self.status_message =
                    "New Task Details — enter brief/description · Enter save · Esc cancel".into();
            }
            KeyCode::Enter => {
                let title = self.input_buffer.trim().to_string();
                let handoff_file = self.pending_handoff_attachment.take();
                self.clear_input();
                self.input_mode = InputMode::Normal;
                if !title.is_empty() {
                    let (def_agent, def_model) = self
                        .db
                        .get_project_defaults(&self.active_project_id)
                        .unwrap_or_else(|_| (self.chat_agent.clone(), self.chat_model.clone()));
                    let mut task = Task::new(title, "", def_agent, "implementer");
                    task.model = def_model;
                    task.project_id = self.active_project_id.clone();
                    if let Some(rel_path) = handoff_file {
                        task.attachments.push(rel_path);
                    }
                    match self.db.insert_task(&task) {
                        Ok(()) => {
                            self.status_message = format!("Created task `{}`", task.title);
                            self.reload_or_report();
                        }
                        Err(err) => self.status_message = format!("DB error: {err}"),
                    }
                }
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn open_new_project_modal(&mut self) {
        self.clear_input();
        self.pending_project_name.clear();
        self.input_mode = InputMode::NewProjectName;
        self.status_message =
            "New Project — type project name and press Enter (Esc to cancel)".to_string();
    }

    fn handle_new_project_name_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled new project".to_string();
            }
            KeyCode::Enter => {
                let name = self.input_buffer.trim().to_string();
                if name.is_empty() {
                    self.input_mode = InputMode::Normal;
                    return;
                }
                let default_path = self.project_root.join(&name);
                self.pending_project_name = name;
                self.set_input(default_path.to_string_lossy().to_string());
                self.input_mode = InputMode::NewProjectPath;
                self.status_message =
                    "New Project — confirm/edit directory path and press Enter".to_string();
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_new_project_path_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.pending_project_name.clear();
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled new project".to_string();
            }
            KeyCode::Enter => {
                let path_str = self.input_buffer.trim().to_string();
                let name = self.pending_project_name.trim().to_string();
                self.clear_input();
                self.pending_project_name.clear();
                self.input_mode = InputMode::Normal;
                if name.is_empty() || path_str.is_empty() {
                    return;
                }
                let target_dir = Path::new(&path_str);
                if let Err(err) = fs::create_dir_all(target_dir) {
                    self.status_message = format!("Failed creating project dir: {err}");
                    return;
                }
                let project = Project::new(name, path_str);
                match self.db.insert_project(&project) {
                    Ok(()) => {
                        self.switch_project_context(project.id.clone());
                        self.live_output.clear();
                        self.status_message =
                            format!("Created & switched to project `{}`", project.name);
                        self.reload_or_report();
                        if let Some(idx) = self
                            .projects
                            .iter()
                            .position(|p| p.id == self.active_project_id)
                        {
                            self.selected_project_idx = idx;
                        }
                    }
                    Err(err) => self.status_message = format!("DB error creating project: {err}"),
                }
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn approvable_attempt(&self) -> Option<(Task, RunRecord)> {
        let pinned = matches!(
            self.input_mode,
            InputMode::ViewOutput | InputMode::TaskDiff | InputMode::TaskRevision
        );
        let task = if pinned {
            let id = self.output_view_task_id.as_deref()?;
            self.tasks.iter().find(|task| task.id == id)?
        } else {
            self.selected_task()?
        };
        if task.kind != TaskKind::Task
            || task.status != TaskStatus::Review
            || self.is_task_running(&task.id)
            || self.input_mode == InputMode::ViewLiveOutput
            || self
                .interrupted_task_output
                .as_ref()
                .is_some_and(|(id, _)| *id == task.id)
        {
            return None;
        }
        let run = self.db.latest_run_for_task(&task.id).ok().flatten()?;
        (run.status == RunStatus::Passed
            && (!pinned
                || self
                    .output_view_run
                    .as_ref()
                    .is_some_and(|view| view.id == run.id)))
        .then(|| (task.clone(), run))
    }

    pub fn can_approve_task(&self) -> bool {
        self.approvable_attempt().is_some()
    }

    fn approve_selected_task(&mut self) {
        let Some((task, run)) = self.approvable_attempt() else {
            self.status_message =
                "Approval requires the latest passed attempt on a Review task".into();
            return;
        };
        let result = self.db.approve_review_run_with(&task.id, &run.id, || {
            self.integrate_review_run(&task, &run.id).map(|_| ())
        });
        match result {
            Ok(true) => {
                self.status_message = format!(
                    "Approved `{}` → Done · W on Done to write a wiki note",
                    task.title
                );
                self.live_output.clear();
                self.input_mode = InputMode::Normal;
                self.reload_or_report();
            }
            Ok(false) => {
                self.status_message = "Approval unavailable: task or latest run changed".into();
                self.input_mode = InputMode::Normal;
                self.reload_or_report();
            }
            Err(err) => self.status_message = format!("Approval failed: {err}"),
        }
    }

    fn open_task_editor(&mut self) {
        let Some(task) = self
            .selected_task()
            .filter(|t| t.kind == TaskKind::Task)
            .cloned()
        else {
            self.status_message = "Select a regular task to edit".into();
            return;
        };
        self.set_input(task.title.clone());
        self.editing_task = Some(task);
        self.input_mode = InputMode::EditTaskTitle;
        self.status_message = "Edit task title".into();
    }

    fn handle_edit_task_key(&mut self, key: KeyEvent) {
        let Some(task) = self.editing_task.as_mut() else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.status_message = "Task edits cancelled".into(),
            KeyCode::Enter if self.input_mode == InputMode::EditTaskTitle => {
                let title = self.input_buffer.trim();
                if title.is_empty() {
                    self.status_message = "Task title is required".into();
                    return;
                }
                task.title = title.to_string();
                let description = std::mem::take(&mut task.description);
                self.set_input(description);
                self.input_mode = InputMode::EditTaskDescription;
                self.status_message = "Edit task description".into();
                return;
            }
            KeyCode::Enter => {
                if self.editing_task_is_new {
                    task.description = self.input_buffer.clone();
                    match self.db.insert_task(task) {
                        Ok(()) => self.status_message = format!("Created task `{}`", task.title),
                        Err(err) => {
                            self.status_message = format!("Create failed: {err}");
                            return;
                        }
                    }
                } else {
                    match self
                        .db
                        .update_task_text(&task.id, &task.title, &self.input_buffer)
                    {
                        Ok(true) => self.status_message = format!("Saved `{}`", task.title),
                        Ok(false) => self.status_message = "Task no longer available".into(),
                        Err(err) => {
                            self.status_message = format!("Save failed: {err}");
                            return;
                        }
                    }
                }
                self.reload_or_report();
            }
            _ => {
                self.edit_input_key(key);
                return;
            }
        }
        self.editing_task = None;
        self.editing_task_is_new = false;
        self.clear_input();
        self.input_mode = InputMode::Normal;
    }

    fn handle_view_output_key(&mut self, key: KeyEvent) {
        let last_scroll = self.output_last_scroll.get();
        if self.output_follow_tail {
            self.output_scroll = last_scroll;
        }
        self.output_scroll = self.output_scroll.min(last_scroll);
        match key.code {
            KeyCode::Char('D') if self.input_mode == InputMode::ViewOutput => {
                if let Some(run) = &self.output_view_run {
                    self.task_review_diff = match self.review_run_diff(&run.id) {
                        Ok(Some(patch)) if !patch.is_empty() => patch
                            .chars()
                            .map(|ch| match ch {
                                '\n' | '\r' | '\t' => ch,
                                ch if ch.is_control() => '�',
                                ch => ch,
                            })
                            .collect(),
                        Ok(Some(_)) => "This attempt produced no file changes.".into(),
                        Ok(None) => "No file changes were captured for this attempt.".into(),
                        Err(err) => format!("Error loading changes: {err}"),
                    };
                    let (ranges, summary) = crate::task_review::index_patch(&self.task_review_diff);
                    self.task_review_lines = ranges;
                    self.task_review_summary = summary;
                    self.task_review_scroll = 0;
                    self.task_diff_parsed =
                        crate::diff_view::ParsedDiff::parse(&self.task_review_diff);
                    self.task_diff_state.reset();
                    self.input_mode = InputMode::TaskDiff;
                }
            }
            KeyCode::Char('H') if self.input_mode == InputMode::ViewOutput => {
                self.open_run_history()
            }
            KeyCode::Char('v') if key.modifiers.is_empty() => {
                self.show_raw_output = !self.show_raw_output;
            }
            KeyCode::Char('y') if key.modifiers.is_empty() => self.yank_task_output(),
            KeyCode::Char('x')
                if key.modifiers.is_empty() && self.input_mode == InputMode::ViewLiveOutput =>
            {
                self.cancel_task_run();
            }
            KeyCode::Char('a') if key.modifiers.is_empty() => self.approve_selected_task(),
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('o') => {
                self.input_mode = InputMode::Normal;
                self.refresh_selected_task_output();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.output_scroll = self.output_scroll.saturating_add(1).min(last_scroll);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.output_follow_tail = false;
                self.output_scroll = self.output_scroll.saturating_sub(1);
            }
            KeyCode::PageDown => {
                self.output_scroll = self.output_scroll.saturating_add(12).min(last_scroll);
            }
            KeyCode::PageUp => {
                self.output_follow_tail = false;
                self.output_scroll = self.output_scroll.saturating_sub(12);
            }
            KeyCode::Char('g') => {
                self.output_follow_tail = false;
                self.output_scroll = 0;
            }
            KeyCode::Char('G') => {
                self.output_follow_tail = true;
            }
            _ => {}
        }
    }

    fn handle_task_review_key(&mut self, key: KeyEvent) {
        if self.input_mode == InputMode::TaskRevision {
            match key.code {
                KeyCode::Esc => self.input_mode = InputMode::TaskDiff,
                KeyCode::Enter if !self.input_buffer.trim().is_empty() => {
                    let Some((task, run)) = self.approvable_attempt() else {
                        self.status_message = "Review changed since opening this attempt".into();
                        return;
                    };
                    match self
                        .db
                        .request_task_revision(&task.id, &run.id, self.input_buffer.trim())
                    {
                        Ok(true) => {
                            self.clear_input();
                            self.input_mode = InputMode::Normal;
                            self.reload_or_report();
                            self.status_message = format!(
                                "Changes requested for {} · retry from Backlog",
                                task.title
                            );
                        }
                        Ok(false) => {
                            self.status_message = "Review changed since opening this attempt".into()
                        }
                        Err(err) => self.status_message = format!("Error saving feedback: {err}"),
                    }
                }
                _ => {
                    self.edit_input_key(key);
                }
            }
            return;
        }
        let max_scroll = self.task_review_lines.len().saturating_sub(1);
        match key.code {
            KeyCode::Char('y') => {
                let diff = self.task_review_diff.clone();
                self.yank_to_clipboard("Task diff", &diff);
            }
            KeyCode::Esc | KeyCode::Char('D') => self.input_mode = InputMode::ViewOutput,
            KeyCode::Char('a') => self.approve_selected_task(),
            KeyCode::Char('r') if self.can_approve_task() => {
                self.clear_input();
                self.input_mode = InputMode::TaskRevision;
            }
            KeyCode::Char('s') => self.task_diff_state.toggle_mode(),
            KeyCode::Tab => self.task_diff_state.toggle_focus(),
            KeyCode::Char('h') | KeyCode::Left => {
                self.task_diff_state.focus = crate::diff_view::DiffPaneFocus::Files;
            }
            KeyCode::Char('l') | KeyCode::Right => {
                self.task_diff_state.focus = crate::diff_view::DiffPaneFocus::Patch;
            }
            KeyCode::Char(']') => self.task_diff_state.jump_next_hunk(&self.task_diff_parsed),
            KeyCode::Char('[') => self.task_diff_state.jump_prev_hunk(&self.task_diff_parsed),
            KeyCode::Down | KeyCode::Char('j') => {
                if self.task_diff_state.focus == crate::diff_view::DiffPaneFocus::Files {
                    self.task_diff_state
                        .select_next_file(self.task_diff_parsed.files.len());
                } else {
                    self.task_diff_state.scroll = self.task_diff_state.scroll.saturating_add(1);
                    self.task_review_scroll =
                        self.task_review_scroll.saturating_add(1).min(max_scroll);
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.task_diff_state.focus == crate::diff_view::DiffPaneFocus::Files {
                    self.task_diff_state.select_prev_file();
                } else {
                    self.task_diff_state.scroll = self.task_diff_state.scroll.saturating_sub(1);
                    self.task_review_scroll = self.task_review_scroll.saturating_sub(1);
                }
            }
            KeyCode::PageDown => {
                self.task_diff_state.scroll = self.task_diff_state.scroll.saturating_add(10);
                self.task_review_scroll =
                    self.task_review_scroll.saturating_add(10).min(max_scroll);
            }
            KeyCode::PageUp => {
                self.task_diff_state.scroll = self.task_diff_state.scroll.saturating_sub(10);
                self.task_review_scroll = self.task_review_scroll.saturating_sub(10);
            }
            _ => {}
        }
    }

    fn handle_confirm_delete_task_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                self.input_mode = InputMode::Normal;
                if let Some(task) = self.selected_task().cloned() {
                    match self.db.delete_task(&task.id) {
                        Ok(()) => {
                            self.live_output.clear();
                            self.status_message = format!("Deleted task `{}`", task.title);
                            self.reload_or_report();
                        }
                        Err(err) => self.status_message = format!("DB error deleting task: {err}"),
                    }
                }
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled delete task".to_string();
            }
            _ => {}
        }
    }

    fn handle_board_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Char('W') && self.board_focus == BoardFocus::Board {
            if let Err(e) = self.open_wiki() {
                self.status_message = e.to_string();
            }
            return;
        }
        if key.code == KeyCode::Char('b') {
            self.sidebar_collapsed = !self.sidebar_collapsed;
            if self.sidebar_collapsed {
                self.board_focus = BoardFocus::Board;
                self.status_message = "Sidebar collapsed (press b to expand)".to_string();
            } else {
                self.status_message =
                    "Sidebar expanded (press s to focus, b to collapse)".to_string();
            }
            return;
        }

        if key.code == KeyCode::Char('s') {
            if self.sidebar_collapsed {
                self.sidebar_collapsed = false;
                self.board_focus = BoardFocus::Sidebar;
            } else {
                self.board_focus = match self.board_focus {
                    BoardFocus::Board => BoardFocus::Sidebar,
                    BoardFocus::Sidebar => BoardFocus::Board,
                };
            }
            self.status_message = match self.board_focus {
                BoardFocus::Sidebar => {
                    "Sidebar focused — ↑↓/jk select, Enter open, n new project, b hide, s/Esc/→ Board".to_string()
                }
                BoardFocus::Board => "Board focused".to_string(),
            };
            return;
        }

        if self.board_focus == BoardFocus::Sidebar {
            match key.code {
                KeyCode::Char('j') | KeyCode::Down => {
                    if self.selected_project_idx + 1 < self.projects.len() {
                        self.selected_project_idx += 1;
                    }
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    self.selected_project_idx = self.selected_project_idx.saturating_sub(1);
                }
                KeyCode::Char('n') | KeyCode::Char('P') => {
                    self.open_new_project_modal();
                }
                KeyCode::Enter => {
                    if let Some(proj) = self.projects.get(self.selected_project_idx).cloned() {
                        self.switch_project_context(proj.id);
                        self.live_output.clear();
                        self.board_focus = BoardFocus::Board;
                        self.status_message =
                            format!("Switched to project `{}` ({})", proj.name, proj.root_path);
                        self.reload_or_report();
                    }
                }
                KeyCode::Char('l') | KeyCode::Right | KeyCode::Esc => {
                    self.board_focus = BoardFocus::Board;
                }
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Char('Q') => self.toggle_selected_task_queue(),
            KeyCode::Char('d') if key.modifiers == KeyModifiers::CONTROL => {
                self.open_task_dependencies();
            }
            KeyCode::Char('h') | KeyCode::Left => {
                self.selected_col = self.selected_col.saturating_sub(1);
                self.clamp_board_row();
                if !self.is_running() {
                    self.live_output.clear();
                }
                self.refresh_selected_task_output();
            }
            KeyCode::Char('l') | KeyCode::Right => {
                if self.selected_col + 1 < TaskStatus::ALL.len() {
                    self.selected_col += 1;
                }
                self.clamp_board_row();
                if !self.is_running() {
                    self.live_output.clear();
                }
                self.refresh_selected_task_output();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                let len = self.tasks_in_col(self.selected_col).len();
                if self.selected_row + 1 < len {
                    self.selected_row += 1;
                    if !self.is_running() {
                        self.live_output.clear();
                    }
                    self.refresh_selected_task_output();
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.selected_row = self.selected_row.saturating_sub(1);
                if !self.is_running() {
                    self.live_output.clear();
                }
                self.refresh_selected_task_output();
            }
            KeyCode::Char('n') => {
                self.clear_input();
                self.input_mode = InputMode::NewTaskTitle;
                self.status_message =
                    "Type new task title and press Enter (Esc to cancel)".to_string();
            }
            KeyCode::Char(']') => {
                if let Some(task) = self.selected_task().cloned() {
                    let next = task.status.next();
                    if task.kind == TaskKind::Task && task.status == TaskStatus::Review {
                        self.approve_selected_task();
                        return;
                    }
                    match self.db.update_task_status(&task.id, next) {
                        Ok(()) => {
                            self.status_message =
                                format!("Moved `{}` -> {}", task.title, next.label());
                            self.reload_or_report();
                        }
                        Err(err) => self.status_message = format!("DB error: {err}"),
                    }
                }
            }
            KeyCode::Char('[') => {
                if let Some(task) = self.selected_task().cloned() {
                    let prev = task.status.prev();
                    match self.db.update_task_status(&task.id, prev) {
                        Ok(()) => {
                            self.status_message =
                                format!("Moved `{}` -> {}", task.title, prev.label());
                            self.reload_or_report();
                        }
                        Err(err) => self.status_message = format!("DB error: {err}"),
                    }
                }
            }
            KeyCode::Enter | KeyCode::Char('o') => {
                self.output_scroll = 0;
                self.output_follow_tail = true;
                self.show_raw_output = false;
                self.output_view_task_id = self.selected_task().map(|task| task.id.clone());
                self.output_view_run = self
                    .output_view_task_id
                    .as_deref()
                    .and_then(|id| self.db.latest_run_for_task(id).ok().flatten());
                self.output_view_is_latest = true;
                self.output_view_task_title = self
                    .selected_task()
                    .map(|task| task.title.clone())
                    .unwrap_or_default();
                self.input_mode = if self.is_selected_task_running() {
                    InputMode::ViewLiveOutput
                } else {
                    InputMode::ViewOutput
                };
            }
            KeyCode::Char('a') if key.modifiers.is_empty() => self.approve_selected_task(),
            KeyCode::Char('e') if key.modifiers.is_empty() => self.open_task_editor(),
            KeyCode::Char('y') if key.modifiers.is_empty() => self.yank_task_output(),
            KeyCode::Char('T') => self.open_subtasks_manager(),
            KeyCode::Char('r') => self.spawn_selected_task(),
            KeyCode::Char('A') => self.cycle_selected_task_agent(),
            KeyCode::Char('m') => self.open_model_picker(false),
            KeyCode::Char('S') => self.open_skill_picker(),
            KeyCode::Char('f') => self.open_attach_file_modal(false),
            KeyCode::Char('G') => {
                self.clear_input();
                self.pending_goal_title.clear();
                self.input_mode = InputMode::NewGoalTitle;
                self.status_message = "New Goal — enter title".to_string();
            }
            KeyCode::Char('p') => {
                if let Some(flags) = &self.goal_flags {
                    flags.pause.store(true, Ordering::Relaxed);
                    self.status_message = "Pause requested for active Goal RSI loop...".to_string();
                }
            }
            KeyCode::Char('V') => {
                self.reload_or_report();
                if let Some(goal) = self.active_goal().cloned() {
                    self.open_goal_panel(PinnedGoalDecision::from_goal(&goal));
                } else {
                    self.status_message = "No Goal registered (press G to create one)".to_string();
                }
            }
            KeyCode::Char('L') => {
                self.open_goal_list();
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if let Some(title) = self.selected_task().map(|t| t.title.clone()) {
                    self.input_mode = InputMode::ConfirmDeleteTask;
                    self.status_message =
                        format!("Delete task `{title}`? Press y/Enter to confirm, n/Esc to cancel");
                } else {
                    self.status_message = "No task selected to delete".to_string();
                }
            }
            _ => {}
        }
    }

    fn cycle_selected_task_agent(&mut self) {
        let Some(task) = self.selected_task().cloned() else {
            self.status_message = "No task selected".to_string();
            return;
        };
        let next = next_agent(&task.assigned_agent);
        match self.db.update_task_agent_model(&task.id, next, "") {
            Ok(()) => {
                let _ = self.db.set_project_defaults(&task.project_id, next, "");
                self.status_message =
                    format!("Switched `{}` agent -> {next} (default model)", task.title);
                self.reload_or_report();
            }
            Err(err) => self.status_message = format!("DB error: {err}"),
        }
    }

    fn open_model_picker(&mut self, for_chat: bool) {
        let (agent, current_model, label) = if for_chat {
            (
                self.chat_agent.clone(),
                self.chat_model.clone(),
                "Chat Orchestrator".to_string(),
            )
        } else {
            let Some(task) = self.selected_task().cloned() else {
                self.status_message = "No task selected".to_string();
                return;
            };
            (task.assigned_agent, task.model, task.title)
        };
        let options = load_models_for_agent(&self.project_root, &agent);
        let initial_idx = options
            .iter()
            .position(|m| m == &current_model)
            .unwrap_or(0);
        self.model_options = options;
        self.selected_model_idx = initial_idx;
        self.model_picker_for_chat = for_chat;
        self.input_mode = InputMode::SelectModel;
        self.status_message =
            format!("Select model for {agent} (`{label}`) — j/k move, Enter confirm, Esc cancel");
    }

    fn open_skill_picker(&mut self) {
        let Some(task) = self.selected_task().cloned() else {
            self.status_message = "No task selected".to_string();
            return;
        };
        let skills = discover_skills(&self.project_root);
        let initial_idx = skills
            .iter()
            .position(|s| s.name == task.skill)
            .map(|i| i + 1)
            .unwrap_or(0);
        self.skill_options = skills;
        self.selected_skill_idx = initial_idx;
        self.input_mode = InputMode::SelectSkill;
        self.status_message = format!(
            "Select skill for `{}` — j/k move, Enter assign, Esc cancel",
            task.title
        );
    }

    fn handle_select_skill_key(&mut self, key: KeyEvent) {
        let total = self.skill_options.len() + 1;
        match key.code {
            KeyCode::Esc => {
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled skill selection".to_string();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.selected_skill_idx + 1 < total {
                    self.selected_skill_idx += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.selected_skill_idx = self.selected_skill_idx.saturating_sub(1);
            }
            KeyCode::Enter => {
                let chosen = if self.selected_skill_idx == 0 {
                    String::new()
                } else {
                    self.skill_options
                        .get(self.selected_skill_idx - 1)
                        .map(|s| s.name.clone())
                        .unwrap_or_default()
                };
                self.input_mode = InputMode::Normal;
                if let Some(task) = self.selected_task().cloned() {
                    match self.db.update_task_skill(&task.id, &chosen) {
                        Ok(()) => {
                            let label = if chosen.is_empty() {
                                "none"
                            } else {
                                chosen.as_str()
                            };
                            self.status_message = format!("Set `{}` skill -> {label}", task.title);
                            self.reload_or_report();
                        }
                        Err(err) => self.status_message = format!("DB error: {err}"),
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_select_model_key(&mut self, key: KeyEvent) {
        // Total rows = model_options.len() + 1 ("Custom...")
        let total = self.model_options.len() + 1;
        match key.code {
            KeyCode::Esc => {
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled model selection".to_string();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.selected_model_idx + 1 < total {
                    self.selected_model_idx += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.selected_model_idx = self.selected_model_idx.saturating_sub(1);
            }
            KeyCode::Enter => {
                if self.selected_model_idx == self.model_options.len() {
                    self.clear_input();
                    self.input_mode = InputMode::CustomModelInput;
                    self.status_message =
                        "Type custom model ID and press Enter (Esc to cancel)".to_string();
                    return;
                }
                let chosen = self
                    .model_options
                    .get(self.selected_model_idx)
                    .cloned()
                    .unwrap_or_default();
                self.input_mode = InputMode::Normal;
                self.apply_selected_model(&chosen);
            }
            _ => {}
        }
    }

    fn handle_custom_model_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled custom model input".to_string();
            }
            KeyCode::Enter => {
                let model = self.input_buffer.trim().to_string();
                self.clear_input();
                self.input_mode = InputMode::Normal;
                self.apply_selected_model(&model);
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn apply_selected_model(&mut self, model: &str) {
        if self.model_picker_for_chat {
            self.chat_model = model.to_string();
            let _ = self.db.set_project_defaults(
                &self.active_project_id,
                &self.chat_agent,
                &self.chat_model,
            );
            let label = if model.is_empty() { "default" } else { model };
            self.status_message = format!("Chat AI model -> {}:{}", self.chat_agent, label);
            return;
        }
        let Some(task) = self.selected_task().cloned() else {
            return;
        };
        match self
            .db
            .update_task_agent_model(&task.id, &task.assigned_agent, model)
        {
            Ok(()) => {
                let _ = self
                    .db
                    .set_project_defaults(&task.project_id, &task.assigned_agent, model);
                let label = if model.is_empty() { "default" } else { model };
                self.status_message = format!(
                    "Set `{}` model -> {}:{}",
                    task.title, task.assigned_agent, label
                );
                self.reload_or_report();
            }
            Err(err) => self.status_message = format!("DB error: {err}"),
        }
    }

    fn handle_proposals_key(&mut self, key: KeyEvent) {
        let filtered_len = self.filtered_proposals().len();
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if self.selected_proposal + 1 < filtered_len {
                    self.selected_proposal += 1;
                    self.proposal_diff_scroll = 0;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                let prev = self.selected_proposal;
                self.selected_proposal = self.selected_proposal.saturating_sub(1);
                if self.selected_proposal != prev {
                    self.proposal_diff_scroll = 0;
                }
            }
            KeyCode::Char('J') => {
                self.proposal_diff_scroll = self.proposal_diff_scroll.saturating_add(4);
            }
            KeyCode::Char('K') => {
                self.proposal_diff_scroll = self.proposal_diff_scroll.saturating_sub(4);
            }
            KeyCode::PageDown => {
                self.proposal_diff_scroll = self.proposal_diff_scroll.saturating_add(12);
            }
            KeyCode::PageUp => {
                self.proposal_diff_scroll = self.proposal_diff_scroll.saturating_sub(12);
            }
            KeyCode::Char('f') => {
                self.proposal_filter = self.proposal_filter.next();
                self.selected_proposal = 0;
                self.proposal_diff_scroll = 0;
                self.status_message = format!(
                    "Proposal filter: {} ({} shown)",
                    self.proposal_filter.label(),
                    self.filtered_proposals().len()
                );
            }
            KeyCode::Char('n') => {
                self.selected_proposal_category_idx = 0;
                self.input_mode = InputMode::NewProposalCategory;
                self.status_message =
                    "New [RSI] Proposal — Step 1/3: Choose target category".to_string();
            }
            KeyCode::Char('g') => {
                self.clear_input();
                self.pending_golden_title.clear();
                self.input_mode = InputMode::NewGoldenTitle;
                self.status_message =
                    "New Golden Benchmark — Step 1/2: Enter benchmark title".to_string();
            }
            KeyCode::Char('a') => {
                if let Some(prop) = self.selected_proposal().cloned() {
                    match approve_and_promote(
                        &self.project_root,
                        &mut self.db,
                        &prop.id,
                        "Approved in TUI",
                    ) {
                        Ok(Some(ver)) => {
                            let _ = record_proposal_to_memory(
                                &self.db,
                                &self.active_project_id,
                                &prop,
                                true,
                            );
                            self.status_message =
                                format!("Promoted `{}` as harness {}", prop.title, ver.version_tag);
                            self.reload_or_report();
                        }
                        Ok(None) => {
                            let _ = record_proposal_to_memory(
                                &self.db,
                                &self.active_project_id,
                                &prop,
                                true,
                            );
                            self.status_message = format!("Promoted `{}`", prop.title);
                            self.reload_or_report();
                        }
                        Err(err) => self.status_message = format!("Promote blocked: {err}"),
                    }
                }
            }
            KeyCode::Char('d') => {
                if let Some(prop) = self.selected_proposal().cloned() {
                    match reject_proposal(&self.db, &prop.id, "Rejected in TUI") {
                        Ok(()) => {
                            self.status_message = format!("Rejected `{}`", prop.title);
                            self.reload_or_report();
                        }
                        Err(err) => self.status_message = format!("Reject error: {err}"),
                    }
                }
            }
            KeyCode::Char('e') => {
                if self.is_eval_running() {
                    self.status_message =
                        "Shadow Eval A/B is already running in background...".to_string();
                } else if let Some(prop) = self.selected_proposal().cloned() {
                    let project_root = self.project_root.clone();
                    let db_path = project_root.join(".aiboard/aiboard.db");
                    if db_path.is_file() {
                        let prop_id = prop.id.clone();
                        let prop_title = prop.title.clone();
                        let (tx, rx) = mpsc::channel();
                        self.eval_rx = Some(rx);
                        self.status_message = format!(
                            "Running Shadow Eval A/B for `{}` in background...",
                            prop.title
                        );
                        thread::spawn(move || {
                            let outcome = Database::open(&db_path)
                                .map_err(|e| e.to_string())
                                .and_then(|mut bg_db| {
                                    run_shadow_eval(&project_root, &mut bg_db, &prop_id)
                                        .map_err(|e| e.to_string())
                                });
                            let _ = tx.send(EvalRunnerMessage::Finished {
                                proposal_title: prop_title,
                                outcome,
                            });
                        });
                    } else {
                        match run_shadow_eval(&self.project_root, &mut self.db, &prop.id) {
                            Ok(eval) => {
                                self.status_message = format!(
                                    "Shadow Eval {}: A={:.0}% -> B={:.0}% ({} golden task(s))",
                                    eval.verdict.as_str(),
                                    eval.pass_rate_a * 100.0,
                                    eval.pass_rate_b * 100.0,
                                    eval.golden_count
                                );
                                self.reload_or_report();
                            }
                            Err(err) => {
                                self.status_message = format!("Error: Shadow Eval failed — {err}");
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_new_proposal_category_key(&mut self, key: KeyEvent) {
        let len = PROPOSAL_CATEGORIES.len();
        match key.code {
            KeyCode::Esc => {
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled new [RSI] proposal".to_string();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.selected_proposal_category_idx + 1 < len {
                    self.selected_proposal_category_idx += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.selected_proposal_category_idx =
                    self.selected_proposal_category_idx.saturating_sub(1);
            }
            KeyCode::Enter => {
                if let Some((cat, label, _)) =
                    PROPOSAL_CATEGORIES.get(self.selected_proposal_category_idx)
                {
                    self.pending_proposal_category = *cat;
                    self.pending_proposal_title.clear();
                    self.clear_input();
                    self.input_mode = InputMode::NewProposalTitle;
                    self.status_message =
                        format!("New [RSI] Proposal ({label}) — Step 2/3: Enter title");
                }
            }
            _ => {}
        }
    }

    fn handle_new_proposal_title_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::NewProposalCategory;
                self.status_message = "Back to category selection".to_string();
            }
            KeyCode::Enter => {
                let title = self.input_buffer.trim().to_string();
                if title.is_empty() {
                    self.status_message = "Error: Proposal title cannot be empty".to_string();
                    return;
                }
                self.pending_proposal_title = title;
                self.clear_input();
                self.input_mode = InputMode::NewProposalRule;
                self.status_message =
                    "New [RSI] Proposal — Step 3/3: Enter proposed rule / checklist line"
                        .to_string();
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_new_proposal_rule_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                let prev = self.pending_proposal_title.clone();
                self.set_input(prev);
                self.input_mode = InputMode::NewProposalTitle;
                self.status_message = "Back to proposal title".to_string();
            }
            KeyCode::Enter => {
                let rule_text = self.input_buffer.trim().to_string();
                if rule_text.is_empty() {
                    self.status_message = "Error: Proposed rule cannot be empty".to_string();
                    return;
                }
                let target_path = PROPOSAL_CATEGORIES
                    .iter()
                    .find(|(c, _, _)| *c == self.pending_proposal_category)
                    .map(|(_, _, path)| *path)
                    .unwrap_or(".aiboard/harness/skills/rsi-checklist.md");

                if let Err(err) = validate_proposal_target(target_path) {
                    self.status_message = format!("Error: Guardrail blocked target — {err}");
                    self.input_mode = InputMode::Normal;
                    self.clear_input();
                    return;
                }

                let full_target = self.project_root.join(target_path);
                let old_content = fs::read_to_string(&full_target).unwrap_or_default();
                let header = if old_content.trim().is_empty() {
                    format!("# {}\n\n", self.pending_proposal_title)
                } else {
                    String::new()
                };
                let separator = if old_content.is_empty() || old_content.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                let new_content = format!(
                    "{old_content}{separator}{header}- **{}**: {rule_text}\n",
                    self.pending_proposal_title
                );
                let unified_diff = build_unified_diff(target_path, &old_content, &new_content);
                let proposal = RsiProposal {
                    id: new_id("prop"),
                    title: self.pending_proposal_title.clone(),
                    category: self.pending_proposal_category,
                    target_path: target_path.to_string(),
                    unified_diff,
                    proposed_content: new_content,
                    rationale: format!("Manual RSI proposal queued in TUI: {rule_text}"),
                    evidence_event_ids: Vec::new(),
                    failure_tag: FailureTag::BadPrompt,
                    recurrence_count: 1,
                    status: ProposalStatus::Pending,
                    eval_status: EvalStatus::NotRun,
                    created_at: Utc::now(),
                    decided_at: None,
                    decision_note: String::new(),
                };
                match self.db.insert_proposal(&proposal) {
                    Ok(()) => {
                        let mut rsi_card = Task::new(
                            format!("[RSI] {}", proposal.title),
                            proposal.rationale.clone(),
                            "human",
                            "reviewer",
                        );
                        rsi_card.kind = TaskKind::Rsi;
                        rsi_card.status = TaskStatus::Review;
                        rsi_card.proposal_id = Some(proposal.id.clone());
                        rsi_card.project_id = self.active_project_id.clone();
                        let _ = self.db.insert_task(&rsi_card);
                        self.proposal_filter = ProposalFilter::All;
                        self.selected_proposal = 0;
                        self.proposal_diff_scroll = 0;
                        self.status_message = format!(
                            "Queued [RSI] proposal `{}` -> {} (press e for Shadow Eval or a to Approve)",
                            proposal.title, target_path
                        );
                        self.reload_or_report();
                    }
                    Err(err) => {
                        self.status_message = format!("Error: Failed to save proposal — {err}");
                    }
                }
                self.clear_input();
                self.pending_proposal_title.clear();
                self.input_mode = InputMode::Normal;
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_new_golden_title_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled new Golden Task".to_string();
            }
            KeyCode::Enter => {
                let title = self.input_buffer.trim().to_string();
                if title.is_empty() {
                    self.status_message = "Error: Golden task title cannot be empty".to_string();
                    return;
                }
                self.pending_golden_title = title;
                self.set_input("cargo test --offline --workspace".to_string());
                self.input_mode = InputMode::NewGoldenPrompt;
                self.status_message =
                    "New Golden Benchmark — Step 2/2: Verify command (e.g. cargo test)".to_string();
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_new_golden_prompt_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                let prev = self.pending_golden_title.clone();
                self.set_input(prev);
                self.input_mode = InputMode::NewGoldenTitle;
                self.status_message = "Back to Golden task title".to_string();
            }
            KeyCode::Enter => {
                let verify_cmd = self.input_buffer.trim().to_string();
                if verify_cmd.is_empty() {
                    self.status_message = "Error: Verify command cannot be empty".to_string();
                    return;
                }
                let golden = GoldenTask::new(self.pending_golden_title.clone(), verify_cmd, None);
                match self.db.insert_golden_task(&golden) {
                    Ok(()) => {
                        self.status_message = format!(
                            "Added Golden Replay Benchmark `{}` (total: {})",
                            golden.title,
                            self.golden_tasks.len() + 1
                        );
                        self.reload_or_report();
                    }
                    Err(err) => {
                        self.status_message = format!("Error: Failed to add Golden task — {err}");
                    }
                }
                self.clear_input();
                self.pending_golden_title.clear();
                self.input_mode = InputMode::Normal;
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn poll_eval_runner(&mut self) {
        let Some(rx) = self.eval_rx.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(EvalRunnerMessage::Finished {
                proposal_title,
                outcome,
            }) => {
                match outcome {
                    Ok(eval) => {
                        self.status_message = format!(
                            "Shadow Eval `{proposal_title}` {}: A={:.0}% -> B={:.0}% ({} golden)",
                            eval.verdict.as_str(),
                            eval.pass_rate_a * 100.0,
                            eval.pass_rate_b * 100.0,
                            eval.golden_count
                        );
                    }
                    Err(err) => {
                        self.status_message = format!("Error: Shadow Eval failed — {err}");
                    }
                }
                self.reload_or_report();
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.eval_rx = Some(rx);
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.status_message = "Error: Shadow Eval background thread disconnected".into();
            }
        }
    }

    fn poll_goal_runner(&mut self) {
        let Some(rx) = self.goal_rx.take() else {
            return;
        };
        let mut stopped = false;
        loop {
            match rx.try_recv() {
                Ok(GoalLoopEvent::Started { worktree, .. }) => {
                    self.goal_live_phase = Some("Phase 0: Baseline verification".to_string());
                    self.append_goal_live_output(&format!("=== Worktree: {worktree} ===\n"));
                }
                Ok(GoalLoopEvent::Phase { phase, .. }) => {
                    self.goal_live_phase = Some(phase.clone());
                    self.append_goal_live_output(&format!("\n[Phase] {phase}\n"));
                }
                Ok(GoalLoopEvent::WorkerChunk { chunk, .. }) => {
                    self.append_goal_live_output(&chunk);
                }
                Ok(GoalLoopEvent::AskUser {
                    goal_id,
                    agent,
                    title,
                    question,
                    mut options,
                    is_model_select,
                    is_recovery,
                }) => {
                    if is_model_select && options.is_empty() {
                        options = load_models_for_agent(&self.project_root, &agent)
                            .into_iter()
                            .filter(|m| !m.is_empty())
                            .collect();
                    }
                    let kind = if is_model_select {
                        AskUserKind::SelectModelForGoal { goal_id, agent }
                    } else if is_recovery {
                        AskUserKind::RecoverGoal {
                            goal_id,
                            current_agent: agent,
                        }
                    } else {
                        AskUserKind::ClarifyGoal { goal_id }
                    };
                    self.open_ask_user(AskUserPrompt {
                        title,
                        question,
                        options,
                        kind,
                    });
                }
                Ok(GoalLoopEvent::IterationVerified {
                    iteration,
                    passed,
                    summary,
                    ..
                }) => {
                    self.goal_live_phase = Some(format!(
                        "iter {iteration} {}",
                        if passed {
                            "PASS"
                        } else if summary.starts_with("MANUAL PENDING:")
                            || summary.starts_with("Manual baseline")
                        {
                            "MANUAL"
                        } else {
                            "FAIL"
                        }
                    ));
                    self.append_goal_live_output(&format!(
                        "\n=== Iter {iteration}: {} ===\n",
                        summary
                    ));
                    self.status_message = summary;
                    self.reload_or_report();
                    self.refresh_goal_worktree_diff();
                }
                Ok(GoalLoopEvent::Stopped {
                    goal_id,
                    status,
                    reason,
                    detail,
                }) => {
                    stopped = true;
                    self.goal_live_phase = None;
                    self.goal_flags = None;
                    self.running_goal_id = None;
                    self.goal_started = None;
                    self.append_goal_live_output(&format!(
                        "\n=== Stopped: {} ({}) — {detail} ===\n",
                        status.as_str(),
                        reason.as_str()
                    ));
                    self.status_message = format!(
                        "Goal stopped: {} ({}) — {detail}",
                        status.as_str(),
                        reason.as_str()
                    );
                    self.reload_or_report();
                    // Allow Goal worker output to create follow-up Board tasks or memory lessons
                    if !self.goal_live_output.is_empty()
                        && let Some(goal_proj) = self
                            .goals
                            .iter()
                            .find(|g| g.id == goal_id)
                            .map(|g| g.project_id.clone())
                    {
                        let base_dir = self.project_root_for(&goal_proj);
                        if let Ok(actions) = execute_agent_actions(
                            &base_dir,
                            &self.db,
                            &goal_proj,
                            &self.goal_live_output,
                        ) && !actions.is_empty()
                        {
                            self.append_goal_live_output(&format!(
                                "\nExecuted Goal Actions:\n- {}\n",
                                actions.join("\n- ")
                            ));
                            self.reload_or_report();
                        }
                    }
                    // Refresh live Goal Inspector header/actions if user was watching this running Goal
                    if let Some(pinned) = &self.pinned_goal_decision
                        && pinned.goal_id == goal_id
                        && !pinned.status.can_approve()
                        && let Some(updated) = self.goals.iter().find(|g| g.id == goal_id)
                    {
                        self.pinned_goal_decision = Some(PinnedGoalDecision::from_goal(updated));
                    }
                    self.refresh_goal_worktree_diff();
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    stopped = true;
                    self.goal_live_phase = None;
                    self.goal_flags = None;
                    self.running_goal_id = None;
                    self.goal_started = None;
                    self.status_message =
                        "Error: Goal RSI background thread disconnected".to_string();
                    self.reload_or_report();
                    break;
                }
            }
        }
        if !stopped {
            self.goal_rx = Some(rx);
        }
    }

    fn spawn_goal_loop(&mut self, goal_id: String) {
        if self.is_goal_running() {
            self.status_message = "A Goal RSI loop is already running (press p to pause)".into();
            return;
        }
        let Ok(Some(goal)) = self.db.get_goal(&goal_id) else {
            self.status_message = "Goal no longer available".into();
            return;
        };
        let project_root = match crate::goal_preflight::root(&self.db, &goal) {
            Ok(path) => path,
            Err(err) => {
                self.status_message = format!("Preflight blocked: {err}");
                return;
            }
        };
        let quota_label = self.inline_provider_limits(&goal.agent, &goal.model);
        let preflight =
            crate::goal_preflight::check(&self.db, &project_root, &goal, Some(&quota_label));
        if !preflight.can_start() {
            self.status_message = format!("Preflight blocked: {}", preflight.errors.join(" | "));
            return;
        }
        let db_path = self.project_root.join(".aiboard/aiboard.db");
        let flags = GoalControlFlags::default();
        let bg_flags = flags.clone();
        let (tx, rx) = mpsc::channel();
        self.goal_rx = Some(rx);
        self.goal_flags = Some(flags);
        self.running_goal_id = Some(goal_id.clone());
        self.goal_started = Some(Instant::now());
        self.goal_live_output.clear();
        if !preflight.warnings.is_empty() {
            for w in &preflight.warnings {
                self.goal_live_output
                    .push_str(&format!("[Preflight warning] {w}\n"));
            }
        }
        self.goal_live_phase = Some("Phase 0: starting".to_string());
        self.status_message =
            format!("Started Goal RSI loop for `{goal_id}` (press V to watch)...");

        thread::spawn(move || {
            let runner = SubprocessRunner;
            let res = Database::open(&db_path)
                .map_err(|e| e.to_string())
                .and_then(|bg_db| {
                    GoalLoopEngine::run_goal(
                        &project_root,
                        &bg_db,
                        &goal_id,
                        &runner,
                        bg_flags,
                        |ev| {
                            let _ = tx.send(ev);
                        },
                    )
                    .map_err(|e| e.to_string())
                });
            if let Err(err) = res {
                let _ = tx.send(GoalLoopEvent::Stopped {
                    goal_id,
                    status: GoalStatus::Failed,
                    reason: aiboard_core::LoopStopReason::BudgetError,
                    detail: err,
                });
            }
        });
    }

    fn handle_new_goal_title_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled new Goal".to_string();
            }
            KeyCode::Enter => {
                let title = self.input_buffer.trim().to_string();
                if title.is_empty() {
                    self.status_message = "Error: Goal title cannot be empty".to_string();
                    return;
                }
                self.pending_goal_title = title;
                self.pending_goal_objective.clear();
                self.pending_goal_scope.clear();
                self.pending_goal_out_of_scope.clear();
                self.new_goal_start_immediately = false;
                self.clear_input();
                self.input_mode = InputMode::NewGoalObjective;
                self.status_message =
                    "New Goal — Objective (required) · Enter next · Esc cancel".into();
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_goal_authoring_field_key(&mut self, key: KeyEvent, editing: bool, field: u8) {
        match key.code {
            KeyCode::Esc => {
                let (previous, value) = match (editing, field) {
                    (false, 0) => (InputMode::NewGoalTitle, self.pending_goal_title.clone()),
                    (false, 1) => (
                        InputMode::NewGoalObjective,
                        self.pending_goal_objective.clone(),
                    ),
                    (false, _) => (InputMode::NewGoalScope, self.pending_goal_scope.clone()),
                    (true, 0) => (InputMode::EditGoalTitle, self.pending_goal_title.clone()),
                    (true, 1) => (
                        InputMode::EditGoalObjective,
                        self.pending_goal_objective.clone(),
                    ),
                    (true, _) => (InputMode::EditGoalScope, self.pending_goal_scope.clone()),
                };
                if field == 0 {
                    self.clear_input();
                    self.input_mode = if editing {
                        InputMode::GoalDecision
                    } else {
                        InputMode::Normal
                    };
                    self.editing_goal_id = None;
                    self.status_message = if editing {
                        "Cancelled editing Goal"
                    } else {
                        "Cancelled new Goal"
                    }
                    .into();
                } else {
                    self.set_input(value);
                    self.input_mode = previous;
                    self.status_message = "Returned to previous Goal field".into();
                }
            }
            KeyCode::Enter => {
                let value = self.input_buffer.trim().to_string();
                match field {
                    0 => {
                        if value.is_empty() {
                            self.status_message = "Error: Goal objective cannot be empty".into();
                            return;
                        }
                        self.pending_goal_objective = value;
                        self.set_input(self.pending_goal_scope.clone());
                        self.input_mode = if editing {
                            InputMode::EditGoalScope
                        } else {
                            InputMode::NewGoalScope
                        };
                        self.status_message =
                            "Goal scope (optional) · Enter next · Esc back".into();
                    }
                    1 => {
                        self.pending_goal_scope = value;
                        self.set_input(self.pending_goal_out_of_scope.clone());
                        self.input_mode = if editing {
                            InputMode::EditGoalOutOfScope
                        } else {
                            InputMode::NewGoalOutOfScope
                        };
                        self.status_message =
                            "Goal out of scope (optional) · Enter next · Esc back".into();
                    }
                    _ => {
                        self.pending_goal_out_of_scope = value;
                        let root = self.project_root_for(&self.active_project_id);
                        let detected = self
                            .editing_goal_id
                            .as_deref()
                            .and_then(|id| self.goals.iter().find(|g| g.id == id))
                            .map(|g| g.verify_cmd.clone())
                            .unwrap_or_else(|| {
                                crate::chat::detect_default_verify_cmd(&root)
                                    .unwrap_or("")
                                    .to_string()
                            });
                        self.set_input(detected);
                        self.input_mode = if editing {
                            InputMode::EditGoalVerifyCmd
                        } else {
                            InputMode::NewGoalVerifyCmd
                        };
                        self.status_message = "Goal verify command · Tab switches save action · Enter next · Esc back".into();
                    }
                }
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_new_goal_verify_cmd_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                let prev = self.pending_goal_out_of_scope.clone();
                self.set_input(prev);
                self.input_mode = InputMode::NewGoalOutOfScope;
                self.status_message = "Back to Goal out of scope".to_string();
            }
            KeyCode::Tab => {
                self.new_goal_start_immediately = !self.new_goal_start_immediately;
                self.status_message = if self.new_goal_start_immediately {
                    "Action: [Save & start] (Tab to switch to Save goal only)".into()
                } else {
                    "Action: [Save goal] — will not start yet (Tab to switch to Save & start)"
                        .into()
                };
            }
            KeyCode::Enter => {
                let verify_cmd = self.input_buffer.trim().to_string();
                let start_now = self.new_goal_start_immediately;
                if start_now && verify_cmd.is_empty() {
                    self.status_message =
                        "Error: Verify command is Not configured — type a command or `manual`, or press Tab for Save goal"
                            .to_string();
                    return;
                }
                let (default_agent, default_model) = self
                    .db
                    .get_project_defaults(&self.active_project_id)
                    .unwrap_or_else(|_| (self.chat_agent.clone(), self.chat_model.clone()));
                let mut goal = Goal::new(
                    self.active_project_id.clone(),
                    self.pending_goal_title.clone(),
                    self.pending_goal_objective.clone(),
                    verify_cmd,
                    default_agent,
                    default_model,
                );
                goal.scope = self.pending_goal_scope.clone();
                goal.out_of_scope = self.pending_goal_out_of_scope.clone();
                match self.db.insert_goal(&goal) {
                    Ok(()) => {
                        self.reload_or_report();
                        if start_now {
                            self.status_message =
                                format!("Created & started Goal `{}` ({})", goal.title, goal.id);
                            self.spawn_goal_loop(goal.id);
                        } else {
                            self.selected_goal_id = Some(goal.id.clone());
                            let suffix = if goal.verify_cmd.is_empty() {
                                " [verify: Not configured]"
                            } else {
                                ""
                            };
                            self.status_message = format!(
                                "Saved Goal `{}` ({}){suffix} — press L/V to configure criteria or start",
                                goal.title, goal.id
                            );
                        }
                    }
                    Err(err) => {
                        self.status_message = format!("Error: Failed to create Goal — {err}");
                    }
                }
                self.clear_input();
                self.pending_goal_title.clear();
                self.pending_goal_objective.clear();
                self.pending_goal_scope.clear();
                self.pending_goal_out_of_scope.clear();
                self.new_goal_start_immediately = false;
                self.input_mode = InputMode::Normal;
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_edit_goal_title_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.editing_goal_id = None;
                self.pending_goal_title.clear();
                self.input_mode = InputMode::GoalDecision;
                self.status_message = "Cancelled editing Goal".to_string();
            }
            KeyCode::Enter => {
                let title = self.input_buffer.trim().to_string();
                if title.is_empty() {
                    self.status_message = "Error: Goal title cannot be empty".to_string();
                    return;
                }
                self.pending_goal_title = title;
                let existing = self
                    .editing_goal_id
                    .as_deref()
                    .and_then(|id| self.goals.iter().find(|g| g.id == id))
                    .cloned();
                if let Some(goal) = existing {
                    self.pending_goal_objective = goal.objective;
                    self.pending_goal_scope = goal.scope;
                    self.pending_goal_out_of_scope = goal.out_of_scope;
                    self.set_input(self.pending_goal_objective.clone());
                    self.input_mode = InputMode::EditGoalObjective;
                    self.status_message = "Edit Goal — Objective · Enter next · Esc cancel".into();
                }
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_edit_goal_verify_cmd_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                let prev = self.pending_goal_out_of_scope.clone();
                self.set_input(prev);
                self.input_mode = InputMode::EditGoalOutOfScope;
                self.status_message = "Back to Goal out of scope".to_string();
            }
            KeyCode::Enter => {
                let verify_cmd = self.input_buffer.trim().to_string();
                if let Some(goal_id) = self.editing_goal_id.clone() {
                    let title = self.pending_goal_title.clone();
                    let expected_state_version = self
                        .pinned_goal_decision
                        .as_ref()
                        .filter(|pinned| pinned.goal_id == goal_id)
                        .map(|pinned| pinned.state_version)
                        .or_else(|| {
                            self.goals
                                .iter()
                                .find(|g| g.id == goal_id)
                                .map(|g| g.state_version)
                        })
                        .unwrap_or_default();
                    let update = GoalSpecUpdate {
                        goal_id: &goal_id,
                        title: &title,
                        objective: &self.pending_goal_objective,
                        scope: &self.pending_goal_scope,
                        out_of_scope: &self.pending_goal_out_of_scope,
                        verify_cmd: &verify_cmd,
                        reason: "tui_goal_authoring",
                    };
                    match self
                        .db
                        .update_goal_spec_at_version(&update, expected_state_version)
                    {
                        Ok(Some(updated)) => {
                            self.reload_or_report();
                            self.pinned_goal_decision =
                                Some(PinnedGoalDecision::from_goal(&updated));
                            self.status_message = format!("Updated Goal `{title}`");
                        }
                        Ok(None) => {
                            self.status_message =
                                "Goal changed while editing; reload it and retry".into()
                        }
                        Err(err) => {
                            self.status_message = format!("Error: Failed to update Goal — {err}");
                        }
                    }
                }
                self.clear_input();
                self.pending_goal_title.clear();
                self.input_mode = InputMode::GoalDecision;
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_goal_criteria_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.goal_criteria_goal_id = None;
                self.goal_criteria_draft.clear();
                self.input_mode = InputMode::GoalDecision;
                self.status_message = "Returned to Goal Inspector".into();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.goal_criteria_selected + 1 < self.goal_criteria_draft.len() {
                    self.goal_criteria_selected += 1;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.goal_criteria_selected = self.goal_criteria_selected.saturating_sub(1);
            }
            KeyCode::Char('a') | KeyCode::Char('n') => {
                self.clear_input();
                self.goal_criterion_editing = false;
                self.input_mode = InputMode::GoalCriterionAdd;
                self.status_message =
                    "New Acceptance Criterion — type title & press Enter (Esc cancel)".into();
            }
            KeyCode::Char('e') => {
                if let Some(criterion) = self.goal_criteria_draft.get(self.goal_criteria_selected) {
                    self.set_input(criterion.title.clone());
                    self.goal_criterion_editing = true;
                    self.input_mode = InputMode::GoalCriterionAdd;
                    self.status_message =
                        "Edit Acceptance Criterion — Enter save · Esc cancel".into();
                }
            }
            KeyCode::Char(' ') => {
                if let Some(c) = self
                    .goal_criteria_draft
                    .get_mut(self.goal_criteria_selected)
                {
                    c.required = !c.required;
                }
            }
            KeyCode::Char('m') => {
                if let Some(c) = self
                    .goal_criteria_draft
                    .get_mut(self.goal_criteria_selected)
                {
                    c.verify_method = c.verify_method.next();
                }
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if self.goal_criteria_selected < self.goal_criteria_draft.len() {
                    self.goal_criteria_draft.remove(self.goal_criteria_selected);
                    if self.goal_criteria_selected >= self.goal_criteria_draft.len()
                        && !self.goal_criteria_draft.is_empty()
                    {
                        self.goal_criteria_selected = self.goal_criteria_draft.len() - 1;
                    }
                }
            }
            KeyCode::Char('s') | KeyCode::Enter => {
                if let Some(gid) = self.goal_criteria_goal_id.take() {
                    let expected_state_version = self
                        .pinned_goal_decision
                        .as_ref()
                        .filter(|pinned| pinned.goal_id == gid)
                        .map(|pinned| pinned.state_version)
                        .or_else(|| {
                            self.goals
                                .iter()
                                .find(|goal| goal.id == gid)
                                .map(|goal| goal.state_version)
                        })
                        .unwrap_or_default();
                    match self.db.replace_goal_criteria_at_version(
                        &gid,
                        &self.goal_criteria_draft,
                        "tui_criteria_edit",
                        expected_state_version,
                    ) {
                        Ok(Some(updated)) => {
                            self.reload_or_report();
                            self.pinned_goal_decision =
                                Some(PinnedGoalDecision::from_goal(&updated));
                            self.status_message = format!(
                                "Saved {} acceptance criteria (Goal rev {})",
                                self.goal_criteria_draft.len(),
                                updated.goal_revision
                            );
                        }
                        Ok(None) => self.status_message = "Goal no longer exists".into(),
                        Err(err) => self.status_message = format!("Error saving criteria: {err}"),
                    }
                }
                self.goal_criteria_draft.clear();
                self.input_mode = InputMode::GoalDecision;
            }
            _ => {}
        }
    }

    fn handle_goal_criterion_add_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.goal_criterion_editing = false;
                self.input_mode = InputMode::GoalCriteria;
            }
            KeyCode::Enter => {
                let title = self.input_buffer.trim().to_string();
                self.clear_input();
                if !title.is_empty() {
                    if self.goal_criterion_editing {
                        if let Some(criterion) = self
                            .goal_criteria_draft
                            .get_mut(self.goal_criteria_selected)
                        {
                            criterion.title = title;
                        }
                    } else {
                        let gid = self.goal_criteria_goal_id.clone().unwrap_or_default();
                        let pos = self.goal_criteria_draft.len() as i64;
                        self.goal_criteria_draft
                            .push(aiboard_core::GoalCriterion::new(
                                gid,
                                1,
                                title,
                                aiboard_core::CriterionVerifyMethod::Automated,
                                true,
                                "",
                                pos,
                            ));
                        self.goal_criteria_selected =
                            self.goal_criteria_draft.len().saturating_sub(1);
                    }
                }
                self.goal_criterion_editing = false;
                self.input_mode = InputMode::GoalCriteria;
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_confirm_delete_goal_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                if let Some(goal_id) = self.deleting_goal_id.take() {
                    if self.running_goal_id.as_deref() == Some(goal_id.as_str())
                        && let Some(flags) = &self.goal_flags
                    {
                        flags.cancel.store(true, Ordering::Relaxed);
                    }
                    if let Some(goal) = self.goals.iter().find(|g| g.id == goal_id).cloned()
                        && let Some(wt) = goal.worktree_path.as_deref()
                    {
                        let proj_root = self.project_root_for(&goal.project_id);
                        let wt_path = PathBuf::from(wt);
                        let managed_worktree_root = proj_root.join(".aiboard/worktrees");
                        if wt_path.exists() && wt_path.starts_with(&managed_worktree_root) {
                            let _ = std::process::Command::new("git")
                                .args(["worktree", "remove", "--force", wt])
                                .current_dir(&proj_root)
                                .output();
                            if wt_path.exists() {
                                let _ = fs::remove_dir_all(&wt_path);
                            }
                        }
                    }
                    match self.db.delete_goal(&goal_id) {
                        Ok(()) => {
                            self.pinned_goal_decision = None;
                            self.goal_show_code_diff = false;
                            self.input_mode = InputMode::Normal;
                            self.reload_or_report();
                            self.status_message = format!("Deleted Goal `{goal_id}`");
                        }
                        Err(err) => {
                            self.input_mode = InputMode::GoalDecision;
                            self.status_message = format!("Error: Failed to delete Goal — {err}");
                        }
                    }
                } else {
                    self.input_mode = InputMode::Normal;
                }
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.deleting_goal_id = None;
                self.input_mode = InputMode::GoalDecision;
                self.status_message = "Cancelled deleting Goal".to_string();
            }
            _ => {}
        }
    }

    pub fn inspector_goal(&self) -> Option<&Goal> {
        let pinned = self.pinned_goal_decision.as_ref()?;
        self.goals.iter().find(|goal| goal.id == pinned.goal_id)
    }

    fn open_goal_list(&mut self) {
        self.reload_or_report();
        if self.goals.is_empty() {
            self.status_message = "No Goals yet (press G to create one)".to_string();
            return;
        }
        let target_id = self
            .pinned_goal_decision
            .as_ref()
            .map(|p| p.goal_id.as_str())
            .or_else(|| self.active_goal().map(|g| g.id.as_str()));
        self.selected_goal_idx = target_id
            .and_then(|id| self.goals.iter().position(|g| g.id == id))
            .unwrap_or(0)
            .min(self.goals.len().saturating_sub(1));
        self.pinned_goal_decision = None;
        self.goal_show_code_diff = false;
        self.input_mode = InputMode::GoalList;
        self.status_message = format!(
            "Goals ({}) — ↑↓ select · Enter open · r run · n new · e edit · D delete · Esc close",
            self.goals.len()
        );
    }

    fn handle_goal_list_key(&mut self, key: KeyEvent) {
        if self.goals.is_empty() {
            self.input_mode = InputMode::Normal;
            return;
        }
        self.selected_goal_idx = self.selected_goal_idx.min(self.goals.len() - 1);
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('L') => {
                self.input_mode = InputMode::Normal;
                self.status_message = "Closed Goals list".to_string();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.selected_goal_idx + 1 < self.goals.len() {
                    self.selected_goal_idx += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.selected_goal_idx = self.selected_goal_idx.saturating_sub(1);
            }
            KeyCode::Enter => {
                if let Some(goal) = self.goals.get(self.selected_goal_idx).cloned() {
                    self.selected_goal_id = Some(goal.id.clone());
                    self.open_goal_panel(PinnedGoalDecision::from_goal(&goal));
                }
            }
            KeyCode::Char('r') => {
                if let Some(goal) = self.goals.get(self.selected_goal_idx).cloned() {
                    self.selected_goal_id = Some(goal.id.clone());
                    if self.is_goal_running() {
                        self.status_message =
                            "Another Goal is currently running (press p to pause it first)".into();
                        return;
                    }
                    let goal_root = self.project_root_for(&goal.project_id);
                    let quota_label = self.inline_provider_limits(&goal.agent, &goal.model);
                    let preflight = crate::goal_preflight::check(
                        &self.db,
                        &goal_root,
                        &goal,
                        Some(&quota_label),
                    );
                    if !preflight.can_start() {
                        self.status_message =
                            format!("Preflight blocked: {}", preflight.errors.join(" | "));
                        return;
                    }
                    if goal.status == GoalStatus::Pending {
                        self.input_mode = InputMode::Normal;
                        self.spawn_goal_loop(goal.id);
                    } else {
                        match transition_goal_human(
                            &self.db,
                            &GoalTransitionRequest {
                                goal_id: &goal.id,
                                expected_state_version: goal.state_version,
                                expected_tree_hash: None,
                                new_status: GoalStatus::Active,
                                bump_resume_epoch: true,
                                actor: "human",
                                action: "resume",
                                detail: "Started from Goals list",
                            },
                        ) {
                            Ok(updated) => {
                                self.input_mode = InputMode::Normal;
                                self.reload_or_report();
                                self.spawn_goal_loop(updated.id);
                            }
                            Err(err) => {
                                self.status_message =
                                    format!("Error: Could not start Goal — {err}");
                            }
                        }
                    }
                }
            }
            KeyCode::Char('n') => {
                self.clear_input();
                self.pending_goal_title.clear();
                self.input_mode = InputMode::NewGoalTitle;
                self.status_message = "New Goal — Enter title".to_string();
            }
            KeyCode::Char('e') => {
                if let Some(goal) = self.goals.get(self.selected_goal_idx).cloned() {
                    self.selected_goal_id = Some(goal.id.clone());
                    self.pinned_goal_decision = Some(PinnedGoalDecision::from_goal(&goal));
                    self.editing_goal_id = Some(goal.id);
                    self.pending_goal_title.clear();
                    self.set_input(goal.title);
                    self.input_mode = InputMode::EditGoalTitle;
                    self.status_message = "Edit Goal — enter title".to_string();
                }
            }
            KeyCode::Char('D') | KeyCode::Delete => {
                if let Some(goal) = self.goals.get(self.selected_goal_idx).cloned() {
                    self.deleting_goal_id = Some(goal.id);
                    self.input_mode = InputMode::ConfirmDeleteGoal;
                    self.status_message = format!(
                        "Delete Goal `{}`? Press y/Enter to confirm, n/Esc to cancel",
                        goal.title
                    );
                }
            }
            _ => {}
        }
    }

    fn open_goal_panel(&mut self, pinned: PinnedGoalDecision) {
        self.show_goal_details = !pinned.status.can_approve();
        self.goal_show_code_diff = false;
        self.pinned_goal_decision = Some(pinned);
        self.goal_modal_scroll = 0;
        self.input_mode = InputMode::GoalDecision;
        self.refresh_goal_worktree_diff();
        self.reload_or_report();
    }

    fn handle_goal_decision_key(&mut self, key: KeyEvent) {
        let Some(pinned) = self.pinned_goal_decision.clone() else {
            self.input_mode = InputMode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.pinned_goal_decision = None;
                self.goal_show_code_diff = false;
                self.input_mode = InputMode::Normal;
                self.status_message = "Closed Goal Inspector".to_string();
            }
            KeyCode::Char('d') if key.modifiers.is_empty() => {
                self.goal_show_code_diff = !self.goal_show_code_diff;
                if self.goal_show_code_diff && !self.show_goal_details {
                    self.show_goal_details = true;
                }
                self.goal_modal_scroll = 0;
                self.goal_diff_state.reset();
                self.refresh_goal_worktree_diff();
            }
            KeyCode::Char('s') if self.goal_show_code_diff => {
                self.goal_diff_state.toggle_mode();
            }
            KeyCode::Tab if self.goal_show_code_diff => {
                self.goal_diff_state.toggle_focus();
            }
            KeyCode::Char('h') | KeyCode::Left if self.goal_show_code_diff => {
                self.goal_diff_state.focus = crate::diff_view::DiffPaneFocus::Files;
            }
            KeyCode::Char('l') | KeyCode::Right if self.goal_show_code_diff => {
                self.goal_diff_state.focus = crate::diff_view::DiffPaneFocus::Patch;
            }
            KeyCode::Char(']') if self.goal_show_code_diff => {
                let parsed = crate::diff_view::ParsedDiff::parse(&self.goal_worktree_patch);
                self.goal_diff_state.jump_next_hunk(&parsed);
            }
            KeyCode::Char('[') if self.goal_show_code_diff => {
                let parsed = crate::diff_view::ParsedDiff::parse(&self.goal_worktree_patch);
                self.goal_diff_state.jump_prev_hunk(&parsed);
            }
            KeyCode::Char('v') if key.modifiers.is_empty() && pinned.status.can_approve() => {
                self.show_goal_details = !self.show_goal_details;
                if !self.show_goal_details {
                    self.goal_show_code_diff = false;
                }
            }
            KeyCode::Char('l') if key.modifiers.is_empty() => {
                self.open_goal_list();
            }
            KeyCode::Char('y') if key.modifiers.is_empty() => {
                self.yank_goal_output(&pinned);
            }
            KeyCode::Char('n') => {
                self.pinned_goal_decision = None;
                self.goal_show_code_diff = false;
                self.clear_input();
                self.pending_goal_title.clear();
                self.input_mode = InputMode::NewGoalTitle;
                self.status_message = "New Goal — enter title".to_string();
            }
            KeyCode::Char('e') => {
                if let Some(goal) = self.goals.iter().find(|g| g.id == pinned.goal_id).cloned() {
                    self.editing_goal_id = Some(goal.id);
                    self.pending_goal_title.clear();
                    self.set_input(goal.title);
                    self.input_mode = InputMode::EditGoalTitle;
                    self.status_message = "Edit Goal — enter title".to_string();
                }
            }
            KeyCode::Char('D') | KeyCode::Delete => {
                self.deleting_goal_id = Some(pinned.goal_id.clone());
                self.input_mode = InputMode::ConfirmDeleteGoal;
                self.status_message = format!(
                    "Delete Goal `{}`? Press y/Enter to confirm, n/Esc to cancel",
                    pinned.title
                );
            }
            KeyCode::Char('A') => {
                if let Some(goal) = self.goals.iter().find(|g| g.id == pinned.goal_id).cloned() {
                    let next = next_agent(&goal.agent);
                    if self.db.update_goal_agent_model(&goal.id, next, "").is_ok() {
                        self.reload_or_report();
                        if let Some(updated) = self.goals.iter().find(|g| g.id == goal.id) {
                            self.pinned_goal_decision =
                                Some(PinnedGoalDecision::from_goal(updated));
                        }
                        self.status_message = format!("Goal agent switched -> {next}");
                    }
                }
            }
            KeyCode::Char('T') => {
                if let Some(goal) = self.goals.iter().find(|g| g.id == pinned.goal_id).cloned() {
                    let mut task = Task::new(
                        goal.title.clone(),
                        format!(
                            "Objective: {}\nVerify command: {}",
                            goal.objective, goal.verify_cmd
                        ),
                        goal.agent.clone(),
                        "implementer",
                    );
                    task.project_id = goal.project_id.clone();
                    task.model = goal.model.clone();
                    if self.db.insert_task(&task).is_ok() {
                        self.pinned_goal_decision = None;
                        self.goal_show_code_diff = false;
                        self.input_mode = InputMode::Normal;
                        self.reload_or_report();
                        self.spawn_task_direct(task, "Spawned & run from Goal Inspector");
                    }
                }
            }
            KeyCode::Char('[') | KeyCode::Char(']') if self.goals.len() > 1 => {
                if let Some(idx) = self.goals.iter().position(|g| g.id == pinned.goal_id) {
                    let next_idx = if key.code == KeyCode::Char(']') {
                        (idx + 1) % self.goals.len()
                    } else if idx == 0 {
                        self.goals.len() - 1
                    } else {
                        idx - 1
                    };
                    let next_goal = self.goals[next_idx].clone();
                    self.open_goal_panel(PinnedGoalDecision::from_goal(&next_goal));
                    self.status_message = format!(
                        "Viewing Goal {}/{}: `{}`",
                        next_idx + 1,
                        self.goals.len(),
                        next_goal.title
                    );
                }
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.goal_show_code_diff {
                    if self.goal_diff_state.focus == crate::diff_view::DiffPaneFocus::Files {
                        let count = crate::diff_view::ParsedDiff::parse(&self.goal_worktree_patch)
                            .files
                            .len();
                        self.goal_diff_state.select_next_file(count);
                    } else {
                        self.goal_diff_state.scroll = self.goal_diff_state.scroll.saturating_add(1);
                    }
                } else {
                    self.goal_modal_scroll = self.goal_modal_scroll.saturating_add(1);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if self.goal_show_code_diff {
                    if self.goal_diff_state.focus == crate::diff_view::DiffPaneFocus::Files {
                        self.goal_diff_state.select_prev_file();
                    } else {
                        self.goal_diff_state.scroll = self.goal_diff_state.scroll.saturating_sub(1);
                    }
                } else {
                    self.goal_modal_scroll = self.goal_modal_scroll.saturating_sub(1);
                }
            }
            KeyCode::PageDown => {
                if self.goal_show_code_diff {
                    self.goal_diff_state.scroll = self.goal_diff_state.scroll.saturating_add(10);
                } else {
                    self.goal_modal_scroll = self.goal_modal_scroll.saturating_add(10);
                }
            }
            KeyCode::PageUp => {
                if self.goal_show_code_diff {
                    self.goal_diff_state.scroll = self.goal_diff_state.scroll.saturating_sub(10);
                } else {
                    self.goal_modal_scroll = self.goal_modal_scroll.saturating_sub(10);
                }
            }
            KeyCode::Char('p')
                if !pinned.status.can_approve()
                    && self.running_goal_id.as_deref() == Some(pinned.goal_id.as_str()) =>
            {
                if let Some(flags) = &self.goal_flags {
                    flags.pause.store(true, Ordering::Relaxed);
                    self.status_message = "Pause requested for active Goal RSI loop...".to_string();
                }
            }
            KeyCode::Enter if pinned.status == GoalStatus::AwaitingClarification => {
                self.pinned_goal_decision = None;
                if let Some(idx) = self.pending_questions.iter().position(|q| {
                    matches!(
                        &q.prompt.kind,
                        AskUserKind::SelectModelForGoal { goal_id, .. }
                            | AskUserKind::ClarifyGoal { goal_id }
                            | AskUserKind::RecoverGoal { goal_id, .. }
                            if goal_id == &pinned.goal_id
                    )
                }) && let Some(queued) = self.pending_questions.remove(idx)
                {
                    self.present_question(queued, idx);
                    return;
                }
                let goal = self.goals.iter().find(|g| g.id == pinned.goal_id).cloned();
                let question = goal
                    .as_ref()
                    .and_then(|g| g.stop_reason.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Provide guidance or answer to resume this Goal:".into());
                let prompt = AskUserPrompt {
                    title: " Answer Goal Question ".to_string(),
                    question,
                    options: Vec::new(),
                    kind: AskUserKind::ClarifyGoal {
                        goal_id: pinned.goal_id,
                    },
                };
                let queued = self.pin_question(prompt);
                self.notifications.question();
                self.present_question(queued, 0);
            }
            KeyCode::Char('c') => {
                let goal_rev = self
                    .goals
                    .iter()
                    .find(|g| g.id == pinned.goal_id)
                    .map(|g| g.goal_revision)
                    .unwrap_or(1);
                let criteria = self
                    .db
                    .list_goal_criteria(&pinned.goal_id, goal_rev)
                    .unwrap_or_default();
                self.goal_criteria_goal_id = Some(pinned.goal_id.clone());
                self.goal_criteria_draft = criteria;
                self.goal_criteria_selected = 0;
                self.input_mode = InputMode::GoalCriteria;
                self.status_message =
                    "Goal Acceptance Criteria (a add · e edit · Space req/opt · m method · d del · s save · Esc back)"
                        .into();
            }
            KeyCode::Char('a') => {
                let Ok(Some(goal)) = self.db.get_goal(&pinned.goal_id) else {
                    self.status_message = "Goal unavailable. Reopen it before approving.".into();
                    return;
                };
                let goal_root = match crate::goal_preflight::root(&self.db, &goal) {
                    Ok(path) => path,
                    Err(err) => {
                        self.status_message = format!("Approval blocked: {err}");
                        return;
                    }
                };
                let outcome_res = if pinned.status.can_complete_merge() {
                    complete_pending_merge_goal(
                        &goal_root,
                        &self.db,
                        &pinned.goal_id,
                        pinned.state_version,
                        "human",
                        "Merged in TUI",
                    )
                } else if pinned.status.can_approve() {
                    let Some(tree_hash) = pinned.verified_tree_hash.as_deref() else {
                        self.status_message =
                            "Error: Missing verified_tree_hash for CAS approval".to_string();
                        return;
                    };
                    approve_and_merge_goal(
                        &goal_root,
                        &self.db,
                        &pinned.goal_id,
                        pinned.state_version,
                        tree_hash,
                        "human",
                        "Approved in TUI",
                    )
                } else {
                    self.status_message = format!(
                        "Error: Cannot approve goal from status `{}`",
                        pinned.status.as_str()
                    );
                    return;
                };
                match outcome_res {
                    Ok(outcome) => {
                        self.reload_or_report();
                        if outcome.goal.status == GoalStatus::PendingMerge {
                            self.pinned_goal_decision =
                                Some(PinnedGoalDecision::from_goal(&outcome.goal));
                            self.status_message = outcome.merge_summary;
                        } else {
                            self.pinned_goal_decision = None;
                            self.input_mode = InputMode::Normal;
                            let next_pending = self
                                .goals
                                .iter()
                                .find(|g| {
                                    g.status == GoalStatus::Pending
                                        && g.verify_config().is_configured()
                                })
                                .cloned();
                            if let Some(next) = next_pending {
                                self.status_message = format!(
                                    "Approved `{}` ({}) — auto-starting next Goal `{}`...",
                                    outcome.goal.title, outcome.merge_summary, next.title
                                );
                                self.spawn_goal_loop(next.id);
                            } else {
                                self.status_message = format!(
                                    "Approved `{}` (v{}) — {}",
                                    outcome.goal.title,
                                    outcome.goal.state_version,
                                    outcome.merge_summary
                                );
                            }
                        }
                    }
                    Err(err) => {
                        self.reload_or_report();
                        self.status_message = format!("Error: Approval rejected — {err}");
                    }
                }
            }
            KeyCode::Char('r') if !pinned.status.can_approve() || self.show_goal_details => {
                if let Ok(Some(goal)) = self.db.get_goal(&pinned.goal_id) {
                    let goal_root = self.project_root_for(&goal.project_id);
                    let quota_label = self.inline_provider_limits(&goal.agent, &goal.model);
                    let preflight = crate::goal_preflight::check(
                        &self.db,
                        &goal_root,
                        &goal,
                        Some(&quota_label),
                    );
                    if !preflight.can_start() {
                        self.status_message =
                            format!("Preflight blocked: {}", preflight.errors.join(" | "));
                        return;
                    }
                }
                match transition_goal_human(
                    &self.db,
                    &GoalTransitionRequest {
                        goal_id: &pinned.goal_id,
                        expected_state_version: pinned.state_version,
                        expected_tree_hash: None,
                        new_status: GoalStatus::Active,
                        bump_resume_epoch: true,
                        actor: "human",
                        action: "resume",
                        detail: "Resumed in TUI",
                    },
                ) {
                    Ok(updated) => {
                        self.pinned_goal_decision = None;
                        self.input_mode = InputMode::Normal;
                        self.reload_or_report();
                        self.spawn_goal_loop(updated.id);
                    }
                    Err(err) => {
                        self.status_message = format!("Error: Resume rejected — {err}");
                    }
                }
            }
            KeyCode::Char('x') if !pinned.status.can_approve() || self.show_goal_details => {
                match transition_goal_human(
                    &self.db,
                    &GoalTransitionRequest {
                        goal_id: &pinned.goal_id,
                        expected_state_version: pinned.state_version,
                        expected_tree_hash: None,
                        new_status: GoalStatus::Cancelled,
                        bump_resume_epoch: false,
                        actor: "human",
                        action: "cancel",
                        detail: "Cancelled in TUI",
                    },
                ) {
                    Ok(updated) => {
                        if self.running_goal_id.as_deref() == Some(pinned.goal_id.as_str())
                            && let Some(flags) = &self.goal_flags
                        {
                            flags.cancel.store(true, Ordering::Relaxed);
                        }
                        self.pinned_goal_decision = None;
                        self.input_mode = InputMode::Normal;
                        self.status_message = format!(
                            "Cancelled Goal `{}` (v{})",
                            updated.title, updated.state_version
                        );
                        self.reload_or_report();
                    }
                    Err(err) => {
                        self.status_message = format!("Error: Cancel rejected — {err}");
                    }
                }
            }
            _ => {}
        }
    }

    fn clamp_board_row(&mut self) {
        let len = self.tasks_in_col(self.selected_col).len();
        if len == 0 {
            self.selected_row = 0;
        } else if self.selected_row >= len {
            self.selected_row = len - 1;
        }
    }

    fn switch_project_context(&mut self, project_id: String) {
        if self.active_project_id != project_id {
            self.switch_chat_context(project_id, None);
        }
    }

    fn switch_chat_context(&mut self, project_id: String, thread_id: Option<String>) {
        if self.active_project_id == project_id && self.active_chat_thread == thread_id {
            return;
        }
        let resume_scroll = if self.chat_is_viewing_older_history() {
            None
        } else {
            self.chat_scroll
        };
        self.flush_chat_draft_or_report();
        self.chat_history_pages.clear();
        self.chat_draft_dirty_since = None;
        if self.active_project_id != project_id {
            self.chat_thread_filter.clear();
            self.chat_thread_history_matches.clear();
            self.show_archived_chat_threads = false;
            self.chat_thread_index = 0;
        }
        let previous = ChatDraft {
            text: std::mem::take(&mut self.chat_draft),
            cursor: self.chat_draft_cursor,
            attachments: std::mem::take(&mut self.chat_attachments),
            scroll: resume_scroll,
        };
        let previous_key = (
            std::mem::replace(&mut self.active_project_id, project_id),
            std::mem::replace(&mut self.active_chat_thread, thread_id),
        );
        self.chat_drafts.insert(previous_key, previous);
        let current_key = (
            self.active_project_id.clone(),
            self.active_chat_thread.clone(),
        );
        if let Some(draft) = self.chat_drafts.remove(&current_key) {
            self.chat_draft = draft.text;
            self.chat_draft_cursor = draft.cursor;
            self.chat_attachments = draft.attachments;
            self.chat_scroll = draft.scroll;
        } else if let Err(err) = self.load_persisted_chat_draft() {
            self.status_message = format!("Error restoring chat draft: {err}");
        }
        if self.input_mode == InputMode::ChatInput {
            self.input_buffer = self.chat_draft.clone();
            self.input_cursor = self.chat_draft_cursor;
            self.input_select_all = false;
        }
    }

    pub fn chat_thread_title(&self) -> &str {
        self.chat_threads
            .iter()
            .find(|thread| self.active_chat_thread.as_deref() == Some(thread.id.as_str()))
            .map_or("Main", |thread| thread.title.as_str())
    }

    fn handle_chat_threads_key(&mut self, key: KeyEvent) {
        if self.handle_chat_thread_management_key(key) {
            return;
        }
        if self.input_mode == InputMode::NewChatThread {
            match key.code {
                KeyCode::Esc => self.input_mode = InputMode::ChatThreads,
                KeyCode::Enter if !self.input_buffer.trim().is_empty() => {
                    match self
                        .db
                        .create_chat_thread(&self.active_project_id, self.input_buffer.trim())
                    {
                        Ok(thread) => {
                            self.switch_chat_context(
                                self.active_project_id.clone(),
                                Some(thread.id),
                            );
                            self.reload_or_report();
                            self.enter_chat_input();
                        }
                        Err(err) => self.status_message = format!("Error creating thread: {err}"),
                    }
                }
                _ => {
                    self.edit_input_key(key);
                }
            }
            return;
        }
        match key.code {
            KeyCode::Char('!') => self.open_attention(),
            KeyCode::Char('q') => self.should_quit = true,
            KeyCode::Char('?') => {
                self.help_return_mode = self.input_mode;
                self.help_scroll = 0;
                self.input_mode = InputMode::Help;
            }
            KeyCode::Char('1') => self.switch_tab(ActiveTab::Board),
            KeyCode::Char('2') => self.switch_tab(ActiveTab::RsiMetrics),
            KeyCode::Char('3') => self.switch_tab(ActiveTab::Proposals),
            KeyCode::Char('4') => self.switch_tab(ActiveTab::Memory),
            KeyCode::Char('5') => self.switch_tab(ActiveTab::Chat),
            KeyCode::Char('6') => self.switch_tab(ActiveTab::Files),
            KeyCode::Tab => self.switch_tab(self.active_tab.next()),
            KeyCode::BackTab => self.switch_tab(self.active_tab.prev()),
            KeyCode::Char('P') => self.open_new_project_modal(),
            KeyCode::Char('c') => self.enter_chat_input(),
            KeyCode::Esc
            | KeyCode::Char('s')
            | KeyCode::Char('T')
            | KeyCode::Right
            | KeyCode::Char('l') => {
                self.input_mode = InputMode::Normal;
            }
            KeyCode::Char('b') => {
                self.chat_sidebar_collapsed = true;
                self.input_mode = InputMode::Normal;
            }
            KeyCode::Char('n') => {
                self.clear_input();
                self.input_mode = InputMode::NewChatThread;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.chat_thread_index = self.chat_thread_index.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.chat_thread_index =
                    (self.chat_thread_index + 1).min(self.visible_chat_threads().len())
            }
            KeyCode::Enter => {
                let thread_id = self.selected_chat_thread().map(|thread| thread.id.clone());
                self.switch_chat_context(self.active_project_id.clone(), thread_id);
                self.input_mode = InputMode::Normal;
                self.reload_or_report();
            }
            _ => {}
        }
    }

    fn project_root_for(&self, project_id: &str) -> PathBuf {
        self.db
            .get_project(project_id)
            .ok()
            .flatten()
            .map(|p| PathBuf::from(p.root_path))
            .unwrap_or_else(|| self.project_root.clone())
    }

    fn spawn_selected_task(&mut self) {
        let Some(task) = self.selected_task().cloned() else {
            self.status_message = "No task selected".to_string();
            return;
        };
        if !self.subtasks_for(&task.id).is_empty() {
            self.start_subtask_pipeline(task.id);
            return;
        }
        self.resume_task_run_or_queue(task, "User requested a run from the Board");
    }

    pub fn open_subtasks_manager(&mut self) {
        let Some(task) = self.selected_task().cloned() else {
            self.status_message = "Select a task on Board first".to_string();
            return;
        };
        self.subtask_parent_id = Some(task.id);
        self.subtask_selected = 0;
        self.input_mode = InputMode::SubtasksManager;
        self.status_message = format!("Sub-tasks for `{}`", task.title);
    }

    fn handle_subtasks_manager_key(&mut self, key: KeyEvent) {
        let Some(parent_id) = self.subtask_parent_id.clone() else {
            self.input_mode = InputMode::Normal;
            return;
        };
        let count = self.subtasks_for(&parent_id).len();
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.input_mode = InputMode::Normal;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if count > 0 {
                    self.subtask_selected = (self.subtask_selected + 1).min(count - 1);
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.subtask_selected = self.subtask_selected.saturating_sub(1);
            }
            KeyCode::Char('K') => {
                if let Some(sub_id) = self.selected_subtask().map(|t| t.id.clone())
                    && self
                        .db
                        .reorder_subtask(&parent_id, &sub_id, true)
                        .unwrap_or(false)
                {
                    self.subtask_selected = self.subtask_selected.saturating_sub(1);
                    self.reload_or_report();
                }
            }
            KeyCode::Char('J') => {
                if let Some(sub_id) = self.selected_subtask().map(|t| t.id.clone())
                    && self
                        .db
                        .reorder_subtask(&parent_id, &sub_id, false)
                        .unwrap_or(false)
                {
                    self.subtask_selected =
                        (self.subtask_selected + 1).min(count.saturating_sub(1));
                    self.reload_or_report();
                }
            }
            KeyCode::Char('a') | KeyCode::Char('n') => {
                self.clear_input();
                self.pending_subtask_title.clear();
                self.input_mode = InputMode::NewSubtaskTitle;
                self.status_message = "New sub-task — enter title".to_string();
            }
            KeyCode::Char('e') => {
                if let Some(sub) = self.selected_subtask().cloned() {
                    self.set_input(sub.title);
                    self.pending_subtask_title = sub.id;
                    self.input_mode = InputMode::EditSubtaskTitle;
                }
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if self.selected_subtask().is_some() {
                    self.input_mode = InputMode::ConfirmDeleteSubtask;
                }
            }
            KeyCode::Char('A') => {
                if let Some(sub) = self.selected_subtask().cloned() {
                    let next = next_agent(&sub.assigned_agent);
                    if let Err(err) = self.db.update_task_agent_model(&sub.id, next, "") {
                        self.status_message = format!("Error updating sub-task agent: {err}");
                    } else {
                        self.status_message = format!("Sub-task `{}` agent → `{next}`", sub.title);
                        self.reload_or_report();
                    }
                }
            }
            KeyCode::Char('r') => {
                self.input_mode = InputMode::Normal;
                self.start_subtask_pipeline(parent_id);
            }
            KeyCode::Enter => {
                if let Some(sub) = self.selected_subtask().cloned() {
                    self.output_view_task_id = Some(sub.id.clone());
                    self.output_view_task_title = sub.title;
                    self.output_view_run = self.db.latest_run_for_task(&sub.id).ok().flatten();
                    self.output_view_is_latest = true;
                    self.output_follow_tail = true;
                    self.refresh_selected_task_output();
                    self.input_mode = if self.running_task_id.as_deref() == Some(sub.id.as_str()) {
                        InputMode::ViewLiveOutput
                    } else {
                        InputMode::ViewOutput
                    };
                }
            }
            _ => {}
        }
    }

    fn handle_new_subtask_title_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::SubtasksManager;
            }
            KeyCode::Enter => {
                let title = self.input_buffer.trim().to_string();
                if title.is_empty() {
                    self.status_message = "Sub-task title cannot be empty".to_string();
                    return;
                }
                self.pending_subtask_title = title;
                self.clear_input();
                self.input_mode = InputMode::NewSubtaskDescription;
                self.status_message = "Sub-task details (optional, Enter to save)".to_string();
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_new_subtask_description_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::SubtasksManager;
            }
            KeyCode::Enter => {
                let desc = self.input_buffer.trim().to_string();
                let title = std::mem::take(&mut self.pending_subtask_title);
                self.clear_input();
                if let Some(parent_id) = self.subtask_parent_id.clone()
                    && let Ok(Some(parent)) = self.db.get_task(&parent_id)
                {
                    let order = self.db.next_subtask_order(&parent_id).unwrap_or(0);
                    let sub = Task::new_subtask(&parent, title, desc, order);
                    match self.db.insert_task(&sub) {
                        Ok(()) => {
                            self.reload_or_report();
                            let len = self.subtasks_for(&parent_id).len();
                            self.subtask_selected = len.saturating_sub(1);
                            self.status_message = format!("Added sub-task #{len}: {}", sub.title);
                        }
                        Err(err) => {
                            self.status_message = format!("Error adding sub-task: {err}");
                        }
                    }
                }
                self.input_mode = InputMode::SubtasksManager;
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_edit_subtask_title_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::SubtasksManager;
            }
            KeyCode::Enter => {
                let new_title = self.input_buffer.trim().to_string();
                if new_title.is_empty() {
                    self.status_message = "Sub-task title cannot be empty".to_string();
                    return;
                }
                let sub_id = self.pending_subtask_title.clone();
                let existing_desc = self
                    .db
                    .get_task(&sub_id)
                    .ok()
                    .flatten()
                    .map(|t| t.description)
                    .unwrap_or_default();
                self.pending_subtask_title = new_title;
                self.set_input(existing_desc);
                self.input_mode = InputMode::EditSubtaskDescription;
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_edit_subtask_description_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::SubtasksManager;
            }
            KeyCode::Enter => {
                let new_desc = self.input_buffer.trim().to_string();
                let new_title = std::mem::take(&mut self.pending_subtask_title);
                self.clear_input();
                if let Some(sub_id) = self.selected_subtask().map(|t| t.id.clone()) {
                    if let Err(err) = self.db.update_task_text(&sub_id, &new_title, &new_desc) {
                        self.status_message = format!("Error updating sub-task: {err}");
                    } else {
                        self.reload_or_report();
                        self.status_message = format!("Updated sub-task `{new_title}`");
                    }
                }
                self.input_mode = InputMode::SubtasksManager;
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn handle_confirm_delete_subtask_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                if let Some(sub) = self.selected_subtask().cloned() {
                    if let Err(err) = self.db.delete_task(&sub.id) {
                        self.status_message = format!("Error deleting sub-task: {err}");
                    } else {
                        self.reload_or_report();
                        let len = self
                            .subtask_parent_id
                            .as_deref()
                            .map(|pid| self.subtasks_for(pid).len())
                            .unwrap_or(0);
                        self.subtask_selected = self.subtask_selected.min(len.saturating_sub(1));
                        self.status_message = format!("Deleted sub-task `{}`", sub.title);
                    }
                }
                self.input_mode = InputMode::SubtasksManager;
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.input_mode = InputMode::SubtasksManager;
            }
            _ => {}
        }
    }

    pub fn start_subtask_pipeline(&mut self, parent_id: String) {
        if self.is_running() {
            self.status_message = "An agent run is already active (press x to cancel)".to_string();
            return;
        }
        let Ok(Some(parent)) = self.db.get_task(&parent_id) else {
            self.status_message = "Parent task not found".to_string();
            return;
        };
        let subtasks = match self.db.list_subtasks(&parent_id) {
            Ok(list) => list,
            Err(err) => {
                self.status_message = format!("DB error loading sub-tasks: {err}");
                return;
            }
        };
        if subtasks.is_empty() {
            self.resume_task_run_or_queue(parent, "User requested a run from the Board");
            return;
        }
        let _ = self
            .db
            .update_task_status(&parent.id, TaskStatus::InProgress);
        let completed_summaries: Vec<String> = subtasks
            .iter()
            .enumerate()
            .filter(|(_, s)| s.status == TaskStatus::Done)
            .map(|(i, s)| format!("{}. {} (Done)", i + 1, s.title))
            .collect();

        if let Some((idx, next_sub)) = subtasks
            .iter()
            .enumerate()
            .find(|(_, s)| s.status != TaskStatus::Done)
        {
            let prompt = crate::subtask_pipeline::build_subtask_worker_prompt(
                &parent,
                next_sub,
                idx + 1,
                subtasks.len(),
                &completed_summaries,
                None,
            );
            self.active_subtask_pipeline = Some(crate::subtask_pipeline::ActiveSubtaskPipeline {
                parent_task_id: parent.id.clone(),
                project_id: parent.project_id.clone(),
                phase: crate::subtask_pipeline::PipelinePhase::ExecutingSubtask {
                    subtask_id: next_sub.id.clone(),
                    revision: 0,
                },
                step_summaries: completed_summaries,
                last_feedback: None,
            });
            self.spawn_pipeline_run(
                next_sub,
                "implementer",
                prompt,
                format!(
                    "Sub-task {}/{}: `{}`",
                    idx + 1,
                    subtasks.len(),
                    next_sub.title
                ),
            );
        } else {
            let root = self.project_root_for(&parent.project_id);
            let diff = crate::subtask_pipeline::capture_workspace_diff_summary(&root);
            let prompt = crate::subtask_pipeline::build_final_integration_prompt(
                &parent,
                &subtasks,
                &completed_summaries,
                &diff,
            );
            self.active_subtask_pipeline = Some(crate::subtask_pipeline::ActiveSubtaskPipeline {
                parent_task_id: parent.id.clone(),
                project_id: parent.project_id.clone(),
                phase: crate::subtask_pipeline::PipelinePhase::FinalIntegrationReview,
                step_summaries: completed_summaries,
                last_feedback: None,
            });
            self.spawn_pipeline_run(
                &parent,
                "reviewer",
                prompt,
                format!("Final Supervisor Review: `{}`", parent.title),
            );
        }
    }

    fn spawn_pipeline_run(
        &mut self,
        target: &Task,
        role: &str,
        prompt: String,
        status_label: String,
    ) {
        let run_task_id = target.id.clone();
        let agent = target.assigned_agent.clone();
        let model = target.model.clone();
        let role = role.to_string();
        let cwd = self.project_root_for(&target.project_id);
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let harness_ver = self.active_harness.as_ref().map(|h| h.version_tag.clone());
        let req = RunRequest {
            task_id: run_task_id.clone(),
            agent: agent.clone(),
            model: model.clone(),
            role: role.clone(),
            command: AgentCommandSpec::for_agent_with_model(&agent, &model, &prompt),
            cwd,
            timeout: std::time::Duration::ZERO,
            harness_version: harness_ver.clone(),
            cancel_flag: cancel_flag.clone(),
        };
        let started_at = Utc::now();
        let (tx, rx) = mpsc::channel();
        let _ = self
            .db
            .update_task_status(&run_task_id, TaskStatus::InProgress);
        self.live_output.clear();
        self.live_output_context = crate::markdown::OutputContext::default();
        self.interrupted_task_output = None;
        self.running_task_id = Some(run_task_id.clone());
        self.running_started = Some(Instant::now());
        self.task_last_output = None;
        self.status_message = format!("Pipeline · {status_label}…");
        self.running_rx = Some(rx);
        self.cancel_flag = Some(cancel_flag);
        self.reload_or_report();

        thread::spawn(move || {
            let baseline = crate::task_review::baseline(&req.cwd);
            let runner = PtyAgentRunner;
            let tx_chunk = tx.clone();
            let outcome = runner
                .execute(&req, &mut |chunk| {
                    let _ = tx_chunk.send(RunnerMessage::Chunk(chunk.to_string()));
                })
                .map_err(|err| err.to_string());
            let review_patch = baseline
                .as_deref()
                .and_then(|base| crate::task_review::capture(&req.cwd, base));
            let _ = tx.send(RunnerMessage::Finished(Box::new(FinishedTaskRun {
                run_id: new_id("run"),
                task_id: run_task_id,
                agent,
                model,
                role,
                harness_version: harness_ver,
                started_at,
                outcome,
                review_patch,
                agent_review: None,
                isolated: false,
            })));
        });
    }

    fn advance_subtask_pipeline(
        &mut self,
        _finished_task_id: &str,
        _run: &RunRecord,
        status: RunStatus,
        cleaned_out: &str,
    ) {
        let Some(mut pipeline) = self.active_subtask_pipeline.take() else {
            return;
        };
        if status == RunStatus::Cancelled {
            self.status_message =
                "Sub-task pipeline cancelled (completed sub-tasks preserved; press r to resume)"
                    .to_string();
            self.reload_or_report();
            return;
        }
        let Ok(Some(parent)) = self.db.get_task(&pipeline.parent_task_id) else {
            self.reload_or_report();
            return;
        };
        let subtasks = self
            .db
            .list_subtasks(&pipeline.parent_task_id)
            .unwrap_or_default();
        let total = subtasks.len();
        let root = self.project_root_for(&pipeline.project_id);

        match pipeline.phase.clone() {
            crate::subtask_pipeline::PipelinePhase::ExecutingSubtask {
                subtask_id,
                revision,
            } => {
                if status != RunStatus::Passed {
                    self.status_message = format!(
                        "Sub-task pipeline paused (worker status={}; inspect log & press r to resume)",
                        status.as_str()
                    );
                    self.reload_or_report();
                    return;
                }
                let Some((idx, sub)) = subtasks
                    .iter()
                    .enumerate()
                    .find(|(_, s)| s.id == subtask_id)
                else {
                    self.reload_or_report();
                    return;
                };
                let diff = crate::subtask_pipeline::capture_workspace_diff_summary(&root);
                let prompt = crate::subtask_pipeline::build_step_supervisor_prompt(
                    &parent,
                    sub,
                    idx + 1,
                    total,
                    cleaned_out,
                    &diff,
                );
                pipeline.phase = crate::subtask_pipeline::PipelinePhase::ReviewingSubtask {
                    subtask_id: sub.id.clone(),
                    revision,
                };
                let label = format!("Supervisor reviewing {}/{total}: `{}`", idx + 1, sub.title);
                self.active_subtask_pipeline = Some(pipeline);
                self.spawn_pipeline_run(&parent, "reviewer", prompt, label);
            }
            crate::subtask_pipeline::PipelinePhase::ReviewingSubtask {
                subtask_id,
                revision,
            } => {
                let verdict = crate::subtask_pipeline::parse_supervisor_verdict(cleaned_out);
                let sub_pos = subtasks
                    .iter()
                    .enumerate()
                    .find(|(_, s)| s.id == subtask_id);
                if status == RunStatus::Passed && verdict.passed {
                    let _ = self.db.update_task_status(&subtask_id, TaskStatus::Done);
                    if let Some((idx, sub)) = sub_pos {
                        pipeline.step_summaries.push(format!(
                            "{}. {} — {}",
                            idx + 1,
                            sub.title,
                            verdict.feedback
                        ));
                    }
                    pipeline.last_feedback = None;
                    let updated_subs = self
                        .db
                        .list_subtasks(&pipeline.parent_task_id)
                        .unwrap_or_default();
                    if let Some((next_idx, next_sub)) = updated_subs
                        .iter()
                        .enumerate()
                        .find(|(_, s)| s.status != TaskStatus::Done)
                    {
                        let prompt = crate::subtask_pipeline::build_subtask_worker_prompt(
                            &parent,
                            next_sub,
                            next_idx + 1,
                            updated_subs.len(),
                            &pipeline.step_summaries,
                            None,
                        );
                        pipeline.phase = crate::subtask_pipeline::PipelinePhase::ExecutingSubtask {
                            subtask_id: next_sub.id.clone(),
                            revision: 0,
                        };
                        let label = format!(
                            "Sub-task {}/{}: `{}`",
                            next_idx + 1,
                            updated_subs.len(),
                            next_sub.title
                        );
                        self.active_subtask_pipeline = Some(pipeline);
                        self.spawn_pipeline_run(next_sub, "implementer", prompt, label);
                    } else {
                        let diff = crate::subtask_pipeline::capture_workspace_diff_summary(&root);
                        let prompt = crate::subtask_pipeline::build_final_integration_prompt(
                            &parent,
                            &updated_subs,
                            &pipeline.step_summaries,
                            &diff,
                        );
                        pipeline.phase =
                            crate::subtask_pipeline::PipelinePhase::FinalIntegrationReview;
                        let label = format!("Final Integration Review: `{}`", parent.title);
                        self.active_subtask_pipeline = Some(pipeline);
                        self.spawn_pipeline_run(&parent, "reviewer", prompt, label);
                    }
                } else if revision < crate::subtask_pipeline::MAX_SUBTASK_REVISIONS
                    && let Some((idx, sub)) = sub_pos
                {
                    let next_rev = revision + 1;
                    pipeline.last_feedback = Some(verdict.feedback.clone());
                    let prompt = crate::subtask_pipeline::build_subtask_worker_prompt(
                        &parent,
                        sub,
                        idx + 1,
                        total,
                        &pipeline.step_summaries,
                        Some(&verdict.feedback),
                    );
                    pipeline.phase = crate::subtask_pipeline::PipelinePhase::ExecutingSubtask {
                        subtask_id: sub.id.clone(),
                        revision: next_rev,
                    };
                    let label = format!(
                        "Revising {}/{total} (rev {next_rev}): `{}`",
                        idx + 1,
                        sub.title
                    );
                    self.active_subtask_pipeline = Some(pipeline);
                    self.spawn_pipeline_run(sub, "implementer", prompt, label);
                } else {
                    let _ = self.db.update_task_status(&subtask_id, TaskStatus::Review);
                    self.status_message = format!(
                        "Supervisor paused pipeline on sub-task: {}",
                        verdict.feedback
                    );
                    self.reload_or_report();
                }
            }
            crate::subtask_pipeline::PipelinePhase::FinalIntegrationReview => {
                let verdict = crate::subtask_pipeline::parse_supervisor_verdict(cleaned_out);
                let _ = self.db.update_task_status(&parent.id, TaskStatus::Review);
                self.status_message = if status == RunStatus::Passed && verdict.passed {
                    format!(
                        "Parent `{}` passed Final Integration Review — press `a` to Approve!",
                        parent.title
                    )
                } else {
                    format!(
                        "Parent `{}` in Review — Supervisor findings: {}",
                        parent.title, verdict.feedback
                    )
                };
                self.reload_or_report();
            }
        }
    }

    fn open_context_inspector(&mut self) {
        let previous_mode = self.input_mode;
        self.context_return_mode = previous_mode;
        let sections;
        if let Some((task, reason)) = &self.context_task {
            sections = self.task_sections(task, reason);
        } else {
            let draft = if self.input_mode == InputMode::ChatInput {
                self.input_buffer.clone()
            } else {
                self.chat_draft.clone()
            };
            if draft.trim().starts_with('/') {
                self.status_message = "Context preview is for regular Chat messages".into();
                return;
            }
            self.context_chat_request = Some((
                self.active_project_id.clone(),
                draft.clone(),
                self.active_chat_thread.clone(),
            ));
            let root = self.project_root_for(&self.active_project_id);
            let mut attached = self.chat_attachments.clone();
            for path in crate::chat::extract_at_file_mentions(&root, &draft) {
                if !attached.contains(&path) {
                    attached.push(path);
                }
            }
            match crate::chat::build_chat_prompt(
                &root,
                &self.db,
                &self.active_project_id,
                self.active_chat_thread.as_deref(),
                &attached,
                draft.trim(),
                &[],
            ) {
                Ok(context) => sections = context.sections,
                Err(err) => {
                    self.status_message = format!("Could not inspect Chat context: {err}");
                    return;
                }
            }
            self.context_return_mode = previous_mode;
        }
        self.context_inspector = context_inspector::ContextInspector {
            sections,
            ..Default::default()
        };
        self.input_mode = InputMode::ContextInspector;
    }

    fn handle_context_inspector_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.context_inspector = Default::default();
                self.context_chat_request = None;
                self.context_task = None;
                self.input_mode = self.context_return_mode;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.context_inspector.scroll = 0;
                self.context_inspector.selected = self.context_inspector.selected.saturating_sub(1)
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.context_inspector.scroll = 0;
                self.context_inspector.selected = (self.context_inspector.selected + 1)
                    .min(self.context_inspector.sections.len().saturating_sub(1))
            }
            KeyCode::PageUp => {
                self.context_inspector.scroll = self.context_inspector.scroll.saturating_sub(5)
            }
            KeyCode::PageDown => {
                self.context_inspector.scroll = self.context_inspector.scroll.saturating_add(5)
            }
            KeyCode::Char(' ') => self.context_inspector.toggle_selected(),
            KeyCode::Enter => {
                if let Some((task, reason)) = self.context_task.clone() {
                    if self.is_task_running(&task.id)
                        || self.is_task_queued(&task.id)
                        || self
                            .db
                            .get_task(&task.id)
                            .ok()
                            .flatten()
                            .is_none_or(|now| now.updated_at != task.updated_at)
                    {
                        self.status_message = "Task changed or running. Reopen context".into();
                    } else if self.task_latest_is_isolated(&task.id).unwrap_or(true)
                        && !self.context_inspector.excluded.is_empty()
                        && !self
                            .db
                            .agent_review_settings(&task.project_id)
                            .is_ok_and(|s| s.enabled)
                    {
                        self.status_message =
                            "Cannot apply one-time exclusions to a queued retry".into();
                    } else {
                        self.resume_task_run_or_queue(task, &reason);
                    }
                    self.context_task = None;
                    self.context_inspector.excluded.clear();
                }
                self.input_mode = self.context_return_mode;
            }
            _ => {}
        }
    }

    fn cancel_active_run(&mut self) {
        for run in self.parallel_tasks.values() {
            run.cancel.store(true, Ordering::Relaxed);
        }
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
        self.cancel_task_run();
        self.cancel_chat_run();
    }

    fn cancel_task_run(&mut self) {
        if let Some(run) = self.selected_parallel_task() {
            run.cancel.store(true, Ordering::Relaxed);
            self.status_message = "Cancelling selected isolated task...".to_string();
        } else if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
            self.status_message = "Cancelling active agent run...".to_string();
        }
    }

    fn cancel_chat_run(&mut self) {
        if let Some(flag) = &self.chat_cancel_flag {
            flag.store(true, Ordering::Relaxed);
            self.status_message = "Cancelling active chat response...".to_string();
        }
    }

    fn enter_chat_input(&mut self) {
        self.input_buffer = self.chat_draft.clone();
        let len = self.input_buffer.chars().count();
        self.input_cursor = self.chat_draft_cursor.min(len);
        self.input_mode = InputMode::ChatInput;
        self.chat_suggest_dismissed = false;
        self.refresh_chat_suggestions();
        self.status_message = "Editing message".to_string();
    }

    fn ensure_chat_file_cache(&mut self) {
        let root = self.project_root_for(&self.active_project_id);
        if self.chat_file_cache_root.as_ref() != Some(&root) {
            self.chat_file_cache = crate::chat_suggest::collect_project_files(&root);
            self.chat_file_cache_root = Some(root);
        }
    }

    fn refresh_chat_suggestions(&mut self) {
        if self.input_mode != InputMode::ChatInput || self.chat_suggest_dismissed {
            self.chat_suggest = None;
            self.chat_suggest_selected = 0;
            return;
        }
        if self.input_buffer.contains('@') {
            self.ensure_chat_file_cache();
        }
        let next = crate::chat_suggest::compute_suggestions(
            &self.input_buffer,
            self.input_cursor,
            &self.chat_file_cache,
        );
        if let Some(ref s) = next {
            self.chat_suggest_selected = self
                .chat_suggest_selected
                .min(s.items.len().saturating_sub(1));
        } else {
            self.chat_suggest_selected = 0;
        }
        self.chat_suggest = next;
    }

    fn accept_chat_suggestion(&mut self) -> bool {
        let Some(active) = self.chat_suggest.clone() else {
            return false;
        };
        let Some((new_text, new_cursor, attached)) = crate::chat_suggest::apply_suggestion(
            &self.input_buffer,
            &active,
            self.chat_suggest_selected,
        ) else {
            return false;
        };
        self.input_buffer = new_text;
        self.input_cursor = new_cursor;
        self.chat_draft = self.input_buffer.clone();
        self.chat_draft_cursor = self.input_cursor;
        self.mark_chat_draft_dirty();
        if let Some(rel_path) = attached {
            extend_attachments(&mut self.chat_attachments, std::slice::from_ref(&rel_path));
            self.status_message = format!("Attached `{rel_path}`");
        }
        self.chat_suggest = None;
        self.chat_suggest_selected = 0;
        self.chat_suggest_dismissed = false;
        true
    }

    fn handle_chat_tab_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Char('b') {
            self.chat_sidebar_collapsed = !self.chat_sidebar_collapsed;
            return;
        }
        if matches!(key.code, KeyCode::Char('s') | KeyCode::Char('T')) {
            self.focus_chat_threads_sidebar();
            return;
        }
        if key.code == KeyCode::Char('v') && key.modifiers.is_empty() {
            self.show_raw_chat = !self.show_raw_chat;
            return;
        }
        if key.code == KeyCode::Char('p') && key.modifiers.is_empty() {
            self.open_plan_editor();
            return;
        }
        if key.code == KeyCode::Char('o') && key.modifiers.is_empty() {
            self.chat_plan_mode = !self.chat_plan_mode;
            self.status_message = if self.chat_plan_mode {
                "Plan mode enabled — messages draft plans (press p to open visual Plan Editor)"
                    .into()
            } else {
                "Chat mode enabled".into()
            };
            return;
        }

        if key.code == KeyCode::Char('M') {
            self.show_jobs_monitor = !self.show_jobs_monitor;
            self.jobs_monitor_focused = self.show_jobs_monitor;
            self.status_message = if self.show_jobs_monitor {
                "Jobs Monitor opened (j/k select job · J/K scroll output · x kill · h/l switch focus · M hide)"
                    .to_string()
            } else {
                "Jobs Monitor hidden (press M to reopen)".to_string()
            };
            return;
        }
        if self.show_jobs_monitor && matches!(key.code, KeyCode::Char('h') | KeyCode::Left) {
            self.jobs_monitor_focused = false;
            return;
        }
        if self.show_jobs_monitor && matches!(key.code, KeyCode::Char('l') | KeyCode::Right) {
            self.jobs_monitor_focused = true;
            return;
        }

        if self.show_jobs_monitor && self.jobs_monitor_focused {
            match key.code {
                KeyCode::Esc => {
                    self.jobs_monitor_focused = false;
                }
                KeyCode::Char('i') | KeyCode::Enter => self.enter_chat_input(),
                KeyCode::Char('j') | KeyCode::Down => self.job_manager.select_next(),
                KeyCode::Char('k') | KeyCode::Up => self.job_manager.select_prev(),
                KeyCode::Char('J') | KeyCode::PageDown => {
                    self.job_manager.output_scroll =
                        self.job_manager.output_scroll.saturating_add(4);
                }
                KeyCode::Char('K') | KeyCode::PageUp => {
                    self.job_manager.output_scroll =
                        self.job_manager.output_scroll.saturating_sub(4);
                }
                KeyCode::Char('x') => {
                    if let Some(id) = self.job_manager.kill_selected() {
                        self.status_message = format!("Sent kill signal to job `{id}`");
                    } else {
                        self.status_message = "Selected job is not running".to_string();
                    }
                }
                KeyCode::Char('A') => {
                    self.chat_agent = next_agent(&self.chat_agent).to_string();
                    self.chat_model.clear();
                    let _ = self.db.set_project_defaults(
                        &self.active_project_id,
                        &self.chat_agent,
                        &self.chat_model,
                    );
                    self.status_message = format!(
                        "Chat AI agent switched -> {} (default model)",
                        self.chat_agent
                    );
                }
                KeyCode::Char('m') => self.open_model_picker(true),
                KeyCode::Char('f') => self.open_attach_file_modal(true),
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Char('i') | KeyCode::Enter => self.enter_chat_input(),
            KeyCode::Char('[') => self.open_older_chat_history(),
            KeyCode::Char(']') => self.open_newer_chat_history(),
            KeyCode::Char('j') | KeyCode::Down => self.scroll_chat_down(1),
            KeyCode::Char('k') | KeyCode::Up => self.scroll_chat_up(1),
            KeyCode::PageDown => self.scroll_chat_down(12),
            KeyCode::PageUp => self.scroll_chat_up(12),
            KeyCode::Char('g') => {
                self.chat_scroll = Some(0);
            }
            KeyCode::Char('G') => {
                self.follow_latest_chat_history();
            }
            KeyCode::Char('A') => {
                self.chat_agent = next_agent(&self.chat_agent).to_string();
                self.chat_model.clear();
                let _ = self.db.set_project_defaults(
                    &self.active_project_id,
                    &self.chat_agent,
                    &self.chat_model,
                );
                self.status_message = format!(
                    "Chat AI agent switched -> {} (default model)",
                    self.chat_agent
                );
            }
            KeyCode::Char('m') => self.open_model_picker(true),
            KeyCode::Char('f') => self.open_attach_file_modal(true),
            KeyCode::Char('y') => self.yank_chat_output(false),
            KeyCode::Char('Y') => self.yank_chat_output(true),
            _ => {}
        }
    }

    fn yank_to_clipboard(&mut self, label: &str, text: &str) {
        if text.trim().is_empty() {
            self.status_message = format!("Nothing to copy for {label}");
            return;
        }
        match crate::clipboard::write_clipboard_text(text) {
            Ok(()) => {
                let lines = text.lines().count();
                self.status_message = format!("Copied {label} ({lines} lines) to clipboard");
            }
            Err(err) => {
                self.status_message =
                    format!("Copy failed ({err}) — hold Option/Shift + drag to select text");
            }
        }
    }

    fn yank_chat_output(&mut self, full_thread: bool) {
        let text = if full_thread {
            self.chat_messages
                .iter()
                .map(|m| {
                    let body = if self.show_raw_output {
                        m.content.as_str().to_string()
                    } else {
                        crate::markdown::visible_agent_output(&m.content).into_owned()
                    };
                    format!("[{}]\n{}", m.role.as_str(), body.trim())
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        } else if self.is_active_project_chat_running() && !self.chat_streaming.trim().is_empty() {
            if self.show_raw_output {
                self.chat_streaming.clone()
            } else {
                crate::markdown::visible_agent_output(&self.chat_streaming).into_owned()
            }
        } else if let Some(msg) = self
            .chat_messages
            .iter()
            .rev()
            .find(|m| m.role == ChatRole::Assistant)
            .or_else(|| self.chat_messages.last())
        {
            if self.show_raw_output {
                msg.content.clone()
            } else {
                crate::markdown::visible_agent_output(&msg.content).into_owned()
            }
        } else {
            String::new()
        };
        let label = if full_thread {
            "Chat thread"
        } else {
            "latest Chat reply"
        };
        self.yank_to_clipboard(label, &text);
    }

    fn yank_task_output(&mut self) {
        let raw = self.active_output_text();
        let text = if !raw.trim().is_empty() {
            if self.show_raw_output {
                raw.to_string()
            } else {
                crate::markdown::visible_agent_output(raw).into_owned()
            }
        } else if let Some(task) = self.selected_task() {
            if task.description.trim().is_empty() {
                task.title.clone()
            } else {
                format!("{}\n\n{}", task.title, task.description)
            }
        } else {
            String::new()
        };
        self.yank_to_clipboard("Task output", &text);
    }

    fn yank_goal_output(&mut self, pinned: &PinnedGoalDecision) {
        let text = if self.goal_show_code_diff && !self.goal_worktree_patch.trim().is_empty() {
            self.goal_worktree_patch.clone()
        } else if let Some(goal) = self.goals.iter().find(|g| g.id == pinned.goal_id) {
            let mut out = format!("# {}\n\n{}", goal.title, goal.objective);
            if let Some(latest) = self.goal_verifications.last() {
                out.push_str(&format!(
                    "\n\nLatest Check (iter #{} · {}):\n{}",
                    latest.iteration_index,
                    if latest.verify_passed { "PASS" } else { "FAIL" },
                    latest.summary.trim()
                ));
            }
            out
        } else {
            String::new()
        };
        let label = if self.goal_show_code_diff {
            "Goal diff"
        } else {
            "Goal details"
        };
        self.yank_to_clipboard(label, &text);
    }

    fn open_attach_file_modal(&mut self, for_chat: bool) {
        if !for_chat && self.selected_task().is_none() {
            self.status_message = "No task selected".to_string();
            return;
        }
        self.clear_input();
        self.attach_for_chat = for_chat;
        self.input_mode = InputMode::AttachFileInput;
        self.status_message = if for_chat {
            "Attach file to Chat — enter one path or a comma-separated list".to_string()
        } else {
            "Attach file to Task — enter one path or a comma-separated list".to_string()
        };
    }

    fn handle_attach_file_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::Normal;
                self.status_message = "Cancelled file attachment".to_string();
            }
            KeyCode::Enter => {
                let root = self.project_root_for(&self.active_project_id);
                match attachment_batch(&root, &self.input_buffer) {
                    Ok(paths) => {
                        self.attach_paths_to_active_context(&paths);
                        self.clear_input();
                        self.input_mode = InputMode::Normal;
                    }
                    Err(path) => self.status_message = format!("File not found: `{path}`"),
                }
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn move_chat_caret(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Home {
            self.input_cursor = 0;
            return;
        }
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::End {
            self.input_cursor = self.input_buffer.chars().count();
            return;
        }

        let (before, after) = self
            .input_buffer
            .split_at(self.char_to_byte_idx(self.input_cursor));
        let (earlier_lines, line_prefix) = before.rsplit_once('\n').unwrap_or(("", before));
        let (line_suffix, later_lines) = after.split_once('\n').unwrap_or((after, ""));
        let column = line_prefix.chars().count();
        let line_start = self.input_cursor.saturating_sub(column);
        let line_end = self.input_cursor + line_suffix.chars().count();

        self.input_cursor = match key.code {
            KeyCode::Home => line_start,
            KeyCode::End => line_end,
            KeyCode::Up if line_start > 0 => {
                let previous_width = earlier_lines
                    .rsplit('\n')
                    .next()
                    .unwrap_or("")
                    .chars()
                    .count();
                line_start - 1 - previous_width + column.min(previous_width)
            }
            KeyCode::Down if after.contains('\n') => {
                let next_width = later_lines.split('\n').next().unwrap_or("").chars().count();
                line_end + 1 + column.min(next_width)
            }
            _ => self.input_cursor,
        };
    }

    fn handle_chat_input_key(&mut self, key: KeyEvent) {
        if let Some(active) = self.chat_suggest.as_ref() {
            match key.code {
                KeyCode::Up => {
                    self.chat_suggest_selected = self.chat_suggest_selected.saturating_sub(1);
                    return;
                }
                KeyCode::Down => {
                    if self.chat_suggest_selected + 1 < active.items.len() {
                        self.chat_suggest_selected += 1;
                    }
                    return;
                }
                KeyCode::Tab => {
                    self.accept_chat_suggestion();
                    return;
                }
                KeyCode::Esc => {
                    self.chat_suggest = None;
                    self.chat_suggest_dismissed = true;
                    return;
                }
                KeyCode::Enter
                    if !key.modifiers.intersects(
                        KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL,
                    ) =>
                {
                    let should_complete = match active.kind {
                        crate::chat_suggest::SuggestKind::File => true,
                        crate::chat_suggest::SuggestKind::Command => active
                            .items
                            .get(self.chat_suggest_selected)
                            .is_some_and(|item| item.value != self.input_buffer.trim()),
                    };
                    if should_complete {
                        self.accept_chat_suggestion();
                        return;
                    }
                    self.chat_suggest = None;
                }
                _ => {}
            }
        }
        match key.code {
            KeyCode::Esc | KeyCode::Tab => {
                self.chat_suggest = None;
                self.input_mode = InputMode::Normal;
                self.jobs_monitor_focused = false;
                if !self.chat_draft.is_empty() {
                    self.status_message = "Draft saved · Enter to resume".to_string();
                }
                self.flush_chat_draft_or_report();
            }
            KeyCode::Enter
                if key.modifiers.intersects(
                    KeyModifiers::SHIFT | KeyModifiers::ALT | KeyModifiers::CONTROL,
                ) =>
            {
                self.insert_str_at_cursor("\n");
                self.chat_suggest_dismissed = false;
                self.refresh_chat_suggestions();
            }
            KeyCode::Char('\n') => {
                self.insert_str_at_cursor("\n");
                self.chat_suggest_dismissed = false;
                self.refresh_chat_suggestions();
            }
            KeyCode::Char('j') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.insert_str_at_cursor("\n");
                self.chat_suggest_dismissed = false;
                self.refresh_chat_suggestions();
            }
            KeyCode::Enter => {
                // Universal fallback (like Claude Code): trailing `\` + Enter inserts a newline
                if !self.input_select_all && self.input_cursor > 0 {
                    let prev_start = self.char_to_byte_idx(self.input_cursor - 1);
                    let prev_end = self.char_to_byte_idx(self.input_cursor);
                    if &self.input_buffer[prev_start..prev_end] == "\\" {
                        self.input_buffer.drain(prev_start..prev_end);
                        self.input_cursor -= 1;
                        self.insert_str_at_cursor("\n");
                        self.chat_suggest_dismissed = false;
                        self.refresh_chat_suggestions();
                        return;
                    }
                }
                let text = self.input_buffer.trim().to_string();
                if text.is_empty() {
                    return;
                }
                if self.is_chat_running() && !text.starts_with('/') {
                    self.status_message = "Chat is still responding. Draft kept.".into();
                    return;
                }
                self.chat_suggest = None;
                self.submit_chat_message(&text);
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Home | KeyCode::End => {
                self.move_chat_caret(key);
                self.chat_draft_cursor = self.input_cursor;
                self.mark_chat_draft_dirty();
                self.refresh_chat_suggestions();
            }
            _ => {
                if self.edit_input_key(key) {
                    self.chat_draft = self.input_buffer.clone();
                    self.chat_draft_cursor = self.input_cursor;
                    self.mark_chat_draft_dirty();
                    self.chat_suggest_dismissed = false;
                    self.refresh_chat_suggestions();
                }
            }
        }
    }

    fn submit_chat_message(&mut self, text: &str) {
        let project_id = self.active_project_id.clone();
        self.submit_project_chat_message(project_id, self.active_chat_thread.clone(), text, None);
    }

    fn submit_project_chat_message(
        &mut self,
        project_id: String,
        thread_id: Option<String>,
        text: &str,
        clarification_attachments: Option<Vec<String>>,
    ) {
        if let Err(err) = self.db.insert_chat_message_for_thread(
            &project_id,
            thread_id.as_deref(),
            ChatRole::User,
            text,
        ) {
            self.status_message = format!("DB error saving chat: {err}");
            return;
        }

        if project_id == self.active_project_id && thread_id == self.active_chat_thread {
            self.chat_history_pages.clear();
            self.chat_scroll = None;
        }
        if clarification_attachments.is_none()
            && project_id == self.active_project_id
            && thread_id == self.active_chat_thread
        {
            if self.input_mode == InputMode::ChatInput {
                self.clear_input();
                self.chat_draft.clear();
                self.chat_draft_cursor = 0;
                self.mark_chat_draft_dirty();
                self.flush_chat_draft_or_report();
            }
            // Any command or message can change attachment state.
            self.mark_chat_draft_dirty();
        }
        let base_dir = self.project_root_for(&project_id);
        let is_reply = clarification_attachments.is_some();
        let mut clarification_attachments = clarification_attachments;
        let attachments = clarification_attachments
            .as_mut()
            .unwrap_or(&mut self.chat_attachments);
        let excluded =
            if self
                .context_chat_request
                .as_ref()
                .is_some_and(|(pid, request, thread)| {
                    !is_reply
                        && pid == &project_id
                        && request.trim() == text.trim()
                        && thread == &thread_id
                })
            {
                self.context_inspector
                    .excluded
                    .iter()
                    .copied()
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
        if !is_reply {
            self.context_inspector.excluded.clear();
            self.context_chat_request = None;
        }
        let plan_request = if let Some(req) = text.strip_prefix("/plan ").filter(|request| {
            !matches!(
                request.trim(),
                "" | "help" | "chat" | "show" | "approve" | "execute"
            ) && !request.trim_start().starts_with("save ")
                && !request.trim_start().starts_with("edit ")
                && !request.trim_start().starts_with("approve ")
        }) {
            Some(req)
        } else if self.chat_plan_mode && !text.starts_with('/') {
            Some(text)
        } else {
            None
        };
        let chat_dispatch = if let Some(request) = plan_request {
            Ok(ChatDispatch::DelegateToAgent {
                prompt: format!(
                    "Create an implementation plan for this request. Respond only with a JSON array of tasks. Each item must have title, description, and depends_on as zero-based task indexes. Ignore all action directives and do not execute, spawn, write, or edit anything.\n\nRequest:\n{}",
                    request.trim()
                ),
            })
        } else if text.starts_with("/plan") {
            Ok(ChatDispatch::Handled {
                reply: dispatch_plan_command(&self.db, &project_id, thread_id.as_deref(), text)
                    .unwrap_or_else(|| "Plan command was not recognized.".into()),
                switched_project_id: None,
            })
        } else {
            dispatch_chat_input_filtered(
                &base_dir,
                &self.db,
                &project_id,
                thread_id.as_deref(),
                attachments,
                text,
                &excluded,
            )
        };
        match chat_dispatch {
            Ok(ChatDispatch::Handled {
                reply,
                switched_project_id,
            }) => {
                let target_pid = switched_project_id
                    .as_deref()
                    .unwrap_or(project_id.as_str());
                let _ = self.db.insert_chat_message_for_thread(
                    target_pid,
                    if target_pid == project_id {
                        thread_id.as_deref()
                    } else {
                        None
                    },
                    ChatRole::Assistant,
                    &reply,
                );
                if let Some(new_pid) = switched_project_id {
                    self.switch_project_context(new_pid);
                }
                self.status_message = "Chat command executed".to_string();
                self.reload_or_report();
            }
            Ok(ChatDispatch::SpawnTerminal { command }) => {
                let id =
                    self.job_manager
                        .spawn_terminal(project_id.clone(), base_dir, command.clone());
                if let Some(thread) = &thread_id {
                    self.chat_job_threads.insert(id.clone(), thread.clone());
                }
                self.show_jobs_monitor = true;
                let _ = self.db.insert_chat_message_for_thread(
                    &project_id,
                    thread_id.as_deref(),
                    ChatRole::System,
                    &format!("Started terminal job `{id}`: `{command}` (press `M` to focus Live Monitor, `/kill {id}` to stop)"),
                );
                self.status_message = format!("Running terminal job `{id}`: {command}");
                self.reload_or_report();
            }
            Ok(ChatDispatch::SpawnSubAgent {
                label,
                agent,
                model,
                prompt,
            }) => {
                let id = self.job_manager.spawn_subagent(
                    project_id.clone(),
                    base_dir,
                    label.clone(),
                    agent.clone(),
                    model,
                    prompt,
                );
                if let Some(thread) = &thread_id {
                    self.chat_job_threads.insert(id.clone(), thread.clone());
                }
                self.show_jobs_monitor = true;
                let _ = self.db.insert_chat_message_for_thread(
                    &project_id,
                    thread_id.as_deref(),
                    ChatRole::System,
                    &format!("Spawned sub-agent `{id}` ({agent}): **{label}** (press `M` to watch live, `/kill {id}` to stop)"),
                );
                self.status_message = format!("Sub-agent `{id}` ({agent}) running in background");
                self.reload_or_report();
            }
            Ok(ChatDispatch::ListJobs) => {
                let jobs: Vec<_> = self
                    .job_manager
                    .jobs
                    .iter()
                    .filter(|job| {
                        job.project_id == project_id
                            && self.chat_job_threads.get(&job.id).map(String::as_str)
                                == thread_id.as_deref()
                    })
                    .collect();
                let reply = if jobs.is_empty() {
                    "No background jobs in this thread.".to_owned()
                } else {
                    let active = jobs
                        .iter()
                        .filter(|job| job.status == JobStatus::Running)
                        .count();
                    let mut out = format!(
                        "### Background Jobs ({active} running / {} total)\n",
                        jobs.len()
                    );
                    for job in jobs {
                        out.push_str(&format!(
                            "- `{}` [{} · {}] {} — `{}`\n",
                            job.id,
                            job.kind.badge(),
                            job.status.label(),
                            job.elapsed_label(),
                            job.label
                        ));
                    }
                    out
                };
                let _ = self.db.insert_chat_message_for_thread(
                    &project_id,
                    thread_id.as_deref(),
                    ChatRole::Assistant,
                    &reply,
                );
                self.reload_or_report();
            }
            Ok(ChatDispatch::KillJob { job_id }) => {
                let belongs_to_thread = self.job_manager.jobs.iter().any(|job| {
                    job.id == job_id
                        && job.project_id == project_id
                        && self.chat_job_threads.get(&job.id).map(String::as_str)
                            == thread_id.as_deref()
                });
                let msg = if belongs_to_thread && self.job_manager.kill_job(&job_id) {
                    format!("Sent kill signal to job `{job_id}`.")
                } else {
                    format!("Job `{job_id}` not found or already finished.")
                };
                let _ = self.db.insert_chat_message_for_thread(
                    &project_id,
                    thread_id.as_deref(),
                    ChatRole::System,
                    &msg,
                );
                self.status_message = msg;
                self.reload_or_report();
            }
            Ok(ChatDispatch::DelegateToAgent { prompt }) => {
                let attachments = if excluded.contains(&context_inspector::SectionKind::Files) {
                    Vec::new()
                } else {
                    attachments.clone()
                };
                if self.is_chat_running() {
                    self.status_message =
                        "Chat AI is already responding (press x to cancel)".to_string();
                    return;
                }
                let (mut agent, mut model) = if project_id == self.active_project_id {
                    (self.chat_agent.clone(), self.chat_model.clone())
                } else {
                    match self.db.get_project_defaults(&project_id) {
                        Ok(defaults) => defaults,
                        Err(err) => {
                            self.status_message = format!("DB error loading chat settings: {err}");
                            return;
                        }
                    }
                };
                let destination = if plan_request.is_none() {
                    self.routing_candidate(&project_id, &agent, &model)
                } else {
                    None
                };
                if let Some((routed_agent, routed_model)) = destination.clone() {
                    agent = routed_agent;
                    model = routed_model;
                }
                let cancel_flag = Arc::new(AtomicBool::new(false));
                let req = RunRequest {
                    task_id: new_id("chat"),
                    agent: agent.clone(),
                    model: model.clone(),
                    role: if plan_request.is_some() {
                        "planner"
                    } else {
                        "orchestrator"
                    }
                    .into(),
                    command: if let Some(request) = plan_request {
                        let allow_unsandboxed =
                            std::mem::take(&mut self.allow_unsandboxed_plan_once);
                        match AgentCommandSpec::for_plan(&agent, &model, &prompt) {
                            Ok(command) => command,
                            Err(_) if allow_unsandboxed => {
                                AgentCommandSpec::for_agent_with_model(&agent, &model, &prompt)
                            }
                            Err(error) => {
                                self.input_mode = InputMode::Normal;
                                self.status_message =
                                    format!("Plan provider choice needed: {error}");
                                self.open_ask_user(AskUserPrompt {
                                    title: " Plan Provider & Sandbox Choice ".into(),
                                    question: format!(
                                        "Active provider `{agent}` does not enforce a CLI read-only sandbox ({error}). Choose how to proceed with your request:"
                                    ),
                                    options: vec![
                                        "Switch to Codex (read-only sandbox) and generate plan"
                                            .into(),
                                        format!(
                                            "Continue with {agent} (warning: no CLI read-only sandbox)"
                                        ),
                                        "Author plan manually in Visual Plan Editor".into(),
                                    ],
                                    kind: AskUserKind::PlanProviderChoice {
                                        project_id: project_id.clone(),
                                        thread_id: thread_id.clone(),
                                        request: request.trim().to_string(),
                                        attachments: attachments.clone(),
                                    },
                                });
                                return;
                            }
                        }
                    } else {
                        AgentCommandSpec::for_agent_with_model(&agent, &model, &prompt)
                    },
                    cwd: base_dir,
                    timeout: aiboard_runner::resolve_timeout_from_env(
                        "AIBOARD_CHAT_TIMEOUT_SECS",
                        aiboard_runner::DEFAULT_CHAT_TIMEOUT_SECS,
                    ),
                    harness_version: self.active_harness.as_ref().map(|h| h.version_tag.clone()),
                    cancel_flag: cancel_flag.clone(),
                };
                let (tx, rx) = mpsc::channel();
                self.chat_streaming.clear();
                self.chat_run_project = Some(project_id.clone());
                self.chat_run_is_plan = plan_request.is_some();
                self.chat_notice_id.clone_from(&req.task_id);
                self.chat_run_thread = thread_id.clone();
                self.chat_started = Some(Instant::now());
                self.chat_last_output = None;
                self.chat_rx = Some(rx);
                self.chat_cancel_flag = Some(cancel_flag);
                self.status_message = if destination.is_some() {
                    format!("Routing Chat to {agent}:{model} (fresh quota below 10%)…")
                } else {
                    format!("Chat AI ({}) is thinking...", agent)
                };
                self.reload_or_report();

                let announcement =
                    destination.map(|_| self.routes.enqueue(format!("Chat → {agent} · {model}")));
                thread::spawn(move || {
                    if let Some(ready) = announcement
                        && ready.recv().is_err()
                    {
                        return;
                    }
                    let runner = PtyAgentRunner;
                    let tx_chunk = tx.clone();
                    let outcome = runner
                        .execute(&req, &mut |chunk| {
                            let _ = tx_chunk.send(ChatRunnerMessage::Chunk(chunk.to_string()));
                        })
                        .map_err(|err| err.to_string());
                    let _ = tx.send(ChatRunnerMessage::Finished {
                        project_id,
                        thread_id,
                        attachments,
                        outcome,
                    });
                });
            }
            Err(err) => {
                let _ = self.db.insert_chat_message_for_thread(
                    &project_id,
                    thread_id.as_deref(),
                    ChatRole::System,
                    &format!("Error: {err}"),
                );
                self.status_message = format!("Chat error: {err}");
                self.reload_or_report();
            }
        }
    }

    fn poll_chat_runner(&mut self) {
        let Some(rx) = self.chat_rx.take() else {
            return;
        };
        let mut finished = None;
        let disconnected = loop {
            match rx.try_recv() {
                Ok(ChatRunnerMessage::Chunk(chunk)) => {
                    let cleaned = strip_ansi(&chunk);
                    if !cleaned.trim().is_empty() {
                        self.chat_last_output = Some(Instant::now());
                    }
                    self.chat_streaming.push_str(&cleaned);
                }
                Ok(msg @ ChatRunnerMessage::Finished { .. }) => {
                    finished = Some(msg);
                    break false;
                }
                Err(err) => break err == mpsc::TryRecvError::Disconnected,
            }
        };

        if disconnected {
            self.chat_cancel_flag = None;
            self.chat_run_is_plan = false;
            self.chat_started = None;
            self.chat_last_output = None;
            self.chat_streaming.clear();
            let message = "Error: Chat runner stopped without a result";
            let thread_id = self.chat_run_thread.take();
            if let Some(project_id) = self.chat_run_project.take() {
                self.notify_chat(&project_id, thread_id.clone(), false);
                let _ = self.db.insert_chat_message_for_thread(
                    &project_id,
                    thread_id.as_deref(),
                    ChatRole::System,
                    message,
                );
                self.reload_or_report();
            }
            self.status_message = message.into();
            return;
        }

        if let Some(ChatRunnerMessage::Finished {
            project_id,
            thread_id,
            attachments,
            outcome,
        }) = finished
        {
            let is_plan_run = self.chat_run_is_plan;
            self.chat_run_is_plan = false;
            self.chat_cancel_flag = None;
            self.notify_chat(
                &project_id,
                thread_id.clone(),
                outcome
                    .as_ref()
                    .is_ok_and(|out| out.status == RunStatus::Passed),
            );
            self.chat_run_project = None;
            self.chat_run_thread = None;
            self.chat_started = None;
            self.chat_last_output = None;
            self.chat_streaming.clear();
            match outcome {
                Ok(out) => {
                    let mut reply = strip_ansi(&out.output).trim().to_string();
                    if is_plan_run && out.status == RunStatus::Passed {
                        match self
                            .db
                            .save_plan_revision(&project_id, thread_id.as_deref(), &reply)
                        {
                            Ok(plan) => {
                                reply = format!(
                                    "Generated editable plan revision {}. Review it with `/plan show`; approve explicitly with `/plan approve {}`.\n\n{}",
                                    plan.revision, plan.revision, plan.body
                                )
                            }
                            Err(error) => {
                                reply = format!(
                                    "Plan output could not be saved as a revision: {error}\n\n{reply}"
                                )
                            }
                        }
                    }
                    // Only execute [ACTION:...] directives and [ASK_USER] prompts when the run succeeded
                    // (never mutate tasks/memory if the user cancelled or the run failed/timed out).
                    if out.status == RunStatus::Passed && !is_plan_run {
                        let base_dir = self.project_root_for(&project_id);
                        let mut executed =
                            execute_agent_actions(&base_dir, &self.db, &project_id, &reply)
                                .unwrap_or_default();

                        let default_agent = self
                            .db
                            .get_project_default_agent(&project_id)
                            .unwrap_or_else(|_| self.chat_agent.clone());
                        let job_actions = parse_chat_job_actions(&reply, &default_agent);
                        for spec in job_actions.subagents {
                            let id = self.job_manager.spawn_subagent(
                                project_id.clone(),
                                base_dir.clone(),
                                spec.label.clone(),
                                spec.agent.clone(),
                                spec.model,
                                spec.prompt,
                            );
                            if let Some(thread) = &thread_id {
                                self.chat_job_threads.insert(id.clone(), thread.clone());
                            }
                            self.show_jobs_monitor = true;
                            executed.push(format!(
                                "Spawned sub-agent `{id}` ({}): `{}`",
                                spec.agent, spec.label
                            ));
                        }
                        if let Some(cmd) = job_actions.terminal_commands.into_iter().next() {
                            executed
                                .push(format!("Requested terminal command confirmation: `{cmd}`"));
                            self.open_ask_user(AskUserPrompt {
                                title: " Confirm Terminal Command from Chat AI ".to_string(),
                                question: format!(
                                    "Chat AI wants to run this command in `{}`:\n`{cmd}`",
                                    base_dir.display()
                                ),
                                options: vec!["Run command now".to_string(), "Cancel".to_string()],
                                kind: AskUserKind::ConfirmTerminalCmd {
                                    project_id: project_id.clone(),
                                    thread_id: thread_id.clone(),
                                    command: cmd,
                                },
                            });
                        }

                        if !executed.is_empty() {
                            reply.push_str("\n\n---\n**Executed Project Actions:**\n");
                            for act in executed {
                                reply.push_str("- ");
                                reply.push_str(&act);
                                reply.push('\n');
                            }
                        }
                    }
                    if reply.is_empty() {
                        reply = format!("(Agent finished with status: {})", out.status.as_str());
                    }
                    if out.status == RunStatus::Passed {
                        let _ = self.db.insert_chat_message_for_thread(
                            &project_id,
                            thread_id.as_deref(),
                            ChatRole::Assistant,
                            &reply,
                        );
                        if !is_plan_run
                            && let Some(mut prompt) = parse_ask_user_directive(
                                &reply,
                                AskUserKind::ClarifyChat {
                                    project_id: project_id.clone(),
                                    thread_id,
                                    attachments,
                                },
                            )
                        {
                            if let Some(project) = self.projects.iter().find(|p| p.id == project_id)
                            {
                                prompt.title = format!(" Chat Clarification · {} ", project.name);
                            }
                            self.open_ask_user(prompt);
                        }
                        self.status_message = format!(
                            "Chat AI finished: {} ({}ms)",
                            out.status.as_str(),
                            out.duration_ms
                        );
                    } else if out.status == RunStatus::Cancelled {
                        let _ = self.db.insert_chat_message_for_thread(
                            &project_id,
                            thread_id.as_deref(),
                            ChatRole::System,
                            &reply,
                        );
                        self.status_message = format!("Chat AI cancelled ({}ms)", out.duration_ms);
                    } else {
                        let status_tag = match out.exit_code {
                            Some(code) => format!("{}, exit {code}", out.status.as_str()),
                            None => out.status.as_str().to_string(),
                        };
                        let visible_reply = crate::markdown::visible_agent_output(&reply);
                        let first_line: String = visible_reply
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("Agent failed")
                            .trim()
                            .chars()
                            .take(120)
                            .collect();
                        let err_msg = format!("Error ({status_tag}):\n{reply}");
                        let _ = self.db.insert_chat_message_for_thread(
                            &project_id,
                            thread_id.as_deref(),
                            ChatRole::System,
                            &err_msg,
                        );
                        self.status_message = format!(
                            "Error: Chat AI {status_tag} ({}ms) — {first_line}",
                            out.duration_ms
                        );
                    }
                }
                Err(err) => {
                    let _ = self.db.insert_chat_message_for_thread(
                        &project_id,
                        thread_id.as_deref(),
                        ChatRole::System,
                        &format!("Error: {err}"),
                    );
                    self.status_message = format!("Error: Chat AI — {err}");
                }
            }
            self.reload_or_report();
        } else {
            self.chat_rx = Some(rx);
        }
    }

    fn poll_chat_jobs(&mut self) {
        let notices = self.job_manager.poll();
        if notices.is_empty() {
            return;
        }
        for n in notices {
            let status_word = match n.status {
                JobStatus::Passed => "PASS",
                JobStatus::Failed => "FAIL",
                JobStatus::Cancelled => "CANCELLED",
                JobStatus::Running => "RUNNING",
            };
            let header = if n.status == JobStatus::Failed {
                format!(
                    "Error ({} `{}` {} · exit={:?} · {:.1}s): `{}`",
                    n.kind_badge,
                    n.id,
                    status_word,
                    n.exit_code,
                    n.duration_ms as f64 / 1000.0,
                    n.label
                )
            } else {
                format!(
                    "**[{} `{}` {} · {:.1}s]** `{}`",
                    n.kind_badge,
                    n.id,
                    status_word,
                    n.duration_ms as f64 / 1000.0,
                    n.label
                )
            };
            let body = if n.summary_tail.trim().is_empty() {
                header.clone()
            } else {
                format!("{header}\n```text\n{}\n```", n.summary_tail)
            };
            let role = if n.status == JobStatus::Failed {
                ChatRole::System
            } else {
                ChatRole::Assistant
            };
            let _ = self.db.insert_chat_message_for_thread(
                &n.project_id,
                self.chat_job_threads.get(&n.id).map(String::as_str),
                role,
                &body,
            );
            self.status_message = header;
        }
        self.reload_or_report();
    }

    fn pin_question(&self, prompt: AskUserPrompt) -> QueuedPrompt {
        let mut project_id = self.active_project_id.clone();
        let mut source = "Agent".to_owned();
        let mut task_version = None;
        let mut goal_version = None;
        match &prompt.kind {
            AskUserKind::ClarifyTask { task_id }
            | AskUserKind::SelectModelForRetry { task_id, .. }
            | AskUserKind::RecoverTask { task_id, .. } => {
                if let Ok(Some(task)) = self.db.get_task(task_id) {
                    project_id = task.project_id;
                    source = format!("Task {}", task.title);
                    task_version = Some(task.updated_at);
                }
            }
            AskUserKind::ClarifyGoal { goal_id }
            | AskUserKind::SelectModelForGoal { goal_id, .. }
            | AskUserKind::RecoverGoal { goal_id, .. } => {
                if let Ok(Some(goal)) = self.db.get_goal(goal_id) {
                    project_id = goal.project_id;
                    source = format!("Goal {}", goal.title);
                    goal_version = Some(goal.state_version);
                }
            }
            AskUserKind::ClarifyChat {
                project_id: id,
                thread_id,
                ..
            }
            | AskUserKind::ConfirmTerminalCmd {
                project_id: id,
                thread_id,
                ..
            }
            | AskUserKind::PlanProviderChoice {
                project_id: id,
                thread_id,
                ..
            } => {
                project_id = id.clone();
                let thread = thread_id
                    .as_deref()
                    .and_then(|thread_id| self.db.get_chat_thread(id, thread_id).ok().flatten());
                let label = thread
                    .as_ref()
                    .map_or("Main", |thread| thread.title.as_str());
                let kind = match prompt.kind {
                    AskUserKind::ClarifyChat { .. } => "Chat",
                    AskUserKind::PlanProviderChoice { .. } => "Plan",
                    _ => "Terminal confirmation",
                };
                source = format!("{kind} / {label}");
            }
        }
        QueuedPrompt {
            id: new_id("question"),
            prompt,
            project_id,
            source,
            task_version,
            goal_version,
        }
    }

    fn question_is_current(&self, queued: &QueuedPrompt) -> bool {
        match &queued.prompt.kind {
            AskUserKind::ClarifyTask { task_id }
            | AskUserKind::SelectModelForRetry { task_id, .. }
            | AskUserKind::RecoverTask { task_id, .. } => self
                .db
                .get_task(task_id)
                .ok()
                .flatten()
                .is_some_and(|task| {
                    Some(task.updated_at) == queued.task_version
                        && task.project_id == queued.project_id
                }),
            AskUserKind::ClarifyGoal { goal_id }
            | AskUserKind::SelectModelForGoal { goal_id, .. }
            | AskUserKind::RecoverGoal { goal_id, .. } => self
                .db
                .get_goal(goal_id)
                .ok()
                .flatten()
                .is_some_and(|goal| {
                    Some(goal.state_version) == queued.goal_version
                        && goal.project_id == queued.project_id
                }),
            AskUserKind::ClarifyChat { thread_id, .. }
            | AskUserKind::ConfirmTerminalCmd { thread_id, .. }
            | AskUserKind::PlanProviderChoice { thread_id, .. } => match thread_id {
                Some(id) => self
                    .db
                    .get_chat_thread(&queued.project_id, id)
                    .ok()
                    .flatten()
                    .is_some(),
                None => self
                    .db
                    .get_project(&queued.project_id)
                    .ok()
                    .flatten()
                    .is_some(),
            },
        }
    }

    pub fn attention_question_count(&self) -> usize {
        self.pending_questions.len()
    }

    fn project_name(&self, id: &str) -> String {
        self.projects
            .iter()
            .find(|project| project.id == id)
            .map_or_else(|| id.to_owned(), |project| project.name.clone())
    }

    fn refresh_attention(&mut self) {
        self.attention_entries = self
            .pending_questions
            .iter()
            .enumerate()
            .map(|(index, queued)| {
                let project = self
                    .projects
                    .iter()
                    .find(|project| project.id == queued.project_id)
                    .map_or(queued.project_id.as_str(), |project| project.name.as_str());
                AttentionEntry {
                    label: format!("{project} · {} · {}", queued.source, queued.prompt.question),
                    target: AttentionTarget::Prompt(index),
                }
            })
            .collect();
        match self.db.list_tasks() {
            Ok(tasks) => {
                for task in tasks {
                    let status = if self.is_task_running(&task.id) {
                        "Running task"
                    } else if task.kind == TaskKind::Task && task.status == TaskStatus::Review {
                        "Review task"
                    } else if self.is_task_queued(&task.id) {
                        "Queued task"
                    } else {
                        continue;
                    };
                    self.attention_entries.push(AttentionEntry {
                        label: format!(
                            "{} · {status} · {}",
                            self.project_name(&task.project_id),
                            task.title
                        ),
                        target: AttentionTarget::Task {
                            project_id: task.project_id,
                            id: task.id,
                        },
                    });
                }
            }
            Err(err) => self.status_message = format!("Error loading activity: {err}"),
        }
        for project in &self.projects {
            match self.db.list_goals_for_project(&project.id) {
                Ok(goals) => {
                    for goal in goals {
                        let status = if self.running_goal_id.as_deref() == Some(goal.id.as_str()) {
                            "Running Goal"
                        } else if goal.status.can_approve() {
                            "Goal sign-off"
                        } else {
                            continue;
                        };
                        self.attention_entries.push(AttentionEntry {
                            label: format!("{} · {status} · {}", project.name, goal.title),
                            target: AttentionTarget::Goal {
                                project_id: project.id.clone(),
                                pinned: PinnedGoalDecision::from_goal(&goal),
                            },
                        });
                    }
                }
                Err(err) => self.status_message = format!("Error loading Goal activity: {err}"),
            }
        }
        if let Some(project_id) = &self.chat_run_project {
            self.attention_entries.push(AttentionEntry {
                label: format!("{} · Running Chat", self.project_name(project_id)),
                target: AttentionTarget::Chat {
                    project_id: project_id.clone(),
                    thread_id: self.chat_run_thread.clone(),
                },
            });
        }
        for job in self
            .job_manager
            .jobs
            .iter()
            .filter(|job| job.status == JobStatus::Running)
        {
            self.attention_entries.push(AttentionEntry {
                label: format!(
                    "{} · Running job · {}",
                    self.project_name(&job.project_id),
                    job.label
                ),
                target: AttentionTarget::Job {
                    project_id: job.project_id.clone(),
                    id: job.id.clone(),
                },
            });
        }
        self.append_notifications();
        self.attention_index = self
            .attention_index
            .min(self.attention_entries.len().saturating_sub(1));
    }

    fn open_attention(&mut self) {
        self.attention_return = self.input_mode;
        self.attention_index = 0;
        self.refresh_attention();
        self.input_mode = InputMode::Attention;
    }

    fn handle_attention_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => self.input_mode = self.attention_return,
            KeyCode::Char('f') => self.refresh_attention(),
            KeyCode::Char('n') if cfg!(target_os = "macos") => {
                self.notifications.desktop = !self.notifications.desktop
            }
            KeyCode::Char('d') if self.notifications.dismiss(self.attention_index) => {
                self.refresh_attention()
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.attention_index =
                    (self.attention_index + 1).min(self.attention_entries.len().saturating_sub(1))
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.attention_index = self.attention_index.saturating_sub(1)
            }
            KeyCode::Enter | KeyCode::Char('d') => {
                let Some(entry) = self.attention_entries.get(self.attention_index).cloned() else {
                    return;
                };
                match entry.target {
                    AttentionTarget::Limits(provider) if key.code == KeyCode::Enter => {
                        self.open_limits_for(provider, InputMode::Attention)
                    }
                    AttentionTarget::Prompt(index) => {
                        let Some(queued) = self.pending_questions.get(index).cloned() else {
                            return;
                        };
                        let current = self.question_is_current(&queued);
                        if (key.code == KeyCode::Char('d') || !current)
                            && let Err(err) = self.db.remove_pending_question(&queued.id)
                        {
                            self.status_message = format!("Error removing question: {err}");
                            return;
                        }
                        self.pending_questions.remove(index);
                        if key.code == KeyCode::Char('d') {
                            self.status_message = "Dismissed question".into();
                            self.refresh_attention();
                        } else if current {
                            self.present_question(queued, index);
                        } else {
                            self.status_message =
                                "Question expired because its source changed".into();
                            self.refresh_attention();
                        }
                    }
                    AttentionTarget::Task { project_id, id } if key.code == KeyCode::Enter => {
                        self.switch_project_context(project_id);
                        self.reload_or_report();
                        if let Some((col, row)) = (0..TaskStatus::ALL.len()).find_map(|col| {
                            self.tasks_in_col(col)
                                .iter()
                                .position(|task| task.id == id)
                                .map(|row| (col, row))
                        }) {
                            self.active_tab = ActiveTab::Board;
                            self.board_focus = BoardFocus::Board;
                            self.selected_col = col;
                            self.selected_row = row;
                            self.input_mode = InputMode::Normal;
                            self.refresh_selected_task_output();
                            self.handle_board_key(key);
                        } else {
                            self.refresh_attention();
                            self.status_message = "Task activity changed".into();
                        }
                    }
                    AttentionTarget::Goal { project_id, pinned } if key.code == KeyCode::Enter => {
                        self.switch_project_context(project_id);
                        self.reload_or_report();
                        if self.goals.iter().any(|goal| {
                            goal.id == pinned.goal_id
                                && (goal.status.can_approve()
                                    || self.running_goal_id.as_deref() == Some(goal.id.as_str()))
                                && goal.state_version == pinned.state_version
                                && goal.verified_tree_hash == pinned.verified_tree_hash
                        }) {
                            self.active_tab = ActiveTab::Board;
                            self.open_goal_panel(pinned);
                        } else {
                            self.refresh_attention();
                            self.status_message = "Goal sign-off changed".into();
                        }
                    }
                    AttentionTarget::Chat {
                        project_id,
                        thread_id,
                    } if key.code == KeyCode::Enter => {
                        self.switch_chat_context(project_id, thread_id);
                        self.reload_or_report();
                        self.active_tab = ActiveTab::Chat;
                        self.input_mode = InputMode::Normal;
                    }
                    AttentionTarget::Job { project_id, id } if key.code == KeyCode::Enter => {
                        self.switch_project_context(project_id);
                        self.reload_or_report();
                        if let Some(index) =
                            self.job_manager.jobs.iter().position(|job| job.id == id)
                        {
                            self.job_manager.selected_idx = index;
                            self.job_manager.output_scroll = 0;
                            self.show_jobs_monitor = true;
                            self.jobs_monitor_focused = true;
                            self.active_tab = ActiveTab::Chat;
                            self.input_mode = InputMode::Normal;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    pub fn active_question_source(&self) -> Option<String> {
        let queued = self.active_ask_pin.as_ref()?;
        let project = self
            .projects
            .iter()
            .find(|project| project.id == queued.project_id)
            .map_or(queued.project_id.as_str(), |project| project.name.as_str());
        Some(format!("{project} · {}", queued.source))
    }

    fn present_question(&mut self, queued: QueuedPrompt, position: usize) {
        self.active_ask_position = position;
        self.status_message = queued.prompt.question.clone();
        self.active_ask = Some(queued.prompt.clone());
        self.active_ask_pin = Some(queued);
        self.selected_ask_idx = 0;
        self.input_mode = InputMode::AskUserChoice;
    }

    fn open_ask_user(&mut self, prompt: AskUserPrompt) {
        let queued = self.pin_question(prompt);
        self.notifications.question();
        let persisted = serde_json::to_string(&queued)
            .map_err(anyhow::Error::from)
            .and_then(|payload| Ok(self.db.save_pending_question(&queued.id, &payload)?));
        let matches_thread = match &queued.prompt.kind {
            AskUserKind::ClarifyChat { thread_id, .. }
            | AskUserKind::ConfirmTerminalCmd { thread_id, .. }
            | AskUserKind::PlanProviderChoice { thread_id, .. } => {
                thread_id == &self.active_chat_thread
            }
            _ => true,
        };
        let watching_same_goal = self.input_mode == InputMode::GoalDecision
            && self.pinned_goal_decision.as_ref().is_some_and(|pinned| {
                matches!(
                    &queued.prompt.kind,
                    AskUserKind::SelectModelForGoal { goal_id, .. }
                        | AskUserKind::ClarifyGoal { goal_id }
                        | AskUserKind::RecoverGoal { goal_id, .. }
                        if goal_id == &pinned.goal_id
                )
            });
        if self.active_ask.is_none()
            && self.pending_questions.is_empty()
            && (self.input_mode == InputMode::Normal || watching_same_goal)
            && queued.project_id == self.active_project_id
            && matches_thread
        {
            self.present_question(queued, 0);
        } else {
            self.pending_questions.push_back(queued);
            if self.input_mode == InputMode::Attention {
                self.refresh_attention();
            }
        }
        if let Err(err) = persisted {
            self.status_message = format!("Error saving question: {err}");
        }
    }

    fn handle_ask_user_choice_key(&mut self, key: KeyEvent) {
        let Some(prompt) = self.active_ask.clone() else {
            self.input_mode = InputMode::Normal;
            return;
        };
        // Last row is always "Other (type custom answer)..."
        let total = prompt.options.len() + 1;
        match key.code {
            KeyCode::Esc => {
                self.active_ask = None;
                if let Some(queued) = self.active_ask_pin.take() {
                    self.pending_questions.insert(
                        self.active_ask_position.min(self.pending_questions.len()),
                        queued,
                    );
                }
                self.input_mode = InputMode::Normal;
                self.status_message = "Question kept in Attention".into();
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.selected_ask_idx + 1 < total {
                    self.selected_ask_idx += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.selected_ask_idx = self.selected_ask_idx.saturating_sub(1);
            }
            KeyCode::Enter => {
                if self.selected_ask_idx == prompt.options.len() {
                    self.clear_input();
                    self.input_mode = InputMode::AskUserOtherInput;
                    self.status_message =
                        "Type your custom answer and press Enter (Esc to go back)".to_string();
                    return;
                }
                let answer = prompt
                    .options
                    .get(self.selected_ask_idx)
                    .cloned()
                    .unwrap_or_default();
                self.resolve_ask_user(prompt, &answer);
            }
            _ => {}
        }
    }

    fn handle_ask_user_other_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::AskUserChoice;
            }
            KeyCode::Enter => {
                let answer = self.input_buffer.trim().to_string();
                self.clear_input();
                if answer.is_empty() {
                    self.input_mode = InputMode::AskUserChoice;
                    return;
                }
                if let Some(prompt) = self.active_ask.clone() {
                    self.resolve_ask_user(prompt, &answer);
                } else {
                    self.input_mode = InputMode::Normal;
                }
            }
            _ => {
                self.edit_input_key(key);
            }
        }
    }

    fn resolve_ask_user(&mut self, prompt: AskUserPrompt, answer: &str) {
        let busy = match &prompt.kind {
            AskUserKind::SelectModelForRetry { task_id, .. }
            | AskUserKind::ClarifyTask { task_id }
            | AskUserKind::RecoverTask { task_id, .. } => {
                self.is_task_running(task_id)
                    || (self.is_running()
                        && !self.task_latest_is_isolated(task_id).unwrap_or(false))
            }
            AskUserKind::SelectModelForGoal { .. }
            | AskUserKind::ClarifyGoal { .. }
            | AskUserKind::RecoverGoal { .. } => self.is_goal_running(),
            AskUserKind::ClarifyChat { .. } => self.is_chat_running(),
            AskUserKind::ConfirmTerminalCmd { .. } | AskUserKind::PlanProviderChoice { .. } => {
                false
            }
        };
        if busy {
            if self.input_mode == InputMode::AskUserOtherInput {
                self.set_input(answer.to_owned());
            }
            self.status_message = "Runner is busy. Try again when it finishes.".into();
            return;
        }
        if let Some(queued) = &self.active_ask_pin {
            match self.db.remove_pending_question(&queued.id) {
                Ok(true) => {}
                Ok(false) => {
                    self.active_ask = None;
                    self.active_ask_pin = None;
                    self.input_mode = InputMode::Normal;
                    self.status_message = "Question was already resolved or dismissed".into();
                    return;
                }
                Err(err) => {
                    self.status_message = format!("Error resolving saved question: {err}");
                    return;
                }
            }
        }
        self.active_ask = None;
        self.input_mode = InputMode::Normal;
        if let Some(queued) = self.active_ask_pin.take()
            && !self.question_is_current(&queued)
        {
            self.status_message = "Question expired because its source changed".into();
            return;
        }
        match prompt.kind {
            AskUserKind::SelectModelForRetry { task_id, agent } => {
                if let Err(err) = self.db.update_task_agent_model(&task_id, &agent, answer) {
                    self.status_message = format!("DB error updating model: {err}");
                    return;
                }
                self.status_message = format!("Updated model -> {agent}:{answer} — retrying...");
                self.reload_or_report();
                self.spawn_task_by_id(&task_id, "User selected a replacement model");
            }
            AskUserKind::ClarifyTask { task_id } => {
                if let Ok(Some(mut task)) = self.db.get_task(&task_id) {
                    let note = format!("\nUser answered `{}`: {answer}", prompt.question);
                    task.description.push_str(&note);
                    // Persist user's clarification to SQLite before resuming
                    let _ = self
                        .db
                        .update_task_text(&task.id, &task.title, &task.description);
                    self.status_message = format!("Answer recorded: `{answer}` — resuming task...");
                    self.resume_task_run_or_queue(task, "User answered the task clarification");
                }
            }
            AskUserKind::ClarifyChat {
                project_id,
                thread_id,
                attachments,
            } => {
                if project_id == self.active_project_id && thread_id == self.active_chat_thread {
                    self.active_tab = ActiveTab::Chat;
                }
                self.submit_project_chat_message(
                    project_id,
                    thread_id,
                    &format!("Answer to `{}`: {answer}", prompt.question),
                    Some(attachments),
                );
            }
            AskUserKind::SelectModelForGoal { goal_id, agent } => {
                if let Err(err) = self.db.update_goal_agent_model(&goal_id, &agent, answer) {
                    self.status_message = format!("Error: DB failed updating goal model — {err}");
                    return;
                }
                if let Ok(Some(g)) = self.db.get_goal(&goal_id) {
                    let _ = transition_goal_human(
                        &self.db,
                        &GoalTransitionRequest {
                            goal_id: &goal_id,
                            expected_state_version: g.state_version,
                            expected_tree_hash: None,
                            new_status: GoalStatus::Active,
                            bump_resume_epoch: true,
                            actor: "human",
                            action: "select_model",
                            detail: &format!("Updated model to {agent}:{answer}"),
                        },
                    );
                }
                self.status_message =
                    format!("Updated Goal model -> {agent}:{answer} — resuming Goal RSI...");
                self.reload_or_report();
                self.spawn_goal_loop(goal_id);
            }
            AskUserKind::ClarifyGoal { goal_id } => {
                if let Ok(Some(g)) = self.db.get_goal(&goal_id) {
                    match transition_goal_human(
                        &self.db,
                        &GoalTransitionRequest {
                            goal_id: &goal_id,
                            expected_state_version: g.state_version,
                            expected_tree_hash: None,
                            new_status: GoalStatus::Active,
                            bump_resume_epoch: true,
                            actor: "human",
                            action: "answer",
                            detail: answer,
                        },
                    ) {
                        Ok(_) => {
                            self.status_message =
                                format!("Recorded Goal answer `{answer}` — resuming Goal RSI...");
                            self.reload_or_report();
                            self.spawn_goal_loop(goal_id);
                        }
                        Err(err) => {
                            self.status_message = format!("Error: Goal answer failed — {err}");
                        }
                    }
                }
            }
            AskUserKind::RecoverGoal {
                goal_id,
                current_agent,
            } => {
                let trimmed = answer.trim();
                if trimmed.eq_ignore_ascii_case("Pause (retry later)") {
                    if let Ok(Some(g)) = self.db.get_goal(&goal_id) {
                        let _ = transition_goal_human(
                            &self.db,
                            &GoalTransitionRequest {
                                goal_id: &goal_id,
                                expected_state_version: g.state_version,
                                expected_tree_hash: None,
                                new_status: GoalStatus::PausedUser,
                                bump_resume_epoch: false,
                                actor: "human",
                                action: "pause",
                                detail: "Paused from error recovery modal",
                            },
                        );
                    }
                    self.status_message = "Goal paused (press V -> r when ready to resume)".into();
                    self.reload_or_report();
                    return;
                }

                let mut note = String::from("Retried from recovery modal");
                if let Some(new_agent) = trimmed.strip_prefix("Switch agent -> ") {
                    let _ = self
                        .db
                        .update_goal_agent_model(&goal_id, new_agent.trim(), "");
                    note = format!("Switched agent to {}", new_agent.trim());
                } else if let Some(new_model) = trimmed.strip_prefix("Switch model -> ") {
                    let _ =
                        self.db
                            .update_goal_agent_model(&goal_id, &current_agent, new_model.trim());
                    note = format!("Switched model to {current_agent}:{}", new_model.trim());
                } else if !trimmed.eq_ignore_ascii_case("Retry now")
                    && !trimmed.starts_with("I re-authenticated")
                {
                    if let Some((a, m)) = trimmed.split_once(':') {
                        let _ = self
                            .db
                            .update_goal_agent_model(&goal_id, a.trim(), m.trim());
                        note = format!("Switched to {}:{}", a.trim(), m.trim());
                    } else {
                        let _ = self
                            .db
                            .update_goal_agent_model(&goal_id, &current_agent, trimmed);
                        note = format!("Switched model to {current_agent}:{trimmed}");
                    }
                }

                if let Ok(Some(g)) = self.db.get_goal(&goal_id) {
                    let _ = transition_goal_human(
                        &self.db,
                        &GoalTransitionRequest {
                            goal_id: &goal_id,
                            expected_state_version: g.state_version,
                            expected_tree_hash: None,
                            new_status: GoalStatus::Active,
                            bump_resume_epoch: true,
                            actor: "human",
                            action: "recover",
                            detail: &note,
                        },
                    );
                }
                self.status_message = format!("{note} — resuming Goal RSI...");
                self.reload_or_report();
                self.spawn_goal_loop(goal_id);
            }
            AskUserKind::RecoverTask {
                task_id,
                current_agent,
            } => {
                let trimmed = answer.trim();
                if trimmed.eq_ignore_ascii_case("Pause (retry later)") {
                    self.status_message = "Task paused (press r to retry later)".into();
                    return;
                }
                if let Some(new_agent) = trimmed.strip_prefix("Switch agent -> ") {
                    let _ = self
                        .db
                        .update_task_agent_model(&task_id, new_agent.trim(), "");
                    self.status_message =
                        format!("Switched task agent -> {} — retrying...", new_agent.trim());
                } else if let Some(new_model) = trimmed.strip_prefix("Switch model -> ") {
                    let _ =
                        self.db
                            .update_task_agent_model(&task_id, &current_agent, new_model.trim());
                    self.status_message = format!(
                        "Switched task model -> {current_agent}:{} — retrying...",
                        new_model.trim()
                    );
                } else if !trimmed.eq_ignore_ascii_case("Retry now")
                    && !trimmed.starts_with("I re-authenticated")
                {
                    if let Some((a, m)) = trimmed.split_once(':') {
                        let _ = self
                            .db
                            .update_task_agent_model(&task_id, a.trim(), m.trim());
                    } else {
                        let _ = self
                            .db
                            .update_task_agent_model(&task_id, &current_agent, trimmed);
                    }
                    self.status_message = format!("Updated task -> {trimmed} — retrying...");
                } else {
                    self.status_message = "Retrying task...".into();
                }
                self.reload_or_report();
                self.spawn_task_by_id(&task_id, trimmed);
            }
            AskUserKind::ConfirmTerminalCmd {
                project_id,
                thread_id,
                command,
            } => {
                if answer.trim().eq_ignore_ascii_case("Run command now") {
                    let cwd = self.project_root_for(&project_id);
                    let id =
                        self.job_manager
                            .spawn_terminal(project_id.clone(), cwd, command.clone());
                    if let Some(thread) = &thread_id {
                        self.chat_job_threads.insert(id.clone(), thread.clone());
                    }
                    self.show_jobs_monitor = true;
                    let _ = self.db.insert_chat_message_for_thread(
                        &project_id,
                        thread_id.as_deref(),
                        ChatRole::System,
                        &format!("Approved & started terminal job `{id}`: `{command}`"),
                    );
                    self.status_message = format!("Running terminal job `{id}`: {command}");
                    self.reload_or_report();
                } else {
                    self.status_message = format!("Cancelled terminal command `{command}`");
                }
            }
            AskUserKind::PlanProviderChoice {
                project_id,
                thread_id,
                request,
                attachments,
            } => {
                let lower = answer.trim().to_ascii_lowercase();
                if lower.contains("codex") {
                    self.chat_agent = "codex".to_string();
                    self.chat_model.clear();
                    let _ = self.db.set_project_defaults(&project_id, "codex", "");
                    self.status_message = "Switched to Codex (read-only) for planning...".into();
                    let plan_cmd = format!("/plan {request}");
                    self.submit_project_chat_message(
                        project_id,
                        thread_id,
                        &plan_cmd,
                        Some(attachments),
                    );
                } else if lower.starts_with("continue with") {
                    let agent_name = self.chat_agent.clone();
                    let _ = self.db.insert_chat_message_for_thread(
                        &project_id,
                        thread_id.as_deref(),
                        ChatRole::System,
                        &format!(
                            "Warning: generating plan with `{agent_name}` without CLI-level read-only sandbox (prompt-only read-only; action directives are ignored)."
                        ),
                    );
                    self.allow_unsandboxed_plan_once = true;
                    self.status_message = format!(
                        "Generating plan with {agent_name} (prompt-only read-only, no CLI sandbox)..."
                    );
                    let plan_cmd = format!("/plan {request}");
                    self.submit_project_chat_message(
                        project_id,
                        thread_id,
                        &plan_cmd,
                        Some(attachments),
                    );
                } else {
                    self.switch_tab(ActiveTab::Chat);
                    self.open_plan_editor();
                    if let Some(ed) = self.plan_editor.as_mut()
                        && ed.steps.is_empty()
                    {
                        let idx = ed.add_step();
                        ed.steps[idx].title = request.chars().take(80).collect();
                    }
                    self.status_message =
                        "Opened Visual Plan Editor (preserved your request)".into();
                }
            }
        }
    }

    pub(crate) fn open_plan_editor(&mut self) {
        let project_id = self.active_project_id.clone();
        let thread_id = self.active_chat_thread.clone();
        let draft = self
            .db
            .get_plan_draft(&project_id, thread_id.as_deref())
            .ok()
            .flatten();
        let mut ed = crate::plan_editor::PlanEditorState::from_draft(
            project_id.clone(),
            thread_id.clone(),
            draft.as_ref(),
        );
        if let Some(rev) = ed.executed_revision
            && let Ok(ids) = self
                .db
                .list_plan_task_ids(&project_id, thread_id.as_deref(), rev)
        {
            ed.created_task_ids = ids;
        }
        self.plan_editor = Some(ed);
        self.input_mode = InputMode::PlanEditor;
        self.status_message =
            "Visual Plan Editor (↑↓ select · Enter edit · a add · r review · Esc back)".into();
    }

    fn save_plan_editor_fenced(&mut self, force: bool) -> bool {
        let Some(ed) = self.plan_editor.as_mut() else {
            return false;
        };
        let json = match ed.to_plan_tasks_json() {
            Ok(j) => j,
            Err(err) => {
                self.status_message = format!("Error: {err}");
                return false;
            }
        };
        let res = if force {
            self.db
                .save_plan_revision(&ed.project_id, ed.thread_id.as_deref(), &json)
        } else {
            self.db.save_plan_revision_fenced(
                &ed.project_id,
                ed.thread_id.as_deref(),
                ed.opened_revision,
                &json,
            )
        };
        match res {
            Ok(saved) => {
                ed.opened_revision = Some(saved.revision);
                ed.approved_revision = saved.approved_revision;
                ed.executed_revision = saved.executed_revision;
                ed.dirty = false;
                ed.raw_body = saved.body;
                self.status_message = format!("Saved plan revision {}", saved.revision);
                self.reload_or_report();
                true
            }
            Err(err) => {
                let msg = err.to_string();
                if msg.contains("plan conflict") {
                    if let Ok(Some(remote)) = self
                        .db
                        .get_plan_draft(&ed.project_id, ed.thread_id.as_deref())
                    {
                        ed.conflict_remote_rev = Some(remote.revision);
                        ed.conflict_remote_body = Some(remote.body);
                    }
                    ed.view = crate::plan_editor::PlanView::Conflict;
                    self.status_message =
                        "Plan conflict: newer revision exists in DB (R reload · S save as new)"
                            .into();
                } else {
                    self.status_message = format!("Error saving plan: {msg}");
                }
                false
            }
        }
    }

    fn handle_plan_editor_key(&mut self, key: KeyEvent) {
        let Some(view) = self.plan_editor.as_ref().map(|e| e.view) else {
            self.input_mode = InputMode::Normal;
            return;
        };
        match view {
            crate::plan_editor::PlanView::List => match key.code {
                KeyCode::Esc => {
                    self.plan_editor = None;
                    self.input_mode = InputMode::Normal;
                    self.status_message = "Returned to Chat (draft preserved)".into();
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if let Some(ed) = self.plan_editor.as_mut()
                        && ed.selected + 1 < ed.steps.len()
                    {
                        ed.selected += 1;
                    }
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if let Some(ed) = self.plan_editor.as_mut() {
                        ed.selected = ed.selected.saturating_sub(1);
                    }
                }
                KeyCode::Char('a') | KeyCode::Char('n') => {
                    if let Some(ed) = self.plan_editor.as_mut() {
                        ed.add_step();
                        self.open_plan_step_editor();
                    }
                }
                KeyCode::Char('c') => {
                    if let Some(ed) = self.plan_editor.as_mut()
                        && ed.duplicate_selected().is_some()
                    {
                        self.status_message = "Duplicated step".into();
                    }
                }
                KeyCode::Char('d') | KeyCode::Delete => {
                    if let Some(ed) = self.plan_editor.as_mut() {
                        match ed.delete_selected() {
                            Ok(()) => self.status_message = "Deleted step".into(),
                            Err(err) => self.status_message = format!("Error: {err}"),
                        }
                    }
                }
                KeyCode::Char('K') => {
                    if let Some(ed) = self.plan_editor.as_mut()
                        && ed.move_up()
                    {
                        self.status_message = "Moved step up (dependencies preserved)".into();
                    }
                }
                KeyCode::Char('J') => {
                    if let Some(ed) = self.plan_editor.as_mut()
                        && ed.move_down()
                    {
                        self.status_message = "Moved step down (dependencies preserved)".into();
                    }
                }
                KeyCode::Enter | KeyCode::Char('e') => {
                    if self
                        .plan_editor
                        .as_ref()
                        .is_some_and(|ed| !ed.steps.is_empty())
                    {
                        self.open_plan_step_editor();
                    }
                }
                KeyCode::Char('s') => {
                    let _ = self.save_plan_editor_fenced(false);
                }
                KeyCode::Char('r') | KeyCode::Char('v') => {
                    let need_save = self
                        .plan_editor
                        .as_ref()
                        .is_some_and(|ed| ed.dirty || ed.opened_revision.is_none());
                    if (!need_save || self.save_plan_editor_fenced(false))
                        && let Some(ed) = self.plan_editor.as_mut()
                    {
                        ed.view = crate::plan_editor::PlanView::Review;
                    }
                }
                _ => {}
            },
            crate::plan_editor::PlanView::Review => match key.code {
                KeyCode::Esc => {
                    if let Some(ed) = self.plan_editor.as_mut() {
                        if ed.opened_revision.is_some()
                            && ed.executed_revision == ed.opened_revision
                        {
                            self.plan_editor = None;
                            self.input_mode = InputMode::Normal;
                        } else {
                            ed.view = crate::plan_editor::PlanView::List;
                        }
                    }
                }
                KeyCode::Char('a') => {
                    let Some(ed) = self.plan_editor.as_mut() else {
                        return;
                    };
                    let Some(rev) = ed.opened_revision else {
                        self.status_message = "Save the plan before approving".into();
                        return;
                    };
                    match self.db.approve_plan_revision(
                        &ed.project_id,
                        ed.thread_id.as_deref(),
                        rev,
                    ) {
                        Ok(()) => {
                            ed.approved_revision = Some(rev);
                            self.status_message = format!(
                                "Approved plan revision {rev}. Press Enter/c to create tasks in Backlog."
                            );
                            self.reload_or_report();
                        }
                        Err(err) => {
                            if let Ok(Some(remote)) = self
                                .db
                                .get_plan_draft(&ed.project_id, ed.thread_id.as_deref())
                                && remote.revision != rev
                            {
                                ed.conflict_remote_rev = Some(remote.revision);
                                ed.conflict_remote_body = Some(remote.body);
                                ed.view = crate::plan_editor::PlanView::Conflict;
                                self.status_message =
                                    "Plan conflict: newer revision exists in DB (R reload · S save as new)"
                                        .into();
                            } else {
                                self.status_message = format!("Error: {err}");
                            }
                        }
                    }
                }
                KeyCode::Enter | KeyCode::Char('c') | KeyCode::Char('o') => {
                    let Some(ed) = self.plan_editor.as_mut() else {
                        return;
                    };
                    let is_created =
                        ed.opened_revision.is_some() && ed.executed_revision == ed.opened_revision;
                    if is_created {
                        let pid = ed.project_id.clone();
                        let first_task_id = ed.created_task_ids.first().cloned();
                        self.plan_editor = None;
                        self.input_mode = InputMode::Normal;
                        if pid != self.active_project_id {
                            self.switch_project_context(pid);
                        }
                        self.switch_tab(ActiveTab::Board);
                        if let Some(tid) = first_task_id {
                            self.select_task_by_id(&tid);
                        }
                        self.status_message = "Opened created tasks on Board (Backlog)".into();
                        return;
                    }
                    let Some(rev) = ed.opened_revision else {
                        return;
                    };
                    if ed.approved_revision != Some(rev) || ed.dirty {
                        self.status_message = "Press [a] to approve the current plan first".into();
                        return;
                    }
                    match self.db.convert_approved_plan(
                        &ed.project_id,
                        ed.thread_id.as_deref(),
                        rev,
                    ) {
                        Ok(ids) => {
                            ed.executed_revision = Some(rev);
                            ed.created_task_ids = ids.clone();
                            self.status_message = format!(
                                "Created {} task(s) in Backlog (no agent started). Press Enter/o to open Board.",
                                ids.len()
                            );
                            self.reload_or_report();
                        }
                        Err(err) => {
                            if let Ok(Some(remote)) = self
                                .db
                                .get_plan_draft(&ed.project_id, ed.thread_id.as_deref())
                                && remote.revision != rev
                            {
                                ed.conflict_remote_rev = Some(remote.revision);
                                ed.conflict_remote_body = Some(remote.body);
                                ed.view = crate::plan_editor::PlanView::Conflict;
                                self.status_message =
                                    "Plan conflict: newer revision exists in DB (R reload · S save as new)"
                                        .into();
                            } else {
                                self.status_message = format!("Error creating tasks: {err}");
                            }
                        }
                    }
                }
                _ => {}
            },
            crate::plan_editor::PlanView::RawMalformed => match key.code {
                KeyCode::Esc => {
                    self.plan_editor = None;
                    self.input_mode = InputMode::Normal;
                }
                KeyCode::Char('e') => {
                    if let Some(ed) = self.plan_editor.as_mut() {
                        ed.view = crate::plan_editor::PlanView::List;
                        ed.parse_error = None;
                        if ed.steps.is_empty() {
                            ed.add_step();
                        }
                    }
                }
                KeyCode::Char('r') => {
                    if let Some(ed) = self.plan_editor.take() {
                        self.input_mode = InputMode::Normal;
                        let reformat_req = format!(
                            "/plan Reformat this draft into a valid JSON task array:\n{}",
                            ed.raw_body.chars().take(1200).collect::<String>()
                        );
                        self.submit_project_chat_message(
                            ed.project_id,
                            ed.thread_id,
                            &reformat_req,
                            Some(Vec::new()),
                        );
                    }
                }
                _ => {}
            },
            crate::plan_editor::PlanView::Conflict => match key.code {
                KeyCode::Esc => {
                    if let Some(ed) = self.plan_editor.as_mut() {
                        ed.view = crate::plan_editor::PlanView::List;
                    }
                }
                KeyCode::Char('R') | KeyCode::Char('r') => {
                    self.open_plan_editor();
                    self.status_message = "Reloaded latest plan revision from DB".into();
                }
                KeyCode::Char('S') | KeyCode::Char('s') => {
                    let saved = self.save_plan_editor_fenced(true);
                    if saved && let Some(ed) = self.plan_editor.as_mut() {
                        ed.view = crate::plan_editor::PlanView::List;
                    }
                }
                _ => {}
            },
            crate::plan_editor::PlanView::StepDetail => {
                self.input_mode = InputMode::PlanStepEdit;
            }
        }
    }

    fn open_plan_step_editor(&mut self) {
        let Some(ed) = self.plan_editor.as_mut() else {
            return;
        };
        if let Some(step) = ed.steps.get(ed.selected).cloned() {
            ed.step_edit_snapshot =
                Some((ed.selected, step.clone(), ed.dirty, ed.approved_revision));
            ed.view = crate::plan_editor::PlanView::StepDetail;
            ed.editing_field = crate::plan_editor::StepEditField::Title;
            ed.dep_cursor = 0;
            self.set_input(step.title);
            self.input_mode = InputMode::PlanStepEdit;
        }
    }

    fn commit_active_plan_step_field(&mut self) {
        let Some(ed) = self.plan_editor.as_mut() else {
            return;
        };
        if let Some(step) = ed.steps.get_mut(ed.selected) {
            match ed.editing_field {
                crate::plan_editor::StepEditField::Title => {
                    if step.title != self.input_buffer {
                        step.title = self.input_buffer.clone();
                        ed.dirty = true;
                        ed.approved_revision = None;
                    }
                }
                crate::plan_editor::StepEditField::Description => {
                    if step.description != self.input_buffer {
                        step.description = self.input_buffer.clone();
                        ed.dirty = true;
                        ed.approved_revision = None;
                    }
                }
                crate::plan_editor::StepEditField::WaitFor => {}
            }
        }
    }

    fn handle_plan_step_edit_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                if let Some(ed) = self.plan_editor.as_mut() {
                    if let Some((idx, prev_step, prev_dirty, prev_approved)) =
                        ed.step_edit_snapshot.take()
                        && let Some(slot) = ed.steps.get_mut(idx)
                    {
                        *slot = prev_step;
                        ed.dirty = prev_dirty;
                        ed.approved_revision = prev_approved;
                    }
                    ed.view = crate::plan_editor::PlanView::List;
                }
                self.input_mode = InputMode::PlanEditor;
                self.status_message = "Cancelled step edit".into();
            }
            KeyCode::Tab => {
                self.commit_active_plan_step_field();
                if let Some(ed) = self.plan_editor.as_mut() {
                    ed.editing_field = ed.editing_field.next();
                    let next_text = ed.steps.get(ed.selected).map(|s| match ed.editing_field {
                        crate::plan_editor::StepEditField::Title => s.title.clone(),
                        crate::plan_editor::StepEditField::Description => s.description.clone(),
                        crate::plan_editor::StepEditField::WaitFor => String::new(),
                    });
                    if let Some(t) = next_text {
                        self.set_input(t);
                    }
                }
            }
            KeyCode::Enter => {
                self.commit_active_plan_step_field();
                self.clear_input();
                if let Some(ed) = self.plan_editor.as_mut() {
                    ed.step_edit_snapshot = None;
                    ed.view = crate::plan_editor::PlanView::List;
                }
                self.input_mode = InputMode::PlanEditor;
                self.status_message = "Updated step (press s to save draft or r to review)".into();
            }
            _ => {
                let field = self.plan_editor.as_ref().map(|e| e.editing_field);
                if field == Some(crate::plan_editor::StepEditField::WaitFor) {
                    if let Some(ed) = self.plan_editor.as_mut() {
                        let cands = ed.candidate_prereqs(ed.selected);
                        match key.code {
                            KeyCode::Down | KeyCode::Char('j') => {
                                if ed.dep_cursor + 1 < cands.len() {
                                    ed.dep_cursor += 1;
                                }
                            }
                            KeyCode::Up | KeyCode::Char('k') => {
                                ed.dep_cursor = ed.dep_cursor.saturating_sub(1);
                            }
                            KeyCode::Char(' ') => {
                                if let Some((_, prereq_id, _, _)) = cands.get(ed.dep_cursor) {
                                    let idx = ed.selected;
                                    match ed.toggle_wait_for(idx, *prereq_id) {
                                        Ok(()) => {
                                            self.status_message = "Updated prerequisite".into();
                                        }
                                        Err(err) => {
                                            self.status_message = format!("Error: {err}");
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                } else {
                    self.edit_input_key(key);
                }
            }
        }
    }

    fn select_task_by_id(&mut self, task_id: &str) {
        for (col_idx, status) in [
            TaskStatus::Backlog,
            TaskStatus::InProgress,
            TaskStatus::Review,
            TaskStatus::Done,
        ]
        .iter()
        .enumerate()
        {
            let col_tasks: Vec<&Task> = self.tasks.iter().filter(|t| t.status == *status).collect();
            if let Some(row_idx) = col_tasks.iter().position(|t| t.id == task_id) {
                self.selected_col = col_idx;
                self.selected_row = row_idx;
                self.refresh_selected_task_output();
                return;
            }
        }
    }

    fn spawn_task_by_id(&mut self, task_id: &str, reason: &str) {
        if let Ok(Some(task)) = self.db.get_task(task_id) {
            self.resume_task_run_or_queue(task, reason);
        }
    }

    fn build_enriched_task_request(
        &self,
        task: &Task,
        reason: &str,
    ) -> (RunRequest, Option<String>) {
        let harness_ver = self.active_harness.as_ref().map(|h| h.version_tag.clone());
        // Always resolve cwd, Graph Memory, and relative attachments from `task.project_id`,
        // not `self.active_project_id`, so retries/background spawns stay scoped to the task's project.
        let run_cwd = self.project_root_for(&task.project_id);
        let inspected = self
            .context_task
            .as_ref()
            .is_some_and(|(t, _)| t.id == task.id && t.project_id == task.project_id);
        let fresh;
        let sections = if inspected {
            &self.context_inspector.sections
        } else {
            fresh = self.task_sections(task, reason);
            &fresh
        };
        let mut enriched_task = task.clone();
        enriched_task.description = sections
            .iter()
            .filter(|s| !inspected || s.mandatory || self.context_inspector.included(s.kind))
            .map(|s| s.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        (
            RunRequest::for_task(&enriched_task, run_cwd, harness_ver.clone()),
            harness_ver,
        )
    }

    fn spawn_task_direct(&mut self, task: Task, reason: &str) {
        if self.is_running() {
            self.status_message = "An agent run is already active (press x to cancel)".to_string();
            return;
        }
        match self.db.task_has_unfinished_dependencies(&task.id) {
            Ok(true) => {
                self.status_message =
                    "Complete this task's prerequisites before starting it".into();
                return;
            }
            Err(err) => {
                self.status_message = format!("Could not check prerequisites: {err}");
                return;
            }
            Ok(false) => {}
        }
        if self.is_task_queued(&task.id) {
            self.status_message = "This task is already queued for isolated execution".into();
            return;
        }
        match self.db.agent_review_settings(&task.project_id) {
            Ok(settings) if settings.enabled && task.kind == TaskKind::Task => {
                self.spawn_agent_review_task(task, settings);
                return;
            }
            Err(err) => {
                self.status_message = format!("Could not read agent review settings: {err}");
                return;
            }
            _ => {}
        }
        let (mut req, harness_ver) = self.build_enriched_task_request(&task, reason);
        let destination =
            self.routing_candidate(&task.project_id, &task.assigned_agent, &task.model);
        let (run_agent, run_model) = destination
            .clone()
            .unwrap_or_else(|| (task.assigned_agent.clone(), task.model.clone()));
        if destination.is_some() {
            let prompt = req
                .command
                .args
                .last()
                .cloned()
                .unwrap_or_else(|| task.title.clone());
            req.agent.clone_from(&run_agent);
            req.model.clone_from(&run_model);
            req.command = AgentCommandSpec::for_agent_with_model(&run_agent, &run_model, &prompt);
        }
        let cancel_flag = req.cancel_flag.clone();
        let started_at = Utc::now();
        let (tx, rx) = mpsc::channel();
        if let Err(err) = self.db.update_task_status(&task.id, TaskStatus::InProgress) {
            self.status_message = format!("DB error starting task: {err}");
            return;
        }
        self.live_output.clear();
        self.live_output_context = crate::markdown::OutputContext::default();
        self.interrupted_task_output = None;
        self.running_task_id = Some(task.id.clone());
        self.running_started = Some(Instant::now());
        self.task_last_output = None;
        self.status_message = if destination.is_some() {
            format!(
                "Routing `{}` to {run_agent}:{run_model} (fresh quota below 10%)…",
                task.title
            )
        } else {
            format!(
                "Running `{}` with agent `{}`...",
                task.title, task.assigned_agent
            )
        };
        self.running_rx = Some(rx);
        self.cancel_flag = Some(cancel_flag);
        self.reload_or_report();

        let announcement = destination.map(|_| {
            self.routes
                .enqueue(format!("Task → {run_agent} · {run_model}"))
        });
        thread::spawn(move || {
            if let Some(ready) = announcement
                && ready.recv().is_err()
            {
                return;
            }
            let baseline = crate::task_review::baseline(&req.cwd);
            let runner = PtyAgentRunner;
            let tx_chunk = tx.clone();
            let outcome = runner
                .execute(&req, &mut |chunk| {
                    let _ = tx_chunk.send(RunnerMessage::Chunk(chunk.to_string()));
                })
                .map_err(|err| err.to_string());
            let review_patch = baseline
                .as_deref()
                .and_then(|base| crate::task_review::capture(&req.cwd, base));
            let _ = tx.send(RunnerMessage::Finished(Box::new(FinishedTaskRun {
                run_id: new_id("run"),
                task_id: task.id,
                agent: run_agent,
                model: run_model,
                role: task.role,
                harness_version: harness_ver,
                started_at,
                outcome,
                review_patch,
                agent_review: None,
                isolated: false,
            })));
        });
    }

    fn spawn_agent_review_task(&mut self, mut task: Task, settings: AgentReviewSettings) {
        let destination =
            self.routing_candidate(&task.project_id, &task.assigned_agent, &task.model);
        if let Some((agent, model)) = &destination {
            task.assigned_agent.clone_from(agent);
            task.model.clone_from(model);
        }
        let run_id = new_id("run");
        let project_root = self.project_root_for(&task.project_id);
        let storage = project_root.join(".aiboard/logs/task-worktrees");
        let worktree =
            match crate::task_queue::IsolatedTaskWorktree::create(&project_root, &storage, &run_id)
            {
                Ok(worktree) => worktree,
                Err(err) => {
                    self.status_message =
                        format!("Agent review requires an isolated Git worktree: {err:#}");
                    return;
                }
            };
        let (mut req, harness_version) =
            self.build_enriched_task_request(&task, "Multi-agent review");
        req.cwd.clone_from(&worktree.path);
        req.agent.clone_from(&task.assigned_agent);
        req.model.clone_from(&task.model);
        req.role = "implementer".into();
        let task_brief = req
            .command
            .args
            .last()
            .cloned()
            .unwrap_or_else(|| task.title.clone());
        let config = aiboard_runner::agent_review::ReviewConfig {
            planner_agent: settings.planner_agent,
            planner_model: settings.planner_model,
            implementer_agent: task.assigned_agent.clone(),
            implementer_model: task.model.clone(),
            reviewer_agent: settings.reviewer_agent,
            reviewer_model: settings.reviewer_model,
            max_revisions: settings.max_revisions,
            timeout: std::time::Duration::from_secs(settings.timeout_secs),
        };
        let cancel = req.cancel_flag.clone();
        let cwd = req.cwd.clone();
        let started_at = Utc::now();
        let (tx, rx) = mpsc::channel();
        if let Err(err) = self.db.update_task_status(&task.id, TaskStatus::InProgress) {
            self.status_message = format!("DB error starting agent review: {err}");
            return;
        }
        self.live_output.clear();
        self.live_output_context = crate::markdown::OutputContext::default();
        self.interrupted_task_output = None;
        self.running_task_id = Some(task.id.clone());
        self.running_started = Some(Instant::now());
        self.task_last_output = None;
        self.status_message = format!("Planner → implementer → read-only reviewer: {}", task.title);
        self.running_rx = Some(rx);
        self.cancel_flag = Some(cancel.clone());
        self.reload_or_report();
        let announcement = destination.map(|_| {
            self.routes.enqueue(format!(
                "Implementer → {} · {}",
                task.assigned_agent, task.model
            ))
        });
        thread::spawn(move || {
            if let Some(ready) = announcement
                && ready.recv().is_err()
            {
                return;
            }
            let started = Instant::now();
            let runner = PtyAgentRunner;
            let review = aiboard_runner::agent_review::run_review(
                &runner,
                &config,
                &task_brief,
                (&cwd, &run_id),
                || {
                    worktree
                        .capture()
                        .map_err(|err| format!("capture attempt diff: {err:#}"))
                },
                cancel,
                |chunk| {
                    let _ = tx.send(RunnerMessage::Chunk(chunk.to_owned()));
                },
            );
            let (outcome, review_result, patch) = match review {
                Ok(result) => {
                    let output = format!(
                        "Planner:\n{}\n\nImplementation:\n{}\n\nReviewer:\n{}",
                        result.plan, result.implementation, result.reviewer_output
                    );
                    let status = result.status;
                    let outcome = aiboard_runner::RunOutcome {
                        status,
                        exit_code: Some(if status == RunStatus::Passed { 0 } else { 1 }),
                        duration_ms: u64::try_from(started.elapsed().as_millis())
                            .unwrap_or(u64::MAX),
                        output,
                    };
                    (Ok(outcome), Some(result.clone()), Some(result.diff))
                }
                Err(err) => (
                    Ok(aiboard_runner::RunOutcome {
                        status: RunStatus::Failed,
                        exit_code: None,
                        duration_ms: started.elapsed().as_millis() as u64,
                        output: format!("Agent review stopped: {err}"),
                    }),
                    None,
                    None,
                ),
            };
            let _ = tx.send(RunnerMessage::Finished(Box::new(FinishedTaskRun {
                run_id,
                task_id: task.id,
                agent: task.assigned_agent,
                model: task.model,
                role: "agent-review".into(),
                harness_version,
                started_at,
                outcome,
                review_patch: patch,
                agent_review: review_result,
                isolated: true,
            })));
        });
    }

    fn handle_files_filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.files_tree.set_filter(String::new());
                self.input_mode = InputMode::Normal;
                self.status_message = "Cleared file filter".to_string();
            }
            KeyCode::Enter => {
                self.input_mode = InputMode::Normal;
                self.files_sidebar_focused = true;
            }
            _ => {
                self.edit_input_key(key);
                self.files_tree.set_filter(self.input_buffer.clone());
            }
        }
    }

    fn handle_file_edit_key(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Char('s') && key.modifiers.contains(KeyModifiers::CONTROL) {
            let root = self.project_root_for(&self.active_project_id);
            match self.files_editor.save(&root) {
                Ok(msg) => {
                    self.files_tree.refresh(&root);
                    self.status_message = msg;
                }
                Err(err) => {
                    self.status_message = format!("Error: {err}");
                }
            }
            return;
        }
        if key.code == KeyCode::Char('z') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if self.files_editor.undo() {
                self.status_message = "Undo".to_string();
            }
            return;
        }
        if key.code == KeyCode::Char('y') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if self.files_editor.redo() {
                self.status_message = "Redo".to_string();
            }
            return;
        }
        if key.code == KeyCode::Char('f') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.files_editor.editing = false;
            let q = self.files_editor.search_query.clone();
            self.set_input(q);
            self.input_mode = InputMode::FileFind;
            self.status_message = "Find in file (Enter next match · Esc clear)".to_string();
            return;
        }
        match key.code {
            KeyCode::Esc => {
                self.files_editor.editing = false;
                self.input_mode = InputMode::Normal;
                self.status_message = if self.files_editor.dirty {
                    "Exited edit mode (unsaved changes — press i to resume or Ctrl+S in edit mode)"
                        .to_string()
                } else {
                    "Exited edit mode".to_string()
                };
            }
            KeyCode::Enter => self.files_editor.insert_newline(),
            KeyCode::Tab => self.files_editor.insert_str("    "),
            KeyCode::Backspace => self.files_editor.backspace(),
            KeyCode::Delete => self.files_editor.delete_forward(),
            KeyCode::Up => self.files_editor.move_up(),
            KeyCode::Down => self.files_editor.move_down(),
            KeyCode::Left => self.files_editor.move_left(),
            KeyCode::Right => self.files_editor.move_right(),
            KeyCode::Home => self.files_editor.move_home(),
            KeyCode::End => self.files_editor.move_end(),
            KeyCode::PageUp => {
                for _ in 0..10 {
                    self.files_editor.move_up();
                }
            }
            KeyCode::PageDown => {
                for _ in 0..10 {
                    self.files_editor.move_down();
                }
            }
            KeyCode::Char(ch)
                if !key.modifiers.contains(KeyModifiers::CONTROL)
                    && !key.modifiers.contains(KeyModifiers::ALT) =>
            {
                self.files_editor.insert_char(ch);
            }
            _ => {}
        }
        self.files_editor.ensure_cursor_visible(20);
    }

    fn handle_file_find_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.files_editor.search_query.clear();
                self.input_mode = InputMode::Normal;
                self.status_message = "Cleared in-file search".to_string();
            }
            KeyCode::Enter => {
                self.files_editor.search_query = self.input_buffer.clone();
                self.input_mode = InputMode::Normal;
                if self.files_editor.search_query.trim().is_empty() {
                    self.files_editor.search_query.clear();
                    self.status_message = "Cleared in-file search".to_string();
                } else if self.files_editor.find_next(true).is_some() {
                    self.status_message = format!(
                        "Match at Ln {}, Col {} (n/N next/prev)",
                        self.files_editor.cursor_row + 1,
                        self.files_editor.cursor_col + 1
                    );
                } else {
                    self.status_message = format!(
                        "No match for `{}` in {}",
                        self.files_editor.search_query, self.files_editor.rel_path
                    );
                }
            }
            _ => {
                self.edit_input_key(key);
                self.files_editor.search_query = self.input_buffer.clone();
            }
        }
    }

    fn handle_files_grep_key(&mut self, key: KeyEvent) {
        let root = self.project_root_for(&self.active_project_id);
        match key.code {
            KeyCode::Esc => {
                self.clear_input();
                self.input_mode = InputMode::Normal;
                self.status_message = "Closed project search".to_string();
            }
            KeyCode::Down => {
                if self.files_grep_selected + 1 < self.files_grep_results.len() {
                    self.files_grep_selected += 1;
                }
            }
            KeyCode::Up => {
                self.files_grep_selected = self.files_grep_selected.saturating_sub(1);
            }
            KeyCode::Enter => {
                if let Some(hit) = self
                    .files_grep_results
                    .get(self.files_grep_selected)
                    .cloned()
                {
                    let abs = root.join(&hit.rel_path);
                    match self.files_editor.open_file(&root, &abs) {
                        Ok(()) => {
                            self.files_editor.search_query = self.input_buffer.clone();
                            self.files_editor.jump_to_line(hit.line_no);
                            self.files_sidebar_focused = false;
                            self.input_mode = InputMode::Normal;
                            self.status_message =
                                format!("Jumped to {}:{}", hit.rel_path, hit.line_no);
                        }
                        Err(err) => {
                            self.input_mode = InputMode::Normal;
                            self.status_message = format!("Error: {err}");
                        }
                    }
                } else {
                    self.input_mode = InputMode::Normal;
                }
            }
            _ => {
                let prev = self.input_buffer.clone();
                self.edit_input_key(key);
                if self.input_buffer != prev {
                    self.files_grep_results =
                        crate::file_tree::grep_project(&root, &self.input_buffer, 200);
                    self.files_grep_selected = 0;
                }
            }
        }
    }

    fn selected_or_open_file_handoff(&self, root: &Path) -> Option<(String, usize)> {
        if !self.files_sidebar_focused && !self.files_editor.rel_path.is_empty() {
            let line = if self.files_editor.editing || self.files_editor.cursor_row > 0 {
                self.files_editor.cursor_row + 1
            } else {
                self.files_editor.scroll_row + 1
            };
            return Some((self.files_editor.rel_path.clone(), line));
        }
        if let Some(abs) = self.files_tree.selected_file_path() {
            let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            let rel = abs
                .strip_prefix(&canon_root)
                .or_else(|_| abs.strip_prefix(root))
                .unwrap_or(&abs)
                .to_string_lossy()
                .replace('\\', "/");
            return Some((rel, 1));
        }
        if !self.files_editor.rel_path.is_empty() {
            return Some((
                self.files_editor.rel_path.clone(),
                self.files_editor.scroll_row + 1,
            ));
        }
        None
    }

    fn handle_files_tab_key(&mut self, key: KeyEvent) {
        let root = self.project_root_for(&self.active_project_id);
        if self.files_tree.root != root {
            self.files_tree.refresh(&root);
        }

        if key.code == KeyCode::Char('f') && key.modifiers.contains(KeyModifiers::CONTROL) {
            if self.files_editor.file_path.is_some() {
                let q = self.files_editor.search_query.clone();
                self.set_input(q);
                self.files_sidebar_focused = false;
                self.files_editor.show_diff = false;
                self.input_mode = InputMode::FileFind;
                self.status_message = "Find in file (Enter next match · Esc clear)".to_string();
            } else {
                self.status_message = "Open a file first to search in it".to_string();
            }
            return;
        }
        if key.code == KeyCode::Char('G') {
            self.clear_input();
            self.files_grep_results.clear();
            self.files_grep_selected = 0;
            self.input_mode = InputMode::FilesGrep;
            self.status_message =
                "Project-wide search (type query · ↑↓ select · Enter jump · Esc close)".to_string();
            return;
        }
        if key.code == KeyCode::Char('@') {
            if let Some((rel, line)) = self.selected_or_open_file_handoff(&root) {
                extend_attachments(&mut self.chat_attachments, std::slice::from_ref(&rel));
                if !self.chat_draft.is_empty() && !self.chat_draft.ends_with(' ') {
                    self.chat_draft.push(' ');
                }
                self.chat_draft.push_str(&format!("@{rel}:{line} "));
                self.chat_draft_cursor = self.chat_draft.chars().count();
                self.switch_tab(ActiveTab::Chat);
                self.enter_chat_input();
                self.status_message =
                    format!("Attached `{rel}` and referenced @{rel}:{line} in Chat");
            } else {
                self.status_message = "Select or open a file first to send to Chat".to_string();
            }
            return;
        }
        if key.code == KeyCode::Char('T') {
            if let Some((rel, line)) = self.selected_or_open_file_handoff(&root) {
                self.pending_handoff_attachment = Some(rel.clone());
                self.switch_tab(ActiveTab::Board);
                self.set_input(format!("Review {rel}:{line}: "));
                self.input_mode = InputMode::NewTaskTitle;
                self.status_message =
                    format!("New Task pre-linked to `{rel}:{line}` (Enter create · Esc cancel)");
            } else {
                self.status_message = "Select or open a file first to create a Task".to_string();
            }
            return;
        }

        if key.code == KeyCode::Char('b') {
            self.files_sidebar_collapsed = !self.files_sidebar_collapsed;
            if self.files_sidebar_collapsed {
                self.files_sidebar_focused = false;
            }
            return;
        }
        if key.code == KeyCode::Char('s') {
            if self.files_editor.show_diff && !self.files_sidebar_focused {
                self.files_editor.file_diff_state.toggle_mode();
                return;
            }
            if self.files_sidebar_collapsed {
                self.files_sidebar_collapsed = false;
                self.files_sidebar_focused = true;
            } else {
                self.files_sidebar_focused = !self.files_sidebar_focused;
            }
            return;
        }
        if key.code == KeyCode::Char('r') && !self.files_editor.editing {
            self.files_tree.refresh(&root);
            if let Some(p) = self.files_editor.file_path.clone()
                && !self.files_editor.dirty
            {
                let _ = self.files_editor.open_file(&root, &p);
            }
            self.status_message = "Refreshed project files".to_string();
            return;
        }
        if key.code == KeyCode::Char('E') {
            if self.files_editor.dirty {
                self.status_message =
                    "Save unsaved edits first (press i then Ctrl+S) before opening external $EDITOR"
                        .to_string();
                return;
            }
            let target = if self.files_sidebar_focused {
                self.files_tree
                    .selected_file_path()
                    .or_else(|| self.files_editor.file_path.clone())
            } else {
                self.files_editor
                    .file_path
                    .clone()
                    .or_else(|| self.files_tree.selected_file_path())
            };
            if let Some(path) = target {
                self.pending_external_editor = Some(path);
            } else {
                self.status_message = "Select a file first to open in $EDITOR".to_string();
            }
            return;
        }

        if self.files_sidebar_focused && !self.files_sidebar_collapsed {
            match key.code {
                KeyCode::Char('j') | KeyCode::Down => self.files_tree.select_next(),
                KeyCode::Char('k') | KeyCode::Up => self.files_tree.select_prev(),
                KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                    if let Some(abs) = self.files_tree.activate_selected() {
                        match self.files_editor.open_file(&root, &abs) {
                            Ok(()) => {
                                self.files_sidebar_focused = false;
                                self.status_message = format!(
                                    "Opened `{}` (i edit · d diff · E $EDITOR · s tree)",
                                    self.files_editor.rel_path
                                );
                            }
                            Err(err) => self.status_message = format!("Error: {err}"),
                        }
                    }
                }
                KeyCode::Left | KeyCode::Char('h') => self.files_tree.collapse_or_parent(),
                KeyCode::Esc => self.files_sidebar_focused = false,
                KeyCode::Char('/') => {
                    let current = self.files_tree.filter.clone();
                    self.set_input(current);
                    self.input_mode = InputMode::FilesFilter;
                    self.status_message = "Filter project files (Enter apply · Esc clear)".into();
                }
                _ => {}
            }
            return;
        }

        match key.code {
            KeyCode::Char('i') => {
                if self.files_editor.can_edit() {
                    self.files_editor.show_diff = false;
                    self.files_editor.editing = true;
                    self.input_mode = InputMode::FileEdit;
                    self.status_message =
                        "Editing file (Ctrl+S save · Ctrl+Z/Y undo/redo · Esc exit)".to_string();
                } else {
                    self.status_message = self
                        .files_editor
                        .read_only_notice
                        .clone()
                        .unwrap_or_else(|| "Select a file from the tree first (press s)".into());
                }
            }
            KeyCode::Char('d') => {
                if self.files_editor.file_path.is_some() {
                    self.files_editor.show_diff = !self.files_editor.show_diff;
                    if self.files_editor.show_diff {
                        self.files_editor.refresh_file_diff(&root);
                    }
                }
            }
            KeyCode::Char(']') if self.files_editor.show_diff => {
                let parsed = self.files_editor.file_diff_parsed.clone();
                self.files_editor.file_diff_state.jump_next_hunk(&parsed);
            }
            KeyCode::Char('[') if self.files_editor.show_diff => {
                let parsed = self.files_editor.file_diff_parsed.clone();
                self.files_editor.file_diff_state.jump_prev_hunk(&parsed);
            }
            KeyCode::Char('n') if !self.files_editor.show_diff => {
                if self.files_editor.find_next(true).is_some() {
                    self.status_message = format!(
                        "Match at Ln {}, Col {}",
                        self.files_editor.cursor_row + 1,
                        self.files_editor.cursor_col + 1
                    );
                } else if !self.files_editor.search_query.is_empty() {
                    self.status_message =
                        format!("No match for `{}`", self.files_editor.search_query);
                }
            }
            KeyCode::Char('N') if !self.files_editor.show_diff => {
                if self.files_editor.find_next(false).is_some() {
                    self.status_message = format!(
                        "Match at Ln {}, Col {}",
                        self.files_editor.cursor_row + 1,
                        self.files_editor.cursor_col + 1
                    );
                } else if !self.files_editor.search_query.is_empty() {
                    self.status_message =
                        format!("No match for `{}`", self.files_editor.search_query);
                }
            }
            KeyCode::Char('h') | KeyCode::Left => {
                if !self.files_sidebar_collapsed {
                    self.files_sidebar_focused = true;
                }
            }
            KeyCode::Char('j') | KeyCode::Down => {
                if self.files_editor.show_diff {
                    self.files_editor.file_diff_state.scroll =
                        self.files_editor.file_diff_state.scroll.saturating_add(1);
                } else {
                    let max_r = self.files_editor.lines.len().saturating_sub(1);
                    self.files_editor.scroll_row =
                        self.files_editor.scroll_row.saturating_add(1).min(max_r);
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                if self.files_editor.show_diff {
                    self.files_editor.file_diff_state.scroll =
                        self.files_editor.file_diff_state.scroll.saturating_sub(1);
                } else {
                    self.files_editor.scroll_row = self.files_editor.scroll_row.saturating_sub(1);
                }
            }
            KeyCode::PageDown => {
                if self.files_editor.show_diff {
                    self.files_editor.file_diff_state.scroll =
                        self.files_editor.file_diff_state.scroll.saturating_add(12);
                } else {
                    let max_r = self.files_editor.lines.len().saturating_sub(1);
                    self.files_editor.scroll_row =
                        self.files_editor.scroll_row.saturating_add(12).min(max_r);
                }
            }
            KeyCode::PageUp => {
                if self.files_editor.show_diff {
                    self.files_editor.file_diff_state.scroll =
                        self.files_editor.file_diff_state.scroll.saturating_sub(12);
                } else {
                    self.files_editor.scroll_row = self.files_editor.scroll_row.saturating_sub(12);
                }
            }
            _ => {}
        }
    }

    pub fn filtered_metrics_runs(&self) -> Vec<&aiboard_db::ProjectRunRow> {
        self.metrics_recent_runs
            .iter()
            .filter(|row| !self.metrics_failed_only || row.run.status != RunStatus::Passed)
            .collect()
    }

    fn handle_metrics_tab_key(&mut self, key: KeyEvent) {
        let count = self.filtered_metrics_runs().len();
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if self.metrics_selected_run + 1 < count {
                    self.metrics_selected_run += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.metrics_selected_run = self.metrics_selected_run.saturating_sub(1);
            }
            KeyCode::Char('f') => {
                self.metrics_failed_only = !self.metrics_failed_only;
                self.metrics_selected_run = 0;
                self.status_message = if self.metrics_failed_only {
                    "Metrics runs filter: Failed only".into()
                } else {
                    "Metrics runs filter: All runs".into()
                };
            }
            KeyCode::Enter | KeyCode::Char('o') => {
                if let Some(row) = self
                    .filtered_metrics_runs()
                    .get(self.metrics_selected_run)
                    .copied()
                {
                    let tid = row.run.task_id.clone();
                    let title = row.task_title.clone();
                    self.switch_tab(ActiveTab::Board);
                    self.select_task_by_id(&tid);
                    self.status_message = format!("Opened task `{title}` on Board");
                }
            }
            _ => {}
        }
    }

    fn handle_memory_tab_key(&mut self, key: KeyEvent) {
        let count = self.filtered_memory_hubs().len();
        match key.code {
            KeyCode::Char('j') | KeyCode::Down => {
                if self.selected_memory_idx + 1 < count {
                    self.selected_memory_idx += 1;
                }
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.selected_memory_idx = self.selected_memory_idx.saturating_sub(1);
            }
            KeyCode::Char('/') => {
                let q = self.memory_filter.clone();
                self.set_input(q);
                self.input_mode = InputMode::MemorySearch;
                self.status_message = "Search memory nodes (Enter apply · Esc clear)".into();
            }
            KeyCode::Char('f') => {
                self.memory_kind_filter = match self.memory_kind_filter {
                    None => Some(MemoryNodeKind::Lesson),
                    Some(MemoryNodeKind::Lesson) => Some(MemoryNodeKind::Task),
                    Some(MemoryNodeKind::Task) => Some(MemoryNodeKind::ErrorSig),
                    Some(MemoryNodeKind::ErrorSig) => Some(MemoryNodeKind::FailureTag),
                    Some(_) => None,
                };
                self.selected_memory_idx = 0;
                let label = self.memory_kind_filter.map(|k| k.as_str()).unwrap_or("all");
                self.status_message = format!("Memory kind filter: {label}");
            }
            KeyCode::Char('g') => {
                if let Some(hub) = self.selected_memory_hub().cloned() {
                    if let Some(task_id) = hub.node.key.strip_prefix("task:") {
                        self.switch_tab(ActiveTab::Board);
                        self.select_task_by_id(task_id);
                        self.status_message = format!("Jumped to source task `{task_id}`");
                    } else {
                        self.status_message =
                            "Selected memory node has no linked source Task".into();
                    }
                }
            }
            KeyCode::Char('w') => self.save_selected_memory_to_project_wiki(),
            KeyCode::Enter | KeyCode::Char('o') => {
                if self.selected_memory_hub().is_some() {
                    self.memory_detail_scroll = 0;
                    self.input_mode = InputMode::ViewMemoryDetail;
                }
            }
            KeyCode::Char('a') => self.request_confirm_promote_memory(InputMode::Normal),
            KeyCode::Char('d') | KeyCode::Delete => {
                self.request_confirm_delete_memory(InputMode::Normal);
            }
            _ => {}
        }
    }

    fn save_selected_memory_to_project_wiki(&mut self) {
        let Some(hub) = self.selected_memory_hub().cloned() else {
            self.status_message = "No memory node selected".to_string();
            return;
        };
        let root = self.project_root_for(&self.active_project_id);
        let Ok(canon_root) = fs::canonicalize(&root) else {
            self.status_message = "Error: project root directory is unavailable".into();
            return;
        };
        let aiboard_dir = canon_root.join(".aiboard");
        if let Ok(meta) = fs::symlink_metadata(&aiboard_dir)
            && !meta.file_type().is_dir()
        {
            self.status_message = "Error: refused symlink or non-directory .aiboard".into();
            return;
        }
        let wiki_dir = aiboard_dir.join("wiki");
        if let Ok(meta) = fs::symlink_metadata(&wiki_dir)
            && !meta.file_type().is_dir()
        {
            self.status_message = "Error: refused symlink or non-directory .aiboard/wiki".into();
            return;
        }
        if let Err(err) = fs::create_dir_all(&wiki_dir) {
            self.status_message = format!("Error creating project wiki dir: {err}");
            return;
        }
        let Ok(canon_wiki) = fs::canonicalize(&wiki_dir) else {
            self.status_message = "Error: cannot resolve .aiboard/wiki".into();
            return;
        };
        if !canon_wiki.starts_with(&canon_root) {
            self.status_message = "Error: .aiboard/wiki escapes project root".into();
            return;
        }
        let raw_slug: String = hub
            .node
            .key
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .take(40)
            .collect();
        let slug = raw_slug.trim_matches('-');
        let safe_slug = if slug.is_empty() { "note" } else { slug };
        let short_id: String = hub
            .node
            .id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .rev()
            .take(6)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let file_name = if short_id.is_empty() {
            format!("memory-{safe_slug}.md")
        } else {
            format!("memory-{safe_slug}-{short_id}.md")
        };
        let file_path = canon_wiki.join(&file_name);
        if let Ok(meta) = fs::symlink_metadata(&file_path)
            && meta.file_type().is_symlink()
        {
            self.status_message = "Error: refused to overwrite symlink in .aiboard/wiki".into();
            return;
        }
        let prov = self.memory_provenance_label(&hub);
        let content = format!(
            "# {}\n\n- Kind: `{}`\n- {}\n\n{}\n",
            hub.node.key,
            hub.node.kind.as_str(),
            prov,
            hub.node.label
        );
        let write_res = tempfile::NamedTempFile::new_in(&canon_wiki).and_then(|mut tmp| {
            use std::io::Write;
            tmp.write_all(content.as_bytes())?;
            tmp.flush()?;
            tmp.persist(&file_path).map_err(|e| e.error)
        });
        match write_res {
            Ok(_) => {
                self.status_message = format!(
                    "Saved project Wiki note `.aiboard/wiki/{file_name}` (harness rules untouched)"
                );
            }
            Err(err) => self.status_message = format!("Error writing project Wiki note: {err}"),
        }
    }

    fn request_confirm_delete_memory(&mut self, return_mode: InputMode) {
        if self.selected_memory_hub().is_none() {
            self.status_message = "No memory node selected".to_string();
            return;
        }
        self.memory_confirm_return = return_mode;
        self.input_mode = InputMode::ConfirmDeleteMemory;
        self.status_message = "Confirm delete memory node (y/Enter confirm · n/Esc cancel)".into();
    }

    fn request_confirm_promote_memory(&mut self, return_mode: InputMode) {
        if self.selected_memory_hub().is_none() {
            self.status_message = "No memory node selected".to_string();
            return;
        }
        self.memory_confirm_return = return_mode;
        self.input_mode = InputMode::ConfirmPromoteMemory;
        self.status_message =
            "Confirm promote memory to harness skill (y/Enter confirm · n/Esc cancel)".into();
    }

    fn handle_view_memory_detail_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('o') => {
                self.input_mode = InputMode::Normal;
            }
            KeyCode::Char('j') | KeyCode::Down => {
                self.memory_detail_scroll = self.memory_detail_scroll.saturating_add(1);
            }
            KeyCode::Char('k') | KeyCode::Up => {
                self.memory_detail_scroll = self.memory_detail_scroll.saturating_sub(1);
            }
            KeyCode::PageDown => {
                self.memory_detail_scroll = self.memory_detail_scroll.saturating_add(10);
            }
            KeyCode::PageUp => {
                self.memory_detail_scroll = self.memory_detail_scroll.saturating_sub(10);
            }
            KeyCode::Char('g') => self.memory_detail_scroll = 0,
            KeyCode::Char('a') => {
                self.request_confirm_promote_memory(InputMode::ViewMemoryDetail);
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                self.request_confirm_delete_memory(InputMode::ViewMemoryDetail);
            }
            _ => {}
        }
    }

    fn approve_selected_memory_node(&mut self) {
        let Some(hub) = self.selected_memory_hub().cloned() else {
            self.status_message = "No memory node selected".to_string();
            return;
        };
        let target_path = ".aiboard/harness/skills/memory-lessons.md";
        let full_target = self.project_root.join(target_path);
        let existing = fs::read_to_string(&full_target).unwrap_or_default();
        let entry = format!("- [{}] {}", hub.node.kind.as_str(), hub.node.label);
        let proposed = if existing.is_empty() {
            format!("# Approved Graph Memory Lessons\n\n{entry}\n")
        } else if existing.contains(&entry) {
            existing.clone()
        } else {
            format!("{}\n{entry}\n", existing.trim_end())
        };
        let diff = build_unified_diff(target_path, &existing, &proposed);
        let now = Utc::now();
        let prop = RsiProposal {
            id: new_id("rsi"),
            category: ProposalCategory::SkillUpdate,
            title: format!("Promote memory: {}", hub.node.key),
            rationale: format!(
                "Human approved Graph Memory node `{}` (degree={}, score={:.1}) after detail review.",
                hub.node.key, hub.degree, hub.weighted_score
            ),
            target_path: target_path.to_string(),
            failure_tag: FailureTag::MissingContext,
            recurrence_count: hub.degree.max(1),
            evidence_event_ids: Vec::new(),
            proposed_content: proposed,
            unified_diff: diff,
            status: ProposalStatus::Pending,
            eval_status: EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: now,
            decided_at: None,
        };
        if let Err(err) = self.db.insert_proposal(&prop) {
            self.status_message = format!("DB error creating proposal: {err}");
            return;
        }
        match approve_and_promote(
            &self.project_root,
            &mut self.db,
            &prop.id,
            "Approved from Memory Detail view",
        ) {
            Ok(Some(ver)) => {
                self.status_message = format!(
                    "Approved & promoted memory `{}` as harness {}",
                    hub.node.key, ver.version_tag
                );
                self.reload_or_report();
            }
            Ok(None) => {
                self.status_message = format!("Approved memory `{}`", hub.node.key);
                self.reload_or_report();
            }
            Err(err) => self.status_message = format!("Approve failed: {err}"),
        }
    }

    fn delete_selected_memory_node(&mut self) {
        let Some(hub) = self.selected_memory_hub().cloned() else {
            self.status_message = "No memory node selected".to_string();
            return;
        };
        match self.db.delete_memory_node(&hub.node.id) {
            Ok(()) => {
                self.status_message = format!("Deleted memory node `{}`", hub.node.key);
                self.reload_or_report();
            }
            Err(err) => self.status_message = format!("DB error deleting memory: {err}"),
        }
    }

    fn trigger_retro(&mut self) {
        match run_retrospective_for_project(
            &self.project_root,
            &self.db,
            &self.active_project_id,
            GuardrailPolicy::default(),
        ) {
            Ok(created) if created.is_empty() => {
                self.status_message =
                    "Retro complete: no new recurring patterns (>= 2) outside cooldown".to_string();
            }
            Ok(created) => {
                self.status_message = format!(
                    "Retro complete: queued {} [RSI] proposal(s) for human review",
                    created.len()
                );
                self.reload_or_report();
            }
            Err(err) => self.status_message = format!("Retro error: {err}"),
        }
    }

    fn trigger_rollback(&mut self) {
        match rollback_harness(&self.project_root, &mut self.db) {
            Ok(ver) => {
                self.status_message = format!("Rolled back harness to {}", ver.version_tag);
                self.reload_or_report();
            }
            Err(err) => self.status_message = format!("Rollback unavailable: {err}"),
        }
    }
}

fn run_activity_label(
    started: Option<Instant>,
    last_output: Option<Instant>,
    cancel: Option<&AtomicBool>,
) -> String {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return "Cancelling · waiting for agent to stop".into();
    }

    let seconds = last_output
        .or(started)
        .map_or(0, |at| at.elapsed().as_secs());
    let clock = format!("{:02}:{:02}", seconds / 60, seconds % 60);
    match (last_output.is_some(), seconds >= 30) {
        (false, false) => "Waiting for first output".into(),
        (false, true) => format!("No output yet · {clock} waiting"),
        (true, false) => format!("Last output {clock} ago"),
        (true, true) => format!("Quiet · last output {clock} ago"),
    }
}

fn tail_chars(text: &str, max_chars: usize) -> &str {
    let start = text
        .char_indices()
        .rev()
        .nth(max_chars)
        .map_or(0, |(i, ch)| i + ch.len_utf8());
    &text[start..]
}

fn read_run_log_tail(path: &Path) -> Option<String> {
    const MAX_CHARS: usize = 1_500;
    const MAX_BYTES: u64 = (MAX_CHARS as u64) * 4;
    let mut file = File::open(path).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(MAX_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    Some(tail_chars(&text, MAX_CHARS).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn attention_queue_keeps_two_questions_and_the_composer_draft() {
        let tmp = TempDir::new().expect("tempdir");
        fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        app.insert_str_at_cursor("My draft");
        for question in ["First request", "Second request"] {
            app.open_ask_user(AskUserPrompt {
                title: "Test".into(),
                question: question.into(),
                options: vec!["Cancel".into()],
                kind: AskUserKind::ConfirmTerminalCmd {
                    project_id: DEFAULT_PROJECT_ID.into(),
                    thread_id: None,
                    command: "unused".into(),
                },
            });
        }
        assert_eq!(app.input_mode, InputMode::ChatInput);
        assert_eq!(app.attention_question_count(), 2);
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL));
        app.handle_attention_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        app.handle_attention_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            app.active_ask.as_ref().expect("second opened").question,
            "Second request"
        );
        app.handle_ask_user_choice_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.open_attention();
        app.handle_attention_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            app.active_ask.as_ref().expect("first").question,
            "First request"
        );
        app.handle_ask_user_choice_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        app.open_attention();
        app.handle_attention_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            app.active_ask.as_ref().expect("second").question,
            "Second request"
        );
        app.handle_ask_user_choice_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        app.enter_chat_input();
        assert_eq!(app.input_buffer, "My draft");
        assert_eq!(app.attention_question_count(), 0);
    }

    #[test]
    fn attention_queue_rejects_changed_goal_before_opening_signoff() {
        let tmp = TempDir::new().expect("tempdir");
        fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut goal = Goal::new(
            DEFAULT_PROJECT_ID,
            "Ready",
            "Verified goal",
            "cargo test",
            "codex",
            "",
        );
        goal.status = GoalStatus::AwaitingFinalSignOff;
        goal.verified_tree_hash = Some("first".into());
        db.insert_goal(&goal).expect("goal");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.open_attention();
        assert_eq!(app.attention_entries.len(), 1);
        app.db.acquire_goal_lease(&goal.id, "test").expect("lease");
        goal.verified_tree_hash = Some("changed".into());
        app.db.update_goal_fenced(&goal, "test").expect("change");
        app.handle_attention_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.input_mode, InputMode::Attention);
        assert!(app.pinned_goal_decision.is_none());
        assert_eq!(app.status_message, "Goal sign-off changed");
    }

    #[test]
    fn chat_threads_keep_drafts_and_late_replies_in_their_origin() {
        let tmp = TempDir::new().expect("tempdir");
        fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let thread = app
            .db
            .create_chat_thread(DEFAULT_PROJECT_ID, "One")
            .expect("thread");
        app.switch_chat_context(DEFAULT_PROJECT_ID.into(), Some(thread.id.clone()));
        app.chat_draft = "thread draft".into();
        app.chat_attachments = vec!["thread.md".into()];
        app.switch_chat_context(DEFAULT_PROJECT_ID.into(), None);
        let mut files = Vec::new();
        app.db
            .insert_chat_message(DEFAULT_PROJECT_ID, ChatRole::Assistant, "MAIN_ONLY")
            .expect("main");
        app.db
            .insert_chat_message_for_thread(
                DEFAULT_PROJECT_ID,
                Some(&thread.id),
                ChatRole::Assistant,
                "THREAD_ONLY",
            )
            .expect("named");
        let dispatch = crate::chat::dispatch_chat_input(
            tmp.path(),
            &app.db,
            DEFAULT_PROJECT_ID,
            Some(&thread.id),
            &mut files,
            "Continue the task",
        )
        .expect("prompt");
        let ChatDispatch::DelegateToAgent { prompt } = dispatch else {
            panic!("expected agent prompt");
        };
        assert!(prompt.contains("THREAD_ONLY"));
        assert!(!prompt.contains("MAIN_ONLY"));
        assert!(app.chat_draft.is_empty());
        assert!(app.chat_attachments.is_empty());
        let (tx, rx) = mpsc::channel();
        app.chat_rx = Some(rx);
        tx.send(ChatRunnerMessage::Finished {
            project_id: DEFAULT_PROJECT_ID.into(),
            thread_id: Some(thread.id.clone()),
            attachments: Vec::new(),
            outcome: Ok(aiboard_runner::RunOutcome {
                status: RunStatus::Passed,
                exit_code: Some(0),
                duration_ms: 1,
                output: "late reply".into(),
            }),
        })
        .expect("reply");
        app.poll_chat_runner();
        assert_eq!(app.chat_messages.len(), 1);
        assert_eq!(app.chat_messages[0].content, "MAIN_ONLY");
        app.switch_chat_context(DEFAULT_PROJECT_ID.into(), Some(thread.id));
        app.reload().expect("reload");
        assert_eq!(
            app.chat_messages.last().expect("reply").content,
            "late reply"
        );
        assert_eq!(app.chat_draft, "thread draft");
        assert_eq!(app.chat_attachments, ["thread.md"]);
    }

    #[test]
    fn live_run_status_uses_received_output_and_reports_cancellation_and_disconnect() {
        use std::time::Duration;

        let tmp = TempDir::new().expect("tempdir");
        fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let (task_tx, task_rx) = mpsc::channel();
        let (chat_tx, chat_rx) = mpsc::channel();
        app.running_rx = Some(task_rx);
        app.running_task_id = Some("test-task".into());
        app.chat_rx = Some(chat_rx);
        app.chat_run_project = Some(DEFAULT_PROJECT_ID.into());
        app.running_started = Some(Instant::now() - Duration::from_secs(45));
        app.chat_started = Some(Instant::now());
        app.cancel_flag = Some(Arc::new(AtomicBool::new(false)));
        app.chat_cancel_flag = Some(Arc::new(AtomicBool::new(false)));

        assert!(app.task_activity_label().starts_with("No output yet"));
        assert_eq!(app.chat_activity_label(), "Waiting for first output");
        task_tx
            .send(RunnerMessage::Chunk("task output".into()))
            .expect("send task output");
        chat_tx
            .send(ChatRunnerMessage::Chunk("\x1b[0m".into()))
            .expect("send styling");
        app.poll_runner();
        assert!(app.task_activity_label().starts_with("Last output"));
        assert_eq!(app.chat_activity_label(), "Waiting for first output");

        app.task_last_output = Some(Instant::now() - Duration::from_secs(42));
        assert!(app.task_activity_label().starts_with("Quiet · last output"));
        task_tx
            .send(RunnerMessage::Chunk("task resumed".into()))
            .expect("send task output");
        chat_tx
            .send(ChatRunnerMessage::Chunk("chat output".into()))
            .expect("send chat output");
        app.poll_runner();
        assert!(app.task_activity_label().starts_with("Last output"));
        assert!(app.chat_activity_label().starts_with("Last output"));

        app.active_tab = ActiveTab::Chat;
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(app.chat_activity_label().starts_with("Cancelling"));
        assert!(app.task_activity_label().starts_with("Last output"));
        app.chat_cancel_flag
            .as_ref()
            .expect("flag")
            .store(false, Ordering::Relaxed);

        app.input_mode = InputMode::ViewLiveOutput;
        app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        assert!(app.task_activity_label().starts_with("Cancelling"));
        assert!(app.chat_activity_label().starts_with("Last output"));

        drop(task_tx);
        app.poll_runner();
        assert!(!app.is_running());
        assert!(
            app.active_output_text()
                .starts_with("Error: Task runner stopped")
        );
        assert!(app.active_output_text().contains("task resumed"));
        app.input_mode = InputMode::Normal;
        assert!(!app.active_output_text().contains("task resumed"));
        assert!(
            app.status_message
                .contains("Task runner stopped without a result")
        );
        drop(chat_tx);
        app.poll_runner();
        assert!(!app.is_chat_running());
        assert!(
            app.status_message
                .contains("Chat runner stopped without a result")
        );
    }

    #[test]
    fn batch_attach_is_atomic_and_deduplicates_for_board_and_chat() {
        let tmp = TempDir::new().expect("tempdir");
        for name in ["brief one.md", "notes.md", "table, v2.csv"] {
            fs::write(tmp.path().join(name), "fixture").expect("file");
        }
        // Keep the fixture independent of the runtime harness.
        fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let task = Task::new("Batch", "", "codex", "implementer");
        db.insert_task(&task).expect("task");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('f')));
        app.set_input("brief one.md, missing.md".into());
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::AttachFileInput);
        assert!(
            app.selected_task()
                .expect("selected")
                .attachments
                .is_empty()
        );
        app.set_input("brief one.md, notes.md, notes.md".into());
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(
            app.db
                .get_task(&task.id)
                .expect("read")
                .expect("task")
                .attachments,
            ["brief one.md", "notes.md"]
        );
        app.submit_chat_message("/attach brief one.md, notes.md");
        app.submit_chat_message("/attach table, v2.csv");
        assert_eq!(
            app.chat_attachments,
            ["brief one.md", "notes.md", "table, v2.csv"]
        );
    }

    #[test]
    fn live_viewer_cannot_approve_another_review_card_after_completion() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut task = Task::new("Waiting", "", "codex", "implementer");
        task.status = TaskStatus::Review;
        db.insert_task(&task).expect("insert");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.selected_col = 2;
        app.selected_task_output = "Waiting result".into();
        app.live_output = "Other result".into();
        let (_tx, rx) = mpsc::channel();
        app.running_rx = Some(rx);
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Enter));
        app.running_rx = None;
        assert_eq!(app.active_output_text(), "Other result");
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.db.get_task(&task.id).expect("read"), Some(task));
        app.handle_key(key(KeyCode::Esc));
        app.selected_task_output = "Waiting result".into();
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_output_text(), "Waiting result");
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert_eq!(app.tasks_in_col(2).len(), 1);
    }

    #[test]
    fn can_view_completed_task_output_while_another_task_is_running() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut running = Task::new("Running task", "", "agy", "implementer");
        running.status = TaskStatus::InProgress;
        db.insert_task(&running).expect("insert running");

        let mut done = Task::new("Completed task", "", "agy", "implementer");
        done.status = TaskStatus::Review;
        db.insert_task(&done).expect("insert done");
        let run = RunRecord {
            id: new_id("run"),
            task_id: done.id.clone(),
            agent: "agy".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            attempt: 1,
            status: RunStatus::Passed,
            first_pass: true,
            exit_code: Some(0),
            duration_ms: 1000,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: None,
            log_excerpt: "Completed task report output".to_string(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
        };
        db.insert_run(&run).expect("insert run");

        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let (_tx, rx) = mpsc::channel();
        app.running_rx = Some(rx);
        app.running_task_id = Some(running.id.clone());
        app.live_output = "Live stream from running task".to_string();

        // Focus running task in InProgress (col 1)
        app.selected_col = 1;
        app.selected_row = 0;
        assert!(app.is_selected_task_running());
        assert_eq!(app.active_output_text(), "Live stream from running task");

        // Move right to Review (col 2) -> sees completed task's saved output and preserves live_output
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('l')));
        assert!(!app.is_selected_task_running());
        assert_eq!(app.active_output_text(), "Completed task report output");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::ViewOutput);
        assert_eq!(app.active_output_text(), "Completed task report output");

        // Close viewer and move back left to running task -> live stream is still intact
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(key(KeyCode::Char('h')));
        assert!(app.is_selected_task_running());
        assert_eq!(app.active_output_text(), "Live stream from running task");
        // A reload after the other task completes must keep the focused saved log.
        app.handle_key(key(KeyCode::Char('l')));
        app.handle_key(key(KeyCode::Enter));
        app.running_rx = None;
        app.selected_col = 1;
        app.reload().expect("reload while output is focused");
        assert_eq!(app.output_view_task_title, "Completed task");
        assert_eq!(app.active_output_text(), "Completed task report output");
        assert!(app.can_approve_task());
    }

    #[test]
    fn pinned_goal_decision_modal_rejects_stale_version_after_background_update() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut goal = Goal::new(
            DEFAULT_PROJECT_ID,
            "Ship auth",
            "Auth tests pass",
            "cargo test",
            "agy",
            "",
        );
        goal.status = GoalStatus::AwaitingFinalSignOff;
        goal.verified_tree_hash = Some("tree-v1".to_string());
        db.insert_goal(&goal).expect("insert");

        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        // Open GoalDecision modal via `V` (pins state_version = 1, tree_hash = tree-v1)
        app.handle_key(key(KeyCode::Char('V')));
        assert_eq!(app.input_mode, InputMode::GoalDecision);
        assert_eq!(
            app.pinned_goal_decision.as_ref().map(|p| p.state_version),
            Some(1)
        );

        // Simulate background state bump (ABA mutation)
        assert!(app.db.acquire_goal_lease(&goal.id, "bg").expect("lease"));
        goal.verified_tree_hash = Some("tree-v2".to_string());
        assert!(app.db.update_goal_fenced(&goal, "bg").expect("bump"));

        // Pressing `a` in modal MUST fail CAS and keep modal open
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.input_mode, InputMode::GoalDecision);
        assert!(app.status_message.contains("Approval rejected"));
        let persisted = app.db.get_goal(&goal.id).expect("get").expect("some");
        assert_eq!(persisted.status, GoalStatus::AwaitingFinalSignOff);
    }

    #[test]
    fn selected_provider_and_model_persist_across_restarts() {
        let tmp = TempDir::new().expect("tempdir");
        let db_path = tmp.path().join(".aiboard/aiboard.db");
        {
            let db = Database::open(&db_path).expect("db 1");
            let mut app = App::new(tmp.path().to_path_buf(), db).expect("app 1");
            app.active_tab = ActiveTab::Chat;
            app.handle_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
            app.model_picker_for_chat = true;
            app.apply_selected_model("Gemini Neon (High)");
            let saved_agent = app.chat_agent.clone();
            assert_eq!(app.chat_model, "Gemini Neon (High)");
            drop(app);

            // Reopen fresh App on same SQLite DB -> remembers provider & model!
            let db2 = Database::open(&db_path).expect("db 2");
            let app2 = App::new(tmp.path().to_path_buf(), db2).expect("app 2");
            assert_eq!(app2.chat_agent, saved_agent);
            assert_eq!(app2.chat_model, "Gemini Neon (High)");
        }
    }

    #[test]
    fn select_all_clears_or_replaces_text_in_all_input_boxes() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        // 1. Chat input: Ctrl+A -> Backspace deletes entire multi-line buffer + draft
        app.active_tab = ActiveTab::Chat;
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        app.insert_str_at_cursor("line 1\nline 2");
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert!(app.input_select_all);
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        assert!(!app.input_select_all);
        assert!(app.input_buffer.is_empty());
        assert!(app.chat_draft.is_empty());

        // 2. New Task modal: Ctrl+A -> typing replaces entire buffer
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.active_tab = ActiveTab::Board;
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        app.insert_str_at_cursor("Old Title");
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        assert!(app.input_select_all);
        app.handle_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT));
        assert!(!app.input_select_all);
        assert_eq!(app.input_buffer, "N");

        // 3. Chat newline works via Shift+Enter, Ctrl+J, and universal `\` + Enter
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.active_tab = ActiveTab::Chat;
        app.handle_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        app.insert_str_at_cursor("hello\\");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.input_buffer, "hello\n");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        assert_eq!(app.input_buffer, "hello\n\n");
    }

    #[test]
    fn live_log_tail_keeps_context_hidden_when_its_opener_scrolls_out() {
        let tmp = TempDir::new().expect("tempdir");
        fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.append_live_output("<recent_chat_history>\n");
        app.append_live_output(&"HIDDEN_CONTEXT\n".repeat(8_000));
        assert!(!app.live_output.contains("<recent_chat_history>"));
        let mut view = crate::markdown::OutputLayout::default();
        let rows = view.rows(&app.live_output, 80, true, &app.live_output_context);
        assert_eq!(rows[0].to_string(), "Technical context hidden");

        app.append_live_output("</recent_chat_history>\nCompiling project\n");
        let rows = view.rows(&app.live_output, 80, true, &app.live_output_context);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].to_string(), "Compiling project");
    }

    #[test]
    fn live_output_truncation_handles_multibyte_utf8_without_panic() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        // Thai characters are 3 bytes each in UTF-8; > 65536 bytes triggers truncation.
        let chunk = "ทดสอบการตัดข้อความภาษาไทย🔥".repeat(1200);
        app.append_live_output(&chunk);
        assert!(app.live_output.len() <= 65_536);
        assert!(app.live_output.is_char_boundary(0));
    }

    #[test]
    fn strip_ansi_removes_escape_codes_cleanly() {
        let raw = "\x1b[32mHello\x1b[0m \x1b[1;36mWorld\x1b[0m\r\n";
        assert_eq!(strip_ansi(raw), "Hello World\n");
    }

    #[test]
    fn input_cursor_moves_and_edits_thai_text_mid_string() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        for ch in "สวัสดีโลก".chars() {
            app.edit_input_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        // Move left 3 chars (before "โลก") and insert "ชาว"
        for _ in 0..3 {
            app.edit_input_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
        }
        for ch in "ชาว".chars() {
            app.edit_input_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        assert_eq!(app.input_buffer, "สวัสดีชาวโลก");

        // Home + Delete removes first char 'ส'
        app.edit_input_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
        app.edit_input_key(KeyEvent::new(KeyCode::Delete, KeyModifiers::NONE));
        assert_eq!(app.input_buffer, "วัสดีชาวโลก");
    }

    #[test]
    fn chat_draft_survives_esc_and_tab_switch() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        for ch in "ร่างข้อความค้างไว้".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        // Esc exits typing but preserves draft
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.chat_draft, "ร่างข้อความค้างไว้");

        // Switch to Board (`1`) and back to Chat (`c`) -> draft restored!
        app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.input_buffer, "ร่างข้อความค้างไว้");
    }

    #[test]
    fn parses_invalid_model_and_ask_user_prompts_with_other_option() {
        let agy_err = "\
error: invalid model selection (--model \"helium\" --effort \"\"): model helium is not recognized as a known model or custom model in settings
Available models:
  Gemini Neon (High)
  Gemini Helium (Medium)
  Claude Sonnet 5.5 (Medium)
";
        let prompt = parse_invalid_model_prompt(agy_err, "task-1", "agy", vec![])
            .expect("must parse invalid model");
        assert_eq!(prompt.options.len(), 3);
        assert_eq!(prompt.options[1], "Gemini Helium (Medium)");

        let ask = parse_ask_user_directive(
            "Need clarification.\n[ASK_USER] เลือก database ตัวไหน? | SQLite | PostgreSQL",
            AskUserKind::ClarifyChat {
                project_id: DEFAULT_PROJECT_ID.into(),
                thread_id: None,
                attachments: Vec::new(),
            },
        )
        .expect("must parse ASK_USER");
        assert_eq!(ask.question, "เลือก database ตัวไหน?");
        assert_eq!(ask.options, vec!["SQLite", "PostgreSQL"]);
    }

    #[test]
    fn retry_uses_task_project_cwd_memory_and_attachments_not_active_project() {
        let tmp = TempDir::new().expect("tempdir");
        let proj_a_dir = tmp.path().join("proj-a");
        let proj_b_dir = tmp.path().join("proj-b");
        fs::create_dir_all(&proj_a_dir).expect("mkdir a");
        fs::create_dir_all(&proj_b_dir).expect("mkdir b");
        fs::write(proj_a_dir.join("notes.md"), "Secret from project A").expect("write a");

        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        let proj_a = Project::new("proj-a", proj_a_dir.to_string_lossy().to_string());
        let proj_b = Project::new("proj-b", proj_b_dir.to_string_lossy().to_string());
        app.db.insert_project(&proj_a).expect("insert a");
        app.db.insert_project(&proj_b).expect("insert b");

        app.db
            .upsert_memory_node(
                &proj_a.id,
                MemoryNodeKind::Lesson,
                "lesson:a",
                "Lesson belonging only to project A",
                2.0,
            )
            .expect("mem a");

        app.active_project_id = proj_b.id.clone();
        let mut task_a = Task::new("Use notes from project A", "", "claude", "implementer");
        task_a.project_id = proj_a.id.clone();
        task_a.attachments = vec!["notes.md".to_string()];

        let (req, _) = app.build_enriched_task_request(&task_a, "User requested a retry");
        assert_eq!(req.cwd, proj_a_dir);
        let prompt_arg = req.command.args.last().expect("prompt arg");
        assert!(prompt_arg.contains("Secret from project A"));
        assert!(prompt_arg.contains("Lesson belonging only to project A"));
    }

    #[test]
    fn retry_prefers_real_log_tail_and_falls_back_to_excerpt() {
        let tmp = TempDir::new().expect("tempdir");
        let app = App::new(
            tmp.path().to_path_buf(),
            Database::open_in_memory().expect("db"),
        )
        .expect("app");
        let task = Task::new("Retry test", "Persistent brief", "codex", "implementer");
        app.db.insert_task(&task).expect("task");
        let run = RunRecord {
            id: new_id("run"),
            task_id: task.id.clone(),
            agent: "codex".into(),
            model: String::new(),
            role: "implementer".into(),
            attempt: 1,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: Some(7),
            duration_ms: 0,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: None,
            log_excerpt: "FALLBACK".into(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
        };
        app.db.insert_run(&run).expect("run");
        app.save_run_log(
            &run.id,
            &format!("BEGIN_LOG\n{}\nEND_FAILURE", "🧪".repeat(10_000)),
        );
        let (request, _) = app.build_enriched_task_request(&task, "User requested a retry");
        let prompt = request.command.args.last().expect("prompt");
        assert!(prompt.contains("END_FAILURE"));
        assert!(prompt.contains("status=\"failed\""));
        assert!(prompt.contains("Some(7)"));
        assert!(prompt.contains("User requested a retry"));
        assert!(prompt.contains("Persistent brief"));
        assert!(!prompt.contains("BEGIN_LOG"));
        assert!(!prompt.contains("FALLBACK"));
        assert!(prompt.len() < 6500);
        fs::remove_file(app.log_file_path(&run.id)).expect("remove log");
        let (request, _) = app.build_enriched_task_request(&task, "User requested a retry");
        assert!(
            request
                .command
                .args
                .last()
                .expect("prompt")
                .contains("FALLBACK")
        );
    }

    #[cfg(unix)]
    #[test]
    fn clarification_after_project_switch_returns_to_origin() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;

        let tmp = TempDir::new().expect("tempdir");
        fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        let origin_dir = tmp.path().join("origin");
        fs::create_dir(&origin_dir).expect("origin directory");
        let origin = Project::new("Origin", origin_dir.to_string_lossy());
        app.db.insert_project(&origin).expect("project");
        app.reload().expect("load projects");
        fs::write(origin_dir.join("origin-only.md"), "ORIGIN_FILE_MARKER").expect("origin file");
        fs::write(origin_dir.join("active-only.md"), "FOREIGN_FILE_MARKER").expect("foreign file");
        let origin_agent = tmp.path().join("capture-agent");
        fs::write(
            &origin_agent,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > received.txt\n",
        )
        .expect("agent");
        fs::set_permissions(&origin_agent, fs::Permissions::from_mode(0o700)).expect("permission");
        app.db
            .set_project_defaults(&origin.id, &origin_agent.to_string_lossy(), "origin-model")
            .expect("settings");
        app.db
            .insert_chat_message(&origin.id, ChatRole::User, "ORIGIN_HISTORY_MARKER")
            .expect("origin history");
        app.db
            .insert_chat_message(DEFAULT_PROJECT_ID, ChatRole::User, "FOREIGN_HISTORY_MARKER")
            .expect("foreign history");
        let active_attachment = origin_dir.join("active-only.md").display().to_string();
        app.chat_attachments = vec![active_attachment.clone()];
        app.switch_project_context(origin.id.clone());
        assert!(app.chat_attachments.is_empty());
        app.chat_attachments = vec!["origin-only.md".into()];
        app.switch_project_context(DEFAULT_PROJECT_ID.to_string());

        let (tx, rx) = mpsc::channel();
        app.chat_rx = Some(rx);
        tx.send(ChatRunnerMessage::Finished {
            project_id: origin.id.clone(),
            thread_id: None,
            attachments: vec!["origin-only.md".into()],
            outcome: Ok(aiboard_runner::RunOutcome {
                status: RunStatus::Passed,
                exit_code: Some(0),
                duration_ms: 1,
                output: "[ASK_USER] Which database? | SQLite | Postgres".into(),
            }),
        })
        .expect("completion");
        app.poll_chat_runner();
        assert_eq!(app.attention_question_count(), 1);
        app.open_attention();
        app.handle_attention_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let ask = app.active_ask.clone().expect("question");
        assert!(ask.title.contains("Origin"));
        assert_eq!(
            ask.kind,
            AskUserKind::ClarifyChat {
                project_id: origin.id.clone(),
                thread_id: None,
                attachments: vec!["origin-only.md".into()],
            }
        );
        app.resolve_ask_user(ask, "SQLite");
        let messages = app
            .db
            .list_chat_messages_for_project(&origin.id, 10)
            .expect("origin chat");
        assert_eq!(
            messages.last().expect("answer").content,
            "Answer to `Which database?`: SQLite"
        );
        let active_messages = app
            .db
            .list_chat_messages_for_project(DEFAULT_PROJECT_ID, 10)
            .expect("active chat");
        assert_eq!(active_messages.len(), 1);
        assert_eq!(app.active_project_id, DEFAULT_PROJECT_ID);
        assert_eq!(app.chat_attachments, [active_attachment]);
        assert!(!app.is_active_project_chat_running());

        let deadline = Instant::now() + Duration::from_secs(3);
        while app.is_chat_running() && Instant::now() < deadline {
            app.poll_chat_runner();
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!app.is_chat_running());
        let received = fs::read_to_string(origin_dir.join("received.txt")).expect("origin request");
        assert!(received.starts_with("--model\norigin-model\n"));
        assert!(received.contains("ORIGIN_HISTORY_MARKER"));
        assert!(received.contains("ORIGIN_FILE_MARKER"));
        assert!(received.contains("SQLite"));
        assert!(!received.contains("FOREIGN_HISTORY_MARKER"));
        assert!(!received.contains("FOREIGN_FILE_MARKER"));
    }

    #[test]
    fn context_inspector_task_uses_previewed_files_and_scopes_exclusions() {
        let tmp = TempDir::new().expect("dir");
        fs::write(tmp.path().join("CONSTRAINTS.md"), "LOCKED_RULE").expect("rule");
        fs::write(tmp.path().join("notes.md"), "PREVIEWED_FILE").expect("attachment");
        let db = Database::open_in_memory().expect("db");
        let mut task = Task::new("Job", "Brief text", "codex", "implementer");
        task.attachments.push("notes.md".into());
        db.insert_task(&task).expect("task");
        let mut app = App::new(tmp.path().into(), db).expect("app");
        app.handle_key(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::CONTROL));
        assert_eq!(app.input_mode, InputMode::ContextInspector);
        fs::write(tmp.path().join("notes.md"), "UPDATED_FILE").expect("change");
        let request = |app: &App| {
            app.build_enriched_task_request(&task, "test")
                .0
                .command
                .args
                .pop()
                .expect("prompt")
        };
        assert!(request(&app).contains("PREVIEWED_FILE"));
        app.context_inspector.selected = app
            .context_inspector
            .sections
            .iter()
            .position(|s| s.kind == context_inspector::SectionKind::Files)
            .expect("files");
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        let sent = request(&app);
        assert!(sent.contains("LOCKED_RULE") && sent.contains("Brief text"));
        assert!(!sent.contains("PREVIEWED_FILE") && !sent.contains("UPDATED_FILE"));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(request(&app).contains("UPDATED_FILE"));
    }

    #[test]
    fn plan_mode_ignores_actions_and_questions() {
        let tmp = TempDir::new().expect("dir");
        let mut app =
            App::new(tmp.path().into(), Database::open_in_memory().expect("db")).expect("app");
        let (tx, rx) = mpsc::channel();
        app.chat_run_is_plan = true;
        app.chat_rx = Some(rx);
        tx.send(ChatRunnerMessage::Finished {
            project_id: DEFAULT_PROJECT_ID.into(),
            thread_id: None,
            attachments: vec![],
            outcome: Ok(aiboard_runner::RunOutcome {
                status: RunStatus::Passed,
                exit_code: Some(0),
                duration_ms: 1,
                output: "[ACTION:CREATE_TASK] Ghost\n[ASK_USER] Confirm? | Yes | No".into(),
            }),
        })
        .expect("send");
        app.poll_chat_runner();
        assert!(app.db.list_tasks().expect("tasks").is_empty());
        assert!(app.active_ask.is_none() && app.pending_questions.is_empty());
    }

    #[test]
    fn notifications_open_origin_and_restore_draft() {
        let tmp = TempDir::new().expect("dir");
        let mut app =
            App::new(tmp.path().into(), Database::open_in_memory().expect("db")).expect("app");
        let thread = app
            .db
            .create_chat_thread(DEFAULT_PROJECT_ID, "Origin")
            .expect("thread");
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        app.insert_str_at_cursor("Keep this draft");
        app.notify_chat(DEFAULT_PROJECT_ID, Some(thread.id.clone()), false);
        app.notify_chat(DEFAULT_PROJECT_ID, Some(thread.id.clone()), false);
        app.open_attention();
        assert_eq!(app.attention_entries.len(), 1);
        app.handle_attention_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.active_chat_thread.as_deref(), Some(thread.id.as_str()));
        app.switch_chat_context(DEFAULT_PROJECT_ID.into(), None);
        assert_eq!(app.chat_draft, "Keep this draft");
    }

    #[test]
    fn cancelled_chat_run_does_not_execute_create_task_actions() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        let (tx, rx) = mpsc::channel();
        app.chat_rx = Some(rx);
        tx.send(ChatRunnerMessage::Finished {
            project_id: DEFAULT_PROJECT_ID.to_string(),
            thread_id: None,
            attachments: Vec::new(),
            outcome: Ok(aiboard_runner::RunOutcome {
                status: RunStatus::Cancelled,
                exit_code: None,
                duration_ms: 50,
                output: "[ACTION:CREATE_TASK] Ghost task that must not be created\n".to_string(),
            }),
        })
        .expect("send cancelled");

        app.poll_chat_runner();
        let tasks = app
            .db
            .list_tasks_for_project(DEFAULT_PROJECT_ID)
            .expect("list tasks");
        assert!(tasks.is_empty(), "cancelled chat must not create tasks");
    }

    #[test]
    fn activity_restores_questions_and_opens_review_in_its_project() {
        let tmp = TempDir::new().expect("tempdir");
        fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db_path = tmp.path().join("pilot.db");
        let db = Database::open(&db_path).expect("db");
        let project = Project::new("Other project", tmp.path().to_string_lossy().to_string());
        db.insert_project(&project).expect("project");
        let mut task = Task::new("Foreign review", "", "codex", "implementer");
        task.project_id = project.id.clone();
        task.status = TaskStatus::Review;
        db.insert_task(&task).expect("task");

        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.open_ask_user(AskUserPrompt {
            title: "Clarify".into(),
            question: "Which format?".into(),
            options: vec!["JSON".into()],
            kind: AskUserKind::ClarifyTask {
                task_id: task.id.clone(),
            },
        });
        drop(app);

        let db = Database::open(&db_path).expect("reopen");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        assert_eq!(app.attention_question_count(), 1);
        app.open_attention();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('d')));
        assert!(
            app.db
                .list_pending_questions()
                .expect("questions")
                .is_empty()
        );
        assert!(app.attention_entries[0].label.contains("Other project"));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::ViewOutput);
        assert_eq!(app.active_project_id, project.id);
        assert_eq!(app.output_view_task_id.as_deref(), Some(task.id.as_str()));
        assert!(!app.can_approve_task());
    }

    #[test]
    fn bracketed_paste_attaches_file_path_and_inserts_normal_text() {
        let tmp = TempDir::new().expect("tempdir");
        let img = tmp.path().join("screen.png");
        fs::write(&img, b"\x89PNG\r\n\x1a\n").expect("write png");

        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));

        // Pasting a file path auto-attaches it to Chat
        app.handle_paste(&img.to_string_lossy());
        assert_eq!(app.chat_attachments.len(), 1);
        assert!(app.chat_attachments[0].ends_with("screen.png"));

        // Pasting normal text inserts at cursor
        app.handle_paste("ช่วยดูภาพนี้หน่อย");
        assert_eq!(app.input_buffer, "ช่วยดูภาพนี้หน่อย");

        // Compact chip formatting shortens long Photos Library UUID paths
        let chips = App::format_attachment_chips(
            &[
                "/Users/kong/Pictures/Photos Library.photoslibrary/originals/A/A487D352-8745-4660-A339-AD8676491FF9.jpeg".to_string(),
                "/tmp/a.png".to_string(),
                "/tmp/b.png".to_string(),
            ],
            2,
        );
        assert!(chips.contains("3 files:"));
        assert!(chips.contains("+1 more"));
        assert!(chips.contains("…"));
    }
}
