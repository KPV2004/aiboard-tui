use aiboard_core::{Goal, GoalStatus, GoalVerification};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};

use crate::markdown::render_markdown;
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
    pub worktree_patch: &'a str,
    pub show_code_diff: bool,
    pub diff_state: &'a crate::diff_view::DiffViewState,
    pub spinner: &'a str,
    pub pulse: &'a str,
    pub elapsed: &'a str,
    pub is_running: bool,
    pub scroll: u16,
    pub limits: &'a str,
}

fn progress_bar(current: u32, max: u32, width: usize) -> String {
    let max_u = max.max(1) as usize;
    let cur_u = (current as usize).min(max_u);
    let filled = (cur_u * width) / max_u;
    let empty = width.saturating_sub(filled);
    format!("[{}{}]", "█".repeat(filled), "░".repeat(empty))
}

fn plain_status_summary(view: &GoalInspectorView<'_>) -> (String, String, ratatui::style::Color) {
    if view.is_running {
        let phase = view.live_phase.unwrap_or("Working...");
        return (
            format!(" {} RUNNING {} ", view.spinner, view.elapsed),
            format!("{} {phase}", view.pulse),
            BORDER_LIVE,
        );
    }
    match view.goal.status {
        GoalStatus::VerifiedComplete => (
            " ✓ DONE & MERGED ".to_string(),
            "All checks passed and changes were merged into your main project. Press [Esc] to close."
                .to_string(),
            ACCENT_GREEN,
        ),
        GoalStatus::AwaitingFinalSignOff if view.goal.verify_config().is_manual() => (
            " MANUAL REVIEW ".into(),
            "Inspect the changes. Press [a] only after checking the acceptance criteria.".into(),
            ACCENT_AMBER,
        ),
        GoalStatus::AwaitingFinalSignOff => (
            " ✓ READY TO APPROVE ".to_string(),
            "Verification PASSED! Review the report & files below, then press [a] Approve & Merge."
                .to_string(),
            ACCENT_GREEN,
        ),
        GoalStatus::PendingMerge => (
            " ⚠ PENDING MERGE ".to_string(),
            "Verified work is safely saved on branch goal/<id>. Clean main checkout & press [a] to complete merge."
                .to_string(),
            ACCENT_AMBER,
        ),
        GoalStatus::AwaitingClarification => (
            " ? NEEDS YOUR INPUT ".to_string(),
            view.goal
                .pending_question
                .clone()
                .unwrap_or_else(|| "Agent paused and needs your input.".to_string()),
            ACCENT_AMBER,
        ),
        GoalStatus::PausedUser => (
            " ⏸ PAUSED ".to_string(),
            "Paused by you. Press [r] to continue from where it stopped.".to_string(),
            ACCENT_AMBER,
        ),
        GoalStatus::PausedBudget => (
            " ⏸ LIMIT REACHED ".to_string(),
            "Reached iteration/time limit. Press [r] to give it a fresh round of iterations."
                .to_string(),
            ACCENT_AMBER,
        ),
        GoalStatus::PausedStuck => (
            " ⏸ NEEDS ATTENTION ".to_string(),
            format!(
                "Loop paused ({}). Check the output on the right, then press [r] to retry.",
                view.goal.stop_reason.as_deref().unwrap_or("stuck")
            ),
            ACCENT_AMBER,
        ),
        GoalStatus::Failed => (
            " ✖ FAILED ".to_string(),
            format!(
                "Goal stopped with error ({}). Review the output on the right.",
                view.goal.stop_reason.as_deref().unwrap_or("failed")
            ),
            ACCENT_RED,
        ),
        GoalStatus::Cancelled => (
            " ✖ CANCELLED ".to_string(),
            "Goal was cancelled and its worktree was reverted cleanly.".to_string(),
            TEXT_MUTED,
        ),
        GoalStatus::Pending | GoalStatus::Active => (
            " ○ READY TO START ".to_string(),
            "Press [r] Start to launch the autonomous RSI loop in an isolated worktree."
                .to_string(),
            ACCENT_MAGENTA,
        ),
    }
}

/// Strips verbose `file:///...` link targets from markdown text so agent reports read cleanly in TUI.
fn simplify_file_links(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find("](file://") {
        out.push_str(&rest[..open]);
        let after = &rest[open + 2..];
        if let Some(close) = after.find(')') {
            // Remove leading `[` right before the label if present
            if let Some(label_start) = out.rfind('[') {
                out.remove(label_start);
            }
            rest = &after[close + 1..];
        } else {
            out.push_str("](");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn display_width(s: &str) -> usize {
    Span::raw(s).width()
}

fn truncate_to_width(s: &str, max_cols: usize) -> String {
    if display_width(s) <= max_cols {
        return s.to_string();
    }
    if max_cols <= 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut cols = 0;
    let mut buf = [0_u8; 4];
    for ch in s.chars() {
        let ch_str: &str = ch.encode_utf8(&mut buf);
        let w = Span::raw(ch_str).width();
        if cols + w + 1 > max_cols {
            break;
        }
        out.push(ch);
        cols += w;
    }
    out.push('…');
    out
}

fn wrapped_row_count(text: &str, width: usize) -> usize {
    let w = width.max(1);
    text.lines()
        .map(|l| display_width(l).max(1).div_ceil(w))
        .sum::<usize>()
        .max(1)
}

pub struct GoalBannerView<'a> {
    pub goal: &'a Goal,
    pub total_goals: usize,
    pub live_phase: Option<&'a str>,
    pub spinner: &'a str,
    pub pulse: &'a str,
    pub elapsed: &'a str,
}

pub fn draw_goal_banner(frame: &mut Frame<'_>, view: &GoalBannerView<'_>, area: Rect) {
    let GoalBannerView {
        goal,
        total_goals,
        live_phase,
        spinner,
        pulse,
        elapsed,
    } = *view;
    let (badge_text, badge_bg, hint) = match goal.status {
        GoalStatus::Active => (
            format!(" {spinner} GOAL RUNNING "),
            BORDER_LIVE,
            "[V] Watch Live · [p] Pause",
        ),
        GoalStatus::AwaitingFinalSignOff => (
            " ✓ READY TO APPROVE ".to_string(),
            ACCENT_GREEN,
            "[V] Review & Approve",
        ),
        GoalStatus::PendingMerge => (
            " ⚠ PENDING MERGE ".to_string(),
            ACCENT_AMBER,
            "[V] Complete Merge",
        ),
        GoalStatus::VerifiedComplete => (
            " ✓ DONE & MERGED ".to_string(),
            ACCENT_GREEN,
            "[V] Summary · [G] New Goal",
        ),
        GoalStatus::AwaitingClarification => (
            " ? NEEDS INPUT ".to_string(),
            ACCENT_AMBER,
            "[V] View Question",
        ),
        GoalStatus::PausedStuck | GoalStatus::PausedBudget | GoalStatus::PausedUser => (
            " ⏸ GOAL PAUSED ".to_string(),
            ACCENT_AMBER,
            "[V] Inspect / Resume",
        ),
        GoalStatus::Failed => (" ✖ GOAL FAILED ".to_string(), BORDER_DANGER, "[V] Inspect"),
        GoalStatus::Cancelled => (" ✖ CANCELLED ".to_string(), TEXT_MUTED, "[G] New Goal"),
        GoalStatus::Pending => (
            " ○ GOAL QUEUED ".to_string(),
            ACCENT_MAGENTA,
            "[V] Start Goal",
        ),
    };

    let hint_owned = if total_goals > 1 {
        format!("{hint} · [L] {total_goals} Goals")
    } else {
        hint.to_string()
    };
    let hint = hint_owned.as_str();
    let bar = progress_bar(goal.current_iteration, goal.budget.max_iterations, 8);
    let progress_part = format!(
        "  {bar} {}/{} ",
        goal.current_iteration, goal.budget.max_iterations
    );
    let live_part = if goal.status == GoalStatus::Active {
        let phase = live_phase.unwrap_or("working");
        format!("{pulse} {elapsed} · {phase} · ")
    } else {
        "· ".to_string()
    };
    let reserved = display_width(&badge_text)
        + 1
        + display_width(&progress_part)
        + display_width(&live_part)
        + display_width(hint);
    let title_budget = usize::from(area.width).saturating_sub(reserved).max(12);
    let shown_title = truncate_to_width(&goal.title, title_budget);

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
            shown_title,
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(progress_part, Style::default().fg(ACCENT_CYAN)),
    ];
    if goal.status == GoalStatus::Active {
        spans.push(Span::styled(live_part, Style::default().fg(BORDER_LIVE)));
    } else {
        spans.push(Span::styled(live_part, Style::default().fg(TEXT_MUTED)));
    }
    spans.push(Span::styled(
        hint,
        Style::default()
            .fg(ACCENT_CYAN)
            .add_modifier(Modifier::BOLD),
    ));
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

fn adlc_stage(goal: &Goal, phase: Option<&str>) -> &'static str {
    match goal.status {
        GoalStatus::Pending if goal.objective.trim().is_empty() => "1 Spec",
        GoalStatus::Pending => "2 Plan",
        GoalStatus::Active if phase.is_some_and(|s| s.contains("worker")) => "3 Build",
        GoalStatus::Active => "4 Verify",
        GoalStatus::AwaitingFinalSignOff | GoalStatus::PendingMerge => "5 Review",
        GoalStatus::VerifiedComplete => "6 Feedback",
        GoalStatus::AwaitingClarification => "Clarify",
        GoalStatus::Cancelled => "Cancelled",
        GoalStatus::Failed => "Failed",
        GoalStatus::PausedBudget | GoalStatus::PausedStuck | GoalStatus::PausedUser => "Paused",
    }
}

pub fn draw_goal_inspector_modal(frame: &mut Frame<'_>, view: &GoalInspectorView<'_>, area: Rect) {
    frame.render_widget(Clear, area);

    let (status_pill, plain_msg, accent) = plain_status_summary(view);

    let show_limits = display_width(view.limits) + 32 <= usize::from(area.width);
    let quota_width = if show_limits {
        display_width(view.limits)
    } else {
        0
    };
    let title_budget = usize::from(area.width)
        .saturating_sub(24 + quota_width)
        .max(6);
    let modal_title = format!(
        " Goal Inspector — {} ",
        truncate_to_width(&view.goal.title, title_budget)
    );
    let mut outer = theme::modal_block(modal_title, accent);
    if show_limits {
        outer = outer.title_top(crate::ui::quota_title(view.limits.to_owned()));
    }
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let header_inner_width = usize::from(inner.width.saturating_sub(4)).max(24);
    let goal_detail_text = if view.goal.objective.trim().is_empty() {
        view.goal.title.clone()
    } else {
        view.goal.objective.clone()
    };
    let goal_line_text = format!("Goal: {goal_detail_text}");
    let verify_line_text = format!("Verify: {}", view.goal.verify_cmd);
    let needed_header_rows = 1
        + wrapped_row_count(&goal_line_text, header_inner_width)
        + wrapped_row_count(&plain_msg, header_inner_width)
        + wrapped_row_count(&verify_line_text, header_inner_width);
    let header_height = u16::try_from(needed_header_rows + 2)
        .unwrap_or(8)
        .clamp(5, 10);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(header_height),
            Constraint::Min(8),
            Constraint::Length(2),
        ])
        .split(inner);

    // 1. Clean Top Status Banner (status + full wrapped Goal detail + guidance + verify cmd)
    let bar = progress_bar(
        view.goal.current_iteration,
        view.goal.budget.max_iterations,
        10,
    );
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
                    "{bar} Round {}/{}",
                    view.goal.current_iteration, view.goal.budget.max_iterations
                ),
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!(
                    "  ·  Agent: {}{}",
                    view.goal.agent,
                    if view.goal.model.is_empty() {
                        String::new()
                    } else {
                        format!(":{}", view.goal.model)
                    }
                ),
                Style::default().fg(TEXT_MUTED),
            ),
        ]),
        Line::from(Span::styled(
            goal_line_text,
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(plain_msg, Style::default().fg(TEXT_SECONDARY))),
        Line::from(Span::styled(
            verify_line_text,
            Style::default().fg(TEXT_MUTED),
        )),
    ];
    let header_box = Paragraph::new(header_lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .title(format!(
                    " ADLC {} · Rev {}{} ",
                    adlc_stage(view.goal, view.live_phase),
                    view.goal.goal_revision,
                    if aiboard_rsi::adlc::approval::enforced() {
                        " · Evidence required"
                    } else {
                        ""
                    }
                ))
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(accent))
                .padding(Padding::horizontal(1)),
        );
    frame.render_widget(header_box, rows[0]);

    // 2. Middle Area: Full 2-Column Code Diff Explorer OR Split (History+Files | Agent Output)
    if view.show_code_diff {
        let parsed = crate::diff_view::ParsedDiff::parse(view.worktree_patch);
        crate::diff_view::render_diff_explorer(frame, &parsed, view.diff_state, rows[1]);
    } else {
        let mid = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
            .split(rows[1]);

        let left_split = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
            .split(mid[0]);

        let mut timeline_lines = Vec::new();
        if view.verifications.is_empty() {
            timeline_lines.push(Line::from(Span::styled(
                if view.is_running {
                    "Running baseline check..."
                } else {
                    "No rounds run yet. Press [r] to start."
                },
                Style::default().fg(TEXT_MUTED),
            )));
        } else {
            for v in view.verifications {
                let (icon, color) = if v.stale || v.goal_revision != view.goal.goal_revision {
                    ("STALE", TEXT_MUTED)
                } else if v.manual_pending {
                    ("MANUAL", ACCENT_AMBER)
                } else if v.iteration_index == 0
                    && view.goal.verify_config().is_manual()
                    && v.heldout_passed != Some(false)
                {
                    ("BASELINE", TEXT_MUTED)
                } else if v.verify_passed && v.heldout_passed.unwrap_or(true) {
                    ("✓ PASS", ACCENT_GREEN)
                } else {
                    ("✖ FAIL", ACCENT_RED)
                };
                let label = if v.iteration_index == 0 {
                    "Baseline".to_string()
                } else {
                    format!("Round {} ", v.iteration_index)
                };
                timeline_lines.push(Line::from(vec![
                    Span::styled(
                        format!("{label} "),
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{icon} "),
                        Style::default().fg(color).add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("({:.1}s)", v.duration_ms as f64 / 1000.0),
                        Style::default().fg(TEXT_MUTED),
                    ),
                ]));
                if let Some(count) = v.tests_run {
                    let failed = v
                        .tests_failed
                        .map_or_else(|| "?".to_string(), |n| n.to_string());
                    timeline_lines.push(Line::styled(
                        format!("  {count} tests · {failed} failed"),
                        Style::default().fg(TEXT_MUTED),
                    ));
                }
                if !v.verify_passed || v.heldout_passed == Some(false) {
                    timeline_lines.push(Line::from(Span::styled(
                        format!("  {}", v.summary),
                        Style::default().fg(color),
                    )));
                }
            }
        }
        let timeline_box = Paragraph::new(timeline_lines)
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(BORDER_MUTED))
                    .padding(Padding::horizontal(1))
                    .title(format!(" Check History ({}) ", view.verifications.len())),
            );
        frame.render_widget(timeline_box, left_split[0]);

        let files_lines: Vec<Line<'_>> = if view.goal.status == GoalStatus::VerifiedComplete
            && view.worktree_diff.trim().is_empty()
        {
            vec![
                Line::from(Span::styled(
                    "✓ Merged into your main project!",
                    Style::default()
                        .fg(ACCENT_GREEN)
                        .add_modifier(Modifier::BOLD),
                )),
                Line::from(Span::styled(
                    "Temporary worktree has been cleaned up.",
                    Style::default().fg(TEXT_MUTED),
                )),
            ]
        } else if view.worktree_diff.trim().is_empty() {
            vec![Line::from(Span::styled(
                if view.is_running {
                    "Waiting for agent to edit files..."
                } else {
                    "(No file changes yet)"
                },
                Style::default().fg(TEXT_MUTED),
            ))]
        } else {
            view.worktree_diff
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
                .collect()
        };
        let files_box = Paragraph::new(files_lines)
            .wrap(Wrap { trim: false })
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(BORDER_MUTED))
                    .padding(Padding::horizontal(1))
                    .title(" Files Changed "),
            );
        frame.render_widget(files_box, left_split[1]);

        // Right: Clean Markdown-rendered Agent Report / Live Output OR Syntax-Colored Code Diff
        let right_width = usize::from(mid[1].width.saturating_sub(4)).max(24);
        let (stream_lines, right_title): (Vec<Line<'static>>, &str) = if view.show_code_diff {
            let diff_lines = if view.worktree_patch.trim().is_empty() {
                vec![Line::from(Span::styled(
                    "No code changes in worktree yet.",
                    Style::default().fg(TEXT_MUTED),
                ))]
            } else {
                view.worktree_patch
                    .lines()
                    .map(|line| {
                        let style = if line.starts_with("diff --git")
                            || line.starts_with("+++")
                            || line.starts_with("---")
                            || line.starts_with("new file:")
                        {
                            Style::default()
                                .fg(ACCENT_CYAN)
                                .add_modifier(Modifier::BOLD)
                        } else if line.starts_with("@@") {
                            Style::default().fg(ACCENT_AMBER)
                        } else if line.starts_with('+') {
                            Style::default().fg(ACCENT_GREEN)
                        } else if line.starts_with('-') {
                            Style::default().fg(ACCENT_RED)
                        } else {
                            Style::default().fg(TEXT_PRIMARY)
                        };
                        Line::from(Span::styled(line.to_string(), style))
                    })
                    .collect()
            };
            (diff_lines, " Code Diff (j/k scroll · d Summary) ")
        } else if view.live_output.trim().is_empty() {
            (
                vec![
                    Line::from(Span::styled(
                        if view.is_running {
                            format!(
                                "{} {} Agent is working on your Goal...",
                                view.spinner, view.pulse
                            )
                        } else {
                            "Agent report and live output will appear here.".to_string()
                        },
                        Style::default().fg(if view.is_running {
                            ACCENT_CYAN
                        } else {
                            TEXT_MUTED
                        }),
                    )),
                    Line::from(""),
                    Line::from(Span::styled(
                        format!("Goal: {}", view.goal.objective),
                        Style::default().fg(TEXT_SECONDARY),
                    )),
                ],
                " Agent Output & Summary (j/k scroll · d Code Diff) ",
            )
        } else {
            let cleaned = simplify_file_links(view.live_output);
            (
                render_markdown(&cleaned, right_width),
                " Agent Output & Summary (j/k scroll · d Code Diff) ",
            )
        };
        let stream_box = Paragraph::new(stream_lines)
            .wrap(Wrap { trim: false })
            .scroll((view.scroll, 0))
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded)
                    .border_style(Style::default().fg(if view.show_code_diff {
                        ACCENT_CYAN
                    } else if view.is_running {
                        BORDER_LIVE
                    } else {
                        BORDER_MUTED
                    }))
                    .padding(Padding::horizontal(1))
                    .title(right_title),
            );
        frame.render_widget(stream_box, mid[1]);
    }

    // 3. Context-Aware Bottom Action Bar (only show relevant actions!)
    let mut actions = Vec::new();
    if view.is_running {
        actions.push(Span::styled(
            " [p] Pause ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
        actions.push(Span::styled(
            " [x] Cancel ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_RED)
                .add_modifier(Modifier::BOLD),
        ));
    } else if view.pinned.status.can_approve() {
        actions.push(Span::raw(" [v] Compact "));
        actions.push(Span::styled(
            " [a] Approve & Merge ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_GREEN)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
        actions.push(Span::styled(
            " [r] Request Changes ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
        actions.push(Span::styled(
            " [x] Cancel ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_RED)
                .add_modifier(Modifier::BOLD),
        ));
    } else if view.goal.status == GoalStatus::AwaitingClarification {
        actions.push(Span::styled(
            " [Enter] Answer Question ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
        actions.push(Span::styled(
            " [x] Cancel ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_RED)
                .add_modifier(Modifier::BOLD),
        ));
    } else if view.goal.status == GoalStatus::PendingMerge {
        actions.push(Span::styled(
            " [a] Complete Merge ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        ));
    } else if view.goal.status == GoalStatus::VerifiedComplete {
        actions.push(Span::styled(
            " [Esc] Done — Close ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_GREEN)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
        actions.push(Span::styled(
            " [r] Run Another Round ",
            Style::default().fg(TEXT_SECONDARY),
        ));
    } else {
        actions.push(Span::styled(
            " [r] Start / Resume ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ));
        actions.push(Span::raw("  "));
        actions.push(Span::styled(
            " [x] Cancel ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_RED)
                .add_modifier(Modifier::BOLD),
        ));
    }
    actions.push(Span::raw("  "));
    actions.push(Span::styled(
        if view.show_code_diff {
            " [d] Summary "
        } else {
            " [d] Diff "
        },
        Style::default()
            .fg(ACCENT_CYAN)
            .add_modifier(Modifier::BOLD),
    ));
    actions.push(Span::styled(
        "  [c] Criteria  [l] All Goals  [n] New  [e] Edit  [D] Del  [A] Agent  [T] Run Task  [[]/[]] Switch  [Esc] Close",
        Style::default().fg(TEXT_MUTED),
    ));
    frame.render_widget(Paragraph::new(Line::from(actions)), rows[2]);
}

pub fn draw_goal_list_modal(
    frame: &mut Frame<'_>,
    goals: &[Goal],
    selected_idx: usize,
    running_goal_id: Option<&str>,
    area: Rect,
) {
    frame.render_widget(Clear, area);
    let outer = theme::modal_block(
        format!(" Goals ({}) — Pick a Goal ", goals.len()),
        ACCENT_CYAN,
    );
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(6),
            Constraint::Length(5),
            Constraint::Length(2),
        ])
        .split(inner);

    let list_width = usize::from(rows[0].width.saturating_sub(4)).max(24);
    let mut lines = Vec::new();
    for (idx, g) in goals.iter().enumerate() {
        let is_selected = idx == selected_idx;
        let is_running = running_goal_id == Some(g.id.as_str());
        let (pill, color) = if is_running || g.status == GoalStatus::Active {
            ("● RUNNING", BORDER_LIVE)
        } else {
            match g.status {
                GoalStatus::AwaitingFinalSignOff => ("✓ READY  ", ACCENT_GREEN),
                GoalStatus::PendingMerge => ("⚠ MERGE  ", ACCENT_AMBER),
                GoalStatus::VerifiedComplete => ("✓ DONE   ", ACCENT_GREEN),
                GoalStatus::AwaitingClarification => ("? INPUT  ", ACCENT_AMBER),
                GoalStatus::PausedStuck | GoalStatus::PausedBudget | GoalStatus::PausedUser => {
                    ("⏸ PAUSED ", ACCENT_AMBER)
                }
                GoalStatus::Failed => ("✖ FAILED ", BORDER_DANGER),
                GoalStatus::Cancelled => ("✖ CANCEL ", TEXT_MUTED),
                GoalStatus::Pending => ("○ QUEUED ", ACCENT_MAGENTA),
                GoalStatus::Active => ("● RUNNING", BORDER_LIVE),
            }
        };
        let meta = format!(
            " {}/{} · {}",
            g.current_iteration, g.budget.max_iterations, g.agent
        );
        let title_budget = list_width
            .saturating_sub(display_width(pill) + display_width(&meta) + 5)
            .max(12);
        let title = truncate_to_width(&g.title, title_budget);
        let prefix = if is_selected { "▸ " } else { "  " };
        let row_bg = if is_selected {
            SURFACE_MODAL
        } else {
            ratatui::style::Color::Reset
        };
        lines.push(Line::from(vec![
            Span::styled(
                prefix,
                Style::default()
                    .fg(ACCENT_CYAN)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                pill,
                Style::default()
                    .fg(color)
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  ", Style::default().bg(row_bg)),
            Span::styled(
                title,
                Style::default()
                    .fg(if is_selected {
                        ACCENT_CYAN
                    } else {
                        TEXT_PRIMARY
                    })
                    .bg(row_bg)
                    .add_modifier(if is_selected {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(meta, Style::default().fg(TEXT_MUTED).bg(row_bg)),
        ]));
    }
    let list_scroll = u16::try_from(selected_idx.saturating_sub(4)).unwrap_or(0);
    let list = Paragraph::new(lines).scroll((list_scroll, 0)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER_MUTED))
            .padding(Padding::horizontal(1))
            .title(" Project Goals "),
    );
    frame.render_widget(list, rows[0]);

    let detail_lines = if let Some(g) = goals.get(selected_idx) {
        let obj = if g.objective.trim().is_empty() {
            g.title.as_str()
        } else {
            g.objective.as_str()
        };
        vec![
            Line::from(Span::styled(
                format!("Goal: {obj}"),
                Style::default().fg(TEXT_PRIMARY),
            )),
            Line::from(Span::styled(
                format!("Verify: {}", g.verify_cmd),
                Style::default().fg(TEXT_MUTED),
            )),
        ]
    } else {
        vec![Line::from(Span::styled(
            "No Goal selected.",
            Style::default().fg(TEXT_MUTED),
        ))]
    };
    let detail = Paragraph::new(detail_lines)
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_MUTED))
                .padding(Padding::horizontal(1))
                .title(" Selected Goal Details "),
        );
    frame.render_widget(detail, rows[1]);

    let footer = Line::from(vec![
        Span::styled(
            " [Enter] Open ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled(
            " [r] Run ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_GREEN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            "   [n] New   [e] Edit   [D] Delete   [↑↓] Select   [Esc] Close",
            Style::default().fg(TEXT_MUTED),
        ),
    ]);
    frame.render_widget(Paragraph::new(footer), rows[2]);
}

#[cfg(test)]
mod adlc_tests {
    use super::*;
    #[test]
    fn inspector_distinguishes_work_from_verification_and_review() {
        let mut goal = Goal::new("project", "title", "outcome", "manual", "agy", "");
        assert_eq!(adlc_stage(&goal, None), "2 Plan");
        goal.status = GoalStatus::Active;
        assert_eq!(
            adlc_stage(&goal, Some("Phase 3/4: Iteration 1 worker")),
            "3 Build"
        );
        assert_eq!(
            adlc_stage(&goal, Some("Phase 5b: Verification gate")),
            "4 Verify"
        );
        goal.status = GoalStatus::AwaitingFinalSignOff;
        assert_eq!(adlc_stage(&goal, None), "5 Review");
    }
}
