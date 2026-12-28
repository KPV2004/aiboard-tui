use aiboard_core::{Goal, GoalStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use crate::theme::{
    self, ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_MAGENTA, ACCENT_RED, BORDER_DANGER,
    BORDER_LIVE, SURFACE_MODAL, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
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

pub fn draw_goal_banner(
    frame: &mut Frame<'_>,
    goal: &Goal,
    live_phase: Option<&str>,
    spinner: &str,
    area: Rect,
) {
    let (badge_text, badge_bg, hint) = match goal.status {
        GoalStatus::Active => (
            format!(" {spinner} GOAL RSI "),
            BORDER_LIVE,
            "[p] Pause · [x] Cancel",
        ),
        GoalStatus::AwaitingFinalSignOff => (
            " ✓ GOAL READY FOR SIGN-OFF ".to_string(),
            ACCENT_GREEN,
            "[V] Review & Approve",
        ),
        GoalStatus::AwaitingClarification => (
            " ? GOAL NEEDS CLARIFICATION ".to_string(),
            ACCENT_AMBER,
            "[V] Inspect & Answer",
        ),
        GoalStatus::PausedStuck | GoalStatus::PausedBudget | GoalStatus::PausedUser => (
            format!(" ⏸ GOAL {} ", goal.status.as_str().to_uppercase()),
            ACCENT_AMBER,
            "[V] Resume / Cancel",
        ),
        GoalStatus::Failed => (" ✖ GOAL FAILED ".to_string(), BORDER_DANGER, "[V] Inspect"),
        _ => (
            format!(" ◆ GOAL {} ", goal.status.as_str().to_uppercase()),
            ACCENT_MAGENTA,
            "[V] Inspect",
        ),
    };

    let phase_text = live_phase.unwrap_or(goal.stop_reason.as_deref().unwrap_or("ready"));
    let line = Line::from(vec![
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
                " · iter {}/{} · v{} · {phase_text} · ",
                goal.current_iteration, goal.budget.max_iterations, goal.state_version
            ),
            Style::default().fg(TEXT_SECONDARY),
        ),
        Span::styled(
            hint,
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
    ]);
    frame.render_widget(Paragraph::new(line), area);
}

pub fn draw_goal_decision_modal(frame: &mut Frame<'_>, pinned: &PinnedGoalDecision, area: Rect) {
    frame.render_widget(Clear, area);
    let accent = match pinned.status {
        GoalStatus::AwaitingFinalSignOff => ACCENT_GREEN,
        GoalStatus::AwaitingClarification => ACCENT_AMBER,
        GoalStatus::Failed => ACCENT_RED,
        _ => ACCENT_MAGENTA,
    };
    let short_hash = pinned
        .verified_tree_hash
        .as_deref()
        .map(|h| &h[..h.len().min(12)])
        .unwrap_or("none");

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Goal: ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                pinned.title.as_str(),
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Status: ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                pinned.status.as_str(),
                Style::default().fg(accent).add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "  ·  Pinned v{}  ·  Tree: {short_hash}",
                    pinned.state_version
                ),
                Style::default().fg(ACCENT_CYAN),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            pinned.detail.as_str(),
            Style::default().fg(TEXT_PRIMARY),
        )),
        Line::from(""),
    ];

    if pinned.status.can_approve() {
        lines.push(Line::from(vec![
            Span::styled(
                " [a] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_GREEN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                " Approve & Mark VerifiedComplete (CAS-verified)  ",
                Style::default().fg(TEXT_PRIMARY),
            ),
        ]));
    } else if pinned.status == GoalStatus::AwaitingClarification {
        lines.push(Line::from(Span::styled(
            "Approve is disabled in AwaitingClarification — use `aiboard goal answer` or [r] Resume.",
            Style::default().fg(ACCENT_AMBER),
        )));
    }
    lines.push(Line::from(vec![
        Span::styled(
            " [r] ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " Resume / Re-run Goal   ",
            Style::default().fg(TEXT_SECONDARY),
        ),
        Span::styled(
            " [x] ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_RED)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Cancel Goal   ", Style::default().fg(TEXT_SECONDARY)),
        Span::styled("[Esc] Close", Style::default().fg(TEXT_MUTED)),
    ]));

    let modal = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(
            " Goal-Driven RSI — Human Decision (CAS Pinned) ",
            accent,
        ));
    frame.render_widget(modal, area);
}
