pub mod goal;
pub mod guardrails;

pub use goal::{
    A2aVerdict, CriterionVerifyMethod, FollowUpProposalInput, Goal, GoalAuditEvent, GoalCriterion,
    GoalRevision, GoalStatus, GoalVerification, GoalVerifyConfig, LoopBudgetPolicy, LoopGuardInput,
    LoopStopReason, MANUAL_VERIFY_CMD, evaluate_loop_guards, validate_follow_up_proposal,
};

use std::collections::BTreeMap;
use std::env;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillEntry {
    pub name: String,
    pub path: String,
    pub source: String,
}

/// Discovers read-only skills from project `.aiboard/harness/skills/*.md`
/// and user-installed `~/.agents/skills/*/SKILL.md` & `~/.gemini/antigravity-cli/skills/*/SKILL.md`.
pub fn discover_skills(project_root: &Path) -> Vec<SkillEntry> {
    let mut found: BTreeMap<String, SkillEntry> = BTreeMap::new();

    // 1. Project-local RSI skills (highest priority)
    let local_dir = project_root.join(".aiboard/harness/skills");
    if let Ok(entries) = fs::read_dir(&local_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("md")
                && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            {
                found.insert(
                    stem.to_string(),
                    SkillEntry {
                        name: stem.to_string(),
                        path: path.to_string_lossy().to_string(),
                        source: "project".to_string(),
                    },
                );
            }
        }
    }

    // 2. Installed global skills (~/.agents/skills & ~/.gemini/antigravity-cli/skills)
    if let Some(home) = env::var_os("HOME") {
        let home_path = PathBuf::from(home);
        let global_roots = [
            (home_path.join(".agents/skills"), "agents"),
            (home_path.join(".gemini/antigravity-cli/skills"), "agy"),
        ];
        for (root, source) in global_roots {
            if let Ok(entries) = fs::read_dir(&root) {
                for entry in entries.flatten() {
                    let skill_dir = entry.path();
                    let skill_md = skill_dir.join("SKILL.md");
                    if skill_md.is_file()
                        && let Some(name) = skill_dir.file_name().and_then(|s| s.to_str())
                    {
                        found.entry(name.to_string()).or_insert(SkillEntry {
                            name: name.to_string(),
                            path: skill_md.to_string_lossy().to_string(),
                            source: source.to_string(),
                        });
                    }
                }
            }
        }
    }

    let mut out: Vec<SkillEntry> = found.into_values().collect();
    out.sort_by(|a, b| {
        let rank = |src: &str| if src == "project" { 0 } else { 1 };
        rank(&a.source)
            .cmp(&rank(&b.source))
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// Loads a skill's markdown instructions (bounded to 8,000 chars) for prompt injection.
pub fn load_skill_instructions(project_root: &Path, skill_name: &str) -> Option<String> {
    let trimmed = skill_name.trim();
    if trimmed.is_empty() {
        return None;
    }
    let entry = discover_skills(project_root)
        .into_iter()
        .find(|s| s.name == trimmed)?;
    let raw = fs::read_to_string(&entry.path).ok()?;
    let bounded: String = raw.chars().take(8000).collect();
    Some(format!(
        "[ACTIVE SKILL: {} ({})]\n{}\n[END ACTIVE SKILL]\n\n",
        entry.name, entry.source, bounded
    ))
}

/// Resolves an attached file path relative to `project_root` (or absolute) if it exists on disk.
pub fn resolve_attachment_path(project_root: &Path, raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty() {
        return None;
    }
    let p = Path::new(trimmed);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        project_root.join(p)
    };
    candidate.is_file().then_some(candidate)
}

/// Reads up to `max_chars` UTF-8 characters from `path` without loading the entire file into memory.
fn read_bounded_utf8(path: &Path, max_chars: usize) -> Option<String> {
    let file = File::open(path).ok()?;
    let max_bytes =
        u64::try_from(max_chars.saturating_mul(4).saturating_add(4)).unwrap_or(u64::MAX);
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf).ok()?;

    let text = match String::from_utf8(buf) {
        Ok(s) => s,
        Err(err) => {
            let valid_up_to = err.utf8_error().valid_up_to();
            let bytes = err.into_bytes();
            let remaining = bytes.len().saturating_sub(valid_up_to);
            if remaining > 0 && remaining <= 3 && !bytes[..valid_up_to].contains(&0) {
                String::from_utf8(bytes[..valid_up_to].to_vec()).ok()?
            } else {
                return None;
            }
        }
    };
    Some(text.chars().take(max_chars).collect())
}

/// Reads attached files (bounded to 6,000 chars/file, 24,000 chars total) for prompt injection
/// without reading entire large files into memory.
pub fn load_attachments_prompt_block(project_root: &Path, attachments: &[String]) -> String {
    if attachments.is_empty() {
        return String::new();
    }
    const MAX_PER_FILE: usize = 6_000;
    const MAX_TOTAL: usize = 24_000;

    let mut out = String::from("[ATTACHED FILES]\n");
    let mut total_used = 0_usize;
    for raw in attachments {
        if total_used >= MAX_TOTAL {
            out.push_str(&format!("- `{raw}` (omitted: context budget reached)\n"));
            continue;
        }
        if let Some(full_path) = resolve_attachment_path(project_root, raw) {
            let remaining = MAX_TOTAL.saturating_sub(total_used);
            let limit = MAX_PER_FILE.min(remaining);
            match read_bounded_utf8(&full_path, limit) {
                Some(snippet) => {
                    total_used += snippet.chars().count();
                    out.push_str(&format!(
                        "--- FILE: {raw} ---\n{snippet}\n--- END FILE ---\n"
                    ));
                }
                None => {
                    let ext = full_path
                        .extension()
                        .and_then(|e| e.to_str())
                        .map(str::to_ascii_lowercase)
                        .unwrap_or_default();
                    let is_image = matches!(
                        ext.as_str(),
                        "png" | "jpg" | "jpeg" | "webp" | "gif" | "heic" | "heif"
                    );
                    if is_image {
                        out.push_str(&format!(
                            "- IMAGE FILE ATTACHED: `{}` — inspect this image directly with your file/image reading tool before answering.\n",
                            full_path.display()
                        ));
                    } else {
                        out.push_str(&format!(
                            "- `{raw}` (binary or non-UTF8 file at `{}`)\n",
                            full_path.display()
                        ));
                    }
                }
            }
        } else {
            out.push_str(&format!("- `{raw}` (file not found on disk)\n"));
        }
    }
    out.push_str("[END ATTACHED FILES]\n\n");
    out
}

pub const DEFAULT_PROJECT_ID: &str = "proj-default";
pub const SUPPORTED_AGENTS: &[&str] = &["claude", "codex", "agy"];

pub fn next_agent(current: &str) -> &'static str {
    match SUPPORTED_AGENTS.iter().position(|&a| a == current) {
        Some(idx) => SUPPORTED_AGENTS[(idx + 1) % SUPPORTED_AGENTS.len()],
        None => SUPPORTED_AGENTS[0],
    }
}

/// Curated model presets per agent (`""` represents the CLI's built-in default model).
pub fn default_models_for_agent(agent: &str) -> &'static [&'static str] {
    match agent {
        "claude" => &["", "sonnet", "opus", "haiku"],
        "codex" => &["", "gpt-5-codex", "o3", "gpt-4.1"],
        "agy" => &[
            "",
            "Gemini Neon (Medium)",
            "Gemini Neon (High)",
            "Gemini Helium (Medium)",
            "Gemini Helium (High)",
            "Gemini Carbon (Medium)",
            "Claude Sonnet 5.5 (Medium)",
            "Claude Opus 5.5 (Medium)",
        ],
        _ => &[""],
    }
}

/// Loads configurable model presets from `.aiboard/harness/models.toml` (`agent = m1, m2, ...`),
/// falling back to `default_models_for_agent(agent)` if the file or key is absent.
/// Always ensures `""` (CLI default) is the first entry.
pub fn load_models_for_agent(project_root: &Path, agent: &str) -> Vec<String> {
    let config_path = project_root.join(".aiboard/harness/models.toml");
    if let Ok(content) = fs::read_to_string(config_path) {
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, val)) = line.split_once('=')
                && key.trim() == agent
            {
                let mut models = vec![String::new()];
                let cleaned = val.trim().trim_matches(|c| c == '[' || c == ']');
                for item in cleaned.split(',') {
                    let m = item.trim().trim_matches('"').trim_matches('\'');
                    if !m.is_empty() && !models.iter().any(|existing| existing == m) {
                        models.push(m.to_string());
                    }
                }
                return models;
            }
        }
    }
    default_models_for_agent(agent)
        .iter()
        .map(|s| (*s).to_string())
        .collect()
}

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

static ID_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn new_id(prefix: &str) -> String {
    let seq = ID_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = Utc::now().timestamp_millis();
    format!("{prefix}-{ts}-{seq:04}")
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum ParseEnumError {
    #[error("invalid {kind} value: {value}")]
    InvalidValue { kind: &'static str, value: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskKind {
    Task,
    Rsi,
}

impl TaskKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Task => "task",
            Self::Rsi => "rsi",
        }
    }
}

impl fmt::Display for TaskKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TaskKind {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "task" => Ok(Self::Task),
            "rsi" => Ok(Self::Rsi),
            other => Err(ParseEnumError::InvalidValue {
                kind: "TaskKind",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Backlog,
    InProgress,
    Review,
    Done,
}

impl TaskStatus {
    pub const ALL: [Self; 4] = [Self::Backlog, Self::InProgress, Self::Review, Self::Done];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Backlog => "backlog",
            Self::InProgress => "in_progress",
            Self::Review => "review",
            Self::Done => "done",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Backlog => "Backlog",
            Self::InProgress => "In Progress",
            Self::Review => "Review",
            Self::Done => "Done",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Backlog => Self::InProgress,
            Self::InProgress => Self::Review,
            Self::Review => Self::Done,
            Self::Done => Self::Done,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::Backlog => Self::Backlog,
            Self::InProgress => Self::Backlog,
            Self::Review => Self::InProgress,
            Self::Done => Self::Review,
        }
    }
}

impl fmt::Display for TaskStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for TaskStatus {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "backlog" => Ok(Self::Backlog),
            "in_progress" => Ok(Self::InProgress),
            "review" => Ok(Self::Review),
            "done" => Ok(Self::Done),
            other => Err(ParseEnumError::InvalidValue {
                kind: "TaskStatus",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub root_path: String,
    pub created_at: DateTime<Utc>,
}

impl Project {
    pub fn new(name: impl Into<String>, root_path: impl Into<String>) -> Self {
        Self {
            id: new_id("proj"),
            name: name.into(),
            root_path: root_path.into(),
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub kind: TaskKind,
    pub status: TaskStatus,
    pub assigned_agent: String,
    pub model: String,
    pub skill: String,
    pub attachments: Vec<String>,
    pub role: String,
    pub proposal_id: Option<String>,
    #[serde(default)]
    pub parent_task_id: Option<String>,
    #[serde(default)]
    pub subtask_order: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Task {
    pub fn new(
        title: impl Into<String>,
        description: impl Into<String>,
        assigned_agent: impl Into<String>,
        role: impl Into<String>,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: new_id("task"),
            project_id: DEFAULT_PROJECT_ID.to_string(),
            title: title.into(),
            description: description.into(),
            kind: TaskKind::Task,
            status: TaskStatus::Backlog,
            assigned_agent: assigned_agent.into(),
            model: String::new(),
            skill: String::new(),
            attachments: Vec::new(),
            role: role.into(),
            proposal_id: None,
            parent_task_id: None,
            subtask_order: 0,
            created_at: now,
            updated_at: now,
        }
    }

    pub fn new_subtask(
        parent: &Task,
        title: impl Into<String>,
        description: impl Into<String>,
        order: i64,
    ) -> Self {
        let mut sub = Self::new(
            title,
            description,
            parent.assigned_agent.clone(),
            "implementer",
        );
        sub.project_id = parent.project_id.clone();
        sub.model = parent.model.clone();
        sub.parent_task_id = Some(parent.id.clone());
        sub.subtask_order = order;
        sub
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Running,
    Passed,
    Failed,
    Timeout,
    Cancelled,
    Unavailable,
}

impl RunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::Unavailable => "unavailable",
        }
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RunStatus {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "running" => Ok(Self::Running),
            "passed" => Ok(Self::Passed),
            "failed" => Ok(Self::Failed),
            "timeout" => Ok(Self::Timeout),
            "cancelled" => Ok(Self::Cancelled),
            "unavailable" => Ok(Self::Unavailable),
            other => Err(ParseEnumError::InvalidValue {
                kind: "RunStatus",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RunRecord {
    pub id: String,
    pub task_id: String,
    pub agent: String,
    pub model: String,
    pub role: String,
    pub attempt: u32,
    pub status: RunStatus,
    pub first_pass: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    pub cost_usd: f64,
    pub harness_version: Option<String>,
    pub log_excerpt: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunEventType {
    ToolError,
    GateFail,
    Retry,
    Timeout,
    HumanReject,
    DiffReverted,
}

impl RunEventType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ToolError => "tool_error",
            Self::GateFail => "gate_fail",
            Self::Retry => "retry",
            Self::Timeout => "timeout",
            Self::HumanReject => "human_reject",
            Self::DiffReverted => "diff_reverted",
        }
    }
}

impl fmt::Display for RunEventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RunEventType {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "tool_error" => Ok(Self::ToolError),
            "gate_fail" => Ok(Self::GateFail),
            "retry" => Ok(Self::Retry),
            "timeout" => Ok(Self::Timeout),
            "human_reject" => Ok(Self::HumanReject),
            "diff_reverted" => Ok(Self::DiffReverted),
            other => Err(ParseEnumError::InvalidValue {
                kind: "RunEventType",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FailureTag {
    WrongAssumption,
    MissingContext,
    BadPrompt,
    StaleDoc,
    TestFlaky,
    AgentLoop,
    WrongAgentChoice,
}

impl FailureTag {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WrongAssumption => "wrong_assumption",
            Self::MissingContext => "missing_context",
            Self::BadPrompt => "bad_prompt",
            Self::StaleDoc => "stale_doc",
            Self::TestFlaky => "test_flaky",
            Self::AgentLoop => "agent_loop",
            Self::WrongAgentChoice => "wrong_agent_choice",
        }
    }
}

impl fmt::Display for FailureTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for FailureTag {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "wrong_assumption" => Ok(Self::WrongAssumption),
            "missing_context" => Ok(Self::MissingContext),
            "bad_prompt" => Ok(Self::BadPrompt),
            "stale_doc" => Ok(Self::StaleDoc),
            "test_flaky" => Ok(Self::TestFlaky),
            "agent_loop" => Ok(Self::AgentLoop),
            "wrong_agent_choice" => Ok(Self::WrongAgentChoice),
            other => Err(ParseEnumError::InvalidValue {
                kind: "FailureTag",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunEvent {
    pub id: i64,
    pub run_id: String,
    pub task_id: String,
    pub event_type: RunEventType,
    pub failure_tag: Option<FailureTag>,
    pub summary: String,
    pub error_sig: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalCategory {
    PromptTuning,
    SkillUpdate,
    RoutingPolicy,
    GateRule,
    WikiDraft,
}

impl ProposalCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PromptTuning => "prompt_tuning",
            Self::SkillUpdate => "skill_update",
            Self::RoutingPolicy => "routing_policy",
            Self::GateRule => "gate_rule",
            Self::WikiDraft => "wiki_draft",
        }
    }
}

impl fmt::Display for ProposalCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProposalCategory {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "prompt_tuning" => Ok(Self::PromptTuning),
            "skill_update" => Ok(Self::SkillUpdate),
            "routing_policy" => Ok(Self::RoutingPolicy),
            "gate_rule" => Ok(Self::GateRule),
            "wiki_draft" => Ok(Self::WikiDraft),
            other => Err(ParseEnumError::InvalidValue {
                kind: "ProposalCategory",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalStatus {
    Pending,
    Approved,
    Rejected,
    Promoted,
    RolledBack,
}

impl ProposalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Approved => "approved",
            Self::Rejected => "rejected",
            Self::Promoted => "promoted",
            Self::RolledBack => "rolled_back",
        }
    }
}

impl fmt::Display for ProposalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProposalStatus {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "approved" => Ok(Self::Approved),
            "rejected" => Ok(Self::Rejected),
            "promoted" => Ok(Self::Promoted),
            "rolled_back" => Ok(Self::RolledBack),
            other => Err(ParseEnumError::InvalidValue {
                kind: "ProposalStatus",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvalStatus {
    #[default]
    NotRun,
    Passed,
    Regressed,
}

impl EvalStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotRun => "not_run",
            Self::Passed => "passed",
            Self::Regressed => "regressed",
        }
    }
}

impl fmt::Display for EvalStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for EvalStatus {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "not_run" => Ok(Self::NotRun),
            "passed" => Ok(Self::Passed),
            "regressed" => Ok(Self::Regressed),
            other => Err(ParseEnumError::InvalidValue {
                kind: "EvalStatus",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RsiProposal {
    pub id: String,
    pub category: ProposalCategory,
    pub title: String,
    pub rationale: String,
    pub target_path: String,
    pub failure_tag: FailureTag,
    pub recurrence_count: usize,
    pub evidence_event_ids: Vec<i64>,
    pub proposed_content: String,
    pub unified_diff: String,
    pub status: ProposalStatus,
    pub eval_status: EvalStatus,
    pub decision_note: String,
    pub created_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HarnessVersion {
    pub id: i64,
    pub version_tag: String,
    pub commit_hash: String,
    pub proposal_id: Option<String>,
    pub summary: String,
    pub active: bool,
    pub quarantined: bool,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GoldenTask {
    pub id: String,
    pub title: String,
    pub verify_cmd: String,
    pub failure_tag: Option<FailureTag>,
    pub created_at: DateTime<Utc>,
}

impl GoldenTask {
    pub fn new(
        title: impl Into<String>,
        verify_cmd: impl Into<String>,
        failure_tag: Option<FailureTag>,
    ) -> Self {
        Self {
            id: new_id("golden"),
            title: title.into(),
            verify_cmd: verify_cmd.into(),
            failure_tag,
            created_at: Utc::now(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalRun {
    pub id: String,
    pub proposal_id: String,
    pub golden_count: usize,
    pub pass_rate_a: f64,
    pub pass_rate_b: f64,
    pub avg_retries_a: f64,
    pub avg_retries_b: f64,
    pub avg_duration_ms_a: f64,
    pub avg_duration_ms_b: f64,
    pub avg_cost_a: f64,
    pub avg_cost_b: f64,
    pub verdict: EvalStatus,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoutingScoreRow {
    pub role: String,
    pub agent: String,
    pub total_runs: u64,
    pub first_pass_rate: f64,
    pub avg_retries: f64,
    pub score: f64,
    pub recommended: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QuarantinePolicy {
    pub max_consecutive_failures: usize,
    pub min_runs_for_rate: usize,
    pub max_failure_rate: f64,
}

impl Default for QuarantinePolicy {
    fn default() -> Self {
        Self {
            max_consecutive_failures: 2,
            min_runs_for_rate: 3,
            max_failure_rate: 0.5,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentMetricsRow {
    pub agent: String,
    pub model: String,
    pub role: String,
    pub total_runs: u64,
    pub first_pass_runs: u64,
    pub first_pass_rate: f64,
    pub avg_attempts: f64,
    pub avg_duration_ms: f64,
    pub avg_cost_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureTagCount {
    pub failure_tag: FailureTag,
    pub count: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RsiMetricsSummary {
    pub by_agent: Vec<AgentMetricsRow>,
    pub top_failures: Vec<FailureTagCount>,
    pub routing_scoreboard: Vec<RoutingScoreRow>,
    pub total_runs: u64,
    pub avg_retries_per_task: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryNodeKind {
    Project,
    Task,
    FailureTag,
    ErrorSig,
    Lesson,
    Proposal,
    AgentModel,
}

impl MemoryNodeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Task => "task",
            Self::FailureTag => "failure_tag",
            Self::ErrorSig => "error_sig",
            Self::Lesson => "lesson",
            Self::Proposal => "proposal",
            Self::AgentModel => "agent_model",
        }
    }
}

impl fmt::Display for MemoryNodeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MemoryNodeKind {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "project" => Ok(Self::Project),
            "task" => Ok(Self::Task),
            "failure_tag" => Ok(Self::FailureTag),
            "error_sig" => Ok(Self::ErrorSig),
            "lesson" => Ok(Self::Lesson),
            "proposal" => Ok(Self::Proposal),
            "agent_model" => Ok(Self::AgentModel),
            other => Err(ParseEnumError::InvalidValue {
                kind: "MemoryNodeKind",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryRelation {
    FailedWith,
    CausedBy,
    FixedBy,
    RegressedOn,
    LearnedFrom,
    AppliesTo,
    ExcelsAt,
}

impl MemoryRelation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FailedWith => "failed_with",
            Self::CausedBy => "caused_by",
            Self::FixedBy => "fixed_by",
            Self::RegressedOn => "regressed_on",
            Self::LearnedFrom => "learned_from",
            Self::AppliesTo => "applies_to",
            Self::ExcelsAt => "excels_at",
        }
    }
}

impl fmt::Display for MemoryRelation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for MemoryRelation {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "failed_with" => Ok(Self::FailedWith),
            "caused_by" => Ok(Self::CausedBy),
            "fixed_by" => Ok(Self::FixedBy),
            "regressed_on" => Ok(Self::RegressedOn),
            "learned_from" => Ok(Self::LearnedFrom),
            "applies_to" => Ok(Self::AppliesTo),
            "excels_at" => Ok(Self::ExcelsAt),
            other => Err(ParseEnumError::InvalidValue {
                kind: "MemoryRelation",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryNode {
    pub id: String,
    pub project_id: String,
    pub kind: MemoryNodeKind,
    pub key: String,
    pub label: String,
    pub weight: f64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryEdge {
    pub id: i64,
    pub from_node_id: String,
    pub to_node_id: String,
    pub relation: MemoryRelation,
    pub weight: f64,
    pub evidence_ref: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MemoryHub {
    pub node: MemoryNode,
    pub degree: usize,
    pub weighted_score: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryContextPack {
    pub items: Vec<String>,
}

impl MemoryContextPack {
    pub fn format_prompt_prefix(&self) -> String {
        if self.items.is_empty() {
            return String::new();
        }
        let mut out = String::from("[RSI Graph Memory Context — Relevant Lessons & Gotchas]\n");
        for item in &self.items {
            out.push_str("- ");
            out.push_str(item);
            out.push('\n');
        }
        out.push_str("[End Memory Context]\n\n");
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    User,
    Assistant,
    System,
}

impl ChatRole {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
            Self::System => "system",
        }
    }
}

impl fmt::Display for ChatRole {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ChatRole {
    type Err = ParseEnumError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "user" => Ok(Self::User),
            "assistant" => Ok(Self::Assistant),
            "system" => Ok(Self::System),
            other => Err(ParseEnumError::InvalidValue {
                kind: "ChatRole",
                value: other.to_string(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: i64,
    pub project_id: String,
    pub role: ChatRole,
    pub content: String,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_status_transitions_and_roundtrip() {
        assert_eq!(TaskStatus::Backlog.next(), TaskStatus::InProgress);
        assert_eq!(TaskStatus::InProgress.next(), TaskStatus::Review);
        assert_eq!(TaskStatus::Review.next(), TaskStatus::Done);
        assert_eq!(TaskStatus::Done.next(), TaskStatus::Done);
        assert_eq!(TaskStatus::Backlog.prev(), TaskStatus::Backlog);
        assert_eq!(TaskStatus::Done.prev(), TaskStatus::Review);

        for status in TaskStatus::ALL {
            let parsed = TaskStatus::from_str(status.as_str()).expect("valid status");
            assert_eq!(parsed, status);
        }
    }

    #[test]
    fn failure_tag_and_event_type_roundtrip() {
        let tags = [
            FailureTag::WrongAssumption,
            FailureTag::MissingContext,
            FailureTag::BadPrompt,
            FailureTag::StaleDoc,
            FailureTag::TestFlaky,
            FailureTag::AgentLoop,
            FailureTag::WrongAgentChoice,
        ];
        for tag in tags {
            assert_eq!(FailureTag::from_str(tag.as_str()).expect("valid tag"), tag);
        }
        assert!(FailureTag::from_str("unknown_tag").is_err());
    }

    #[test]
    fn bounded_attachment_reader_truncates_large_utf8_and_skips_binary() {
        let dir = std::env::temp_dir().join(new_id("aiboard-attach"));
        fs::create_dir_all(&dir).expect("mkdir");
        let big_thai = dir.join("big.txt");
        fs::write(&big_thai, "กขคงจฉชซ".repeat(3000)).expect("write big");
        let bin_file = dir.join("blob.bin");
        fs::write(&bin_file, [0_u8, 0xFF, 0xFE, 0x00, 0x80]).expect("write bin");

        let block =
            load_attachments_prompt_block(&dir, &["big.txt".to_string(), "blob.bin".to_string()]);
        assert!(block.contains("--- FILE: big.txt ---"));
        assert!(block.contains("binary or non-UTF8 file"));
        assert!(block.chars().count() < 7000);
        let _ = fs::remove_dir_all(&dir);
    }
}
