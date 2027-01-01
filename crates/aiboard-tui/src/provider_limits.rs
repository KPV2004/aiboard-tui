use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, Utc};
use crossterm::event::{KeyCode, KeyEvent};
use ratatui::Frame;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{ActiveTab, App, InputMode};
use crate::theme::{self, ACCENT_CYAN, TEXT_MUTED, TEXT_PRIMARY};

const LOOKUP_TIMEOUT: Duration = Duration::from_secs(12);
const REFRESH_INTERVAL: Duration = Duration::from_secs(60);
const OUTPUT_LIMIT: u64 = 256 * 1024;
type Lookup = Result<Vec<QuotaGroup>, &'static str>;

#[derive(Deserialize, Serialize)]
struct Window {
    remaining: f64,
    resets_at: Option<DateTime<Utc>>,
}

impl Window {
    fn new(remaining: f64, resets_at: Option<DateTime<Utc>>) -> Option<Self> {
        (0.0..=100.0).contains(&remaining).then_some(Self {
            remaining,
            resets_at,
        })
    }
}

#[derive(Default, Deserialize, Serialize)]
struct QuotaGroup {
    #[serde(skip)]
    observed_at: Option<DateTime<Utc>>,
    name: String,
    five_hours: Option<Window>,
    week: Option<Window>,
}

#[derive(Deserialize, Serialize)]
struct ClaudeSnapshot {
    observed_at: DateTime<Utc>,
    quota: QuotaGroup,
}

pub(super) struct ProviderLimits {
    provider: String,
    previous_mode: InputMode,
    pending: Option<Receiver<Lookup>>,
    result: Option<Lookup>,
    fetched_at: Option<Instant>,
    scroll: u16,
}

impl ProviderLimits {
    pub(super) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn has_result(&self) -> bool {
        self.result.is_some()
    }

    fn model_windows(
        &self,
        model: &str,
        now: DateTime<Utc>,
    ) -> Option<(Option<&Window>, Option<&Window>)> {
        if self
            .fetched_at
            .is_none_or(|at| at.elapsed() >= REFRESH_INTERVAL)
        {
            return None;
        }
        let groups = self.result.as_ref()?.as_ref().ok()?;
        if self.provider == "claude" {
            let age = now.signed_duration_since(groups.first()?.observed_at?);
            if age.num_milliseconds() < 0 || age.num_seconds() >= 60 {
                return None;
            }
        }
        if self.provider == "agy" {
            let model = model.to_ascii_lowercase();
            let name = if model.starts_with("gemini") {
                "Gemini Models"
            } else if model.starts_with("claude") || model.starts_with("gpt") {
                "Claude and GPT models"
            } else {
                return None;
            };
            if !groups.iter().any(|g| g.name.eq_ignore_ascii_case(name)) {
                return None;
            }
        }
        let (five, week, ambiguous) = inline_windows(&self.provider, model, groups, now);
        if ambiguous {
            return None;
        }
        Some((five, week))
    }

    fn refresh(&mut self) {
        if self.pending.is_some() {
            return;
        }
        let fetch = match self.provider.as_str() {
            "codex" => fetch_codex,
            "agy" => fetch_agy,
            "claude" => fetch_claude,
            _ => {
                self.result = Some(Err("This provider does not expose account limits here."));
                return;
            }
        };
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        thread::spawn(move || {
            let _ = tx.send(fetch());
        });
    }

    fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        let result = match rx.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("Quota lookup stopped unexpectedly."),
        };
        self.result = Some(result);
        self.fetched_at = Some(Instant::now());
        self.pending = None;
    }
}

impl App {
    pub(super) fn routing_candidate(
        &mut self,
        project_id: &str,
        current_provider: &str,
        current_model: &str,
    ) -> Option<(String, String)> {
        let config =
            crate::routing::RoutingConfig::decode(&self.db.get_project_routing(project_id).ok()?)
                .ok()?;
        if !config.enabled || config.destinations.is_empty() {
            return None;
        }
        self.ensure_provider_limits(current_provider);
        let now = Utc::now();
        let depleted = self
            .provider_limits
            .get(current_provider)
            .and_then(|limits| limits.model_windows(current_model, now))
            .is_some_and(|(five, week)| {
                [five, week]
                    .into_iter()
                    .flatten()
                    .any(|window| window.remaining < 10.0)
            });
        if !depleted {
            return None;
        }
        for destination in config.destinations {
            if !crate::routing::supported_provider(&destination.provider)
                || destination.model.trim().is_empty()
                || destination.model.starts_with('-')
                || (destination.provider == current_provider && destination.model == current_model)
            {
                continue;
            }
            self.ensure_provider_limits(&destination.provider);
            let available = self
                .provider_limits
                .get(&destination.provider)
                .and_then(|limits| limits.model_windows(&destination.model, now))
                .is_some_and(|(five, week)| {
                    let windows: Vec<_> = [five, week].into_iter().flatten().collect();
                    !windows.is_empty() && windows.iter().all(|window| window.remaining >= 10.0)
                });
            if available {
                return Some((destination.provider, destination.model));
            }
        }
        None
    }

    pub(super) fn open_provider_limits(&mut self, previous_mode: InputMode) {
        let provider = if self.active_tab == ActiveTab::Chat {
            &self.chat_agent
        } else if self.input_mode == InputMode::GoalDecision {
            self.inspector_goal()
                .map_or(&self.chat_agent, |goal| &goal.agent)
        } else {
            self.task_limits_target()
                .map(|(agent, _)| agent)
                .or_else(|| self.active_goal().map(|goal| goal.agent.as_str()))
                .unwrap_or(&self.chat_agent)
        }
        .to_owned();
        self.open_limits_for(provider, previous_mode);
    }
    pub(super) fn open_limits_for(&mut self, provider: String, previous_mode: InputMode) {
        self.ensure_provider_limits(&provider);
        self.limits_provider.clone_from(&provider);
        if let Some(limits) = self.provider_limits.get_mut(&provider) {
            limits.previous_mode = previous_mode;
            limits.scroll = 0;
        }
        self.input_mode = InputMode::ProviderLimits;
    }

    pub(super) fn handle_provider_limits_key(&mut self, key: KeyEvent) {
        let Some(limits) = self.provider_limits.get_mut(&self.limits_provider) else {
            return;
        };
        match key.code {
            KeyCode::Esc => self.input_mode = limits.previous_mode,
            KeyCode::Char('r') => limits.refresh(),
            KeyCode::Up | KeyCode::Char('k') => limits.scroll = limits.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(Ok(groups)) = &limits.result {
                    let max_scroll = groups.len().saturating_mul(3).saturating_sub(1);
                    limits.scroll = limits.scroll.saturating_add(1).min(max_scroll as u16);
                }
            }
            _ => {}
        }
    }

    pub(super) fn poll_provider_limits(&mut self) {
        let mut low = Vec::new();
        for limits in self.provider_limits.values_mut() {
            let pending = limits.pending.is_some();
            limits.poll();
            if !pending || limits.pending.is_some() {
                continue;
            }
            if let Some(Ok(groups)) = &limits.result {
                for group in groups {
                    let key = format!("{} {}", limits.provider, group.name);
                    if [group.five_hours.as_ref(), group.week.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|w| w.remaining < 10.0)
                    {
                        if self.notifications.low.insert(key.clone()) {
                            low.push((key, limits.provider.clone()));
                        }
                    } else {
                        self.notifications.low.remove(&key);
                    }
                }
            }
        }
        for (key, provider) in low {
            self.notify(
                super::new_id("quota"),
                format!("Low quota · {key} · below 10%"),
                super::AttentionTarget::Limits(provider),
            );
        }
    }

    fn ensure_provider_limits(&mut self, provider: &str) {
        if let Some(limits) = self.provider_limits.get_mut(provider) {
            if limits
                .fetched_at
                .is_some_and(|at| at.elapsed() >= REFRESH_INTERVAL)
            {
                limits.refresh();
            }
            return;
        }
        let mut limits = ProviderLimits {
            provider: provider.to_owned(),
            previous_mode: InputMode::Normal,
            pending: None,
            result: None,
            fetched_at: None,
            scroll: 0,
        };
        limits.refresh();
        self.provider_limits.insert(provider.to_owned(), limits);
    }

    pub(in crate::app) fn refresh_visible_provider_limits(&mut self) {
        if self.input_mode == InputMode::ProviderLimits {
            let provider = self.limits_provider.clone();
            self.ensure_provider_limits(&provider);
            return;
        }
        let targets = match self.active_tab {
            ActiveTab::Chat => [None, None, None, Some(self.chat_agent.as_str())],
            ActiveTab::Board => [
                self.task_limits_target().map(|(agent, _)| agent),
                self.active_goal().map(|goal| goal.agent.as_str()),
                self.form_limits_target().map(|(agent, _)| agent),
                if self.input_mode == InputMode::GoalDecision {
                    self.inspector_goal().map(|goal| goal.agent.as_str())
                } else {
                    None
                },
            ],
            _ => return,
        };
        let visible = targets.map(|target| {
            aiboard_core::SUPPORTED_AGENTS
                .iter()
                .copied()
                .find(|provider| target == Some(*provider))
        });
        if self.tick_count % 50 == 1
            && let Ok(raw) = self.db.get_project_routing(&self.active_project_id)
            && let Ok(config) = crate::routing::RoutingConfig::decode(&raw)
            && config.enabled
        {
            for dest in config.destinations {
                if crate::routing::supported_provider(&dest.provider) {
                    self.ensure_provider_limits(&dest.provider);
                }
            }
        }
        for provider in visible.into_iter().flatten() {
            self.ensure_provider_limits(provider);
        }
    }

    pub fn form_limits_target(&self) -> Option<(&str, &str)> {
        match self.input_mode {
            InputMode::NewTaskTitle
            | InputMode::NewGoalTitle
            | InputMode::NewGoalObjective
            | InputMode::NewGoalScope
            | InputMode::NewGoalOutOfScope
            | InputMode::NewGoalVerifyCmd => Some((&self.chat_agent, &self.chat_model)),
            InputMode::EditTaskTitle | InputMode::EditTaskDescription => self
                .editing_task
                .as_ref()
                .map(|task| (task.assigned_agent.as_str(), task.model.as_str())),
            InputMode::EditGoalTitle
            | InputMode::EditGoalObjective
            | InputMode::EditGoalScope
            | InputMode::EditGoalOutOfScope
            | InputMode::EditGoalVerifyCmd => self
                .inspector_goal()
                .map(|goal| (goal.agent.as_str(), goal.model.as_str())),
            _ => None,
        }
    }

    pub fn task_limits_target(&self) -> Option<(&str, &str)> {
        if matches!(
            self.input_mode,
            InputMode::ViewOutput | InputMode::RunHistory
        ) && let Some(run) = &self.output_view_run
        {
            return Some((&run.agent, &run.model));
        }
        let task = if matches!(
            self.input_mode,
            InputMode::ViewOutput | InputMode::RunHistory | InputMode::ViewLiveOutput
        ) {
            let task_id = self.output_task_id()?;
            self.tasks.iter().find(|task| task.id == task_id)
        } else {
            self.selected_task()
        }?;
        Some((&task.assigned_agent, &task.model))
    }

    pub fn inline_provider_limits(&self, provider: &str, model: &str) -> String {
        let limits = self.provider_limits.get(provider);
        let groups = limits
            .and_then(|limits| limits.result.as_ref())
            .and_then(|result| result.as_ref().ok());
        if let Some(groups) = groups {
            let (five_hours, week, minimum) = inline_windows(provider, model, groups, Utc::now());
            let remaining = |window: Option<&Window>| {
                window.map_or_else(
                    || "—".to_owned(),
                    |window| format!("{:.0}%", window.remaining.floor()),
                )
            };
            let qualifier = if minimum { " min" } else { "" };
            return format!(
                " {provider}{qualifier} · 5h {} · 1w {} left ",
                remaining(five_hours),
                remaining(week)
            );
        }

        let pending = limits.is_some_and(|limits| limits.pending.is_some());
        let marker = if pending { "…" } else { "—" };
        format!(" {provider} · 5h {marker} · 1w {marker} ")
    }

    pub fn draw_provider_limits(&self, frame: &mut Frame<'_>) {
        let Some(limits) = self.provider_limits.get(&self.limits_provider) else {
            return;
        };
        let mut lines = Vec::new();
        match &limits.result {
            None => lines.push(Line::from("Loading account limits…")),
            Some(Err(message)) => lines.push(Line::from(*message)),
            Some(Ok(groups)) => {
                for group in groups {
                    if !group.name.is_empty() {
                        lines.push(Line::styled(&group.name, Style::default().fg(ACCENT_CYAN)));
                    }
                    lines.push(quota_line("5 hours", group.five_hours.as_ref()));
                    lines.push(quota_line("1 week ", group.week.as_ref()));
                }
            }
        }
        let bounds = frame.area();
        let width = bounds.width.min(66);
        let height = bounds.height.min((lines.len() as u16 + 4).clamp(7, 12));
        let area = ratatui::layout::Rect::new(
            bounds.x + (bounds.width - width) / 2,
            bounds.y + (bounds.height - height) / 2,
            width,
            height,
        );
        let controls = match limits.provider.as_str() {
            "agy" | "codex" | "claude" => " r refresh · ↑↓ scroll · Esc close ",
            _ => " Esc close ",
        };
        let block = theme::modal_block(
            format!(" Provider Limits · {} ", limits.provider),
            ACCENT_CYAN,
        )
        .title_bottom(controls);
        let scroll = limits
            .scroll
            .min((lines.len() as u16).saturating_sub(block.inner(area).height));
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines)
                .style(Style::default().fg(TEXT_PRIMARY))
                .wrap(Wrap { trim: false })
                .scroll((scroll, 0))
                .block(block),
            area,
        );
    }
}

fn inline_windows<'a>(
    provider: &str,
    model: &str,
    groups: &'a [QuotaGroup],
    now: DateTime<Utc>,
) -> (Option<&'a Window>, Option<&'a Window>, bool) {
    let active = |window: &&Window| window.resets_at.is_none_or(|reset| reset > now);
    let group_windows = |group: &'a QuotaGroup| {
        (
            group.five_hours.as_ref().filter(active),
            group.week.as_ref().filter(active),
            false,
        )
    };
    if provider != "agy" || groups.len() <= 1 {
        return groups.first().map_or((None, None, false), group_windows);
    }
    let model = model.to_ascii_lowercase();
    let group_name = if model.starts_with("gemini") {
        Some("Gemini Models")
    } else if model.starts_with("claude") || model.starts_with("gpt") {
        Some("Claude and GPT models")
    } else {
        None
    };
    if let Some(group) = groups
        .iter()
        .find(|group| group_name.is_some_and(|name| group.name.eq_ignore_ascii_case(name)))
    {
        return group_windows(group);
    }

    let minimum = |select: fn(&QuotaGroup) -> Option<&Window>| {
        groups
            .iter()
            .filter_map(select)
            .filter(active)
            .min_by(|a, b| a.remaining.total_cmp(&b.remaining))
    };
    (
        minimum(|group| group.five_hours.as_ref()),
        minimum(|group| group.week.as_ref()),
        true,
    )
}

fn quota_line(label: &'static str, window: Option<&Window>) -> Line<'static> {
    let mut spans = vec![Span::raw(format!("{label}  "))];
    if let Some(window) = window {
        spans.push(Span::raw(format!("{:.1}% left", window.remaining)));
        if let Some(reset) = window.resets_at {
            spans.push(Span::styled(
                format!(
                    " · resets {}",
                    reset.with_timezone(&Local).format("%a %d %b %H:%M")
                ),
                Style::default().fg(TEXT_MUTED),
            ));
        }
    } else {
        spans.push(Span::styled("Unavailable", Style::default().fg(TEXT_MUTED)));
    }
    Line::from(spans)
}

fn fetch_codex() -> Lookup {
    let value = query_cli("codex", &["app-server"], true)?;
    parse_codex(&value)
}

fn fetch_agy() -> Lookup {
    let value = query_cli("agy", &["usage", "--json"], false)?;
    parse_agy(&value)
}

fn claude_snapshot_path() -> Option<PathBuf> {
    std::env::home_dir().map(|home| home.join(".aiboard/claude-limits.json"))
}

pub(crate) fn capture_claude_limits() -> anyhow::Result<()> {
    let data: Value = serde_json::from_reader(std::io::stdin().take(OUTPUT_LIMIT))?;
    let quota = parse_claude(&data);
    if quota.five_hours.is_none() && quota.week.is_none() {
        return Ok(());
    }
    let path =
        claude_snapshot_path().ok_or_else(|| anyhow::anyhow!("Home directory unavailable"))?;
    let directory = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Quota cache path has no parent"))?;
    std::fs::create_dir_all(directory)?;
    let file = tempfile::NamedTempFile::new_in(directory)?;
    let snapshot = ClaudeSnapshot {
        observed_at: Utc::now(),
        quota,
    };
    serde_json::to_writer(file.as_file(), &snapshot)?;
    file.persist(path)?;
    let windows = [
        ("5h", snapshot.quota.five_hours),
        ("1w", snapshot.quota.week),
    ];
    let status: Vec<_> = windows
        .into_iter()
        .filter_map(|(label, window)| {
            window.map(|item| format!("{label} {:.1}% left", item.remaining))
        })
        .collect();
    println!("{}", status.join(" · "));
    Ok(())
}

fn parse_claude(value: &Value) -> QuotaGroup {
    let limits = &value["rate_limits"];
    let read_window = |key: &str| {
        let window = &limits[key];
        let used = window["used_percentage"].as_f64()?;
        let resets_at = window["resets_at"]
            .as_i64()
            .and_then(|time| DateTime::from_timestamp(time, 0));
        Window::new(100.0 - used, resets_at)
    };
    QuotaGroup {
        observed_at: None,
        name: String::new(),
        five_hours: read_window("five_hour"),
        week: read_window("seven_day"),
    }
}

fn fetch_claude() -> Lookup {
    let file = claude_snapshot_path()
        .and_then(|path| std::fs::File::open(path).ok())
        .ok_or(
            "Run /usage in Claude Code, or enable its PilotBoard status-line hook (see README).",
        )?;
    let ClaudeSnapshot {
        observed_at,
        mut quota,
    } = serde_json::from_reader(file.take(OUTPUT_LIMIT))
        .map_err(|_| "Cannot read the last Claude Code quota snapshot.")?;
    quota.observed_at = Some(observed_at);
    quota.name = format!(
        "Last reported {}",
        observed_at.with_timezone(&Local).format("%a %d %b %H:%M")
    );
    Ok(vec![quota])
}

fn query_cli(program: &str, args: &[&str], rpc: bool) -> Result<Value, &'static str> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(if rpc { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // Run against user-level CLI configuration, without loading any project workspace.
    if let Some(home) = std::env::home_dir() {
        command.current_dir(home);
    }
    let mut child = command.spawn().map_err(|_| "Cannot start provider CLI.")?;
    let result = (|| {
        let stdout = child.stdout.take().ok_or("Cannot read provider output.")?;
        let mut input = child.stdin.take();
        let (tx, rx) = mpsc::sync_channel(1);
        thread::spawn(move || {
            let mut output = BufReader::new(stdout.take(OUTPUT_LIMIT));
            if rpc {
                let mut line = String::new();
                while output.read_line(&mut line).is_ok_and(|count| count != 0) {
                    if let Ok(value) = serde_json::from_str::<Value>(&line)
                        && matches!(value["id"].as_u64(), Some(1 | 2))
                        && tx.send(Ok(value)).is_err()
                    {
                        return;
                    }
                    line.clear();
                }
            } else {
                let value = serde_json::from_reader(&mut output)
                    .map_err(|_| "CLI did not return quota data. Check sign-in and CLI version.");
                let _ = tx.send(value);
            }
        });

        let deadline = Instant::now() + LOOKUP_TIMEOUT;
        let receive = || {
            rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|err| match err {
                    mpsc::RecvTimeoutError::Timeout => {
                        "Quota lookup timed out. Press r to try again."
                    }
                    mpsc::RecvTimeoutError::Disconnected => "Provider returned no quota data.",
                })?
        };
        if rpc {
            let input = input.as_mut().ok_or("Cannot send Codex request.")?;
            let send = |input: &mut std::process::ChildStdin, request: &str| {
                writeln!(input, "{request}").map_err(|_| "Codex app-server closed the connection.")
            };
            send(
                input,
                r#"{"id":1,"method":"initialize","params":{"clientInfo":{"name":"pilotboard","version":"0.1"}}}"#,
            )?;
            if receive()?.get("result").is_none() {
                return Err("Codex app-server initialization failed.");
            }
            send(input, r#"{"method":"initialized"}"#)?;
            send(input, r#"{"id":2,"method":"account/rateLimits/read"}"#)?;
        }
        receive()
    })();
    match child.try_wait() {
        Ok(Some(_)) => {}
        _ => {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    result
}

fn parse_codex(value: &Value) -> Lookup {
    let snapshot = value
        .pointer("/result/rateLimits")
        .filter(|value| value.is_object())
        .ok_or("Codex did not report account limits. Check ChatGPT sign-in with codex login.")?;
    let mut group = QuotaGroup::default();
    for key in ["primary", "secondary"] {
        let window = &snapshot[key];
        let Some(used) = window["usedPercent"].as_f64() else {
            continue;
        };
        let resets_at = window["resetsAt"]
            .as_i64()
            .and_then(|time| DateTime::from_timestamp(time, 0));
        match window["windowDurationMins"].as_u64() {
            Some(300) => group.five_hours = Window::new(100.0 - used, resets_at),
            Some(10080) => group.week = Window::new(100.0 - used, resets_at),
            _ => {}
        }
    }
    Ok(vec![group])
}

fn parse_agy(value: &Value) -> Lookup {
    let groups = value
        .pointer("/command/data/groups")
        .and_then(Value::as_array)
        .ok_or("Antigravity did not report account limits. Check sign-in with agy login.")?;
    let groups: Vec<_> = groups
        .iter()
        .take(12)
        .map(|source| {
            let mut group = QuotaGroup {
                name: source["name"]
                    .as_str()
                    .unwrap_or("Model group")
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(60)
                    .collect(),
                ..QuotaGroup::default()
            };
            if let Some(buckets) = source["buckets"].as_array() {
                for bucket in buckets {
                    let Some(fraction) = bucket["remaining_fraction"].as_f64() else {
                        continue;
                    };
                    let resets_at = bucket["reset_time"]
                        .as_str()
                        .and_then(|time| DateTime::parse_from_rfc3339(time).ok())
                        .map(|time| time.to_utc());
                    match bucket["window"].as_str() {
                        Some("5h") => group.five_hours = Window::new(fraction * 100.0, resets_at),
                        Some("weekly") => group.week = Window::new(fraction * 100.0, resets_at),
                        _ => {}
                    }
                }
            }
            group
        })
        .collect();
    if groups.is_empty() {
        return Err("Antigravity returned no quota groups.");
    }
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn routing_requires_fresh_low_source_and_fresh_ordered_destination() {
        let tmp = tempfile::TempDir::new().expect("project");
        let db = aiboard_db::Database::open_in_memory().expect("db");
        db.ensure_default_project("default", &tmp.path().to_string_lossy())
            .expect("project row");
        let config = crate::routing::RoutingConfig {
            enabled: true,
            destinations: vec![
                crate::routing::ProviderModel {
                    provider: "codex".into(),
                    model: "gpt-5".into(),
                },
                crate::routing::ProviderModel {
                    provider: "agy".into(),
                    model: "Gemini Pro".into(),
                },
            ],
        };
        db.set_project_routing(
            aiboard_core::DEFAULT_PROJECT_ID,
            &config.encode().expect("encode"),
        )
        .expect("save routing");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        for (provider, remaining) in [("claude", 4.0), ("codex", 45.0), ("agy", 80.0)] {
            app.provider_limits.insert(
                provider.into(),
                ProviderLimits {
                    provider: provider.into(),
                    previous_mode: InputMode::Normal,
                    pending: None,
                    result: Some(Ok(vec![QuotaGroup {
                        observed_at: Some(Utc::now()),
                        name: String::new(),
                        five_hours: Window::new(remaining, None),
                        week: None,
                    }])),
                    fetched_at: Some(Instant::now()),
                    scroll: 0,
                },
            );
        }
        assert_eq!(
            app.routing_candidate(aiboard_core::DEFAULT_PROJECT_ID, "claude", "sonnet"),
            Some(("codex".into(), "gpt-5".into()))
        );
        if let Some(limits) = app.provider_limits.get_mut("claude") {
            if let Some(Ok(groups)) = &mut limits.result {
                groups[0].observed_at = Some(Utc::now() - chrono::Duration::hours(1));
            }
            assert!(limits.model_windows("sonnet", Utc::now()).is_none());
            limits.fetched_at = Some(Instant::now() - REFRESH_INTERVAL);
        }
        assert_eq!(
            app.routing_candidate(aiboard_core::DEFAULT_PROJECT_ID, "claude", "sonnet"),
            None
        );
    }

    #[test]
    fn quota_bars_follow_chat_task_and_goal_providers() {
        use aiboard_core::{Goal, Task};
        use crossterm::event::KeyModifiers;
        use ratatui::{Terminal, backend::TestBackend};

        let tmp = tempfile::TempDir::new().expect("project");
        let db = aiboard_db::Database::open_in_memory().expect("db");
        db.insert_task(&Task::new("Task", "", "codex", "implementer"))
            .expect("task");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let goal = Goal::new(&app.active_project_id, "Goal", "Goal", "true", "claude", "");
        app.db.insert_goal(&goal).expect("goal");
        app.reload().expect("reload");
        app.chat_agent = "agy".into();
        app.chat_model = "Gemini Neon (High)".into();
        for (agent, group, remaining) in [
            ("agy", "Gemini Models", 21.0),
            ("codex", "", 41.0),
            ("claude", "", 61.0),
        ] {
            app.provider_limits.insert(
                agent.to_owned(),
                ProviderLimits {
                    provider: agent.to_owned(),
                    previous_mode: InputMode::Normal,
                    pending: None,
                    result: Some(Ok(vec![QuotaGroup {
                        observed_at: None,
                        name: group.to_owned(),
                        five_hours: Window::new(remaining, None),
                        week: Window::new(remaining + 10.0, None),
                    }])),
                    fetched_at: Some(Instant::now()),
                    scroll: 0,
                },
            );
        }
        let view = |app: &App| {
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
            terminal
                .draw(|frame| crate::ui::draw(frame, app))
                .expect("view");
            terminal
                .backend()
                .buffer()
                .content()
                .iter()
                .map(|cell| cell.symbol())
                .collect::<String>()
        };
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let board = view(&app);
        assert!(board.contains("codex · 5h 41% · 1w 51% left"));
        assert!(board.contains("claude · 5h 61% · 1w 71% left"));
        app.handle_key(key(KeyCode::Char('e')));
        assert_eq!(view(&app).matches("codex · 5h 41%").count(), 2);
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(key(KeyCode::Char('V')));
        assert!(view(&app).matches("claude · 5h 61%").count() >= 1);
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert!(view(&app).contains("Provider Limits · claude"));
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::GoalDecision);
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(key(KeyCode::Char('c')));
        assert!(view(&app).contains("agy · 5h 21% · 1w 31% left"));
    }

    #[test]
    fn codex_matches_reported_duration_and_does_not_infer_missing_windows() {
        let data = json!({"result":{"rateLimits":{
            "primary":{"usedPercent":20,"windowDurationMins":10080,"resetsAt":1_750_000_000},
            "secondary":{"usedPercent":55,"windowDurationMins":15}
        }}});
        let groups = parse_codex(&data).expect("Codex quota");
        let group = &groups[0];
        assert!(group.five_hours.is_none());
        let week = group.week.as_ref().expect("weekly quota");
        assert_eq!(week.remaining, 80.0);
        assert_eq!(
            week.resets_at.map(|value| value.timestamp()),
            Some(1_750_000_000)
        );
    }

    #[test]
    fn agy_preserves_model_groups_and_partial_quota() {
        let data = json!({"command":{"data":{"groups":[
            {"name":"Gemini Models","buckets":[
                {"window":"weekly","remaining_fraction":0.8},
                {"window":"5h","remaining_fraction":0.25,"reset_time":"2026-01-03T04:00:00Z"}
            ]},
            {"name":"Claude and GPT models","buckets":[
                {"window":"weekly","remaining_fraction":0.5},
                {"window":"5h","remaining_fraction":null}
            ]}
        ]}}});
        let groups = parse_agy(&data).expect("quota groups");
        assert_eq!(groups[0].name, "Gemini Models");
        let five_hours = groups[0].five_hours.as_ref().expect("5-hour quota");
        assert_eq!(five_hours.remaining, 25.0);
        assert!(five_hours.resets_at.is_some());
        assert_eq!(
            groups[1].week.as_ref().expect("weekly quota").remaining,
            50.0
        );
        assert!(groups[1].five_hours.is_none());

        let now = DateTime::from_timestamp(1_750_000_000, 0).expect("fixture time");
        let (five, week, minimum) = inline_windows("agy", "Gemini Neon (High)", &groups, now);
        assert_eq!(five.map(|window| window.remaining), Some(25.0));
        assert_eq!(week.map(|window| window.remaining), Some(80.0));
        assert!(!minimum);
        let (_, week, minimum) = inline_windows("agy", "", &groups, now);
        assert_eq!(week.map(|window| window.remaining), Some(50.0));
        assert!(minimum);

        let mut groups = groups;
        groups[0].five_hours = Window::new(10.0, Some(now));
        groups[1].five_hours = Window::new(70.0, None);
        let (five, _, minimum) = inline_windows("agy", "", &groups, now);
        assert_eq!(five.map(|window| window.remaining), Some(70.0));
        assert!(minimum);
    }

    #[test]
    fn claude_only_extracts_documented_account_quota_fields() {
        let data = json!({
            "session_id": "private session",
            "rate_limits": {
                "five_hour": {"used_percentage":23.5,"resets_at":1_750_000_000},
                "seven_day": {"used_percentage":41.2},
                "spend_limit": {"used_percentage":62.8}
            }
        });
        let group = parse_claude(&data);
        assert_eq!(
            group.five_hours.as_ref().expect("5-hour quota").remaining,
            76.5
        );
        assert_eq!(group.week.as_ref().expect("weekly quota").remaining, 58.8);
        let stored = serde_json::to_value(group).expect("serialize quota");
        assert_eq!(stored["five_hours"]["resets_at"], "2025-06-15T15:06:40Z");
        assert!(stored.get("session_id").is_none());
        assert!(stored.get("spend_limit").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn codex_transport_waits_for_initialize_and_ignores_notifications() {
        let script = r#"
            read -r init
            case "$init" in *'"method":"initialize"'*) ;; *) exit 1;; esac
            printf '%s\n' '{"id":1,"result":{}}' '{"method":"notification"}'
            read -r ready
            case "$ready" in *'"method":"initialized"'*) ;; *) exit 1;; esac
            read -r query
            case "$query" in *'"method":"account/rateLimits/read"'*) ;; *) exit 1;; esac
            printf '%s\n' '{"id":2,"result":{"rateLimits":{"primary":{"usedPercent":40,"windowDurationMins":300}}}}'
        "#;
        let value = query_cli("/bin/sh", &["-c", script], true).expect("RPC response");
        let groups = parse_codex(&value).expect("Codex quota");
        assert_eq!(
            groups[0]
                .five_hours
                .as_ref()
                .expect("5-hour quota")
                .remaining,
            60.0
        );
    }
}
