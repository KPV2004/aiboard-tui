use aiboard_core::{Goal, GoalStatus, GoalVerification};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};

use crate::theme::{
    self, ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_MAGENTA, ACCENT_RED, BORDER_DANGER,
    BORDER_LIVE, BORDER_MUTED, SURFACE_MODAL, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedGoalDecision {
    pub goal_id: String,
    pub title: String,
    pub status: GoalStatus,
    pub state_version: i64,
    pub verified_tree_hash: Option<String>,
    pub detail: String,
}

impl PinnedGoalDecision {
    pub fn from_goal(goal: &Goal) -> Self {
        let detail = goal
            .pending_question
            .clone()
            .or_else(|| goal.stop_reason.clone())
            .unwrap_or_else(|| goal.objective.clone());
        Self {
            goal_id: goal.id.clone(),
            title: goal.title.clone(),
            status: goal.status,
            state_version: goal.state_version,
            verified_tree_hash: goal.verified_tree_hash.clone(),
            detail,
        }
    }
}

pub struct GoalInspectorView<'a> {
    pub goal: &'a Goal,
    pub pinned: &'a PinnedGoalDecision,
    pub verifications: &'a [GoalVerification],
    pub live_phase: Option<&'a str>,
    pub live_output: &'a str,
    pub worktree_diff: &'a str,
    pub spinner: &'a str,
    pub pulse: &'a str,
    pub elapsed: &'a str,
    pub is_running: bool,
    pub scroll: u16,
}

fn progress_bar(current: u32, max: u32, width: usize) -> String {
    let max_u = max.max(1) as usize;
    let cur_u = (current as usize).min(max_u);
    let filled = (cur_u * width) / max_u;
    let empty = width.saturating_sub(filled);
    format!("[{}{}]", "█".repeat(filled), "░".repeat(empty))
}

pub fn draw_goal_banner(
    frame: &mut Frame<'_>,
    goal: &Goal,
    live_phase: Option<&str>,
    spinner: &str,
    pulse: &str,
    elapsed: &str,
    area: Rect,
) {
    let (badge_text, badge_bg, hint) = match goal.status {
        GoalStatus::Active => (
            format!(" {spinner} GOAL RSI "),
            BORDER_LIVE,
            "[V] Watch Live · [p] Pause",
        ),
        GoalStatus::AwaitingFinalSignOff => (
            " ✓ GOAL READY ".to_string(),
            ACCENT_GREEN,
            "[V] Review & Approve",
        ),
        GoalStatus::AwaitingClarification => (
            " ? GOAL ASKS ".to_string(),
            ACCENT_AMBER,
            "[V] View Question",
        ),
        GoalStatus::PausedStuck | GoalStatus::PausedBudget | GoalStatus::PausedUser => (
            format!(" ⏸ {} ", goal.status.as_str().to_uppercase()),
            ACCENT_AMBER,
            "[V] Inspect / Resume",
        ),
        GoalStatus::Failed => (" ✖ GOAL FAILED ".to_string(), BORDER_DANGER, "[V] Inspect"),
        _ => (
            format!(" ◆ {} ", goal.status.as_str().to_uppercase()),
            ACCENT_MAGENTA,
            "[V] Open Inspector",
        ),
    };

    let bar = progress_bar(goal.current_iteration, goal.budget.max_iterations, 8);
    let phase_text = live_phase.unwrap_or(goal.stop_reason.as_deref().unwrap_or("ready"));
    let mut spans = vec![
        Span::styled(
            badge_text,
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(badge_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        Span::styled(
            goal.title.as_str(),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "  {bar} {}/{} ",
                goal.current_iteration, goal.budget.max_iterations
            ),
            Style::default().fg(ACCENT_CYAN),
        ),
    ];
    if goal.status == GoalStatus::Active {
        spans.push(Span::styled(
            format!("{pulse} {elapsed} "),
            Style::default().fg(BORDER_LIVE),
        ));
    }
    spans.push(Span::styled(
        format!("· {phase_text} · "),
        Style::default().fg(TEXT_SECONDARY),
    ));
    spans.push(Span::styled(
        hint,
        Style::default()
            .fg(ACCENT_CYAN)
            .add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

pub fn draw_goal_inspector_modal(frame: &mut Frame<'_>, view: &GoalInspectorView<'_>, area: Rect) {
    frame.render_widget(Clear, area);

    let accent = if view.is_running {
        BORDER_LIVE
    } else {
        match view.goal.status {
            GoalStatus::AwaitingFinalSignOff | GoalStatus::VerifiedComplete => ACCENT_GREEN,
            GoalStatus::AwaitingClarification
            | GoalStatus::PausedUser
            | GoalStatus::PausedBudget
            | GoalStatus::PausedStuck => ACCENT_AMBER,
            GoalStatus::Failed => ACCENT_RED,
            _ => ACCENT_MAGENTA,
        }
    };

    let outer = theme::modal_block(
        format!(
            " Goal-Driven RSI Live Inspector — {} (Pinned v{}) ",
            view.goal.title, view.pinned.state_version
        ),
        accent,
    );
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(4),
            Constraint::Min(8),
            Constraint::Length(2),
        ])
        .split(inner);

    // 1. Top Status & Progress Summary
    let bar = progress_bar(
        view.goal.current_iteration,
        view.goal.budget.max_iterations,
        12,
    );
    let short_hash = view
        .pinned
        .verified_tree_hash
        .as_deref()
        .map(|h| &h[..h.len().min(12)])
        .unwrap_or("none");
    let phase_label = view
        .live_phase
        .or(view.goal.stop_reason.as_deref())
        .unwrap_or("idle");
    let status_pill = if view.is_running {
        format!(" {} RUNNING {} ", view.spinner, view.elapsed)
    } else {
        format!(" {} ", view.goal.status.as_str().to_uppercase())
    };
    let header_lines = vec![
        Line::from(vec![
            Span::styled(
                status_pill,
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(accent)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("  "),
            Span::styled(
                format!(
                    "{bar} Iter {}/{}",
                    view.goal.current_iteration, view.goal.budget.max_iterations
                ),
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "  ·  Epoch {}  ·  Tree: {short_hash}",
                    view.goal.resume_epoch
                ),
                Style::default().fg(TEXT_MUTED),
            ),
        ]),
        Line::from(vec![
            Span::styled(
                if view.is_running {
                    format!("{} ", view.pulse)
                } else {
                    "▸ ".to_string()
                },
                Style::default().fg(accent),
            ),
            Span::styled("Now: ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                phase_label,
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  ·  Verify: `{}`", view.goal.verify_cmd),
                Style::default().fg(TEXT_SECONDARY),
            ),
        ]),
    ];
    let header_box = Paragraph::new(header_lines).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER_MUTED))
            .padding(Padding::horizontal(1)),
    );
    frame.render_widget(header_box, rows[0]);

    // 2. Middle Split: Left = Timeline + Changed Files, Right = Live Worker Stream
    let mid = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(rows[1]);

    let left_split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
        .split(mid[0]);

    let mut timeline_lines = Vec::new();
    if view.verifications.is_empty() {
        timeline_lines.push(Line::from(Span::styled(
            if view.is_running {
                "Waiting for Phase 0 baseline verification..."
            } else {
                "No iterations run yet. Press [r] to start the RSI loop."
            },
            Style::default().fg(TEXT_MUTED),
        )));
    } else {
        for v in view.verifications {
            let (icon, color) = if v.verify_passed && v.heldout_passed.unwrap_or(true) {
                ("✓ PASS", ACCENT_GREEN)
            } else {
                ("✖ FAIL", ACCENT_RED)
            };
            timeline_lines.push(Line::from(vec![
                Span::styled(
                    format!("Iter {:<2} ", v.iteration_index),
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{icon} "),
                    Style::default().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("({}ms) ", v.duration_ms),
                    Style::default().fg(TEXT_MUTED),
                ),
            ]));
            timeline_lines.push(Line::from(Span::styled(
                format!("  {}", v.summary),
                Style::default().fg(TEXT_SECONDARY),
            )));
        }
    }
    if let Some(q) = &view.goal.pending_question {
        timeline_lines.push(Line::from(""));
        timeline_lines.push(Line::from(Span::styled(
            format!("? Question: {q}"),
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        )));
    }
    let timeline_box = Paragraph::new(timeline_lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_MUTED))
                .padding(Padding::horizontal(1))
                .title(format!(
                    " Iteration Timeline ({}) ",
                    view.verifications.len()
                )),
        );
    frame.render_widget(timeline_box, left_split[0]);

    let diff_text = if view.worktree_diff.trim().is_empty() {
        "(No file changes in worktree yet)"
    } else {
        view.worktree_diff
    };
    let diff_lines: Vec<Line<'_>> = diff_text
        .lines()
        .map(|l| {
            let color = if l.starts_with(" M") || l.starts_with("M ") {
                ACCENT_AMBER
            } else if l.starts_with("??") || l.starts_with("A ") {
                ACCENT_GREEN
            } else if l.starts_with(" D") || l.starts_with("D ") {
                ACCENT_RED
            } else {
                TEXT_SECONDARY
            };
            Line::from(Span::styled(l.to_string(), Style::default().fg(color)))
        })
        .collect();
    let files_box = Paragraph::new(diff_lines).wrap(Wrap { trim: false }).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER_MUTED))
            .padding(Padding::horizontal(1))
            .title(" Changed Files in Worktree "),
    );
    frame.render_widget(files_box, left_split[1]);

    // Right: Live Worker Output Stream
    let stream_lines: Vec<Line<'_>> = if view.live_output.trim().is_empty() {
        vec![
            Line::from(Span::styled(
                if view.is_running {
                    format!(
                        "{} {} Worker is thinking / running tools...",
                        view.spinner, view.pulse
                    )
                } else {
                    "Worker output stream will appear here live during execution.".to_string()
                },
                Style::default().fg(if view.is_running {
                    ACCENT_CYAN
                } else {
                    TEXT_MUTED
                }),
            )),
            Line::from(""),
            Line::from(Span::styled(
                format!("Objective: {}", view.goal.objective),
                Style::default().fg(TEXT_SECONDARY),
            )),
        ]
    } else {
        view.live_output
            .lines()
            .map(|l| {
                let style = if l.starts_with("[Phase") || l.starts_with("=== ") {
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD)
                } else if l.contains("FAIL") || l.to_ascii_lowercase().starts_with("error") {
                    Style::default().fg(ACCENT_RED)
                } else if l.contains("PASS") {
                    Style::default().fg(ACCENT_GREEN)
                } else {
                    Style::default().fg(TEXT_PRIMARY)
                };
                Line::from(Span::styled(l.to_string(), style))
            })
            .collect()
    };
    let stream_box = Paragraph::new(stream_lines)
        .wrap(Wrap { trim: false })
        .scroll((view.scroll, 0))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(if view.is_running {
                    BORDER_LIVE
                } else {
                    BORDER_MUTED
                }))
                .padding(Padding::horizontal(1))
                .title(" Live Worker Output (j/k scroll) "),
        );
    frame.render_widget(stream_box, mid[1]);

    // 3. Bottom Action Bar
    let mut actions = Vec::new();
    if view.pinned.status.can_approve() {
        actions.push(Span::styled(
            " [a] Approve ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_GREEN)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
    }
    if view.is_running {
        actions.push(Span::styled(
            " [p] Pause ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
    } else {
        actions.push(Span::styled(
            " [r] Start / Resume ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
    }
    actions.push(Span::styled(
        " [x] Cancel ",
        Style::default()
            .fg(SURFACE_MODAL)
            .bg(ACCENT_RED)
            .add_modifier(Modifier::BOLD),
    ));
    actions.push(Span::styled(
        "   [j/k/PgUp/PgDn] Scroll   [Esc] Close",
        Style::default().fg(TEXT_MUTED),
    ));
    frame.render_widget(Paragraph::new(Line::from(actions)), rows[2]);
}
