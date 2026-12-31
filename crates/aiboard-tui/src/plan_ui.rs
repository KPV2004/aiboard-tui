//! Visual List-Based Plan Editor & Review modal (S41 & S42).

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph, Wrap};

use crate::app::{App, InputMode};
use crate::plan_editor::{PlanEditorState, PlanView, StepEditField};
use crate::theme::{
    self, ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PRIMARY, ACCENT_RED, BORDER_FOCUS,
    BORDER_MUTED, SURFACE_CARD_ACTIVE, SURFACE_MODAL, TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

pub fn draw_plan_editor_modal(frame: &mut Frame<'_>, app: &App) {
    let Some(ed) = app.plan_editor.as_ref() else {
        return;
    };
    let area = centered_area(frame.area(), 92, 86);
    frame.render_widget(Clear, area);

    let project_name = app
        .active_project()
        .map(|p| p.name.as_str())
        .unwrap_or("default");
    let thread_title = app.chat_thread_title();
    let title = format!(
        " Plan · {} / {} · {} ",
        project_name,
        thread_title,
        ed.status_label()
    );
    let bottom = match ed.view {
        PlanView::List => {
            " ↑↓ Select · Enter Edit · a Add · c Dup · d Del · J/K Move · s Save · r Review · Esc Chat "
        }
        PlanView::StepDetail => " Tab Field · ↑↓/Space Wait-for · Enter Save Step · Esc Cancel ",
        PlanView::Review => {
            if ed.executed_revision == ed.opened_revision && ed.opened_revision.is_some() {
                " Enter/o Open tasks on Board · Esc Back to Chat "
            } else if ed.approved_revision == ed.opened_revision
                && ed.opened_revision.is_some()
                && !ed.dirty
            {
                " Enter/c Create tasks in Backlog · Esc Back to Edit "
            } else {
                " a Approve plan · Esc Back to Edit "
            }
        }
        PlanView::RawMalformed => " e Start visual list · r Reformat with Codex · Esc Chat ",
        PlanView::Conflict => " R Reload latest from DB · S Save local as new revision · Esc Back ",
    };

    let block = theme::modal_block(title, ACCENT_CYAN).title_bottom(bottom);
    let inner = block.inner(area);
    frame.render_widget(block, area);

    match ed.view {
        PlanView::List => draw_plan_list(frame, app, ed, inner),
        PlanView::StepDetail => draw_step_detail(frame, app, ed, inner),
        PlanView::Review => draw_plan_review(frame, app, ed, inner, project_name, thread_title),
        PlanView::RawMalformed => draw_raw_malformed(frame, ed, inner),
        PlanView::Conflict => draw_conflict(frame, ed, inner),
    }
}

fn draw_plan_list(frame: &mut Frame<'_>, _app: &App, ed: &PlanEditorState, area: Rect) {
    let errors = ed.validate();
    let wide = area.width >= 84;
    let (list_area, detail_area) = if wide {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(54), Constraint::Percentage(46)])
            .split(area);
        (cols[0], Some(cols[1]))
    } else {
        (area, None)
    };

    let mut lines: Vec<Line<'static>> = Vec::new();
    if ed.steps.is_empty() {
        lines.push(Line::from(Span::styled(
            "No steps yet. Press [a] to add a step, or return to Chat to ask Codex to draft a plan.",
            Style::default().fg(TEXT_MUTED),
        )));
    } else {
        for (idx, step) in ed.steps.iter().enumerate() {
            let selected = idx == ed.selected;
            let bg = if selected {
                SURFACE_CARD_ACTIVE
            } else {
                Color::Reset
            };
            let waits = ed.wait_for_numbers(step);
            let dep_label = if waits.is_empty() {
                "Ready".to_string()
            } else {
                format!(
                    "After {}",
                    waits
                        .iter()
                        .map(|n| n.to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            let row_err = errors.iter().find(|(ei, _)| *ei == idx).map(|(_, m)| m);
            let mut spans = vec![
                Span::styled(
                    if selected { "▸ " } else { "  " },
                    Style::default().fg(ACCENT_CYAN).bg(bg),
                ),
                Span::styled(
                    format!("{:>2}  ", idx + 1),
                    Style::default()
                        .fg(ACCENT_AMBER)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    step.title.clone(),
                    Style::default()
                        .fg(if selected { ACCENT_CYAN } else { TEXT_PRIMARY })
                        .bg(bg)
                        .add_modifier(if selected {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(
                    format!("   [{dep_label}]"),
                    Style::default()
                        .fg(if waits.is_empty() {
                            ACCENT_GREEN
                        } else {
                            TEXT_MUTED
                        })
                        .bg(bg),
                ),
            ];
            if let Some(err) = row_err {
                spans.push(Span::styled(
                    format!("  ! {err}"),
                    Style::default()
                        .fg(ACCENT_RED)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
            }
            lines.push(Line::from(spans));
        }
    }

    let list_block = theme::panel_block(format!(" Steps ({}) ", ed.steps.len()), true)
        .padding(Padding::horizontal(1));
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(list_block),
        list_area,
    );

    if let Some(d_area) = detail_area {
        let mut d_lines: Vec<Line<'static>> = Vec::new();
        if let Some(step) = ed.steps.get(ed.selected) {
            d_lines.push(Line::from(Span::styled(
                step.title.clone(),
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            )));
            d_lines.push(Line::from(""));
            if step.description.trim().is_empty() {
                d_lines.push(Line::from(Span::styled(
                    "(No description — press Enter to edit)",
                    Style::default().fg(TEXT_MUTED),
                )));
            } else {
                d_lines.push(Line::from(Span::styled(
                    step.description.clone(),
                    Style::default().fg(TEXT_PRIMARY),
                )));
            }
            d_lines.push(Line::from(""));
            let waits = ed.wait_for_numbers(step);
            let wait_text = if waits.is_empty() {
                "Ready immediately".to_string()
            } else {
                waits
                    .iter()
                    .filter_map(|n| ed.steps.get(n - 1).map(|s| format!("{n}. {}", s.title)))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            d_lines.push(Line::from(vec![
                Span::styled("Wait for: ", Style::default().fg(TEXT_MUTED)),
                Span::styled(wait_text, Style::default().fg(ACCENT_AMBER)),
            ]));
        } else {
            d_lines.push(Line::from(Span::styled(
                "Select a step to preview details.",
                Style::default().fg(TEXT_MUTED),
            )));
        }
        let d_block = theme::panel_block(" Step Preview ", false).padding(Padding::horizontal(1));
        frame.render_widget(
            Paragraph::new(d_lines)
                .wrap(Wrap { trim: false })
                .block(d_block),
            d_area,
        );
    }
}

fn draw_step_detail(frame: &mut Frame<'_>, app: &App, ed: &PlanEditorState, area: Rect) {
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(5),
            Constraint::Min(4),
        ])
        .split(area);

    let title_active =
        app.input_mode == InputMode::PlanStepEdit && ed.editing_field == StepEditField::Title;
    let desc_active =
        app.input_mode == InputMode::PlanStepEdit && ed.editing_field == StepEditField::Description;
    let wait_active =
        app.input_mode == InputMode::PlanStepEdit && ed.editing_field == StepEditField::WaitFor;

    let step = ed.steps.get(ed.selected);
    let title_text = if title_active {
        app.input_with_cursor()
    } else {
        step.map(|s| s.title.clone()).unwrap_or_default()
    };
    let desc_text = if desc_active {
        app.input_with_cursor()
    } else {
        step.map(|s| s.description.clone()).unwrap_or_default()
    };

    frame.render_widget(
        Paragraph::new(title_text).block(field_block(" Step Title (Tab) ", title_active)),
        rows[0],
    );
    frame.render_widget(
        Paragraph::new(desc_text)
            .wrap(Wrap { trim: false })
            .block(field_block(" Description (Tab) ", desc_active)),
        rows[1],
    );

    let candidates = ed.candidate_prereqs(ed.selected);
    let mut wait_lines: Vec<Line<'static>> = Vec::new();
    if candidates.is_empty() {
        wait_lines.push(Line::from(Span::styled(
            "Add another step first to set prerequisites.",
            Style::default().fg(TEXT_MUTED),
        )));
    } else {
        for (i, (num, _id, title, checked)) in candidates.into_iter().enumerate() {
            let focused = wait_active && i == ed.dep_cursor;
            let bg = if focused {
                SURFACE_CARD_ACTIVE
            } else {
                Color::Reset
            };
            let box_mark = if checked { "[x]" } else { "[ ]" };
            wait_lines.push(Line::from(vec![
                Span::styled(
                    if focused { "▸ " } else { "  " },
                    Style::default().fg(ACCENT_CYAN).bg(bg),
                ),
                Span::styled(
                    format!("{box_mark} "),
                    Style::default()
                        .fg(if checked { ACCENT_GREEN } else { TEXT_MUTED })
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{num}. {title}"),
                    Style::default().fg(TEXT_PRIMARY).bg(bg),
                ),
            ]));
        }
    }
    frame.render_widget(
        Paragraph::new(wait_lines).block(field_block(
            " Wait for (Space toggle · ↑↓ select) ",
            wait_active,
        )),
        rows[2],
    );
}

fn draw_plan_review(
    frame: &mut Frame<'_>,
    app: &App,
    ed: &PlanEditorState,
    area: Rect,
    project_name: &str,
    thread_title: &str,
) {
    let (ready, waiting) = ed.ready_and_waiting_counts();
    let total = ed.steps.len();
    let is_created = ed.opened_revision.is_some() && ed.executed_revision == ed.opened_revision;
    let is_approved =
        ed.opened_revision.is_some() && ed.approved_revision == ed.opened_revision && !ed.dirty;

    let mut lines = vec![
        Line::from(vec![
            Span::styled("Project:  ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                project_name.to_string(),
                Style::default()
                    .fg(TEXT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("     "),
            Span::styled("Thread:  ", Style::default().fg(TEXT_MUTED)),
            Span::styled(thread_title.to_string(), Style::default().fg(ACCENT_CYAN)),
        ]),
        Line::from(vec![
            Span::styled("Provider: ", Style::default().fg(TEXT_MUTED)),
            Span::styled(app.chat_agent.clone(), Style::default().fg(TEXT_PRIMARY)),
            Span::raw("     "),
            Span::styled("Status:  ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                ed.status_label(),
                Style::default()
                    .fg(ACCENT_AMBER)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(vec![
            Span::styled("Ready:    ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                ready.to_string(),
                Style::default()
                    .fg(ACCENT_GREEN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("     "),
            Span::styled("Waiting: ", Style::default().fg(TEXT_MUTED)),
            Span::styled(
                waiting.to_string(),
                Style::default()
                    .fg(ACCENT_AMBER)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "No agent will run yet. Tasks are created in Backlog for separate execution.",
            Style::default().fg(TEXT_SECONDARY),
        )),
        Line::from(""),
    ];

    if is_created {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" [Enter / o] Open {total} tasks on Board "),
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_GREEN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled(" [Esc] Back to chat ", Style::default().fg(TEXT_MUTED)),
        ]));
    } else if is_approved {
        lines.push(Line::from(vec![
            Span::styled(
                format!(" [Enter / c] Create {total} tasks in Backlog "),
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled(" [Esc] Back to edit ", Style::default().fg(TEXT_MUTED)),
        ]));
    } else {
        lines.push(Line::from(vec![
            Span::styled(
                " [a] Approve plan ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled(" [Esc] Back to edit ", Style::default().fg(TEXT_MUTED)),
        ]));
    }

    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            theme::panel_block(" Review & Create Tasks ", true).padding(Padding::uniform(1)),
        ),
        area,
    );
}

fn draw_raw_malformed(frame: &mut Frame<'_>, ed: &PlanEditorState, area: Rect) {
    let err = ed
        .parse_error
        .as_deref()
        .unwrap_or("Invalid JSON task list");
    let mut lines = vec![
        Line::from(Span::styled(
            format!("Malformed plan JSON: {err}"),
            Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "Action directives inside plan content are strictly ignored.",
            Style::default().fg(TEXT_MUTED),
        )),
        Line::from(""),
    ];
    for raw_line in ed.raw_body.lines().take(20) {
        lines.push(Line::from(Span::styled(
            raw_line.to_string(),
            Style::default().fg(TEXT_PRIMARY),
        )));
    }
    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            theme::panel_block(" Raw Plan Output (Recovery) ", true)
                .padding(Padding::horizontal(1)),
        ),
        area,
    );
}

fn draw_conflict(frame: &mut Frame<'_>, ed: &PlanEditorState, area: Rect) {
    let opened = ed
        .opened_revision
        .map(|r| r.to_string())
        .unwrap_or_else(|| "new".into());
    let remote = ed
        .conflict_remote_rev
        .map(|r| r.to_string())
        .unwrap_or_else(|| "unknown".into());
    let mut lines = vec![
        Line::from(Span::styled(
            format!("Revision conflict: opened draft {opened}, but DB now has revision {remote}."),
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "Your local edits have been preserved. Compare below before choosing:",
            Style::default().fg(TEXT_PRIMARY),
        )),
        Line::from(""),
        Line::from(Span::styled(
            format!("Local steps ({}):", ed.steps.len()),
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    for (i, s) in ed.steps.iter().take(6).enumerate() {
        lines.push(Line::from(Span::styled(
            format!("  {}. {}", i + 1, s.title),
            Style::default().fg(TEXT_PRIMARY),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        format!("Remote DB revision {remote}:"),
        Style::default()
            .fg(ACCENT_AMBER)
            .add_modifier(Modifier::BOLD),
    )));
    if let Some(remote_body) = &ed.conflict_remote_body {
        for raw_line in remote_body.lines().take(6) {
            lines.push(Line::from(Span::styled(
                format!("  {raw_line}"),
                Style::default().fg(TEXT_SECONDARY),
            )));
        }
    }
    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled(
            " [R] Reload latest from DB ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("   "),
        Span::styled(
            " [S] Save local edits as new revision ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        ),
    ]));
    frame.render_widget(
        Paragraph::new(lines).wrap(Wrap { trim: false }).block(
            theme::panel_block(" Plan Revision Conflict ", true).padding(Padding::uniform(1)),
        ),
        area,
    );
}

fn field_block(title: &str, focused: bool) -> Block<'_> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if focused { BORDER_FOCUS } else { BORDER_MUTED }))
        .title(title)
        .title_style(Style::default().fg(if focused { ACCENT_CYAN } else { TEXT_MUTED }))
}

fn centered_area(r: Rect, pct_x: u16, pct_y: u16) -> Rect {
    let w = ((u32::from(r.width) * u32::from(pct_x)) / 100) as u16;
    let h = ((u32::from(r.height) * u32::from(pct_y)) / 100) as u16;
    let width = w.max(40).min(r.width);
    let height = h.max(14).min(r.height);
    Rect::new(
        r.x + r.width.saturating_sub(width) / 2,
        r.y + r.height.saturating_sub(height) / 2,
        width,
        height,
    )
}
