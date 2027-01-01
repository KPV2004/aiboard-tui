use std::borrow::Cow;

use aiboard_core::{ChatRole, EvalStatus, ProposalStatus, TaskKind, TaskStatus};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, List, ListItem, Padding, Paragraph, Row, Table, Wrap,
};

use crate::app::{ActiveTab, App, BoardFocus, InputMode, PROPOSAL_CATEGORIES};
use crate::jobs::JobStatus;
use crate::markdown::{render_markdown, visible_agent_output};
use crate::theme::{
    self, ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_MAGENTA, ACCENT_PRIMARY, ACCENT_RED,
    BORDER_DANGER, BORDER_FOCUS, BORDER_LIVE, BORDER_MUTED, SURFACE_CARD_ACTIVE, SURFACE_MODAL,
    TEXT_MUTED, TEXT_PRIMARY, TEXT_SECONDARY,
};

pub fn draw(frame: &mut Frame<'_>, app: &App) {
    app.ui_hit_map.borrow_mut().clear();
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(10),
            Constraint::Length(2),
        ])
        .split(frame.area());

    draw_header(frame, app, chunks[0]);
    match app.active_tab {
        ActiveTab::Board => draw_board_tab(frame, app, chunks[1]),
        ActiveTab::RsiMetrics => draw_metrics_tab(frame, app, chunks[1]),
        ActiveTab::Proposals => draw_proposals_tab(frame, app, chunks[1]),
        ActiveTab::Memory => draw_memory_tab(frame, app, chunks[1]),
        ActiveTab::Chat => draw_chat_tab(frame, app, chunks[1]),
        ActiveTab::Files => draw_files_tab(frame, app, chunks[1]),
    }
    draw_footer(frame, app, chunks[2]);
    if app.timeline_open
        && matches!(
            app.input_mode,
            InputMode::Normal | InputMode::ViewOutput | InputMode::ViewLiveOutput
        )
    {
        draw_timeline(frame, app);
        return;
    }

    match app.input_mode {
        InputMode::Wiki => draw_text_input_modal(
            frame,
            app,
            &app.wiki_title(),
            "Plain text · publication needs separate confirmation",
            ACCENT_CYAN,
        ),
        InputMode::CommandPalette => app.draw_command_palette(frame),
        InputMode::ProviderLimits => app.draw_provider_limits(frame),
        InputMode::ContextInspector => draw_context_inspector(frame, app),
        InputMode::RunHistory => draw_run_history(frame, app),
        InputMode::TaskDiff => draw_task_review_diff(frame, app),
        InputMode::TaskRevision => draw_text_input_modal(
            frame,
            app,
            " Request Changes ",
            "Enter saves feedback and returns task to Backlog · Esc back",
            ACCENT_AMBER,
        ),
        InputMode::Attention => draw_attention(frame, app),
        InputMode::NewChatThread => draw_text_input_modal(
            frame,
            app,
            " New Chat Thread ",
            "Enter create · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::RenameChatThread => draw_text_input_modal(
            frame,
            app,
            " Rename Chat Thread ",
            "Enter rename · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::SearchChatThreads => draw_text_input_modal(
            frame,
            app,
            " Search Chat Threads ",
            "Search titles and recent messages · Enter apply · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::NewTaskTitle => draw_text_input_modal(
            frame,
            app,
            " New Task Title ",
            "Enter quick-create · Tab add Details (brief/attachments) · Esc cancel",
            ACCENT_PRIMARY,
        ),
        InputMode::EditTaskTitle | InputMode::EditTaskDescription => draw_task_editor(frame, app),
        InputMode::EditTaskDependencies => draw_task_dependencies(frame, app),
        InputMode::SubtasksManager => draw_subtasks_manager_modal(frame, app),
        InputMode::NewSubtaskTitle => draw_text_input_modal(
            frame,
            app,
            " New Sub-task — Step 1/2: Title ",
            "Enter sub-task title · Enter next · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::NewSubtaskDescription => draw_text_input_modal(
            frame,
            app,
            " New Sub-task — Step 2/2: Details (optional) ",
            "Brief or acceptance notes · Enter save · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::EditSubtaskTitle => draw_text_input_modal(
            frame,
            app,
            " Edit Sub-task — Step 1/2: Title ",
            "Edit title · Enter next · Esc back",
            ACCENT_AMBER,
        ),
        InputMode::EditSubtaskDescription => draw_text_input_modal(
            frame,
            app,
            " Edit Sub-task — Step 2/2: Details ",
            "Edit details · Enter save · Esc back",
            ACCENT_AMBER,
        ),
        InputMode::ConfirmDeleteSubtask => draw_confirm_delete_subtask_modal(frame, app),
        InputMode::ConfirmDeleteTask => draw_confirm_delete_modal(frame, app),
        InputMode::SelectModel => draw_model_picker_modal(frame, app),
        InputMode::CustomModelInput => draw_text_input_modal(
            frame,
            app,
            " Custom Model ID ",
            "Type model slug (e.g. opus, o3, gemini-2.5-pro) · Enter save · Esc cancel",
            ACCENT_AMBER,
        ),
        InputMode::SelectSkill => draw_skill_picker_modal(frame, app),
        InputMode::NewProjectName => draw_text_input_modal(
            frame,
            app,
            " New Project — Step 1/2: Name ",
            "Enter project name · Esc to cancel",
            ACCENT_GREEN,
        ),
        InputMode::NewProjectPath => draw_text_input_modal(
            frame,
            app,
            " New Project — Step 2/2: Directory Path ",
            "Confirm or edit directory path · Enter to create · Esc to cancel",
            ACCENT_GREEN,
        ),
        InputMode::Help => draw_help_modal(frame, app),
        InputMode::AskUserChoice => draw_ask_user_modal(frame, app),
        InputMode::AskUserOtherInput => draw_text_input_modal(
            frame,
            app,
            " Custom Answer (Other) ",
            "Type your custom answer · Enter submit · Esc back to choices",
            ACCENT_AMBER,
        ),
        InputMode::ViewMemoryDetail => draw_memory_detail_modal(frame, app),
        InputMode::MemorySearch => {}
        InputMode::ConfirmDeleteMemory => draw_confirm_delete_memory_modal(frame, app),
        InputMode::ConfirmPromoteMemory => draw_confirm_promote_memory_modal(frame, app),
        InputMode::AttachFileInput => draw_text_input_modal(
            frame,
            app,
            if app.attach_for_chat {
                " Attach File to Chat "
            } else {
                " Attach File to Task "
            },
            "Paths separated by commas · Enter attach · Esc cancel",
            ACCENT_CYAN,
        ),
        InputMode::NewProposalCategory => draw_proposal_category_modal(frame, app),
        InputMode::NewProposalTitle => draw_text_input_modal(
            frame,
            app,
            " New [RSI] Proposal — Step 2/3: Title ",
            "Short title (e.g. 'Check auth expiry before runs') · Enter next · Esc back",
            ACCENT_MAGENTA,
        ),
        InputMode::NewProposalRule => draw_text_input_modal(
            frame,
            app,
            " New [RSI] Proposal — Step 3/3: Proposed Rule ",
            "Rule/guideline to append to target harness file · Enter queue · Esc back",
            ACCENT_MAGENTA,
        ),
        InputMode::NewGoldenTitle => draw_text_input_modal(
            frame,
            app,
            " New Golden Benchmark — Step 1/2: Title ",
            "Benchmark name (e.g. 'Workspace tests pass') · Enter next · Esc cancel",
            ACCENT_CYAN,
        ),
        InputMode::NewGoldenPrompt => draw_text_input_modal(
            frame,
            app,
            " New Golden Benchmark — Step 2/2: Verify Command ",
            "Shell command that must exit 0 during Shadow A/B Eval · Enter save · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::NewGoalTitle => draw_text_input_modal(
            frame,
            app,
            " New Goal — Title ",
            "Short label for this Goal · Enter next · Esc cancel",
            ACCENT_MAGENTA,
        ),
        InputMode::NewGoalObjective => draw_text_input_modal(
            frame,
            app,
            " New Goal — Objective ",
            "Describe the outcome this Goal should achieve · Enter next · Esc cancel",
            ACCENT_MAGENTA,
        ),
        InputMode::NewGoalScope => draw_text_input_modal(
            frame,
            app,
            " New Goal — Scope ",
            "What work is included? Optional · Enter next · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::NewGoalOutOfScope => draw_text_input_modal(
            frame,
            app,
            " New Goal — Out of Scope ",
            "What work is excluded? Optional · Enter next · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::NewGoalVerifyCmd => {
            let mode_label = if app.new_goal_start_immediately {
                "Action: [Save & start] (Tab switch to Save goal)"
            } else {
                "Action: [Save goal] — draft only (Tab switch to Save & start)"
            };
            let hint = if app.input_buffer.trim().is_empty() {
                format!(
                    "Not configured · manual or cmd · {}",
                    if app.new_goal_start_immediately {
                        "Start"
                    } else {
                        "Draft"
                    }
                )
            } else {
                format!(
                    "{mode_label} · Agent: {} · Enter confirm · Esc back",
                    app.chat_agent
                )
            };
            draw_text_input_modal(
                frame,
                app,
                " New Goal — Verify Command & Action ",
                &hint,
                ACCENT_MAGENTA,
            );
        }
        InputMode::EditGoalTitle => draw_text_input_modal(
            frame,
            app,
            " Edit Goal — Title ",
            "Short label for this Goal · Enter next · Esc cancel",
            ACCENT_MAGENTA,
        ),
        InputMode::EditGoalObjective => draw_text_input_modal(
            frame,
            app,
            " Edit Goal — Objective ",
            "Edit the intended outcome · Enter next · Esc cancel",
            ACCENT_MAGENTA,
        ),
        InputMode::EditGoalScope => draw_text_input_modal(
            frame,
            app,
            " Edit Goal — Scope ",
            "Edit included work · Enter next · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::EditGoalOutOfScope => draw_text_input_modal(
            frame,
            app,
            " Edit Goal — Out of Scope ",
            "Edit excluded work · Enter next · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::EditGoalVerifyCmd => draw_text_input_modal(
            frame,
            app,
            " Edit Goal — Verify Command ",
            "Update deterministic verify command · Enter save · Esc back",
            ACCENT_CYAN,
        ),
        InputMode::ConfirmDeleteGoal => draw_confirm_delete_goal_modal(frame, app),
        InputMode::GoalList => {
            let area = centered_rect(82, 74, frame.area());
            crate::goal_ui::draw_goal_list_modal(
                frame,
                &app.goals,
                app.selected_goal_idx,
                app.running_goal_id.as_deref(),
                area,
            );
        }
        InputMode::GoalDecision => {
            if let (Some(pinned), Some(goal)) = (&app.pinned_goal_decision, app.inspector_goal()) {
                let limits = app.inline_provider_limits(&goal.agent, &goal.model);
                if pinned.status.can_approve()
                    && (!app.show_goal_details || !goal_approval_is_current(goal, pinned))
                {
                    draw_compact_goal_approval(frame, goal, pinned, limits);
                } else {
                    let area = centered_rect(90, 86, frame.area());
                    let elapsed = app.goal_elapsed_label();
                    let view = crate::goal_ui::GoalInspectorView {
                        goal,
                        pinned,
                        verifications: &app.goal_verifications,
                        live_phase: app.goal_live_phase.as_deref(),
                        live_output: &app.goal_live_output,
                        worktree_diff: &app.goal_worktree_diff,
                        worktree_patch: &app.goal_worktree_patch,
                        show_code_diff: app.goal_show_code_diff,
                        diff_state: &app.goal_diff_state,
                        spinner: app.spinner_frame(),
                        pulse: app.pulse_bar(),
                        elapsed: &elapsed,
                        is_running: app.is_goal_running(),
                        scroll: app.goal_modal_scroll,
                        limits: &limits,
                    };
                    crate::goal_ui::draw_goal_inspector_modal(frame, &view, area);
                }
            }
        }
        InputMode::GoalCriteria => draw_goal_criteria_modal(frame, app),
        InputMode::GoalCriterionAdd => draw_text_input_modal(
            frame,
            app,
            if app.goal_criterion_editing {
                " Edit Acceptance Criterion "
            } else {
                " Add Acceptance Criterion "
            },
            if app.goal_criterion_editing {
                "Edit what must be true · Enter save · Esc cancel"
            } else {
                "Describe what must be true · Enter add · Esc cancel"
            },
            ACCENT_CYAN,
        ),
        InputMode::FilesGrep => draw_files_grep_modal(frame, app),
        InputMode::PlanEditor | InputMode::PlanStepEdit => {
            crate::plan_ui::draw_plan_editor_modal(frame, app);
        }
        InputMode::Normal
        | InputMode::ChatInput
        | InputMode::ChatThreads
        | InputMode::ViewOutput
        | InputMode::ViewLiveOutput
        | InputMode::FilesFilter
        | InputMode::FileEdit
        | InputMode::FileFind => {}
    }

    apply_mouse_selection_overlay(frame, app);
}

fn is_vertical_box_border(sym: &str) -> bool {
    matches!(
        sym,
        "│" | "┃" | "║" | "┌" | "┐" | "└" | "┘" | "├" | "┤" | "╭" | "╮" | "╰" | "╯"
    )
}

fn apply_mouse_selection_overlay(frame: &mut Frame<'_>, app: &App) {
    let Some((raw_a, raw_b)) = app.mouse_selection else {
        return;
    };
    if raw_a == raw_b {
        return;
    }
    let buf = frame.buffer_mut();
    let area = buf.area;
    if area.width == 0 || area.height == 0 {
        return;
    }
    let clamp = |(c, r): (u16, u16)| {
        (
            c.clamp(area.x, area.right().saturating_sub(1)),
            r.clamp(area.y, area.bottom().saturating_sub(1)),
        )
    };
    let a = clamp(raw_a);
    let b = clamp(raw_b);
    let ((c1, r1), (c2, r2)) = if (a.1, a.0) <= (b.1, b.0) {
        (a, b)
    } else {
        (b, a)
    };

    // Detect inner horizontal bounds of the pane where the selection started so
    // multi-line drags inside Chat/Output/Inspector never grab sidebar text or borders.
    let mut left_bound = area.x;
    for x in (area.x..c1).rev() {
        if let Some(cell) = buf.cell((x, r1))
            && is_vertical_box_border(cell.symbol())
        {
            left_bound = x.saturating_add(1);
            break;
        }
    }
    let mut right_bound = area.right().saturating_sub(1);
    for x in c1.saturating_add(1)..area.right() {
        if let Some(cell) = buf.cell((x, r1))
            && is_vertical_box_border(cell.symbol())
        {
            right_bound = x.saturating_sub(1);
            break;
        }
    }
    if left_bound > right_bound {
        left_bound = area.x;
        right_bound = area.right().saturating_sub(1);
    }

    let sel_bg = Color::Rgb(56, 86, 132);
    let mut lines_out: Vec<String> = Vec::new();
    for y in r1..=r2 {
        let row_start = if y == r1 {
            c1.max(left_bound)
        } else {
            left_bound
        };
        let row_end = if y == r2 {
            c2.min(right_bound)
        } else {
            right_bound
        };
        if row_start > row_end {
            lines_out.push(String::new());
            continue;
        }
        let mut line = String::new();
        for x in row_start..=row_end {
            if let Some(cell) = buf.cell_mut((x, y)) {
                let sym = cell.symbol().to_string();
                cell.set_bg(sel_bg);
                if !sym.is_empty() && !is_vertical_box_border(&sym) {
                    line.push_str(&sym);
                }
            }
        }
        lines_out.push(line.trim_end().to_string());
    }
    let extracted = lines_out.join("\n").trim_matches('\n').to_string();
    *app.selected_screen_text.borrow_mut() = extracted;
}

fn draw_header(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let quarantined = app.active_harness.as_ref().is_some_and(|h| h.quarantined);
    let project_name = app
        .active_project()
        .map(|p| p.name.as_str())
        .unwrap_or("default");

    let border_color = if quarantined {
        BORDER_DANGER
    } else {
        BORDER_MUTED
    };

    let mut spans = vec![
        Span::styled(
            " ◆ PILOTBOARD ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled("▸ ", Style::default().fg(ACCENT_GREEN)),
        Span::styled(
            project_name,
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
    ];

    if quarantined {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(
            " ⚠ QUARANTINED (press u to rollback) ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_RED)
                .add_modifier(Modifier::BOLD),
        ));
    }

    spans.push(Span::styled("    ", Style::default()));

    let mut tab_x = area.x.saturating_add(1).saturating_add(
        u16::try_from(spans.iter().map(Span::width).sum::<usize>()).unwrap_or(u16::MAX),
    );
    let tab_y = area.y.saturating_add(1);
    let tab_defs = [
        (ActiveTab::Board, "1", "Board"),
        (ActiveTab::RsiMetrics, "2", "Metrics"),
        (ActiveTab::Proposals, "3", "Proposals"),
        (ActiveTab::Memory, "4", "Memory"),
        (ActiveTab::Chat, "5", "Chat"),
        (ActiveTab::Files, "6", "Files"),
    ];
    let mut hit_map = app.ui_hit_map.borrow_mut();
    for (tab, key, label) in tab_defs {
        let active = app.active_tab == tab;
        let width = if active {
            let s = Span::styled(
                format!(" {key} {label} "),
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            );
            let w = u16::try_from(s.width()).unwrap_or(0);
            spans.push(s);
            w
        } else {
            let s1 = Span::styled(format!(" {key} "), Style::default().fg(TEXT_MUTED));
            let s2 = Span::styled(format!("{label} "), Style::default().fg(TEXT_SECONDARY));
            let w = u16::try_from(s1.width() + s2.width()).unwrap_or(0);
            spans.push(s1);
            spans.push(s2);
            w
        };
        if tab_y < area.y.saturating_add(area.height) && width > 0 {
            hit_map
                .header_tabs
                .push((tab, Rect::new(tab_x, tab_y, width, 1)));
        }
        tab_x = tab_x.saturating_add(width).saturating_add(1);
        spans.push(Span::raw(" "));
    }
    drop(hit_map);

    let header = Paragraph::new(Line::from(spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_color))
            .style(Style::default().fg(TEXT_PRIMARY)),
    );
    frame.render_widget(header, area);
}

fn split_workspace_sidebar(area: Rect) -> [Rect; 2] {
    Layout::horizontal([
        Constraint::Length(24.min(area.width / 3)),
        Constraint::Min(0),
    ])
    .areas(area)
}

fn draw_board_tab(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let board_area = if app.sidebar_collapsed {
        area
    } else {
        let [sidebar, board] = split_workspace_sidebar(area);
        draw_projects_sidebar(frame, app, sidebar);
        board
    };

    let board_area = if let Some(goal) = app.active_goal() {
        let limits = app.inline_provider_limits(&goal.agent, &goal.model);
        let quota_width = Span::raw(limits.as_str()).width();
        let own_row = board_area.height >= 12
            && (quota_width..quota_width + 45).contains(&usize::from(board_area.width));
        let [heading, quota_row, board] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::from(own_row)),
            Constraint::Min(0),
        ])
        .areas(board_area);
        let (banner, quota) = if own_row {
            (heading, Some(quota_row))
        } else {
            split_limits_line(heading, &limits, 45)
        };
        let elapsed = app.goal_elapsed_label();
        let banner_view = crate::goal_ui::GoalBannerView {
            goal,
            total_goals: app.goals.len(),
            live_phase: app.goal_live_phase.as_deref(),
            spinner: app.spinner_frame(),
            pulse: app.pulse_bar(),
            elapsed: &elapsed,
        };
        crate::goal_ui::draw_goal_banner(frame, &banner_view, banner);
        render_limits_line(frame, quota, limits);
        board
    } else {
        board_area
    };

    if matches!(
        app.input_mode,
        InputMode::ViewOutput | InputMode::RunHistory | InputMode::ViewLiveOutput
    ) {
        draw_task_transcript(frame, app, board_area);
        return;
    }

    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(55), Constraint::Percentage(45)])
        .split(board_area);

    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
        ])
        .split(vertical[0]);

    let col_accents = [
        ("○", TEXT_SECONDARY),
        ("◐", ACCENT_AMBER),
        ("◎", ACCENT_CYAN),
        ("✓", ACCENT_GREEN),
    ];

    for (idx, status) in TaskStatus::ALL.iter().enumerate() {
        let col_tasks = app.tasks_in_col(idx);
        let is_active_col = app.board_focus == BoardFocus::Board && idx == app.selected_col;
        let (dot, accent) = col_accents[idx];
        let inner_h_usize = usize::from(cols[idx].height.saturating_sub(2));
        let visible_cards = (inner_h_usize / 2).max(1);
        let max_start = col_tasks.len().saturating_sub(visible_cards);
        let start_row = if is_active_col {
            app.selected_row
                .saturating_add(1)
                .saturating_sub(visible_cards)
                .min(max_start)
        } else {
            0
        };
        let visible_slice = col_tasks
            .get(start_row..)
            .unwrap_or_default()
            .get(..visible_cards.min(col_tasks.len().saturating_sub(start_row)))
            .unwrap_or_default();

        let items: Vec<ListItem<'_>> = if col_tasks.is_empty() {
            vec![ListItem::new(Line::from(Span::styled(
                "No tasks",
                Style::default().fg(TEXT_MUTED),
            )))]
        } else {
            visible_slice
                .iter()
                .enumerate()
                .map(|(offset, task)| {
                    let row_idx = start_row + offset;
                    let is_selected = is_active_col && row_idx == app.selected_row;
                    let row_bg = if is_selected {
                        SURFACE_CARD_ACTIVE
                    } else {
                        Color::Reset
                    };
                    let marker = if is_selected { "▌ " } else { "  " };
                    let marker_color = if is_selected {
                        ACCENT_PRIMARY
                    } else {
                        TEXT_MUTED
                    };

                    let mut title_spans = vec![Span::styled(
                        marker,
                        Style::default().fg(marker_color).bg(row_bg),
                    )];
                    if task.kind == TaskKind::Rsi {
                        title_spans.push(Span::styled(
                            "RSI ",
                            Style::default()
                                .fg(SURFACE_MODAL)
                                .bg(ACCENT_MAGENTA)
                                .add_modifier(Modifier::BOLD),
                        ));
                        title_spans.push(Span::styled(" ", Style::default().bg(row_bg)));
                    }
                    title_spans.push(Span::styled(
                        task.title.clone(),
                        Style::default()
                            .fg(TEXT_PRIMARY)
                            .bg(row_bg)
                            .add_modifier(if is_selected {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ));

                    let base_meta = if task.model.is_empty() {
                        format!("  {} · {}", task.assigned_agent, task.role)
                    } else {
                        format!("  {}:{} · {}", task.assigned_agent, task.model, task.role)
                    };
                    let mut meta_label = if task.skill.is_empty() {
                        base_meta
                    } else {
                        format!("{base_meta} · ⚡{}", task.skill)
                    };
                    if app.is_task_queued(&task.id) {
                        meta_label.insert_str(0, "Queued · ");
                    } else if app.is_task_running(&task.id) {
                        meta_label.insert_str(0, "Running · ");
                    }
                    let (sub_done, sub_total) = app.subtask_counts(&task.id);
                    if sub_total > 0 {
                        let pipe_tag = match &app.active_subtask_pipeline {
                            Some(p) if p.parent_task_id == task.id => match p.phase {
                                crate::subtask_pipeline::PipelinePhase::ExecutingSubtask {
                                    ..
                                } => " ●",
                                crate::subtask_pipeline::PipelinePhase::ReviewingSubtask {
                                    ..
                                } => " ◎",
                                crate::subtask_pipeline::PipelinePhase::FinalIntegrationReview => {
                                    " ◎"
                                }
                            },
                            _ => "",
                        };
                        meta_label = format!(
                            "  ↳ {sub_done}/{sub_total}{pipe_tag} · {}",
                            meta_label.trim_start()
                        );
                    }
                    if !task.attachments.is_empty() {
                        meta_label.push_str(&format!(" · 📎{}", task.attachments.len()));
                    }
                    let meta_line = Line::from(Span::styled(
                        meta_label,
                        Style::default().fg(TEXT_MUTED).bg(row_bg),
                    ));

                    ListItem::new(vec![Line::from(title_spans), meta_line])
                })
                .collect()
        };

        let border_color = if is_active_col {
            BORDER_FOCUS
        } else {
            BORDER_MUTED
        };
        let above = start_row;
        let below = col_tasks
            .len()
            .saturating_sub(start_row + visible_slice.len());
        let mut col_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border_color))
            .padding(Padding::horizontal(1))
            .title(Line::from(vec![
                Span::styled(format!(" {dot} "), Style::default().fg(accent)),
                Span::styled(
                    status.label(),
                    Style::default()
                        .fg(if is_active_col {
                            TEXT_PRIMARY
                        } else {
                            TEXT_SECONDARY
                        })
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" ({}) ", col_tasks.len()),
                    Style::default().fg(TEXT_MUTED),
                ),
            ]));
        if above > 0 || below > 0 {
            let mut parts = Vec::new();
            if above > 0 {
                parts.push(format!("↑{above}"));
            }
            if below > 0 {
                parts.push(format!("↓{below}"));
            }
            col_block = col_block.title_bottom(Line::from(Span::styled(
                format!(" {} ", parts.join(" · ")),
                Style::default().fg(TEXT_MUTED),
            )));
        }
        let list = List::new(items).block(col_block);
        {
            let mut hit_map = app.ui_hit_map.borrow_mut();
            hit_map.board_columns[idx] = Some(cols[idx]);
            let inner_x = cols[idx].x.saturating_add(1);
            let inner_y = cols[idx].y.saturating_add(1);
            let inner_w = cols[idx].width.saturating_sub(2);
            let inner_h = cols[idx].height.saturating_sub(2);
            for offset in 0..visible_slice.len() {
                let row_idx = start_row + offset;
                let card_y = inner_y.saturating_add(u16::try_from(offset * 2).unwrap_or(u16::MAX));
                if card_y >= inner_y.saturating_add(inner_h) {
                    break;
                }
                let card_h = 2.min(inner_y.saturating_add(inner_h).saturating_sub(card_y));
                hit_map.board_cards.push((
                    idx,
                    row_idx,
                    Rect::new(inner_x, card_y, inner_w, card_h),
                ));
            }
        }
        frame.render_widget(list, cols[idx]);
    }

    app.ui_hit_map.borrow_mut().board_output_preview = Some(vertical[1]);
    draw_output_preview(frame, app, vertical[1]);
}

/// Estimates total visual rows after wrapping `lines` into `width` terminal columns.
fn visual_line_count(lines: &[Line<'_>], width: usize) -> usize {
    let w = width.max(1);
    lines
        .iter()
        .map(|line| {
            let line_w = line.width();
            if line_w == 0 { 1 } else { line_w.div_ceil(w) }
        })
        .sum()
}

fn draw_output_preview(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let show_live = app.is_selected_task_running();
    let raw_output = app.active_output_text();
    let detail_text = if !raw_output.is_empty() {
        Cow::Borrowed(raw_output)
    } else if show_live {
        Cow::Owned(format!(
            "{}\nEnter view live log · x stop",
            app.task_activity_label()
        ))
    } else if let Some(task) = app.selected_task() {
        let model_label = if task.model.is_empty() {
            "default"
        } else {
            task.model.as_str()
        };
        let skill_label = if task.skill.is_empty() {
            "none (press S to attach skill)"
        } else {
            task.skill.as_str()
        };
        let files_label = if task.attachments.is_empty() {
            "none (press f to attach file)".to_string()
        } else {
            App::format_attachment_chips(&task.attachments, 3)
        };
        let (sub_done, sub_total) = app.subtask_counts(task.id.as_str());
        let subtask_line = if sub_total > 0 {
            format!(
                "\n- **Sub-tasks:** `{sub_done}/{sub_total}` Done (`T` manage order · `r` run supervised pipeline)"
            )
        } else {
            "\n- **Sub-tasks:** `none` (press `T` to add ordered sub-tasks)".to_string()
        };
        Cow::Owned(format!(
            "### {}\n- **Agent:** `{}`  ·  **Model:** `{}`  ·  **Skill:** `{}`  ·  **Role:** `{}`\n- **Files:** `{}`{}\n{}",
            task.title,
            task.assigned_agent,
            model_label,
            skill_label,
            task.role,
            files_label,
            subtask_line,
            task.description
        ))
    } else {
        Cow::Borrowed(
            "Press `n` to create a task, `P` for New Project, `s` to focus Projects Sidebar, or `?` for all shortcuts.",
        )
    };

    let output_is_error = !show_live && !raw_output.is_empty() && is_error_text(raw_output);
    let gutter = if output_is_error { 6 } else { 4 };
    let inner_width = usize::from(area.width.saturating_sub(gutter)).max(1);
    let mut layout = app.output_layout.borrow_mut();
    let empty_context = crate::markdown::OutputContext::default();
    let prefix = app.active_output_context().unwrap_or(&empty_context);
    let rendered_lines = layout.rows(&detail_text, inner_width, !raw_output.is_empty(), prefix);
    let line_count = rendered_lines.len();
    let inner_height = usize::from(area.height.saturating_sub(2)).max(1);
    let auto_scroll = line_count.saturating_sub(inner_height);

    let (title_line, border_color) = if show_live {
        (
            Line::from(vec![
                Span::styled(
                    " TASK RUNNING ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(BORDER_LIVE)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" · {} elapsed ", app.elapsed_label()),
                    Style::default().fg(BORDER_LIVE),
                ),
            ]),
            BORDER_LIVE,
        )
    } else if output_is_error {
        (
            Line::from(vec![
                Span::styled(
                    " ✖ ERROR ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_RED)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!(" · {line_count} lines · Enter/o read log "),
                    Style::default().fg(ACCENT_RED),
                ),
            ]),
            BORDER_DANGER,
        )
    } else {
        (
            Line::from(vec![
                Span::styled(
                    " Output Preview ",
                    Style::default()
                        .fg(TEXT_PRIMARY)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("· {line_count} lines · Enter/o read log "),
                    Style::default().fg(TEXT_MUTED),
                ),
            ]),
            BORDER_MUTED,
        )
    };

    let mut preview_lines = rendered_lines[auto_scroll..].to_vec();
    if output_is_error {
        let error_style = Style::default().fg(ACCENT_RED);
        for line in &mut preview_lines {
            line.style = error_style;
            line.spans.insert(0, Span::styled("┃ ", error_style));
        }
    }
    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().fg(TEXT_PRIMARY))
        .padding(Padding::horizontal(1))
        .title(title_line);
    let limits = app
        .task_limits_target()
        .map(|(agent, model)| app.inline_provider_limits(agent, model));
    if show_live {
        let activity = format!(" {} · Enter read log ", app.task_activity_label());
        let quota_width = limits
            .as_ref()
            .map_or(0, |text| Span::raw(text.as_str()).width());
        if quota_width == 0
            || Span::raw(activity.as_str()).width() + quota_width + 3 <= usize::from(area.width)
        {
            block = block.title_bottom(activity);
        }
    }
    if let Some(limits) = limits
        && Span::raw(limits.as_str()).width() + 3 <= usize::from(area.width)
    {
        block = block.title_bottom(quota_title(limits));
    }
    let output = Paragraph::new(preview_lines).block(block);
    frame.render_widget(output, area);
}

fn draw_projects_sidebar(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let focused = app.board_focus == BoardFocus::Sidebar;
    let items: Vec<ListItem<'_>> = app
        .projects
        .iter()
        .enumerate()
        .map(|(idx, proj)| {
            let is_active = proj.id == app.active_project_id;
            let is_cursor = focused && idx == app.selected_project_idx;
            let prefix = if is_active { "▸ " } else { "  " };
            let bg = if is_cursor {
                SURFACE_CARD_ACTIVE
            } else {
                Color::Reset
            };
            let fg = if is_cursor {
                ACCENT_CYAN
            } else if is_active {
                ACCENT_GREEN
            } else {
                TEXT_SECONDARY
            };
            let style = Style::default()
                .fg(fg)
                .bg(bg)
                .add_modifier(if is_active || is_cursor {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                });
            ListItem::new(Line::from(Span::styled(
                format!("{prefix}{}", proj.name),
                style,
            )))
        })
        .collect();

    let sidebar = List::new(items).block(theme::panel_block(" Projects (s/P) ", focused));
    {
        let mut hit_map = app.ui_hit_map.borrow_mut();
        hit_map.projects_sidebar = Some(area);
        let inner_x = area.x.saturating_add(1);
        let inner_y = area.y.saturating_add(1);
        let inner_w = area.width.saturating_sub(2);
        let inner_h = area.height.saturating_sub(2);
        for idx in 0..app.projects.len() {
            let row_y = inner_y.saturating_add(u16::try_from(idx).unwrap_or(u16::MAX));
            if row_y >= inner_y.saturating_add(inner_h) {
                break;
            }
            hit_map
                .project_rows
                .push((idx, Rect::new(inner_x, row_y, inner_w, 1)));
        }
    }
    frame.render_widget(sidebar, area);
}

fn format_human_duration_ms(ms: f64) -> String {
    let total_ms = ms.max(0.0).round() as u64;
    if total_ms < 1000 {
        return format!("{total_ms}ms");
    }
    let total_secs = total_ms / 1000;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    if mins >= 60 {
        let hrs = mins / 60;
        let rem_mins = mins % 60;
        format!("{hrs}h {rem_mins:02}m")
    } else if mins > 0 {
        format!("{mins}m {secs:02}s")
    } else {
        format!("{secs}s")
    }
}

fn mini_bar(ratio: f64, width: usize) -> String {
    let clamped = ratio.clamp(0.0, 1.0);
    let filled = (clamped * width as f64).round() as usize;
    let filled = filled.min(width);
    format!("{}{}", "▓".repeat(filled), "░".repeat(width - filled))
}

fn relative_age_label(dt: chrono::DateTime<chrono::Utc>) -> String {
    let secs = chrono::Utc::now()
        .signed_duration_since(dt)
        .num_seconds()
        .max(0);
    if secs < 60 {
        format!("{secs}s ago")
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else {
        format!("{}d ago", secs / 86400)
    }
}

fn draw_metrics_tab(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let wide = area.width >= 96;
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(if wide { 11 } else { 12 }),
            Constraint::Min(6),
        ])
        .split(area);

    // 1. Top KPI Strip
    let total_runs = app.metrics.total_runs;
    let overall_first_pass = if total_runs == 0 {
        0.0
    } else {
        let weighted: f64 = app
            .metrics
            .by_agent
            .iter()
            .map(|r| r.first_pass_rate * r.total_runs as f64)
            .sum();
        weighted / total_runs as f64
    };
    let pass_color = if total_runs == 0 {
        TEXT_MUTED
    } else if overall_first_pass >= 0.7 {
        ACCENT_GREEN
    } else if overall_first_pass >= 0.35 {
        ACCENT_AMBER
    } else {
        ACCENT_RED
    };
    let retry_color = if app.metrics.avg_retries_per_task <= 1.5 {
        ACCENT_GREEN
    } else if app.metrics.avg_retries_per_task <= 3.0 {
        ACCENT_AMBER
    } else {
        ACCENT_RED
    };
    let harness_tag = app
        .active_harness
        .as_ref()
        .map(|h| h.version_tag.as_str())
        .unwrap_or("v1");
    let quota_summary = app.inline_provider_limits(&app.chat_agent, &app.chat_model);
    let project_name = app
        .active_project()
        .map(|p| p.name.as_str())
        .unwrap_or("default");

    let kpi_line = Line::from(vec![
        Span::styled("RUNS ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            format!("{total_runs}"),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("   │   ", Style::default().fg(BORDER_MUTED)),
        Span::styled("1ST-PASS ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            format!(
                "{:.0}% {} ",
                overall_first_pass * 100.0,
                mini_bar(overall_first_pass, 6)
            ),
            Style::default().fg(pass_color).add_modifier(Modifier::BOLD),
        ),
        Span::styled("  │   ", Style::default().fg(BORDER_MUTED)),
        Span::styled("AVG RETRIES ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            format!("{:.1}", app.metrics.avg_retries_per_task),
            Style::default()
                .fg(retry_color)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("   │   ", Style::default().fg(BORDER_MUTED)),
        Span::styled(
            format!("HARNESS {harness_tag}"),
            Style::default().fg(ACCENT_CYAN),
        ),
        Span::styled("   │   ", Style::default().fg(BORDER_MUTED)),
        Span::styled(quota_summary, Style::default().fg(TEXT_SECONDARY)),
    ]);
    let kpi_bar = Paragraph::new(kpi_line).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(BORDER_MUTED))
            .padding(Padding::horizontal(1))
            .title(format!(" Overview · {project_name} "))
            .title_style(
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
    );
    frame.render_widget(kpi_bar, outer[0]);

    // 2. Middle Row: Agent Performance (left) + Failure Breakdown & Routing (right)
    let (perf_area, right_area) = if wide {
        let mid = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
            .split(outer[1]);
        (mid[0], Some(mid[1]))
    } else {
        (outer[1], None)
    };

    let show_cost = app.metrics.by_agent.iter().any(|r| r.avg_cost_usd > 0.0005);
    let recommended_agents: std::collections::HashSet<(&str, &str)> = app
        .metrics
        .routing_scoreboard
        .iter()
        .filter(|r| r.recommended)
        .map(|r| (r.agent.as_str(), r.role.as_str()))
        .collect();

    let header_cells: Vec<&str> = if show_cost {
        vec![
            "Agent", "Role", "Runs", "1st-Pass", "Retries", "Avg Time", "Avg $",
        ]
    } else {
        vec!["Agent", "Role", "Runs", "1st-Pass", "Retries", "Avg Time"]
    };
    let header = Row::new(header_cells)
        .style(
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        )
        .bottom_margin(0);

    let rows: Vec<Row<'_>> = app
        .metrics
        .by_agent
        .iter()
        .map(|row| {
            let is_rec = recommended_agents.contains(&(row.agent.as_str(), row.role.as_str()));
            let star = if is_rec { "★ " } else { "  " };
            let agent_model = if row.model.is_empty() {
                format!("{star}{}", row.agent)
            } else {
                format!("{star}{}:{}", row.agent, row.model)
            };
            let pass_pct = format!(
                "{:>3.0}% {}",
                row.first_pass_rate * 100.0,
                mini_bar(row.first_pass_rate, 5)
            );
            let time_str = format_human_duration_ms(row.avg_duration_ms);
            let mut cells = vec![
                Cell::from(agent_model),
                Cell::from(row.role.as_str()),
                Cell::from(row.total_runs.to_string()),
                Cell::from(pass_pct),
                Cell::from(format!("{:.1}", row.avg_attempts)),
                Cell::from(time_str),
            ];
            if show_cost {
                cells.push(Cell::from(format!("${:.3}", row.avg_cost_usd)));
            }
            Row::new(cells).style(if is_rec {
                Style::default()
                    .fg(ACCENT_GREEN)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT_PRIMARY)
            })
        })
        .collect();

    let widths: Vec<Constraint> = if show_cost {
        vec![
            Constraint::Percentage(22),
            Constraint::Percentage(15),
            Constraint::Percentage(8),
            Constraint::Percentage(18),
            Constraint::Percentage(11),
            Constraint::Percentage(14),
            Constraint::Percentage(12),
        ]
    } else {
        vec![
            Constraint::Percentage(24),
            Constraint::Percentage(17),
            Constraint::Percentage(9),
            Constraint::Percentage(21),
            Constraint::Percentage(12),
            Constraint::Percentage(17),
        ]
    };

    let mut perf_block = theme::panel_block(" Agent / Role Performance ", false);
    if app.metrics.avg_retries_per_task >= 3.0 && total_runs > 0 {
        perf_block = perf_block.title_bottom(Line::from(Span::styled(
            " Tip: High retry rate — press [R] Retro to propose harness fixes ",
            Style::default().fg(ACCENT_AMBER),
        )));
    }
    let table = Table::new(rows, widths).header(header).block(perf_block);
    frame.render_widget(table, perf_area);

    if let Some(r_area) = right_area {
        let mut right_lines: Vec<Line<'static>> = Vec::new();
        right_lines.push(Line::from(Span::styled(
            "Top Failure Tags",
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        )));
        let total_fail_tags: u64 = app.metrics.top_failures.iter().map(|f| f.count).sum();
        if app.metrics.top_failures.is_empty() {
            right_lines.push(Line::from(Span::styled(
                "  No failure tags recorded yet.",
                Style::default().fg(TEXT_MUTED),
            )));
        } else {
            for f in app.metrics.top_failures.iter().take(3) {
                let ratio = if total_fail_tags == 0 {
                    0.0
                } else {
                    f.count as f64 / total_fail_tags as f64
                };
                right_lines.push(Line::from(vec![
                    Span::styled(
                        format!("  {:<16} ", f.failure_tag.as_str()),
                        Style::default().fg(ACCENT_RED),
                    ),
                    Span::styled(
                        format!("{} ", mini_bar(ratio, 8)),
                        Style::default().fg(ACCENT_RED),
                    ),
                    Span::styled(
                        format!("{}x ({:.0}%)", f.count, ratio * 100.0),
                        Style::default().fg(TEXT_PRIMARY),
                    ),
                ]));
            }
        }
        right_lines.push(Line::from(""));
        right_lines.push(Line::from(Span::styled(
            "Agent Routing Scoreboard",
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        )));
        if app.metrics.routing_scoreboard.is_empty() {
            right_lines.push(Line::from(Span::styled(
                "  Run tasks to compute agent recommendations.",
                Style::default().fg(TEXT_MUTED),
            )));
        } else {
            for r in app.metrics.routing_scoreboard.iter().take(3) {
                let badge = if r.recommended { "★ " } else { "  " };
                let stat_hint = app
                    .metrics
                    .by_agent
                    .iter()
                    .find(|a| a.agent == r.agent && a.role == r.role)
                    .map(|a| {
                        format!(
                            "{:.0}% pass · {:.1} retries · {}",
                            a.first_pass_rate * 100.0,
                            a.avg_attempts,
                            format_human_duration_ms(a.avg_duration_ms)
                        )
                    })
                    .unwrap_or_default();
                let style = if r.recommended {
                    Style::default()
                        .fg(ACCENT_GREEN)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(TEXT_SECONDARY)
                };
                right_lines.push(Line::from(vec![
                    Span::styled(format!("  {badge}{}: {}  ", r.role, r.agent), style),
                    Span::styled(stat_hint, Style::default().fg(TEXT_MUTED)),
                ]));
            }
        }
        let right_panel = Paragraph::new(right_lines)
            .wrap(Wrap { trim: false })
            .block(theme::panel_block(" Failures & Routing ", false));
        frame.render_widget(right_panel, r_area);
    }

    // 3. Bottom Row: Interactive Recent Runs list
    let runs = app.filtered_metrics_runs();
    let filter_badge = if app.metrics_failed_only {
        "Failed only"
    } else {
        "All"
    };
    let runs_block = theme::panel_block(
        format!(
            " Recent Runs ({}) · Filter: {filter_badge} (f) · Enter open Task ",
            runs.len()
        ),
        true,
    );
    let inner_h = usize::from(runs_block.inner(outer[2]).height).max(1);
    let scroll = app.metrics_selected_run.saturating_sub(inner_h / 2);
    let run_lines: Vec<Line<'static>> = if runs.is_empty() {
        vec![Line::from(Span::styled(
            if app.metrics_failed_only {
                "No failed runs in this project (press f to show All)."
            } else {
                "No task runs recorded yet for this project."
            },
            Style::default().fg(TEXT_MUTED),
        ))]
    } else {
        runs.get(scroll..)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .take(inner_h)
            .map(|(offset, row)| {
                let idx = scroll + offset;
                let sel = idx == app.metrics_selected_run;
                let bg = if sel {
                    SURFACE_CARD_ACTIVE
                } else {
                    Color::Reset
                };
                let (icon, icon_color) = match row.run.status {
                    aiboard_core::RunStatus::Running => ("●", BORDER_LIVE),
                    aiboard_core::RunStatus::Passed => ("✓", ACCENT_GREEN),
                    aiboard_core::RunStatus::Failed => ("✖", ACCENT_RED),
                    aiboard_core::RunStatus::Timeout => ("⏱", ACCENT_AMBER),
                    aiboard_core::RunStatus::Cancelled => ("⊘", TEXT_MUTED),
                    aiboard_core::RunStatus::Unavailable => ("!", ACCENT_RED),
                };
                let title: String = row.task_title.chars().take(38).collect();
                let dur = format_human_duration_ms(row.run.duration_ms as f64);
                let tag = row.failure_tag.as_deref().unwrap_or("—");
                let age = relative_age_label(row.run.started_at);
                Line::from(vec![
                    Span::styled(
                        if sel { "▸ " } else { "  " },
                        Style::default().fg(ACCENT_CYAN).bg(bg),
                    ),
                    Span::styled(
                        format!("{icon} "),
                        Style::default()
                            .fg(icon_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{title:<38} "),
                        Style::default()
                            .fg(if sel { ACCENT_CYAN } else { TEXT_PRIMARY })
                            .bg(bg)
                            .add_modifier(if sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(
                        format!("{:<8} ", row.run.agent),
                        Style::default().fg(ACCENT_PRIMARY).bg(bg),
                    ),
                    Span::styled(
                        format!("{dur:>7}  "),
                        Style::default().fg(TEXT_PRIMARY).bg(bg),
                    ),
                    Span::styled(
                        format!("#{:<2} ", row.run.attempt),
                        Style::default().fg(TEXT_MUTED).bg(bg),
                    ),
                    Span::styled(
                        format!("{tag:<14} "),
                        Style::default()
                            .fg(if tag == "—" { TEXT_MUTED } else { ACCENT_RED })
                            .bg(bg),
                    ),
                    Span::styled(age, Style::default().fg(TEXT_MUTED).bg(bg)),
                ])
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(run_lines).block(runs_block), outer[2]);
}

fn truncate_with_ellipsis(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let keep = max_chars.saturating_sub(1);
        let cut: String = prefix.chars().take(keep).collect();
        format!("{cut}…")
    } else {
        prefix
    }
}

fn proposal_status_badge(status: ProposalStatus) -> (&'static str, &'static str, Color) {
    match status {
        ProposalStatus::Pending => ("○", "Pending", ACCENT_AMBER),
        ProposalStatus::Approved => ("✓", "Approved", ACCENT_GREEN),
        ProposalStatus::Promoted => ("✓", "Promoted", ACCENT_GREEN),
        ProposalStatus::Rejected => ("✖", "Rejected", ACCENT_RED),
        ProposalStatus::RolledBack => ("↺", "Rolled Back", ACCENT_CYAN),
    }
}

fn diff_change_counts(unified_diff: &str) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for line in unified_diff.lines() {
        if line.starts_with('+') && !line.starts_with("+++") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            removed += 1;
        }
    }
    (added, removed)
}

fn draw_proposals_tab(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(8)])
        .split(area);

    // 1. Top RSI Health & Status Strip
    let pending_cnt = app
        .proposals
        .iter()
        .filter(|p| p.status == ProposalStatus::Pending)
        .count();
    let promoted_cnt = app
        .proposals
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                ProposalStatus::Approved | ProposalStatus::Promoted
            )
        })
        .count();
    let rejected_cnt = app
        .proposals
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                ProposalStatus::Rejected | ProposalStatus::RolledBack
            )
        })
        .count();
    let harness_tag = app
        .active_harness
        .as_ref()
        .map(|h| h.version_tag.as_str())
        .unwrap_or("none");
    let quarantined = app.active_harness.as_ref().is_some_and(|h| h.quarantined);
    let golden_len = app.golden_tasks.len();

    let mut summary_spans = vec![
        Span::styled(
            " RSI LOOP ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_MAGENTA)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw("  "),
        Span::styled("Harness ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            harness_tag,
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
        if quarantined {
            Span::styled(
                " QUARANTINED ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_RED)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled("● Healthy", Style::default().fg(ACCENT_GREEN))
        },
        Span::styled("  ·  ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            format!("○ {pending_cnt} Pending"),
            Style::default()
                .fg(if pending_cnt > 0 {
                    ACCENT_AMBER
                } else {
                    TEXT_MUTED
                })
                .add_modifier(if pending_cnt > 0 {
                    Modifier::BOLD
                } else {
                    Modifier::empty()
                }),
        ),
        Span::styled("  ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            format!("✓ {promoted_cnt} Promoted"),
            Style::default().fg(ACCENT_GREEN),
        ),
        Span::styled("  ", Style::default().fg(TEXT_MUTED)),
        Span::styled(
            format!("✖ {rejected_cnt} Rejected"),
            Style::default().fg(if rejected_cnt > 0 {
                ACCENT_RED
            } else {
                TEXT_MUTED
            }),
        ),
    ];
    if area.width >= 96 {
        summary_spans.push(Span::styled("  ·  ", Style::default().fg(TEXT_MUTED)));
        if golden_len == 0 {
            summary_spans.push(Span::styled(
                "Golden: 0 (g: add)",
                Style::default().fg(ACCENT_AMBER),
            ));
        } else {
            summary_spans.push(Span::styled(
                format!("Golden: {golden_len}"),
                Style::default().fg(ACCENT_CYAN),
            ));
        }
    }
    summary_spans.push(Span::styled("  ·  ", Style::default().fg(TEXT_MUTED)));
    summary_spans.push(Span::styled(
        format!(" Filter: {} (f) ", app.proposal_filter.label()),
        Style::default()
            .fg(SURFACE_MODAL)
            .bg(ACCENT_PRIMARY)
            .add_modifier(Modifier::BOLD),
    ));

    let summary_bar = Paragraph::new(Line::from(summary_spans)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(if quarantined {
                BORDER_DANGER
            } else {
                BORDER_MUTED
            }))
            .padding(Padding::horizontal(1)),
    );
    frame.render_widget(summary_bar, vertical[0]);

    // 2. Responsive main body
    let wide = area.width >= 96;
    let (list_area, history_area, right_area) = if wide {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
            .split(vertical[1]);
        let history_h = if vertical[1].height >= 20 { 10 } else { 7 };
        let left_rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(8), Constraint::Length(history_h)])
            .split(cols[0]);
        (left_rows[0], Some(left_rows[1]), cols[1])
    } else {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(vertical[1]);
        (rows[0], None, rows[1])
    };

    // 2a. Left-top: Proposals List (scrollable window around selected_proposal)
    let filtered = app.filtered_proposals();
    let list_inner_w = list_area.width.saturating_sub(4) as usize;
    let visible_slots = ((list_area.height.saturating_sub(2)) / 2).max(1) as usize;
    let selected_idx = app.selected_proposal.min(filtered.len().saturating_sub(1));
    let win_start = if filtered.len() <= visible_slots {
        0
    } else {
        selected_idx
            .saturating_sub(visible_slots / 2)
            .min(filtered.len().saturating_sub(visible_slots))
    };
    let win_end = (win_start + visible_slots).min(filtered.len());

    let items: Vec<ListItem<'_>> = if filtered.is_empty() {
        vec![
            ListItem::new(Span::styled(
                if app.proposals.is_empty() {
                    "No [RSI] proposals queued yet."
                } else {
                    "No proposals match the active filter (press `f` to cycle)."
                },
                Style::default().fg(TEXT_PRIMARY),
            )),
            ListItem::new(Line::from("")),
            ListItem::new(Line::from(vec![
                Span::styled(
                    " [n] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_MAGENTA)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " Create manual [RSI] proposal",
                    Style::default().fg(TEXT_SECONDARY),
                ),
            ])),
            ListItem::new(Line::from(vec![
                Span::styled(
                    " [R] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " Run Retrospective on failed runs",
                    Style::default().fg(TEXT_SECONDARY),
                ),
            ])),
            ListItem::new(Line::from(vec![
                Span::styled(
                    " [g] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_GREEN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    " Add Golden Replay Benchmark",
                    Style::default().fg(TEXT_SECONDARY),
                ),
            ])),
        ]
    } else {
        filtered
            .get(win_start..win_end)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .map(|(offset, prop)| {
                let idx = win_start + offset;
                let is_sel = idx == selected_idx;
                let bg = if is_sel {
                    SURFACE_CARD_ACTIVE
                } else {
                    Color::Reset
                };
                let (icon, status_label, status_color) = proposal_status_badge(prop.status);
                let (eval_label, eval_color) = match prop.eval_status {
                    EvalStatus::Passed => ("✓ passed", ACCENT_GREEN),
                    EvalStatus::Regressed => ("✖ regressed", ACCENT_RED),
                    EvalStatus::NotRun => ("· not run", TEXT_MUTED),
                };
                let title_budget = list_inner_w.saturating_sub(status_label.len() + 8).max(12);
                let title_short = truncate_with_ellipsis(&prop.title, title_budget);
                ListItem::new(vec![
                    Line::from(vec![
                        Span::styled(
                            if is_sel { "▌ " } else { "  " },
                            Style::default().fg(ACCENT_PRIMARY).bg(bg),
                        ),
                        Span::styled(
                            format!("{icon} "),
                            Style::default()
                                .fg(status_color)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            title_short,
                            Style::default()
                                .fg(TEXT_PRIMARY)
                                .bg(bg)
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            format!("  {status_label}"),
                            Style::default().fg(status_color).bg(bg),
                        ),
                    ]),
                    Line::from(vec![
                        Span::styled("    ", Style::default().bg(bg)),
                        Span::styled(
                            prop.category.as_str(),
                            Style::default().fg(ACCENT_MAGENTA).bg(bg),
                        ),
                        Span::styled(" · ", Style::default().fg(TEXT_MUTED).bg(bg)),
                        Span::styled(eval_label, Style::default().fg(eval_color).bg(bg)),
                        Span::styled(
                            format!(
                                " · {}x {}",
                                prop.recurrence_count,
                                prop.failure_tag.as_str()
                            ),
                            Style::default().fg(TEXT_MUTED).bg(bg),
                        ),
                    ]),
                ])
            })
            .collect()
    };

    let list_title = format!(
        " [RSI] Proposals ({}/{}) ",
        filtered.len(),
        app.proposals.len()
    );
    let list = List::new(items).block(theme::panel_block(list_title, true));
    frame.render_widget(list, list_area);

    // 2b. Left-bottom: Harness History & Golden Benchmarks (fills empty bottom-left)
    if let Some(h_area) = history_area {
        let h_inner_w = h_area.width.saturating_sub(4) as usize;
        let mut h_lines: Vec<Line<'_>> = Vec::new();
        let max_versions = if h_area.height >= 10 { 3 } else { 2 };
        if app.harness_versions.is_empty() {
            h_lines.push(Line::from(Span::styled(
                "No harness versions recorded yet.",
                Style::default().fg(TEXT_MUTED),
            )));
        } else {
            for ver in app.harness_versions.iter().take(max_versions) {
                let marker = if ver.active { "▸ " } else { "  " };
                let short_sha: String = ver.commit_hash.chars().take(7).collect();
                let q_tag = if ver.quarantined { " [Q]" } else { "" };
                let sum_budget = h_inner_w.saturating_sub(18).max(10);
                let summary_short = truncate_with_ellipsis(&ver.summary, sum_budget);
                h_lines.push(Line::from(vec![
                    Span::styled(
                        format!("{marker}{:<4}", ver.version_tag),
                        Style::default()
                            .fg(if ver.quarantined {
                                ACCENT_RED
                            } else if ver.active {
                                ACCENT_GREEN
                            } else {
                                TEXT_SECONDARY
                            })
                            .add_modifier(if ver.active {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(format!(" {short_sha} "), Style::default().fg(TEXT_MUTED)),
                    Span::styled(
                        format!("{summary_short}{q_tag}"),
                        Style::default().fg(if ver.quarantined {
                            ACCENT_RED
                        } else if ver.active {
                            TEXT_PRIMARY
                        } else {
                            TEXT_SECONDARY
                        }),
                    ),
                ]));
            }
        }
        h_lines.push(Line::from(Span::styled(
            "─".repeat(h_inner_w.min(48)),
            Style::default().fg(BORDER_MUTED),
        )));
        h_lines.push(Line::from(vec![
            Span::styled(
                format!("Golden Benchmarks ({golden_len})"),
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  [g] add", Style::default().fg(TEXT_MUTED)),
        ]));
        if app.golden_tasks.is_empty() {
            h_lines.push(Line::from(Span::styled(
                "Add a Golden Benchmark to unlock Shadow A/B Eval.",
                Style::default().fg(TEXT_MUTED),
            )));
        } else {
            for golden in app.golden_tasks.iter().take(2) {
                let g_budget = h_inner_w.saturating_sub(4).max(10);
                h_lines.push(Line::from(Span::styled(
                    format!("• {}", truncate_with_ellipsis(&golden.title, g_budget)),
                    Style::default().fg(TEXT_PRIMARY),
                )));
            }
        }
        let history_panel = Paragraph::new(h_lines).block(theme::panel_block(
            format!(
                " Harness Version History ({}) & Golden ",
                app.harness_versions.len()
            ),
            false,
        ));
        frame.render_widget(history_panel, h_area);
    }

    // 2c. Right Pane: Diff & Evidence + Contextual Action Bar
    let show_action_bar = right_area.height >= 12;
    let (diff_area, action_area) = if show_action_bar {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Min(8), Constraint::Length(3)])
            .split(right_area);
        (rows[0], Some(rows[1]))
    } else {
        (right_area, None)
    };

    let diff_inner_w = diff_area.width.saturating_sub(4) as usize;
    let (right_title, diff_lines): (String, Vec<Line<'_>>) = if let Some(prop) =
        app.selected_proposal()
    {
        let (added_cnt, removed_cnt) = diff_change_counts(&prop.unified_diff);
        let (_, _, status_bg) = proposal_status_badge(prop.status);
        let mut lines = vec![
            Line::from(vec![
                Span::styled(
                    format!(" {} ", prop.category.as_str().to_uppercase()),
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_MAGENTA)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
                Span::styled(
                    format!(" {} ", prop.status.as_str().to_uppercase()),
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(status_bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(
                    prop.target_path.as_str(),
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::raw("  "),
                Span::styled(format!("+{added_cnt}"), Style::default().fg(ACCENT_GREEN)),
                Span::styled(" ", Style::default().fg(TEXT_MUTED)),
                Span::styled(format!("-{removed_cnt}"), Style::default().fg(ACCENT_RED)),
            ]),
            Line::from(""),
            Line::from(vec![
                Span::styled(
                    "Rationale: ",
                    Style::default()
                        .fg(TEXT_SECONDARY)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(prop.rationale.as_str(), Style::default().fg(TEXT_PRIMARY)),
            ]),
            Line::from(vec![
                Span::styled(
                    "Evidence:  ",
                    Style::default()
                        .fg(TEXT_SECONDARY)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if prop.evidence_event_ids.is_empty() {
                        "Manual proposal (no failure trace)".to_string()
                    } else {
                        format!(
                            "{} failure traces · IDs {:?}",
                            prop.evidence_event_ids.len(),
                            prop.evidence_event_ids
                        )
                    },
                    Style::default().fg(TEXT_MUTED),
                ),
            ]),
        ];
        if let Some(eval) = app.latest_evals.get(&prop.id) {
            let verdict_color = if eval.verdict == EvalStatus::Passed {
                ACCENT_GREEN
            } else {
                ACCENT_RED
            };
            let bar_b = mini_bar(eval.pass_rate_b, 8);
            lines.push(Line::from(vec![
                    Span::styled(
                        "Shadow A/B Eval: ",
                        Style::default()
                            .fg(TEXT_SECONDARY)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!(
                            "{} · {} golden · Pass A {:.0}% → B {:.0}% {bar_b} · Retries A {:.1} → B {:.1}",
                            eval.verdict.as_str(),
                            eval.golden_count,
                            eval.pass_rate_a * 100.0,
                            eval.pass_rate_b * 100.0,
                            eval.avg_retries_a,
                            eval.avg_retries_b
                        ),
                        Style::default()
                            .fg(verdict_color)
                            .add_modifier(Modifier::BOLD),
                    ),
                ]));
        } else if prop.status == ProposalStatus::Pending {
            lines.push(Line::from(vec![
                Span::styled(
                    "Shadow A/B Eval: ",
                    Style::default()
                        .fg(TEXT_SECONDARY)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    if golden_len == 0 {
                        "Not run · press [g] to add a Golden Benchmark, then [e] to eval"
                    } else {
                        "Not run yet · press [e] to run Shadow A/B Replay Eval"
                    },
                    Style::default().fg(TEXT_MUTED),
                ),
            ]));
        }
        lines.push(Line::from(Span::styled(
            "─".repeat(diff_inner_w.min(72)),
            Style::default().fg(BORDER_MUTED),
        )));
        for diff_line in prop.unified_diff.lines() {
            let (prefix_style, line_style) =
                if diff_line.starts_with('+') && !diff_line.starts_with("+++") {
                    (
                        Style::default()
                            .fg(ACCENT_GREEN)
                            .add_modifier(Modifier::BOLD),
                        Style::default().fg(ACCENT_GREEN),
                    )
                } else if diff_line.starts_with('-') && !diff_line.starts_with("---") {
                    (
                        Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD),
                        Style::default().fg(ACCENT_RED),
                    )
                } else if diff_line.starts_with("@@") {
                    (
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                        Style::default().fg(ACCENT_CYAN),
                    )
                } else if diff_line.starts_with("---") || diff_line.starts_with("+++") {
                    (
                        Style::default().fg(TEXT_MUTED),
                        Style::default().fg(TEXT_MUTED),
                    )
                } else {
                    (
                        Style::default().fg(TEXT_MUTED),
                        Style::default().fg(TEXT_SECONDARY),
                    )
                };
            lines.push(Line::from(vec![
                Span::styled("│ ", prefix_style),
                Span::styled(diff_line.to_string(), line_style),
            ]));
        }
        (
            " Proposal Diff & Trace Evidence (J/K scroll) ".to_string(),
            lines,
        )
    } else {
        let lines = vec![
            Line::from(Span::styled(
                "Closed-Loop RSI Pipeline",
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "Trace → Diagnose → Propose → Shadow Eval → Human Approve → Promote / Rollback",
                Style::default().fg(TEXT_PRIMARY),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Guardrails Active:",
                Style::default()
                    .fg(ACCENT_AMBER)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "  • Immutable Eval & Gate (tests / CONSTRAINTS.md cannot be modified)",
                Style::default().fg(TEXT_SECONDARY),
            )),
            Line::from(Span::styled(
                "  • Human Approval Mandatory before promoting to .aiboard/harness/",
                Style::default().fg(TEXT_SECONDARY),
            )),
            Line::from(Span::styled(
                "  • Instant Rollback (`u`) & Auto-Quarantine on gate regression",
                Style::default().fg(TEXT_SECONDARY),
            )),
        ];
        (" RSI Control Overview & Guardrails ".to_string(), lines)
    };

    let diff_panel = Paragraph::new(diff_lines)
        .wrap(Wrap { trim: false })
        .scroll((app.proposal_diff_scroll, 0))
        .block(theme::panel_block(right_title, false));
    frame.render_widget(diff_panel, diff_area);

    // 2d. Contextual Action Bar at bottom-right
    if let Some(a_area) = action_area {
        let action_line = match app.selected_proposal().map(|p| p.status) {
            Some(ProposalStatus::Pending) => Line::from(vec![
                Span::styled(
                    " [e] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Eval A/B  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(
                    " [a] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_GREEN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Approve  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(
                    " [d] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_RED)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Reject  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(" [n] New · [R] Retro", Style::default().fg(TEXT_MUTED)),
            ]),
            Some(ProposalStatus::Approved | ProposalStatus::Promoted) => Line::from(vec![
                Span::styled(
                    " [u] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_AMBER)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Rollback Harness  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(
                    " [n] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_MAGENTA)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" New  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(
                    " [R] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Retro  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(" [g] Golden", Style::default().fg(TEXT_MUTED)),
            ]),
            _ => Line::from(vec![
                Span::styled(
                    " [n] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_MAGENTA)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" New Proposal  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(
                    " [R] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Run Retro  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(
                    " [g] ",
                    Style::default()
                        .fg(SURFACE_MODAL)
                        .bg(ACCENT_GREEN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(" Golden  ", Style::default().fg(TEXT_PRIMARY)),
                Span::styled(" [f] Filter", Style::default().fg(TEXT_MUTED)),
            ]),
        };
        let action_bar = Paragraph::new(action_line).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_MUTED))
                .padding(Padding::horizontal(1)),
        );
        frame.render_widget(action_bar, a_area);
    }
}

fn draw_memory_tab(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let filtered = app.filtered_memory_hubs();
    let wide = area.width >= 88;
    let (list_area, detail_area) = if wide {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(44), Constraint::Percentage(56)])
            .split(area);
        (split[0], Some(split[1]))
    } else {
        (area, None)
    };

    let hub_items: Vec<ListItem<'_>> = if filtered.is_empty() {
        vec![ListItem::new(Span::styled(
            if app.memory_hubs.is_empty() {
                "No graph memory nodes yet. Run tasks or use `/remember` in Chat."
            } else {
                "No memory nodes match the current search/kind filter."
            },
            Style::default().fg(TEXT_MUTED),
        ))]
    } else {
        filtered
            .iter()
            .enumerate()
            .map(|(idx, hub)| {
                let is_sel = idx == app.selected_memory_idx;
                let bg = if is_sel {
                    SURFACE_CARD_ACTIVE
                } else {
                    Color::Reset
                };
                let preview: String = hub.node.label.chars().take(48).collect();
                let provenance = app.memory_provenance_label(hub);
                ListItem::new(vec![
                    Line::from(vec![
                        Span::styled(
                            if is_sel { "▌ " } else { "  " },
                            Style::default().fg(ACCENT_PRIMARY).bg(bg),
                        ),
                        Span::styled(
                            format!("[{}] ", hub.node.kind.as_str()),
                            Style::default().fg(ACCENT_CYAN).bg(bg),
                        ),
                        Span::styled(
                            preview,
                            Style::default()
                                .fg(TEXT_PRIMARY)
                                .bg(bg)
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                    ]),
                    Line::from(Span::styled(
                        format!("  {provenance}"),
                        Style::default().fg(TEXT_MUTED).bg(bg),
                    )),
                ])
            })
            .collect()
    };

    let kind_label = app.memory_kind_filter.map(|k| k.as_str()).unwrap_or("all");
    let list_title = if app.input_mode == InputMode::MemorySearch {
        format!(" Memory · /{}▌ · kind:{kind_label} ", app.input_buffer)
    } else if !app.memory_filter.is_empty() {
        format!(
            " Memory ({}/{}) · /{} · kind:{kind_label} ",
            filtered.len(),
            app.memory_hubs.len(),
            app.memory_filter
        )
    } else {
        format!(
            " Graph Memory Hubs ({}) · kind:{kind_label} (/ search · f filter) ",
            filtered.len()
        )
    };
    let hubs_list = List::new(hub_items).block(theme::panel_block(list_title, true));
    frame.render_widget(hubs_list, list_area);

    if let Some(d_area) = detail_area {
        let detail_md = app.format_selected_memory_detail();
        let inner_width = usize::from(d_area.width.saturating_sub(4)).max(24);
        let rendered = render_markdown(&detail_md, inner_width);
        let detail_panel =
            Paragraph::new(rendered)
                .wrap(Wrap { trim: false })
                .block(theme::panel_block(
                    " Memory Detail Inspector (Enter · w Wiki · a Promote · d Del) ",
                    false,
                ));
        frame.render_widget(detail_panel, d_area);
    }
}

fn draw_chat_tab(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let area = if app.chat_sidebar_collapsed {
        area
    } else {
        let [sidebar, chat] = split_workspace_sidebar(area);
        draw_chat_threads(frame, app, sidebar);
        chat
    };
    let typing = app.input_mode == InputMode::ChatInput;
    let (input_text, input_style) = if typing {
        if app.input_select_all {
            (
                app.input_buffer.clone(),
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            (app.input_with_cursor(), Style::default().fg(TEXT_PRIMARY))
        }
    } else if app.chat_draft.is_empty() {
        (
            "Press Enter to write a message".to_owned(),
            Style::default().fg(TEXT_MUTED),
        )
    } else {
        (app.chat_draft.clone(), Style::default().fg(ACCENT_AMBER))
    };
    let input_inner_width = usize::from(area.width.saturating_sub(4)).max(1);
    let caret = typing.then_some(app.input_cursor);
    let (input_lines, caret_row) =
        wrap_chat_input(&input_text, input_style, input_inner_width, caret);
    let max_input_inner = usize::from(area.height / 3).clamp(1, 8);
    let shown_input_inner = input_lines.len().min(max_input_inner);
    let input_box_height = u16::try_from(shown_input_inner + 2).unwrap_or(3);

    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(6), Constraint::Length(input_box_height)])
        .split(area);

    let (transcript_area, monitor_area) = if app.show_jobs_monitor {
        let split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
            .split(vertical[0]);
        (split[0], Some(split[1]))
    } else {
        (vertical[0], None)
    };

    let inner_width = usize::from(transcript_area.width.saturating_sub(4)).max(24);
    {
        let mut hit_map = app.ui_hit_map.borrow_mut();
        hit_map.chat_transcript = Some(transcript_area);
        hit_map.chat_jobs_monitor = monitor_area;
        hit_map.chat_input = Some(vertical[1]);
    }
    let mut cache_guard = app.chat_transcript_cache.borrow_mut();
    let cache = &mut *cache_guard;
    let (mut lines, mut total_visual) = if app.chat_messages.is_empty()
        && !app.is_active_project_chat_running()
    {
        let welcome = vec![
            Line::from(Span::styled(
                "Project Control Chat",
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                "Ask normally to plan or create tasks · [o] Toggle Chat/Plan · [p] Open Plan Editor · [?] Full Help",
                Style::default().fg(TEXT_MUTED),
            )),
        ];
        let visual = visual_line_count(&welcome, inner_width);
        (welcome, visual)
    } else {
        let (cached_lines, cached_visual) = cache.history.lines(
            inner_width,
            app.show_raw_chat,
            &app.chat_messages,
            || {
                let mut built = Vec::new();
                for msg in &app.chat_messages {
                    let content = if app.show_raw_chat || msg.role == ChatRole::User {
                        Cow::Borrowed(msg.content.as_str())
                    } else {
                        visible_agent_output(&msg.content)
                    };
                    let is_err = msg.role != ChatRole::User && is_error_text(&content);
                    let content = if content.trim().is_empty() && !msg.content.trim().is_empty() {
                        "Technical details hidden · v to view"
                    } else {
                        content.as_ref()
                    };
                    let (badge, color) = if is_err {
                        (" ✖ ERROR ", ACCENT_RED)
                    } else {
                        match msg.role {
                            ChatRole::User => (" YOU ", ACCENT_PRIMARY),
                            ChatRole::Assistant => (" AI CONTROL ", ACCENT_GREEN),
                            ChatRole::System => (" SYSTEM ", ACCENT_AMBER),
                        }
                    };
                    built.push(Line::from(Span::styled(
                        badge,
                        Style::default()
                            .fg(SURFACE_MODAL)
                            .bg(color)
                            .add_modifier(Modifier::BOLD),
                    )));
                    if is_err {
                        built.extend(render_error_block(content));
                    } else {
                        built.extend(render_markdown(content, inner_width));
                    }
                    built.push(Line::from(""));
                }
                built
            },
            visual_line_count,
        );
        (
            crate::markdown::borrow_cached_lines(cached_lines),
            cached_visual,
        )
    };

    if app.is_active_project_chat_running() && !app.chat_is_viewing_older_history() {
        let live_header = vec![
            Line::from(Span::styled(
                format!(" CHAT RUNNING · {} elapsed ", app.chat_elapsed_label()),
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(BORDER_LIVE)
                    .add_modifier(Modifier::BOLD),
            )),
            Line::from(Span::styled(
                app.chat_activity_label(),
                Style::default().fg(TEXT_PRIMARY),
            )),
        ];
        total_visual += visual_line_count(&live_header, inner_width);
        lines.extend(live_header);
        if !app.chat_streaming.is_empty() {
            let (stream_lines, stream_visual) = cache.streaming.lines(
                inner_width,
                app.show_raw_chat,
                &app.chat_streaming,
                || {
                    if app.show_raw_chat {
                        render_markdown(&app.chat_streaming, inner_width)
                    } else {
                        let visible = visible_agent_output(&app.chat_streaming);
                        if visible.trim().is_empty() {
                            Vec::new()
                        } else {
                            render_markdown(&visible, inner_width)
                        }
                    }
                },
                visual_line_count,
            );
            total_visual += stream_visual;
            lines.extend(crate::markdown::borrow_cached_lines(stream_lines));
        }
        let hint = if typing {
            "Esc for live controls"
        } else if app.jobs_monitor_focused {
            "h for Chat controls"
        } else if app.show_raw_chat {
            "t timeline · v clean view · x stop"
        } else {
            "t timeline · v raw log · x stop"
        };
        let hint_line = Line::from(Span::styled(hint, Style::default().fg(TEXT_MUTED)));
        total_visual += visual_line_count(std::slice::from_ref(&hint_line), inner_width);
        lines.push(hint_line);
    }

    let inner_height = usize::from(transcript_area.height.saturating_sub(2)).max(1);
    let max_scroll = u16::try_from(total_visual.saturating_sub(inner_height)).unwrap_or(u16::MAX);
    app.chat_max_scroll.set(max_scroll);
    let scroll_y = match app.chat_scroll {
        Some(offset) => offset.min(max_scroll),
        None => max_scroll,
    };
    let chat_agent_label = if app.chat_model.is_empty() {
        app.chat_agent.clone()
    } else {
        format!("{}:{}", app.chat_agent, app.chat_model)
    };
    let running_jobs = app.job_manager.running_count();
    let jobs_badge = if running_jobs > 0 {
        format!(" · {running_jobs} job(s) LIVE")
    } else if !app.job_manager.jobs.is_empty() {
        format!(" · {} job(s)", app.job_manager.jobs.len())
    } else {
        String::new()
    };
    let scroll_hint = if app.chat_scroll.is_some() {
        "SCROLL (G bottom)"
    } else if app.is_active_project_chat_running() {
        "LIVE"
    } else {
        "j/k scroll"
    };
    let mut transcript_block = theme::panel_block(
        format!(
            " Project Control Chat · {} · {chat_agent_label}{jobs_badge} · {scroll_hint} ",
            app.chat_thread_title()
        ),
        !matches!(
            app.input_mode,
            InputMode::ChatInput
                | InputMode::ChatThreads
                | InputMode::NewChatThread
                | InputMode::RenameChatThread
                | InputMode::SearchChatThreads
        ) && !app.jobs_monitor_focused,
    );
    if app.chat_is_viewing_older_history() {
        transcript_block = transcript_block.title_bottom(" [ older · ] newer · G latest ");
    } else if app.show_raw_chat && app.is_active_project_chat_running() {
        transcript_block =
            transcript_block.title_bottom(format!(" {} ", app.chat_activity_label()));
    } else if app.chat_has_older_messages {
        transcript_block = transcript_block.title_bottom(" [ older messages ");
    }
    let transcript = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .scroll((scroll_y, 0))
        .block(transcript_block);
    frame.render_widget(transcript, transcript_area);

    if let Some(m_area) = monitor_area {
        draw_jobs_monitor_panel(frame, app, m_area);
    }

    let mode_badge = if app.chat_plan_mode { "Plan" } else { "Chat" };
    let label = if !typing && !app.chat_draft.is_empty() {
        format!(" Draft · {mode_badge} (o switch · p Plan Editor) ")
    } else {
        format!(" Message · {mode_badge} (o switch · p Plan Editor) ")
    };
    let mut input_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if typing { BORDER_FOCUS } else { BORDER_MUTED }))
        .padding(Padding::horizontal(1))
        .title(label)
        .title_style(Style::default().fg(ACCENT_CYAN));
    if !app.chat_attachments.is_empty() {
        input_block = input_block.title_top(format!(
            " 📎 {} ",
            App::format_attachment_chips(&app.chat_attachments, 2)
        ));
    }
    let limits = app.inline_provider_limits(&app.chat_agent, &app.chat_model);
    if Span::raw(limits.as_str()).width() + 3 <= usize::from(vertical[1].width) {
        input_block = input_block.title_bottom(quota_title(limits));
    }
    let visible_rows = usize::from(input_block.inner(vertical[1]).height);
    let first_input_row = (caret_row + 1)
        .saturating_sub(visible_rows)
        .min(input_lines.len());
    let end = (first_input_row + visible_rows).min(input_lines.len());
    let input_box = Paragraph::new(input_lines[first_input_row..end].to_vec()).block(input_block);
    frame.render_widget(input_box, vertical[1]);

    if typing && let Some(active) = app.chat_suggest.as_ref() {
        draw_chat_suggest_popup(
            frame,
            active,
            app.chat_suggest_selected,
            vertical[0],
            vertical[1],
        );
    }
}

fn draw_chat_suggest_popup(
    frame: &mut Frame<'_>,
    active: &crate::chat_suggest::ActiveSuggest,
    selected: usize,
    transcript_area: Rect,
    input_area: Rect,
) {
    let row_count = u16::try_from(active.items.len()).unwrap_or(8).clamp(1, 8);
    let height = row_count.saturating_add(2).min(transcript_area.height);
    if height < 3 {
        return;
    }
    let width = input_area.width.min(76);
    let y = input_area.y.saturating_sub(height);
    let popup_area = Rect::new(input_area.x, y, width, height);
    frame.render_widget(Clear, popup_area);

    let title = match active.kind {
        crate::chat_suggest::SuggestKind::Command => " Commands (/) · ↑↓ · Tab/Enter ",
        crate::chat_suggest::SuggestKind::File => " Files (@) · ↑↓ · Tab/Enter to attach ",
    };
    let lines: Vec<Line<'static>> = active
        .items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
            let is_sel = idx == selected;
            let bg = if is_sel {
                SURFACE_CARD_ACTIVE
            } else {
                Color::Reset
            };
            let prefix = if is_sel { "▸ " } else { "  " };
            match item.kind {
                crate::chat_suggest::SuggestKind::Command => Line::from(vec![
                    Span::styled(prefix, Style::default().fg(ACCENT_CYAN).bg(bg)),
                    Span::styled(
                        format!("{:<12} ", item.value),
                        Style::default()
                            .fg(if is_sel { ACCENT_CYAN } else { ACCENT_PRIMARY })
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        item.detail.clone(),
                        Style::default().fg(TEXT_SECONDARY).bg(bg),
                    ),
                ]),
                crate::chat_suggest::SuggestKind::File => Line::from(vec![
                    Span::styled(prefix, Style::default().fg(ACCENT_CYAN).bg(bg)),
                    Span::styled("📎 ", Style::default().fg(ACCENT_AMBER).bg(bg)),
                    Span::styled(
                        item.value.clone(),
                        Style::default()
                            .fg(if is_sel { ACCENT_CYAN } else { TEXT_PRIMARY })
                            .bg(bg)
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                ]),
            }
        })
        .collect();
    let popup_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_CYAN))
        .padding(Padding::horizontal(1))
        .title(title)
        .title_style(
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        );
    let popup = Paragraph::new(lines).block(popup_block);
    frame.render_widget(popup, popup_area);
}

fn wrap_chat_input(
    text: &str,
    style: Style,
    width: usize,
    caret: Option<usize>,
) -> (Vec<Line<'static>>, usize) {
    let mut rows = Vec::new();
    let mut caret_row = 0;
    let mut offset = 0;
    for line in text.split('\n') {
        let mut row = String::new();
        let mut used = 0;
        // Ratatui skips control characters. Keep one display character per source character
        // so pasted tabs cannot move the caret out of the viewport.
        let visible_line = line.replace(char::is_control, " ");
        for grapheme in Line::from(visible_line).styled_graphemes(style) {
            let columns = Span::raw(grapheme.symbol).width();
            if used + columns > width && !row.is_empty() {
                rows.push(Line::styled(std::mem::take(&mut row), style));
                used = 0;
            }
            let next = offset + grapheme.symbol.chars().count();
            if caret.is_some_and(|cursor| (offset..next).contains(&cursor)) {
                caret_row = rows.len();
            }
            row.push_str(grapheme.symbol);
            used += columns;
            offset = next;
        }
        rows.push(Line::styled(row, style));
        offset += 1;
    }
    (rows, caret_row)
}

fn draw_jobs_monitor_panel(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Percentage(42), Constraint::Percentage(58)])
        .split(area);

    let focused = app.jobs_monitor_focused && app.input_mode != InputMode::ChatInput;
    let items: Vec<ListItem<'_>> = if app.job_manager.jobs.is_empty() {
        vec![
            ListItem::new(Span::styled(
                "No background jobs yet.",
                Style::default().fg(TEXT_MUTED),
            )),
            ListItem::new(Span::styled(
                "Try `/term cargo test` or `/subagent agy ...`",
                Style::default().fg(TEXT_SECONDARY),
            )),
        ]
    } else {
        app.job_manager
            .jobs
            .iter()
            .enumerate()
            .map(|(idx, job)| {
                let is_sel = idx == app.job_manager.selected_idx;
                let bg = if is_sel {
                    SURFACE_CARD_ACTIVE
                } else {
                    Color::Reset
                };
                let (status_txt, status_color) = match job.status {
                    JobStatus::Running => (format!("{} RUN", app.spinner_frame()), BORDER_LIVE),
                    JobStatus::Passed => ("✓ OK".to_string(), ACCENT_GREEN),
                    JobStatus::Failed => ("✖ ERR".to_string(), ACCENT_RED),
                    JobStatus::Cancelled => ("■ STOP".to_string(), TEXT_MUTED),
                };
                let kind_color = match job.kind {
                    crate::jobs::JobKind::SubAgent { .. } => ACCENT_MAGENTA,
                    crate::jobs::JobKind::Terminal { .. } => ACCENT_CYAN,
                };
                ListItem::new(Line::from(vec![
                    Span::styled(
                        if is_sel { "▌ " } else { "  " },
                        Style::default().fg(ACCENT_PRIMARY).bg(bg),
                    ),
                    Span::styled(
                        format!("[{}] ", job.kind.badge()),
                        Style::default()
                            .fg(kind_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{status_txt} "),
                        Style::default()
                            .fg(status_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{} ", job.elapsed_label()),
                        Style::default().fg(TEXT_MUTED).bg(bg),
                    ),
                    Span::styled(job.label.clone(), Style::default().fg(TEXT_PRIMARY).bg(bg)),
                ]))
            })
            .collect()
    };

    let list_title = format!(
        " Jobs Monitor ({} run / {}) · j/k x kill ",
        app.job_manager.running_count(),
        app.job_manager.jobs.len()
    );
    let list = List::new(items).block(theme::panel_block(list_title, focused));
    frame.render_widget(list, split[0]);

    let (out_title, out_lines): (String, Vec<Line<'_>>) =
        if let Some(job) = app.job_manager.selected() {
            let title = format!(" {} ({}) · J/K scroll ", job.id, job.status.label());
            let lines = if job.output.trim().is_empty() {
                vec![Line::from(Span::styled(
                    if job.status == JobStatus::Running {
                        format!(
                            "{} {} Running `{}`...",
                            app.spinner_frame(),
                            app.pulse_bar(),
                            job.label
                        )
                    } else {
                        "(No output)".to_string()
                    },
                    Style::default().fg(TEXT_MUTED),
                ))]
            } else {
                job.output
                    .lines()
                    .map(|l| {
                        Line::from(Span::styled(
                            l.to_string(),
                            Style::default().fg(TEXT_PRIMARY),
                        ))
                    })
                    .collect()
            };
            (title, lines)
        } else {
            (
                " Job Output ".to_string(),
                vec![Line::from(Span::styled(
                    "Select a job above to watch live output.",
                    Style::default().fg(TEXT_MUTED),
                ))],
            )
        };

    let output_box = Paragraph::new(out_lines)
        .wrap(Wrap { trim: false })
        .scroll((app.job_manager.output_scroll, 0))
        .block(theme::panel_block(out_title, false));
    frame.render_widget(output_box, split[1]);
}

fn draw_footer(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let quarantined = app.active_harness.as_ref().is_some_and(|h| h.quarantined);
    let status_line = if let Some(route) = app.routes.current() {
        Line::styled(
            format!(" Low quota · {route} · starting shortly"),
            Style::default().fg(ACCENT_AMBER),
        )
    } else if quarantined {
        Line::from(vec![
            Span::styled(
                " ⚠ QUARANTINED — press u to rollback ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_RED)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(app.status_message.as_str(), Style::default().fg(ACCENT_RED)),
        ])
    } else if (app.is_running() || app.is_chat_running()) && !is_error_status(&app.status_message) {
        let (label, elapsed, activity) =
            if app.is_running() && app.active_tab != ActiveTab::Chat || !app.is_chat_running() {
                ("Task", app.elapsed_label(), app.task_activity_label())
            } else {
                ("Chat", app.chat_elapsed_label(), app.chat_activity_label())
            };
        Line::from(vec![
            Span::styled(
                if label == "Task" && app.parallel_task_count() > 0 {
                    format!(
                        " {} isolated task(s) · {elapsed} elapsed · ",
                        app.parallel_task_count()
                    )
                } else {
                    format!(" {label} · {elapsed} elapsed · ")
                },
                Style::default().fg(ACCENT_CYAN),
            ),
            Span::styled(activity, Style::default().fg(TEXT_PRIMARY)),
        ])
    } else if is_error_status(&app.status_message) {
        Line::from(vec![
            Span::styled(
                " ✖ ERROR ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_RED)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw(" "),
            Span::styled(
                app.status_message.as_str(),
                Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(" ● ", Style::default().fg(ACCENT_PRIMARY)),
            Span::styled(
                app.status_message.as_str(),
                Style::default().fg(TEXT_SECONDARY),
            ),
        ])
    };

    let hints = crate::key_registry::footer_hints(app);

    let mut hint_spans = vec![Span::raw(" ")];
    let count = app.attention_question_count();
    let max_hints = if count > 0 {
        hint_spans.push(Span::styled(
            format!("[Ctrl+G] Attention {count} · "),
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        ));
        3
    } else {
        4
    };
    for (idx, hint) in hints.iter().take(max_hints).enumerate() {
        if idx > 0 {
            hint_spans.push(Span::styled(" · ", Style::default().fg(TEXT_MUTED)));
        }
        hint_spans.push(Span::styled(
            format!("[{}]", hint.key),
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ));
        hint_spans.push(Span::styled(
            format!(" {}", hint.label),
            Style::default().fg(TEXT_MUTED),
        ));
    }

    let footer = Paragraph::new(vec![status_line, Line::from(hint_spans)]);
    frame.render_widget(footer, area);
}

fn draw_text_input_modal(frame: &mut Frame<'_>, app: &App, title: &str, hint: &str, accent: Color) {
    let goal_form = matches!(
        app.input_mode,
        InputMode::NewGoalTitle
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
    );
    let area = centered_rect(60, if goal_form { 36 } else { 22 }, frame.area());
    frame.render_widget(Clear, area);
    let (text, style) = if app.input_select_all {
        (
            app.input_buffer.clone(),
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )
    } else {
        (
            app.input_with_cursor(),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )
    };
    let content = vec![
        Line::from(Span::styled(text, style)),
        Line::from(""),
        Line::from(Span::styled(
            format!("{hint} · Ctrl+A select all"),
            Style::default().fg(TEXT_MUTED),
        )),
    ];
    let block = quota_on_input_form(theme::modal_block(title, accent), app, area.width);
    let modal = Paragraph::new(content).block(block);
    frame.render_widget(modal, area);
}

fn draw_task_editor(frame: &mut Frame<'_>, app: &App) {
    let (title, hint) = if app.input_mode == InputMode::EditTaskTitle {
        (
            " Edit Task · Title ",
            "Enter next · Ctrl+A select all · Ctrl+U clear · Esc cancel",
        )
    } else {
        (
            " Edit Task · Description ",
            "Enter save · Ctrl+A select all · Ctrl+U clear · Esc cancel",
        )
    };
    let area = centered_rect(80, 44, frame.area());
    frame.render_widget(Clear, area);
    let block = quota_on_input_form(theme::modal_block(title, ACCENT_CYAN), app, area.width);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [field, footer] =
        Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let input = app.input_with_cursor();
    let width = usize::from(field.width).max(1);
    let mut lines = Vec::new();
    let mut cursor_row = 0;
    let mut offset = 0;
    for line in input.split('\n') {
        let mut row = String::new();
        let mut used = 0;
        for grapheme in Line::from(line).styled_graphemes(Style::default()) {
            let size = Span::raw(grapheme.symbol).width();
            if used + size > width {
                lines.push(Line::from(row));
                row = String::new();
                used = 0;
            }
            if offset == app.input_cursor {
                cursor_row = lines.len();
            }
            row.push_str(grapheme.symbol);
            used += size;
            offset += grapheme.symbol.chars().count();
        }
        lines.push(Line::from(row));
        offset += 1;
    }
    let start = (cursor_row + 1).saturating_sub(usize::from(field.height));
    frame.render_widget(
        Paragraph::new(lines.split_off(start)).style(Style::default().fg(TEXT_PRIMARY)),
        field,
    );
    frame.render_widget(
        Paragraph::new(hint).style(Style::default().fg(TEXT_MUTED)),
        footer,
    );
}

fn draw_confirm_delete_goal_modal(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(56, 24, frame.area());
    frame.render_widget(Clear, area);
    let title = app
        .deleting_goal_id
        .as_deref()
        .and_then(|id| app.goals.iter().find(|g| g.id == id))
        .map(|g| g.title.as_str())
        .unwrap_or("(unknown goal)");
    let lines = vec![
        Line::from(Span::styled(
            format!("Delete Goal `{title}` and its worktree?"),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "This removes the Goal record, verification history, and isolated worktree.",
            Style::default().fg(TEXT_MUTED),
        )),
        Line::from(""),
        Line::from(vec![
            Span::styled(
                " [y / Enter] Delete ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_RED)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::raw("   "),
            Span::styled(
                " [n / Esc] Cancel ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(BORDER_MUTED)
                    .add_modifier(Modifier::BOLD),
            ),
        ]),
    ];
    let modal = Paragraph::new(lines)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(" Confirm Delete Goal ", BORDER_DANGER));
    frame.render_widget(modal, area);
}

fn draw_confirm_delete_subtask_modal(frame: &mut Frame<'_>, app: &App) {
    let title = app
        .selected_subtask()
        .map(|t| t.title.as_str())
        .unwrap_or("selected sub-task");
    let area = crate::key_registry::content_modal_rect(frame.area(), 4, 58);
    frame.render_widget(Clear, area);
    let body = Paragraph::new(vec![
        Line::from(vec![
            Span::styled("Delete sub-task ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                format!("`{title}`"),
                Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD),
            ),
            Span::styled("?", Style::default().fg(TEXT_PRIMARY)),
        ]),
        Line::from(""),
        Line::from(Span::styled(
            "[y/Enter] Delete   [n/Esc] Cancel",
            Style::default().fg(TEXT_MUTED),
        )),
    ])
    .wrap(Wrap { trim: false })
    .block(theme::modal_block(" Confirm Delete Sub-task ", ACCENT_RED));
    frame.render_widget(body, area);
}

fn draw_subtasks_manager_modal(frame: &mut Frame<'_>, app: &App) {
    let parent_id = app.subtask_parent_id.as_deref().unwrap_or("");
    let parent = app.tasks.iter().find(|t| t.id == parent_id);
    let parent_title = parent.map(|t| t.title.as_str()).unwrap_or("Parent Task");
    let supervisor_agent = parent
        .map(|t| {
            if t.model.is_empty() {
                t.assigned_agent.clone()
            } else {
                format!("{}:{}", t.assigned_agent, t.model)
            }
        })
        .unwrap_or_else(|| "codex".to_string());
    let subtasks = app.subtasks_for(parent_id);
    let done_cnt = subtasks
        .iter()
        .filter(|t| t.status == TaskStatus::Done)
        .count();

    let area = centered_rect(82, 72, frame.area());
    frame.render_widget(Clear, area);

    let title = format!(
        " Sub-tasks · {} ({}/{}) · Supervisor: {} ",
        truncate_with_ellipsis(parent_title, 30),
        done_cnt,
        subtasks.len(),
        supervisor_agent
    );
    let outer = theme::modal_block(title, ACCENT_CYAN);
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(4),
            Constraint::Length(2),
        ])
        .split(inner);

    let mode_line = Line::from(vec![
        Span::styled(
            " SEQUENTIAL ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            " Runs 1→2→3 in order (zero collisions) · Per-step Supervisor Gate + Final Integration Review",
            Style::default().fg(TEXT_SECONDARY),
        ),
    ]);
    frame.render_widget(Paragraph::new(mode_line), rows[0]);

    let list_inner_w = rows[1].width.saturating_sub(2) as usize;
    let lines: Vec<Line<'_>> = if subtasks.is_empty() {
        vec![
            Line::from(""),
            Line::from(Span::styled(
                "No sub-tasks yet. Press `a` to add ordered steps under this parent task.",
                Style::default().fg(TEXT_PRIMARY),
            )),
            Line::from(Span::styled(
                "When you press `r`, each sub-task runs in order and the parent agent reviews every step before unlocking the next.",
                Style::default().fg(TEXT_MUTED),
            )),
        ]
    } else {
        let active_phase = app
            .active_subtask_pipeline
            .as_ref()
            .filter(|p| p.parent_task_id == parent_id)
            .map(|p| &p.phase);
        subtasks
            .iter()
            .enumerate()
            .map(|(idx, sub)| {
                let is_sel = idx == app.subtask_selected;
                let bg = if is_sel {
                    SURFACE_CARD_ACTIVE
                } else {
                    Color::Reset
                };
                let (icon, icon_color, phase_tag) = match active_phase {
                    Some(crate::subtask_pipeline::PipelinePhase::ExecutingSubtask {
                        subtask_id,
                        revision,
                    }) if subtask_id == &sub.id => (
                        "●",
                        BORDER_LIVE,
                        if *revision > 0 {
                            format!(" running rev {revision}")
                        } else {
                            " running".to_string()
                        },
                    ),
                    Some(crate::subtask_pipeline::PipelinePhase::ReviewingSubtask {
                        subtask_id,
                        ..
                    }) if subtask_id == &sub.id => {
                        ("◎", ACCENT_AMBER, " supervisor reviewing".to_string())
                    }
                    _ => match sub.status {
                        TaskStatus::Done => ("✓", ACCENT_GREEN, " done".to_string()),
                        TaskStatus::Review => ("!", ACCENT_AMBER, " needs review".to_string()),
                        TaskStatus::InProgress => ("●", ACCENT_CYAN, " in progress".to_string()),
                        TaskStatus::Backlog => ("○", TEXT_MUTED, String::new()),
                    },
                };
                let budget = list_inner_w.saturating_sub(26).max(14);
                let short_title = truncate_with_ellipsis(&sub.title, budget);
                Line::from(vec![
                    Span::styled(
                        if is_sel { "▌ " } else { "  " },
                        Style::default().fg(ACCENT_PRIMARY).bg(bg),
                    ),
                    Span::styled(
                        format!("{:>2}. ", idx + 1),
                        Style::default().fg(TEXT_MUTED).bg(bg),
                    ),
                    Span::styled(
                        format!("{icon} "),
                        Style::default()
                            .fg(icon_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        short_title,
                        Style::default()
                            .fg(TEXT_PRIMARY)
                            .bg(bg)
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(
                        format!("  [{}]", sub.assigned_agent),
                        Style::default().fg(ACCENT_PRIMARY).bg(bg),
                    ),
                    Span::styled(phase_tag, Style::default().fg(icon_color).bg(bg)),
                ])
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(lines), rows[1]);

    let footer = Line::from(vec![
        Span::styled(
            " [a] ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_GREEN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Add  ", Style::default().fg(TEXT_PRIMARY)),
        Span::styled(
            " [K/J] ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Order  ", Style::default().fg(TEXT_PRIMARY)),
        Span::styled(
            " [r] ",
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_MAGENTA)
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(" Run Pipeline  ", Style::default().fg(TEXT_PRIMARY)),
        Span::styled(
            "[e] Edit · [d] Del · [A] Agent · [Enter] Output · [Esc] Back",
            Style::default().fg(TEXT_MUTED),
        ),
    ]);
    frame.render_widget(Paragraph::new(footer), rows[2]);
}

fn draw_confirm_delete_modal(frame: &mut Frame<'_>, app: &App) {
    let area = crate::key_registry::content_modal_rect(frame.area(), 4, 58);
    frame.render_widget(Clear, area);
    let title = app
        .selected_task()
        .map(|t| t.title.as_str())
        .unwrap_or("(none)");
    let content = vec![
        Line::from(Span::styled(
            format!("Delete task `{title}`?"),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "Press [y] or [Enter] to confirm · [n] or [Esc] to cancel",
            Style::default().fg(TEXT_MUTED),
        )),
    ];
    let modal = Paragraph::new(content)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(" Confirm Delete Task ", ACCENT_RED));
    frame.render_widget(modal, area);
}

fn draw_confirm_delete_memory_modal(frame: &mut Frame<'_>, app: &App) {
    let area = crate::key_registry::content_modal_rect(frame.area(), 5, 62);
    frame.render_widget(Clear, area);
    let (key, label) = app
        .selected_memory_hub()
        .map(|h| (h.node.key.as_str(), h.node.label.as_str()))
        .unwrap_or(("(none)", ""));
    let content = vec![
        Line::from(Span::styled(
            format!("Delete memory `{key}`?"),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            label.chars().take(56).collect::<String>(),
            Style::default().fg(TEXT_SECONDARY),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "[y / Enter] Delete   [n / Esc] Cancel",
            Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD),
        )),
    ];
    let modal = Paragraph::new(content)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(" Confirm Delete Memory ", BORDER_DANGER));
    frame.render_widget(modal, area);
}

fn draw_confirm_promote_memory_modal(frame: &mut Frame<'_>, app: &App) {
    let area = crate::key_registry::content_modal_rect(frame.area(), 8, 70);
    frame.render_widget(Clear, area);
    let (key, kind, label) = app
        .selected_memory_hub()
        .map(|h| {
            (
                h.node.key.as_str(),
                h.node.kind.as_str(),
                h.node.label.as_str(),
            )
        })
        .unwrap_or(("(none)", "lesson", ""));
    let content = vec![
        Line::from(Span::styled(
            format!("Promote memory `{key}` to harness skill?"),
            Style::default()
                .fg(TEXT_PRIMARY)
                .add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(
            "Scope: .aiboard/harness/skills/memory-lessons.md (creates & promotes RSI proposal)",
            Style::default().fg(ACCENT_AMBER),
        )),
        Line::from(Span::styled(
            format!(
                "+ - [{kind}] {}",
                label.chars().take(60).collect::<String>()
            ),
            Style::default().fg(ACCENT_GREEN),
        )),
        Line::from(""),
        Line::from(Span::styled(
            "[y / Enter] Promote   [n / Esc] Cancel (no file changes)",
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )),
    ];
    let modal = Paragraph::new(content)
        .wrap(Wrap { trim: false })
        .block(theme::modal_block(" Confirm Promote Memory ", ACCENT_AMBER));
    frame.render_widget(modal, area);
}

fn draw_model_picker_modal(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(54, 44, frame.area());
    frame.render_widget(Clear, area);

    let agent_name = if app.model_picker_for_chat {
        app.chat_agent.as_str()
    } else {
        app.selected_task()
            .map(|t| t.assigned_agent.as_str())
            .unwrap_or("agent")
    };

    let mut items: Vec<ListItem<'_>> = app
        .model_options
        .iter()
        .enumerate()
        .map(|(idx, model)| {
            let label = if model.is_empty() {
                "(default CLI model)".to_string()
            } else {
                model.clone()
            };
            let style = if idx == app.selected_model_idx {
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT_PRIMARY)
            };
            ListItem::new(Line::from(Span::styled(format!("  {label}  "), style)))
        })
        .collect();

    let custom_style = if app.selected_model_idx == app.model_options.len() {
        Style::default()
            .fg(SURFACE_MODAL)
            .bg(ACCENT_AMBER)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(ACCENT_AMBER)
    };
    items.push(ListItem::new(Line::from(Span::styled(
        "  + Custom model ID...  ",
        custom_style,
    ))));

    let list = List::new(items).block(theme::modal_block(
        format!(" Select Model for {agent_name} (j/k · Enter · Esc) "),
        ACCENT_CYAN,
    ));
    frame.render_widget(list, area);
}

fn draw_skill_picker_modal(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(64, 58, frame.area());
    frame.render_widget(Clear, area);

    let mut items: Vec<ListItem<'_>> = Vec::with_capacity(app.skill_options.len() + 1);
    let none_style = if app.selected_skill_idx == 0 {
        Style::default()
            .fg(SURFACE_MODAL)
            .bg(ACCENT_MAGENTA)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(TEXT_SECONDARY)
    };
    items.push(ListItem::new(Line::from(Span::styled(
        "  (none — no skill attached)  ",
        none_style,
    ))));

    for (idx, skill) in app.skill_options.iter().enumerate() {
        let row_idx = idx + 1;
        let is_sel = row_idx == app.selected_skill_idx;
        let style = if is_sel {
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(ACCENT_MAGENTA)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT_PRIMARY)
        };
        items.push(ListItem::new(Line::from(Span::styled(
            format!("  ⚡ {} [{}]  ", skill.name, skill.source),
            style,
        ))));
    }

    let list = List::new(items).block(theme::modal_block(
        " Attach Skill to Task (j/k · Enter · Esc) ",
        ACCENT_MAGENTA,
    ));
    frame.render_widget(list, area);
}

fn draw_ask_user_modal(frame: &mut Frame<'_>, app: &App) {
    let Some(prompt) = &app.active_ask else {
        return;
    };
    let area = centered_rect(68, 62, frame.area());
    frame.render_widget(Clear, area);

    let mut outer = theme::modal_block(prompt.title.clone(), ACCENT_AMBER);
    if let Some(source) = app.active_question_source() {
        outer = outer.title_bottom(format!(" {source} "));
    }
    let inner = outer.inner(area);
    frame.render_widget(outer, area);

    let split = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(5)])
        .split(inner);

    let question = Paragraph::new(Line::from(Span::styled(
        prompt.question.as_str(),
        Style::default()
            .fg(TEXT_PRIMARY)
            .add_modifier(Modifier::BOLD),
    )))
    .wrap(Wrap { trim: false });
    frame.render_widget(question, split[0]);

    let mut items: Vec<ListItem<'_>> = prompt
        .options
        .iter()
        .enumerate()
        .map(|(idx, opt)| {
            let is_sel = idx == app.selected_ask_idx;
            let style = if is_sel {
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT_PRIMARY)
            };
            ListItem::new(Line::from(Span::styled(
                format!("  {}. {}  ", idx + 1, opt),
                style,
            )))
        })
        .collect();

    let other_sel = app.selected_ask_idx == prompt.options.len();
    let other_style = if other_sel {
        Style::default()
            .fg(SURFACE_MODAL)
            .bg(ACCENT_AMBER)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(ACCENT_AMBER)
    };
    items.push(ListItem::new(Line::from(Span::styled(
        format!(
            "  {}. Other (type custom answer)...  ",
            prompt.options.len() + 1
        ),
        other_style,
    ))));

    let list = List::new(items);
    frame.render_widget(list, split[1]);
}

fn draw_memory_detail_modal(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(86, 82, frame.area());
    frame.render_widget(Clear, area);

    let detail_md = app.format_selected_memory_detail();
    let inner_width = usize::from(area.width.saturating_sub(6)).max(24);
    let rendered = render_markdown(&detail_md, inner_width);
    let total = rendered.len().max(1);
    let current = (usize::from(app.memory_detail_scroll) + 1).min(total);

    let viewer = Paragraph::new(rendered)
        .wrap(Wrap { trim: false })
        .scroll((app.memory_detail_scroll, 0))
        .block(theme::modal_block(
            format!(
                " Memory Node Detail · Line {current}/{total} · [a] Approve & Promote · [d] Delete · [Esc] Close "
            ),
            ACCENT_CYAN,
        ));
    frame.render_widget(viewer, area);
}

fn draw_chat_threads(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let focused = matches!(
        app.input_mode,
        InputMode::ChatThreads
            | InputMode::NewChatThread
            | InputMode::RenameChatThread
            | InputMode::SearchChatThreads
    );
    let threads = app.visible_chat_threads();
    let active = match app.active_chat_thread.as_deref() {
        Some(id) => threads
            .iter()
            .position(|thread| thread.id == id)
            .map(|i| i + 1),
        None => Some(0),
    };
    let cursor = if focused {
        app.chat_thread_index
    } else {
        active.unwrap_or_default()
    };
    let mut block = theme::panel_block(" Threads (s/T) ", focused).padding(Padding::horizontal(1));
    if !app.chat_thread_filter.is_empty() {
        block = block.title_bottom(format!(" / {} ", app.chat_thread_filter));
    } else if app.show_archived_chat_threads {
        block = block.title_bottom(" Archived shown ");
    }
    let inner = block.inner(area);
    let rows = usize::from(inner.height);
    let start = (cursor + 1).saturating_sub(rows);
    let end = (start + rows).min(threads.len() + 1);
    {
        let mut hit_map = app.ui_hit_map.borrow_mut();
        hit_map.chat_threads_sidebar = Some(area);
        for (offset, index) in (start..end).enumerate() {
            let row_y = inner
                .y
                .saturating_add(u16::try_from(offset).unwrap_or(u16::MAX));
            hit_map
                .chat_thread_rows
                .push((index, Rect::new(inner.x, row_y, inner.width, 1)));
        }
    }
    let lines: Vec<Line<'_>> = (start..end)
        .map(|index| {
            let thread = index.checked_sub(1).map(|i| threads[i]);
            let title = thread.map_or("Main", |thread| thread.title.as_str());
            let tag = match thread {
                Some(thread) if thread.archived => "◇ ",
                Some(thread) if thread.pinned => "★ ",
                _ => "",
            };
            let marker = if focused && index == cursor {
                "›"
            } else if Some(index) == active {
                "●"
            } else {
                " "
            };
            let style = if focused && index == cursor {
                Style::default().fg(ACCENT_CYAN).bg(SURFACE_CARD_ACTIVE)
            } else if Some(index) == active {
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(TEXT_PRIMARY)
            };
            let running = if app.is_chat_thread_running(thread.map(|thread| thread.id.as_str())) {
                "RUN "
            } else {
                ""
            };
            let plan_badge = app
                .thread_plan_badges
                .get(&thread.map(|t| t.id.clone()))
                .map(|b| format!(" [{b}]"))
                .unwrap_or_default();
            Line::styled(format!("{marker} {tag}{running}{title}{plan_badge}"), style)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_files_tab(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let (tree_area, editor_area) = if app.files_sidebar_collapsed {
        (None, area)
    } else {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(28), Constraint::Percentage(72)])
            .split(area);
        (Some(cols[0]), cols[1])
    };

    if let Some(t_area) = tree_area {
        let tree_focused = app.files_sidebar_focused || app.input_mode == InputMode::FilesFilter;
        let title = if app.input_mode == InputMode::FilesFilter {
            format!(" Files · /{} ", app.input_buffer)
        } else if !app.files_tree.filter.is_empty() {
            format!(" Files (/{}) ", app.files_tree.filter)
        } else {
            " Project Files (s/b) ".to_string()
        };
        let block = theme::panel_block(title, tree_focused);
        let inner_h = usize::from(block.inner(t_area).height).max(1);
        let scroll = app.files_tree.selected.saturating_sub(inner_h / 2);
        let lines: Vec<Line<'static>> = if app.files_tree.entries.is_empty() {
            vec![Line::from(Span::styled(
                "No matching files.",
                Style::default().fg(TEXT_MUTED),
            ))]
        } else {
            app.files_tree
                .entries
                .get(scroll..)
                .unwrap_or_default()
                .iter()
                .enumerate()
                .take(inner_h)
                .map(|(offset, e)| {
                    let i = scroll + offset;
                    let is_sel = i == app.files_tree.selected;
                    let indent = "  ".repeat(e.depth);
                    let icon = if e.is_dir {
                        if e.expanded { "▾ " } else { "▸ " }
                    } else {
                        "  "
                    };
                    let bg = if is_sel { SURFACE_MODAL } else { Color::Reset };
                    let mut spans = vec![
                        Span::styled(
                            format!("{indent}{icon}"),
                            Style::default().fg(ACCENT_CYAN).bg(bg),
                        ),
                        Span::styled(
                            e.name.clone(),
                            Style::default()
                                .fg(if is_sel {
                                    ACCENT_CYAN
                                } else if e.is_dir {
                                    ACCENT_PRIMARY
                                } else {
                                    TEXT_PRIMARY
                                })
                                .bg(bg)
                                .add_modifier(if is_sel || e.is_dir {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                    ];
                    if let Some(badge) = e.git_badge {
                        let color = match badge {
                            'M' => ACCENT_AMBER,
                            'A' | '?' => ACCENT_GREEN,
                            'D' => ACCENT_RED,
                            _ => TEXT_MUTED,
                        };
                        spans.push(Span::styled(
                            format!(" [{badge}]"),
                            Style::default()
                                .fg(color)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        ));
                    }
                    Line::from(spans)
                })
                .collect()
        };
        frame.render_widget(Paragraph::new(lines).block(block), t_area);
    }

    if app.files_editor.show_diff {
        crate::diff_view::render_diff_explorer(
            frame,
            &app.files_editor.file_diff_parsed,
            &app.files_editor.file_diff_state,
            editor_area,
        );
        return;
    }

    let ed = &app.files_editor;
    let editor_focused = !app.files_sidebar_focused
        || matches!(app.input_mode, InputMode::FileEdit | InputMode::FileFind);
    let dirty_mark = if ed.dirty { " ● modified" } else { "" };
    let mode_tag = if app.input_mode == InputMode::FileFind {
        "FIND"
    } else if ed.editing {
        "EDIT"
    } else {
        "VIEW"
    };
    let find_suffix = if app.input_mode == InputMode::FileFind {
        format!(" · /{}▌", app.input_buffer)
    } else if !ed.search_query.is_empty() {
        format!(" · /{} (n/N)", ed.search_query)
    } else {
        String::new()
    };
    let title = if ed.rel_path.is_empty() {
        " Code Viewer / Editor · select a file from tree ".to_string()
    } else {
        format!(
            " {} [{mode_tag}]{dirty_mark} · Ln {}, Col {}{find_suffix} ",
            ed.rel_path,
            ed.cursor_row + 1,
            ed.cursor_col + 1
        )
    };
    let block = theme::panel_block(title, editor_focused);
    let inner = block.inner(editor_area);
    let inner_h = usize::from(inner.height).max(1);

    let lines: Vec<Line<'static>> = if let Some(notice) = &ed.read_only_notice {
        vec![Line::from(Span::styled(
            notice.clone(),
            Style::default().fg(ACCENT_AMBER),
        ))]
    } else if ed.file_path.is_none() {
        vec![
            Line::from(Span::styled(
                "Select a file in the Project Tree (Enter / →) to view or edit.",
                Style::default().fg(TEXT_MUTED),
            )),
            Line::from(""),
            Line::from(Span::styled(
                "Shortcuts: [i] Built-in Editor · [Ctrl+S] Save · [Ctrl+Z/Y] Undo/Redo · [d] Git Diff · [E] External $EDITOR",
                Style::default().fg(TEXT_SECONDARY),
            )),
        ]
    } else {
        ed.lines
            .get(ed.scroll_row..)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .take(inner_h)
            .map(|(offset, text)| {
                let row_idx = ed.scroll_row + offset;
                let is_cur = ed.editing && row_idx == ed.cursor_row;
                let ln_style = Style::default().fg(if is_cur { ACCENT_CYAN } else { TEXT_MUTED });
                let mut spans = vec![Span::styled(format!("{:>4} │ ", row_idx + 1), ln_style)];
                if is_cur {
                    let chars: Vec<char> = text.chars().collect();
                    let col = ed.cursor_col.min(chars.len());
                    let before: String = chars[..col].iter().collect();
                    let caret: String = chars
                        .get(col)
                        .map(|c| c.to_string())
                        .unwrap_or_else(|| " ".to_string());
                    let after: String = if col < chars.len() {
                        chars[col + 1..].iter().collect()
                    } else {
                        String::new()
                    };
                    if !before.is_empty() {
                        spans.push(Span::styled(before, Style::default().fg(TEXT_PRIMARY)));
                    }
                    spans.push(Span::styled(
                        caret,
                        Style::default()
                            .fg(SURFACE_MODAL)
                            .bg(ACCENT_CYAN)
                            .add_modifier(Modifier::BOLD),
                    ));
                    if !after.is_empty() {
                        spans.push(Span::styled(after, Style::default().fg(TEXT_PRIMARY)));
                    }
                } else {
                    let ext = ed.file_extension();
                    spans.extend(crate::code_editor::highlight_code_line(
                        ext,
                        text,
                        &ed.search_query,
                    ));
                }
                Line::from(spans)
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(lines).block(block), editor_area);
}

fn draw_goal_criteria_modal(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(76, 70, frame.area());
    frame.render_widget(Clear, area);
    let block = theme::modal_block(
        format!(
            " Goal Acceptance Criteria ({}) ",
            app.goal_criteria_draft.len()
        ),
        ACCENT_CYAN,
    )
    .title_bottom(" a Add · e Edit · m Method · s Save · Space Req · d Del ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let lines: Vec<Line<'static>> = if app.goal_criteria_draft.is_empty() {
        vec![Line::from(Span::styled(
            "No acceptance criteria yet. Press [a] to add a criterion (Required/Optional + verify method).",
            Style::default().fg(TEXT_MUTED),
        ))]
    } else {
        app.goal_criteria_draft
            .iter()
            .enumerate()
            .map(|(idx, c)| {
                let sel = idx == app.goal_criteria_selected;
                let bg = if sel {
                    SURFACE_CARD_ACTIVE
                } else {
                    Color::Reset
                };
                let req_tag = if c.required { "[REQ]" } else { "[OPT]" };
                Line::from(vec![
                    Span::styled(
                        if sel { "▸ " } else { "  " },
                        Style::default().fg(ACCENT_CYAN).bg(bg),
                    ),
                    Span::styled(
                        format!("{req_tag} "),
                        Style::default()
                            .fg(if c.required { ACCENT_AMBER } else { TEXT_MUTED })
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("[{}] ", c.verify_method.label()),
                        Style::default().fg(ACCENT_CYAN).bg(bg),
                    ),
                    Span::styled(c.title.clone(), Style::default().fg(TEXT_PRIMARY).bg(bg)),
                ])
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn draw_files_grep_modal(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(82, 76, frame.area());
    frame.render_widget(Clear, area);
    let block = theme::modal_block(
        format!(
            " Project Search (G) · {} match(es) ",
            app.files_grep_results.len()
        ),
        ACCENT_CYAN,
    )
    .title_bottom(" ↑↓ Select · Enter Jump to File:Line · Esc Close ");
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(1)])
        .split(inner);

    let input_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(ACCENT_CYAN))
        .title(" Query ");
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(&app.input_buffer, Style::default().fg(TEXT_PRIMARY)),
            Span::styled("▌", Style::default().fg(ACCENT_CYAN)),
        ]))
        .block(input_block),
        sections[0],
    );

    let list_h = usize::from(sections[1].height).max(1);
    let scroll = app.files_grep_selected.saturating_sub(list_h / 2);
    let rows: Vec<Line<'static>> = if app.input_buffer.trim().is_empty() {
        vec![Line::from(Span::styled(
            "Type text to search across project files (skips .git, target, node_modules, binaries).",
            Style::default().fg(TEXT_MUTED),
        ))]
    } else if app.files_grep_results.is_empty() {
        vec![Line::from(Span::styled(
            format!("No matches for `{}`.", app.input_buffer),
            Style::default().fg(TEXT_MUTED),
        ))]
    } else {
        app.files_grep_results
            .get(scroll..)
            .unwrap_or_default()
            .iter()
            .enumerate()
            .take(list_h)
            .map(|(offset, hit)| {
                let idx = scroll + offset;
                let selected = idx == app.files_grep_selected;
                let bg = if selected {
                    SURFACE_MODAL
                } else {
                    Color::Reset
                };
                Line::from(vec![
                    Span::styled(
                        if selected { "▸ " } else { "  " },
                        Style::default().fg(ACCENT_CYAN).bg(bg),
                    ),
                    Span::styled(
                        format!("{}:{}  ", hit.rel_path, hit.line_no),
                        Style::default()
                            .fg(if selected {
                                ACCENT_CYAN
                            } else {
                                ACCENT_PRIMARY
                            })
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        hit.snippet.clone(),
                        Style::default().fg(TEXT_PRIMARY).bg(bg),
                    ),
                ])
            })
            .collect()
    };
    frame.render_widget(Paragraph::new(rows), sections[1]);
}

fn draw_task_review_diff(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(94, 86, frame.area());
    frame.render_widget(Clear, area);
    let title = format!(
        " Task Diff · {} · {} ",
        app.task_review_summary,
        app.task_diff_state.mode.label()
    );
    let controls = if app.can_approve_task() {
        " h/l/Tab Pane · ↑↓ Scroll · s Split/Unified · [/] Hunk · a Approve · r Changes · Esc Back "
    } else {
        " h/l/Tab Pane · ↑↓ Scroll · s Split/Unified · [/] Hunk · Esc Back "
    };
    let block = theme::modal_block(title, ACCENT_CYAN).title_bottom(controls);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if app.task_diff_parsed.files.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::styled(
                app.task_review_diff.as_str(),
                Style::default().fg(TEXT_MUTED),
            )),
            inner,
        );
    } else {
        crate::diff_view::render_diff_explorer(
            frame,
            &app.task_diff_parsed,
            &app.task_diff_state,
            inner,
        );
    }
}

fn timeline_lines(source: &str, limit: usize) -> Vec<&str> {
    let mut rows: Vec<_> = source
        .lines()
        .rev()
        .take(4096)
        .filter(|line| {
            let Some((time, action)) = line
                .strip_prefix("[activity +")
                .and_then(|s| s.split_once("s] "))
            else {
                return false;
            };
            let kind = action.split(" · ").next().unwrap_or(action);
            time.parse::<u64>().is_ok()
                && matches!(
                    kind,
                    "Read" | "Write" | "Edit" | "Run" | "Search" | "Agent" | "Done" | "Failed"
                )
        })
        .take(limit.min(64))
        .collect();
    rows.reverse();
    rows
}

fn draw_timeline(frame: &mut Frame<'_>, app: &App) {
    let (source, status) = if app.active_tab == ActiveTab::Chat {
        if app.is_active_project_chat_running() {
            (app.chat_streaming.as_str(), app.chat_activity_label())
        } else {
            (
                app.chat_messages
                    .iter()
                    .rev()
                    .find(|m| m.role == ChatRole::Assistant)
                    .map_or("", |m| m.content.as_str()),
                "Last response".into(),
            )
        }
    } else {
        (
            app.active_output_text(),
            if app.is_selected_task_running() {
                app.task_activity_label()
            } else {
                "Task log".into()
            },
        )
    };
    let area = frame.area();
    let width = area.width.saturating_sub(2).min(96);
    let height = area.height.saturating_sub(2).min(16);
    let rect = Rect::new(
        area.x + (area.width - width) / 2,
        area.y + (area.height - height) / 2,
        width,
        height,
    );
    let mut rows = vec![Line::styled(status, Style::default().fg(ACCENT_AMBER))];
    let count = usize::from(height.saturating_sub(3));
    let events = timeline_lines(source, count);
    if events.is_empty() {
        let visible = visible_agent_output(source);
        let mut lines: Vec<_> = visible
            .lines()
            .rev()
            .filter(|l| !l.trim().is_empty())
            .take(count)
            .collect();
        if lines.is_empty() {
            rows.push(Line::raw("No activity reported yet"));
        }
        lines.reverse();
        rows.extend(lines.into_iter().map(|s| Line::raw(s.to_string())));
    } else {
        rows.extend(
            events
                .into_iter()
                .map(|s| Line::styled(s, Style::default().fg(ACCENT_CYAN))),
        );
    }
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(rows).block(theme::modal_block(
            " Activity timeline · t/Esc fold ",
            ACCENT_CYAN,
        )),
        rect,
    );
}

#[cfg(test)]
#[test]
fn timeline_bounded_distinct_runs() {
    assert_eq!(
        timeline_lines(
            "[activity +2s] Read · src/main.rs\n[activity +3s] Run · cargo test\nmalformed",
            1
        ),
        vec!["[activity +3s] Run · cargo test"]
    );
    assert!(timeline_lines("Read the plan", 4).is_empty());
}

fn draw_attention(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(80, 52, frame.area());
    frame.render_widget(Clear, area);
    let alerts = if !cfg!(target_os = "macos") {
        ""
    } else if app.desktop_alerts() {
        "· n alerts on "
    } else {
        "· n alerts off "
    };
    let block = theme::modal_block(
        format!(" Activity · Needs Attention {alerts}"),
        ACCENT_AMBER,
    )
    .title_bottom(" ↑↓ select · Enter open · f refresh · d dismiss · Esc ");
    let rows = usize::from(block.inner(area).height).max(1);
    let start = (app.attention_index + 1).saturating_sub(rows);
    let end = (start + rows).min(app.attention_entries.len());
    let mut lines: Vec<Line<'_>> = (start..end)
        .map(|i| {
            let entry = &app.attention_entries[i];
            Line::styled(
                format!(
                    "{} {}",
                    if i == app.attention_index { "›" } else { " " },
                    entry.label
                ),
                Style::default().fg(if i == app.attention_index {
                    ACCENT_AMBER
                } else {
                    TEXT_PRIMARY
                }),
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::from("No pending questions or approvals"));
    }
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_run_history(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(75, 50, frame.area());
    frame.render_widget(Clear, area);
    let block = theme::modal_block(" Run History ", ACCENT_CYAN)
        .title_bottom(" ↑↓ select · Enter view · Esc back ");
    let window = usize::from(block.inner(area).height).max(1);
    let start = (app.run_history_index + 1).saturating_sub(window);
    let end = (start + window).min(app.run_history.len());
    let mut lines: Vec<Line<'_>> = (start..end)
        .map(|index| {
            let run = &app.run_history[index];
            let line = format!(
                "{} #{} · {} · {}{} · {:.1}s",
                if index == app.run_history_index {
                    "›"
                } else {
                    " "
                },
                run.attempt,
                run.status.as_str(),
                run.agent,
                if run.model.is_empty() {
                    String::new()
                } else {
                    format!("/{}", run.model)
                },
                run.duration_ms as f64 / 1000.0
            );
            Line::styled(
                line,
                Style::default().fg(if index == app.run_history_index {
                    ACCENT_CYAN
                } else {
                    TEXT_PRIMARY
                }),
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::from("No completed attempts"));
    }
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn draw_task_transcript(frame: &mut Frame<'_>, app: &App, area: Rect) {
    let show_live = app.input_mode == InputMode::ViewLiveOutput && app.is_selected_task_running();
    let log = app.active_output_text();
    let text = if log.is_empty() {
        if show_live {
            "Waiting for task output..."
        } else {
            "No output recorded for this task."
        }
    } else {
        log
    };

    let compact = area.height < 12;
    let [heading_area, body_area, controls_area] = Layout::vertical([
        Constraint::Length(3),
        Constraint::Min(4),
        Constraint::Length(if compact { 1 } else { 3 }),
    ])
    .areas(area);

    // 1. Framed Header Card (Status pill + attempt/agent/duration + task title + quota)
    let (badge_label, badge_bg, header_border) = if show_live {
        (" ● RUNNING ", BORDER_LIVE, BORDER_LIVE)
    } else if let Some(run) = &app.output_view_run {
        match run.status {
            aiboard_core::RunStatus::Passed => (" ✓ PASSED ", ACCENT_GREEN, ACCENT_GREEN),
            aiboard_core::RunStatus::Failed | aiboard_core::RunStatus::Unavailable => {
                (" ✖ FAILED ", ACCENT_RED, BORDER_DANGER)
            }
            aiboard_core::RunStatus::Timeout => (" ⏱ TIMEOUT ", ACCENT_AMBER, ACCENT_AMBER),
            aiboard_core::RunStatus::Cancelled => (" ⊘ CANCELLED ", TEXT_MUTED, BORDER_MUTED),
            aiboard_core::RunStatus::Running => (" ● RUNNING ", BORDER_LIVE, BORDER_LIVE),
        }
    } else {
        (" TASK ", ACCENT_PRIMARY, BORDER_MUTED)
    };

    let header_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(header_border))
        .title(" Task Output ")
        .title_style(
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD),
        )
        .padding(Padding::horizontal(1));
    let header_inner = header_block.inner(heading_area);
    frame.render_widget(header_block, heading_area);

    let mut header_spans = vec![
        Span::styled(
            badge_label,
            Style::default()
                .fg(SURFACE_MODAL)
                .bg(badge_bg)
                .add_modifier(Modifier::BOLD),
        ),
        Span::raw(" "),
    ];
    if show_live {
        header_spans.push(Span::styled(
            format!("{}  ·  ", app.elapsed_label()),
            Style::default().fg(BORDER_LIVE),
        ));
    } else if let Some(run) = &app.output_view_run {
        let dur = format_human_duration_ms(run.duration_ms as f64);
        header_spans.push(Span::styled(
            format!("#{} · {} · {}  ·  ", run.attempt, run.agent, dur),
            Style::default().fg(TEXT_SECONDARY),
        ));
    }
    header_spans.push(Span::styled(
        app.output_view_task_title.as_str(),
        Style::default()
            .fg(TEXT_PRIMARY)
            .add_modifier(Modifier::BOLD),
    ));
    let heading_line = Line::from(header_spans);
    if let Some((agent, model)) = app.task_limits_target() {
        let limits = app.inline_provider_limits(agent, model);
        let (title_rect, quota_rect) = split_limits_line(header_inner, &limits, 26);
        frame.render_widget(Paragraph::new(heading_line), title_rect);
        render_limits_line(frame, quota_rect, limits);
    } else {
        frame.render_widget(Paragraph::new(heading_line), header_inner);
    }

    // 2. Framed Scrollable Output Body
    let body_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if show_live { BORDER_LIVE } else { BORDER_FOCUS }))
        .padding(Padding::horizontal(1));
    let body_inner = body_block.inner(body_area);

    let mut layout = app.output_layout.borrow_mut();
    let empty_context = crate::markdown::OutputContext::default();
    let prefix = app.active_output_context().unwrap_or(&empty_context);
    let rows = layout.rows(
        text,
        usize::from(body_inner.width).max(1),
        !app.show_raw_output,
        prefix,
    );
    let total_rows = rows.len();
    let visible_rows = usize::from(body_inner.height);
    let last_scroll = total_rows.saturating_sub(visible_rows.max(1));
    app.output_last_scroll.set(last_scroll);
    let scroll = if app.output_follow_tail {
        last_scroll
    } else {
        app.output_scroll.min(last_scroll)
    };
    let end = scroll.saturating_add(visible_rows).min(total_rows);

    let mode_tag = if app.show_raw_output { "Raw" } else { "Clean" };
    let scroll_badge = if total_rows == 0 {
        format!(" {mode_tag} ")
    } else if app.output_follow_tail || end >= total_rows {
        format!(" {mode_tag} · {total_rows} lines · Bottom ")
    } else {
        format!(" {mode_tag} · {}–{end}/{total_rows} ", scroll + 1)
    };
    let body_block = body_block
        .title(Line::from(Span::styled(
            scroll_badge,
            Style::default().fg(TEXT_MUTED),
        )))
        .title_alignment(ratatui::layout::Alignment::Right);
    frame.render_widget(body_block, body_area);
    frame.render_widget(
        Paragraph::new(rows[scroll..end].to_vec()).style(Style::default().fg(TEXT_PRIMARY)),
        body_inner,
    );

    // 3. Framed Contextual Action Bar
    let view_label = if app.show_raw_output { "Clean" } else { "Raw" };
    let action_line = if show_live {
        let latest_step = timeline_lines(text, 1)
            .into_iter()
            .next()
            .and_then(|l| l.split_once("s] ").map(|(_, rest)| rest));
        let mut spans = vec![
            Span::styled(
                " [x] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_RED)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Stop  ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                " [t] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Timeline  ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                format!("[y] Copy · [v] {view_label} · [Esc] Back"),
                Style::default().fg(TEXT_MUTED),
            ),
        ];
        if let Some(step) = latest_step {
            let short_step = truncate_with_ellipsis(step, 36);
            spans.push(Span::styled("  ·  Now: ", Style::default().fg(TEXT_MUTED)));
            spans.push(Span::styled(short_step, Style::default().fg(ACCENT_AMBER)));
        }
        Line::from(spans)
    } else if app.can_approve_task() {
        Line::from(vec![
            Span::styled(
                " [a] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_GREEN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Approve  ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                " [D] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Diff  ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                " [H] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" History  ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                format!("[y] Copy · [v] {view_label} · [Esc] Back"),
                Style::default().fg(TEXT_MUTED),
            ),
        ])
    } else {
        Line::from(vec![
            Span::styled(
                " [D] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Diff  ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                " [H] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_PRIMARY)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" History  ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                " [y] ",
                Style::default()
                    .fg(SURFACE_MODAL)
                    .bg(ACCENT_AMBER)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" Copy  ", Style::default().fg(TEXT_PRIMARY)),
            Span::styled(
                format!("[v] {view_label} · [↑↓/g/G] Scroll · [Esc] Back"),
                Style::default().fg(TEXT_MUTED),
            ),
        ])
    };

    if compact {
        frame.render_widget(Paragraph::new(action_line), controls_area);
    } else {
        let controls_bar = Paragraph::new(action_line).block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_MUTED))
                .padding(Padding::horizontal(1)),
        );
        frame.render_widget(controls_bar, controls_area);
    }
}

fn goal_approval_is_current(
    goal: &aiboard_core::Goal,
    pinned: &crate::goal_ui::PinnedGoalDecision,
) -> bool {
    goal.id == pinned.goal_id
        && goal.state_version == pinned.state_version
        && pinned.verified_tree_hash.is_some()
        && goal.verified_tree_hash == pinned.verified_tree_hash
        && goal.status.can_approve()
}

fn draw_compact_goal_approval(
    frame: &mut Frame<'_>,
    goal: &aiboard_core::Goal,
    pinned: &crate::goal_ui::PinnedGoalDecision,
    limits: String,
) {
    let screen = frame.area();
    let width = screen.width.min(68);
    let height = screen.height.min(9);
    let area = Rect::new(
        screen.x + screen.width.saturating_sub(width) / 2,
        screen.y + screen.height.saturating_sub(height) / 2,
        width,
        height,
    );
    frame.render_widget(Clear, area);
    let current = goal_approval_is_current(goal, pinned);
    let (message, actions) = if current && goal.verify_config().is_manual() {
        (
            "Manual review required. Approve only after checking the changes.",
            " a Confirm & approve · d Diff · v Details · Esc close ",
        )
    } else if current {
        (
            "Approve to merge the verified changes.",
            " a Approve & merge · d Diff · v Details · Esc close ",
        )
    } else {
        (
            "Goal changed. Close and reopen to review it.",
            " Esc close ",
        )
    };
    let lines = vec![
        Line::styled(
            pinned.title.as_str(),
            Style::default().add_modifier(Modifier::BOLD),
        ),
        Line::from(format!("Check: {}", goal.verify_cmd)),
        Line::from(message),
    ];
    let mut panel = theme::modal_block(" Approve Goal ", ACCENT_GREEN).title_bottom(actions);
    if aiboard_rsi::adlc::approval::enforced() {
        panel = panel.title_top(" ADLC evidence required ");
    }
    if Span::raw(limits.as_str()).width() + 17 <= usize::from(area.width) {
        panel = panel.title_top(quota_title(limits));
    }
    frame.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(panel),
        area,
    );
}

pub(crate) fn quota_title(text: String) -> Line<'static> {
    Line::styled(text, Style::default().fg(TEXT_SECONDARY)).right_aligned()
}

fn quota_on_input_form<'a>(block: Block<'a>, app: &App, width: u16) -> Block<'a> {
    if let Some((agent, model)) = app.form_limits_target() {
        let limits = app.inline_provider_limits(agent, model);
        if Span::raw(limits.as_str()).width() + 3 <= usize::from(width) {
            return block.title_bottom(quota_title(limits));
        }
    }
    block
}

fn split_limits_line(area: Rect, limits: &str, min_heading: u16) -> (Rect, Option<Rect>) {
    let width = Span::raw(limits).width() as u16;
    if area.width < width.saturating_add(min_heading) {
        return (area, None);
    }
    let [heading, quota] =
        Layout::horizontal([Constraint::Min(min_heading), Constraint::Length(width)]).areas(area);
    (heading, Some(quota))
}

fn render_limits_line(frame: &mut Frame<'_>, area: Option<Rect>, limits: String) {
    if let Some(area) = area {
        frame.render_widget(Paragraph::new(quota_title(limits)), area);
    }
}

fn draw_context_inspector(frame: &mut Frame<'_>, app: &App) {
    let bounds = frame.area();
    let width = bounds.width.saturating_sub(2).min(88);
    let height = bounds.height.saturating_sub(2).min(19);
    let area = Rect::new(
        bounds.x + (bounds.width - width) / 2,
        bounds.y + (bounds.height - height) / 2,
        width,
        height,
    );
    let mut lines = vec![Line::styled(
        format!(
            "Estimated total: {} tokens",
            app.context_inspector.total_tokens()
        ),
        Style::default().fg(ACCENT_CYAN),
    )];
    for (index, section) in app.context_inspector.sections.iter().enumerate() {
        let included = app.context_inspector.included(section.kind);
        let marker = if section.mandatory {
            "🔒"
        } else if included {
            "[x]"
        } else {
            "[ ]"
        };
        let style = if index == app.context_inspector.selected {
            Style::default()
                .fg(ACCENT_CYAN)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT_PRIMARY)
        };
        lines.push(Line::styled(
            format!(
                "{marker} {} — {} · ~{} tokens",
                section.source,
                if included { "included" } else { "excluded" },
                section.estimated_tokens()
            ),
            style,
        ));
    }
    let controls = if app.context_task.is_some() {
        " ↑↓ select · Space toggle · Enter run · Esc cancel "
    } else {
        " ↑↓ select · Space toggle · Enter apply · Esc cancel "
    };
    frame.render_widget(Clear, area);
    let block = theme::modal_block(" Context Inspector · PgUp/PgDn details ", ACCENT_CYAN)
        .title_bottom(controls);
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let [summary, detail] = Layout::vertical([
        Constraint::Length(lines.len() as u16 + 1),
        Constraint::Min(0),
    ])
    .areas(inner);
    frame.render_widget(Paragraph::new(lines), summary);
    if let Some(section) = app
        .context_inspector
        .sections
        .get(app.context_inspector.selected)
    {
        let preview = Paragraph::new(section.content.as_str())
            .style(Style::default().fg(TEXT_SECONDARY))
            .wrap(Wrap { trim: false })
            .scroll((app.context_inspector.scroll, 0));
        frame.render_widget(preview, detail);
    }
}

fn draw_help_modal(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(76, 78, frame.area());
    frame.render_widget(Clear, area);

    let sections = crate::key_registry::help_sections(app);
    let mut lines: Vec<Line<'static>> = Vec::new();
    for (idx, section) in sections.into_iter().enumerate() {
        if idx > 0 {
            lines.push(Line::from(""));
        }
        lines.push(Line::from(Span::styled(
            section.title,
            Style::default()
                .fg(ACCENT_AMBER)
                .add_modifier(Modifier::BOLD),
        )));
        for item in section.items {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  {:<22}", item.key),
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(item.label, Style::default().fg(TEXT_PRIMARY)),
            ]));
        }
    }

    let help = Paragraph::new(lines)
        .scroll((app.help_scroll, 0))
        .wrap(Wrap { trim: false })
        .block(
            theme::modal_block(" Help & Keyboard Shortcuts ", ACCENT_PRIMARY)
                .title_bottom(" ↑↓/jk Scroll · PgUp/Dn Page · g Top · Esc/? Close "),
        );
    frame.render_widget(help, area);
}

fn draw_task_dependencies(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(70, 64, frame.area());
    frame.render_widget(Clear, area);
    let block = theme::modal_block(" Task Prerequisites ", ACCENT_CYAN)
        .title_bottom(" ↑↓ select · Space toggle · Enter save · Esc back ");
    let height = usize::from(block.inner(area).height).max(1);
    let start = (app.dependency_index + 1).saturating_sub(height);
    let candidates: Vec<_> = app.dependency_candidates().collect();
    let end = (start + height).min(candidates.len());
    let mut lines: Vec<_> = (start..end)
        .map(|index| {
            let task = candidates[index];
            let selected = index == app.dependency_index;
            let checked = if app.dependency_selection.contains(&task.id) {
                "[x]"
            } else {
                "[ ]"
            };
            Line::styled(
                format!(
                    "{} {checked} {} · {}",
                    if selected { "›" } else { " " },
                    task.title,
                    task.status.label()
                ),
                Style::default().fg(if selected { ACCENT_CYAN } else { TEXT_PRIMARY }),
            )
        })
        .collect();
    if lines.is_empty() {
        lines.push(Line::from("No other regular tasks in this project"));
    }
    frame.render_widget(Paragraph::new(lines).block(block), area);
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

fn draw_proposal_category_modal(frame: &mut Frame<'_>, app: &App) {
    let area = centered_rect(64, 46, frame.area());
    frame.render_widget(Clear, area);

    let items: Vec<ListItem<'_>> = PROPOSAL_CATEGORIES
        .iter()
        .enumerate()
        .map(|(idx, (_, label, target))| {
            let is_sel = idx == app.selected_proposal_category_idx;
            let bg = if is_sel {
                SURFACE_CARD_ACTIVE
            } else {
                SURFACE_MODAL
            };
            let prefix = if is_sel { "▸ " } else { "  " };
            ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{prefix}{label}"),
                    Style::default()
                        .fg(if is_sel { ACCENT_MAGENTA } else { TEXT_PRIMARY })
                        .bg(bg)
                        .add_modifier(if is_sel {
                            Modifier::BOLD
                        } else {
                            Modifier::empty()
                        }),
                ),
                Span::styled(
                    format!("  ({target})"),
                    Style::default().fg(TEXT_MUTED).bg(bg),
                ),
            ]))
        })
        .collect();

    let list = List::new(items).block(theme::modal_block(
        " New [RSI] Proposal — Step 1/3: Category (j/k, Enter, Esc) ",
        ACCENT_MAGENTA,
    ));
    frame.render_widget(list, area);
}

fn is_error_text(content: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "error:",
        "error (",
        "agent error:",
        "chat error:",
        "failed to authenticate",
        "authentication failed",
        "unauthorized",
        "fatal:",
        "permission denied",
        "invalid model",
        "db error",
        "command failed",
        "panicked at",
    ];
    for line in content.lines().filter(|l| !l.trim().is_empty()).take(3) {
        let lower = line.trim().to_ascii_lowercase();
        if PREFIXES.iter().any(|p| lower.starts_with(p))
            || lower.contains("failed to authenticate:")
            || lower.contains("invalid model selection")
        {
            return true;
        }
    }
    false
}

fn is_error_status(status: &str) -> bool {
    let lower = status.trim().to_ascii_lowercase();
    lower.starts_with("error:")
        || lower.starts_with("chat ai error")
        || lower.starts_with("db error")
        || lower.starts_with("file not found")
        || lower.starts_with("cannot ")
        || lower.starts_with("failed ")
        || lower.starts_with("invalid ")
        || lower.contains("error:")
        || lower.contains("failed:")
        || lower.contains("failed (")
        || lower.contains("timed_out")
        || lower.contains("timed out")
        || lower.contains("status=timeout")
        || lower.contains("not found:")
        || lower.contains("failed to ")
}

fn render_error_block(content: &str) -> Vec<Line<'static>> {
    let mut out = Vec::new();
    let mut first_non_empty = true;
    for raw in content.lines() {
        let style = if first_non_empty && !raw.trim().is_empty() {
            first_non_empty = false;
            Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(ACCENT_RED)
        };
        out.push(Line::from(vec![
            Span::styled(
                "┃ ",
                Style::default().fg(ACCENT_RED).add_modifier(Modifier::BOLD),
            ),
            Span::styled(raw.to_string(), style),
        ]));
    }
    if out.is_empty() {
        out.push(Line::from(Span::styled(
            "┃ (empty error output)",
            Style::default().fg(ACCENT_RED),
        )));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_core::{
        FailureTag, GoldenTask, RunEvent, RunEventType, RunRecord, RunStatus, Task, new_id,
    };
    use aiboard_db::Database;
    use chrono::Utc;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use tempfile::TempDir;

    fn render_to_string(app: &App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal.draw(|f| draw(f, app)).expect("draw");
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..height {
            for x in 0..width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn provider_limits_use_the_current_selection_and_restore_the_composer() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let task = Task::new("Selected task", "", "test-board", "implementer");
        db.insert_task(&task).expect("task");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let limits = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        app.handle_key(limits);
        assert!(render_to_string(&app, 80, 24).contains("Provider Limits · test-board"));
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(key(KeyCode::Char('c')));
        app.chat_agent = "test-chat".into();
        app.handle_paste("This draft stays");
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        app.handle_paste("quota");
        app.handle_key(key(KeyCode::Enter));
        assert!(render_to_string(&app, 80, 24).contains("Provider Limits · test-chat"));
        let attachment = tmp.path().join("notes.md");
        std::fs::write(&attachment, "Test attachment").expect("attachment");
        app.handle_paste(&attachment.to_string_lossy());
        assert!(app.chat_attachments.is_empty());
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::ChatInput);
        assert_eq!(app.input_buffer, "This draft stays");
    }

    #[test]
    fn command_palette_searches_other_projects_and_preserves_composer() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let initial_project = app.projects.first().expect("initial project").clone();
        let project = aiboard_core::Project::new("Second Workspace", tmp.path().to_string_lossy());
        app.db.insert_project(&project).expect("project");
        let mut task = aiboard_core::Task::new("Ship parser", "", "codex", "implementer");
        task.project_id.clone_from(&project.id);
        app.db.insert_task(&task).expect("task");
        let thread = app
            .db
            .create_chat_thread(&project.id, "Release Notes")
            .expect("thread");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let palette = KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL);
        app.handle_key(key(KeyCode::Char('c')));
        app.handle_paste("Keep this draft");
        app.handle_key(palette);
        app.handle_paste("thread second release");
        let screen = render_to_string(&app, 80, 24);
        assert!(screen.contains("Command Palette"));
        assert!(screen.contains("Release Notes"));
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::ChatInput);
        assert_eq!(app.input_buffer, "Keep this draft");
        app.handle_key(palette);
        app.handle_paste("thread second release");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_tab, ActiveTab::Chat);
        assert_eq!(app.active_project_id, project.id);
        assert_eq!(app.active_chat_thread.as_deref(), Some(thread.id.as_str()));
        app.handle_key(palette);
        app.handle_paste("task second parser");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_tab, ActiveTab::Board);
        assert_eq!(app.selected_task().map(|task| &task.id), Some(&task.id));
        app.handle_key(palette);
        app.handle_paste("command metrics");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_tab, ActiveTab::RsiMetrics);
        app.handle_key(palette);
        app.handle_paste("unmatched xyz");
        assert!(render_to_string(&app, 80, 24).contains("No matching results"));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::CommandPalette);
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(palette);
        app.handle_paste(&format!("project {}", initial_project.id));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_project_id, initial_project.id);
        assert_eq!(app.active_tab, ActiveTab::Board);
    }

    #[test]
    fn chat_threads_sidebar_shows_transcript_and_preserves_thread_drafts() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let project_id = app.active_project_id.clone();
        let thread = app
            .db
            .create_chat_thread(&project_id, "Research")
            .expect("thread");
        app.db
            .insert_chat_message_for_thread(
                &project_id,
                Some(&thread.id),
                ChatRole::Assistant,
                "THREAD_REPLY",
            )
            .expect("thread reply");
        app.db
            .insert_chat_message(&project_id, ChatRole::Assistant, "MAIN_REPLY")
            .expect("main reply");
        app.reload().expect("reload");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('c')));
        app.handle_paste("Main draft");
        app.handle_key(key(KeyCode::Esc));
        let screen = render_to_string(&app, 80, 24);
        assert!(
            screen.contains("Threads")
                && screen.contains("Research")
                && screen.contains("MAIN_REPLY")
        );
        app.handle_key(key(KeyCode::Char('s')));
        assert_eq!(app.input_mode, InputMode::ChatThreads);
        app.handle_key(key(KeyCode::Down));
        assert!(render_to_string(&app, 80, 24).contains("MAIN_REPLY"));
        app.handle_key(key(KeyCode::Enter));
        let screen = render_to_string(&app, 80, 24);
        assert!(screen.contains("THREAD_REPLY") && !screen.contains("MAIN_REPLY"));
        app.handle_key(key(KeyCode::Char('b')));
        assert!(!render_to_string(&app, 80, 24).contains("Threads (s/T)"));
        app.handle_key(key(KeyCode::Char('s')));
        assert_eq!(app.input_mode, InputMode::ChatThreads);
        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_buffer, "Main draft");
    }

    #[test]
    fn sidebar_shortcuts_support_focus_creation_and_tab_switching() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let focus = key(KeyCode::Char('s'));
        let hide = key(KeyCode::Char('b'));
        let new_item = key(KeyCode::Char('n'));
        let back = key(KeyCode::Right);

        app.handle_key(hide);
        app.handle_key(focus);
        assert!(!app.sidebar_collapsed);
        assert_eq!(app.board_focus, BoardFocus::Sidebar);
        app.handle_key(new_item);
        assert_eq!(app.input_mode, InputMode::NewProjectName);
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(back);
        assert_eq!(app.board_focus, BoardFocus::Board);
        app.handle_key(focus);
        app.handle_key(key(KeyCode::Char('5')));
        assert_eq!(app.active_tab, ActiveTab::Chat);

        app.handle_key(focus);
        app.handle_key(new_item);
        assert_eq!(app.input_mode, InputMode::NewChatThread);
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(back);
        assert_eq!(app.input_mode, InputMode::Normal);
        app.handle_key(focus);
        app.handle_key(hide);
        assert!(app.chat_sidebar_collapsed);
        app.handle_key(focus);
        assert!(!app.chat_sidebar_collapsed);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.active_tab, ActiveTab::Files);
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.active_tab, ActiveTab::Board);
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.board_focus, BoardFocus::Board);
    }

    #[test]
    fn goal_signoff_opens_compact_and_details_are_optional() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let mut goal = aiboard_core::Goal::new(
            app.active_project_id.clone(),
            "Ship improvements",
            "Ship tested improvements",
            "cargo test",
            "codex",
            "",
        );
        goal.status = aiboard_core::GoalStatus::AwaitingFinalSignOff;
        goal.verified_tree_hash = Some("tree".into());
        app.db.insert_goal(&goal).expect("goal");
        app.reload().expect("reload");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('V')));
        let compact = render_to_string(&app, 80, 24);
        assert!(compact.contains("Approve Goal"));
        assert!(compact.contains("cargo test"));
        assert!(compact.contains("v Details"));
        assert!(!compact.contains("Check History"));
        app.handle_key(key(KeyCode::Char('v')));
        assert!(render_to_string(&app, 120, 40).contains("Check History"));
        app.handle_key(key(KeyCode::Char('v')));
        assert!(render_to_string(&app, 120, 40).contains("Approve Goal"));
        // Pressing `d` from compact sign-off jumps straight into the Code Diff viewer
        app.handle_key(key(KeyCode::Char('d')));
        app.goal_worktree_patch =
            "diff --git a/src/lib.rs b/src/lib.rs\n@@ -1,2 +1,2 @@\n-old_line\n+new_line\n"
                .to_string();
        let diff_view = render_to_string(&app, 120, 40);
        assert!(diff_view.contains("Code Diff"));
        assert!(diff_view.contains("+new_line"));
        assert!(diff_view.contains("-old_line"));
        app.handle_key(key(KeyCode::Char('d')));
        assert!(render_to_string(&app, 120, 40).contains("Agent Output & Summary"));
        assert_eq!(
            app.pinned_goal_decision.as_ref().expect("pinned").goal_id,
            goal.id
        );
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::Normal);
    }

    #[test]
    fn chat_and_task_output_hide_context_until_requested() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let payload = "<recent_chat_history>\nCHAT_CONTEXT_MARKER\n</recent_chat_history>\n<previous_run_context attempt=\"2\">\nRUN_CONTEXT_MARKER\n</previous_run_context>\n[ACTION:CREATE_TASK] TECHNICAL_ACTION_MARKER\nVisible reply and error details";
        db.insert_chat_message(
            aiboard_core::DEFAULT_PROJECT_ID,
            ChatRole::Assistant,
            payload,
        )
        .expect("chat");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('5')));
        let summary = render_to_string(&app, 80, 24);
        assert!(summary.contains("Visible reply and error details"));
        assert!(!summary.contains("CHAT_CONTEXT_MARKER"));
        assert!(!summary.contains("TECHNICAL_ACTION_MARKER"));
        app.handle_key(key(KeyCode::Char('v')));
        assert!(render_to_string(&app, 120, 40).contains("CHAT_CONTEXT_MARKER"));

        app.handle_key(key(KeyCode::Char('1')));
        app.selected_task_output = payload.to_string();
        app.handle_key(key(KeyCode::Enter));
        let summary = render_to_string(&app, 80, 24);
        assert!(summary.contains("Visible reply and error details"));
        assert!(!summary.contains("RUN_CONTEXT_MARKER"));
        app.handle_key(key(KeyCode::Char('v')));
        assert!(render_to_string(&app, 120, 40).contains("RUN_CONTEXT_MARKER"));
        assert_eq!(app.selected_task_output, payload);
    }

    #[test]
    fn chat_composer_keeps_multiline_draft_and_shows_caret_at_top() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('c')));
        app.handle_paste("START_THไทย\r\nsecond\nthird\n");
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::SHIFT));
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::CONTROL));
        app.handle_paste(&"long\tdraft line\n".repeat(12));
        app.handle_paste("END_MARKER");
        assert!(
            app.input_buffer
                .starts_with("START_THไทย\nsecond\nthird\n\n\n")
        );
        assert!(render_to_string(&app, 80, 24).contains("END_MARKER"));
        assert!(render_to_string(&app, 80, 15).contains("END_MARKER"));
        app.handle_key(KeyEvent::new(KeyCode::Home, KeyModifiers::CONTROL));
        let screen = render_to_string(&app, 80, 24);
        assert!(screen.contains("│START_THไทย"));
        assert!(screen.contains("Ctrl+J"));
        assert!(!screen.contains("END_MARKER"));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::End));
        app.handle_key(key(KeyCode::Char('!')));
        assert!(app.input_buffer.contains("\nsecond!\n"));
        app.show_jobs_monitor = true;
        app.jobs_monitor_focused = true;
        app.handle_key(key(KeyCode::Tab));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert!(!app.jobs_monitor_focused);
        app.handle_key(key(KeyCode::Enter));
        assert!(app.input_with_cursor().contains("second!│"));
    }

    #[test]
    fn output_viewer_scrolls_wrapped_rows_and_reflows_after_resize() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.selected_task_output = format!(
            "START_MARKER\n{}\nEND_MARKER",
            "ไทย **text** with words that wrap in a narrow viewer. ".repeat(120)
        );
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Enter));
        assert!(render_to_string(&app, 80, 24).contains("END_MARKER"));
        let narrow_end = app.output_last_scroll.get();
        app.handle_key(key(KeyCode::Char('g')));
        assert!(render_to_string(&app, 80, 24).contains("START_MARKER"));
        app.handle_key(key(KeyCode::PageDown));
        assert!(!render_to_string(&app, 80, 24).contains("START_MARKER"));
        app.handle_key(key(KeyCode::Char('G')));
        assert!(render_to_string(&app, 120, 40).contains("END_MARKER"));
        assert!(app.output_last_scroll.get() < narrow_end);
    }

    fn fixture_run(task: &Task, attempt: u32, status: RunStatus, output: &str) -> RunRecord {
        RunRecord {
            id: new_id("run"),
            task_id: task.id.clone(),
            agent: "codex".into(),
            model: "test-model".into(),
            role: "implementer".into(),
            attempt,
            status,
            first_pass: false,
            exit_code: Some(if status == RunStatus::Passed { 0 } else { 1 }),
            duration_ms: 1_500,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: None,
            log_excerpt: output.into(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
        }
    }

    #[test]
    fn run_history_selects_old_output_and_cannot_approve_it_or_a_stale_latest() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut task = Task::new("History", "", "codex", "implementer");
        task.status = TaskStatus::Review;
        db.insert_task(&task).expect("task");
        db.insert_run(&fixture_run(&task, 1, RunStatus::Failed, "OLDER FAILURE"))
            .expect("old run");
        db.insert_run(&fixture_run(&task, 2, RunStatus::Passed, "LATEST PASS"))
            .expect("new run");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.selected_col = 2;
        app.refresh_selected_task_output();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_output_text(), "LATEST PASS");
        app.handle_key(key(KeyCode::Char('H')));
        let picker = render_to_string(&app, 80, 24);
        assert!(picker.contains("test-model") && picker.contains("1.5s"));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_output_text(), "OLDER FAILURE");
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(
            app.db
                .get_task(&task.id)
                .expect("read")
                .expect("task")
                .status,
            TaskStatus::Review
        );
        app.handle_key(key(KeyCode::Char('H')));
        app.handle_key(key(KeyCode::Up));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.active_output_text(), "LATEST PASS");
        let seen_run = app
            .db
            .latest_run_for_task(&task.id)
            .expect("read")
            .expect("run");
        app.db
            .insert_run(&fixture_run(&task, 3, RunStatus::Failed, "CONCURRENT RUN"))
            .expect("newer run");
        let applied = app
            .db
            .approve_review_run_with::<aiboard_db::DbError>(&task.id, &seen_run.id, || {
                panic!("a stale attempt must never be integrated")
            })
            .expect("stale approval");
        assert!(!applied);
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(
            app.db
                .get_task(&task.id)
                .expect("read")
                .expect("task")
                .status,
            TaskStatus::Review
        );
    }

    #[test]
    fn task_diff_opens_saved_attempt_and_persists_revision_feedback() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::write(tmp.path().join(".aiboard"), "").expect("marker");
        let db = Database::open_in_memory().expect("db");
        let mut task = Task::new("Render", "Improve the preview", "codex", "implementer");
        task.status = TaskStatus::Review;
        db.insert_task(&task).expect("task");
        let run = fixture_run(&task, 1, RunStatus::Passed, "output");
        db.insert_task_run_with_artifact(
            &run,
            false,
            Some(b"diff --git a/preview.txt b/preview.txt\n+Preview text\n"),
        )
        .expect("run");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.selected_col = 2;
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Char('D')));
        let screen = render_to_string(&app, 80, 24);
        assert!(screen.contains("Task Diff") && screen.contains("+Preview text"));
        app.handle_key(key(KeyCode::Char('r')));
        app.set_input("Keep the original heading".into());
        app.handle_key(key(KeyCode::Enter));
        let stored = app.db.get_task(&task.id).expect("read").expect("task");
        assert_eq!(stored.status, TaskStatus::Backlog);
        assert!(stored.description.contains("Keep the original heading"));
    }

    #[test]
    fn wiki_proposal_needs_confirmation_and_deduplicates_publication() {
        let dir = TempDir::new().expect("tmp");
        let db = Database::open_in_memory().expect("db");
        let mut task = Task::new("A lesson", "", "codex", "implementer");
        task.status = TaskStatus::Review;
        db.insert_task(&task).expect("task");
        let run = fixture_run(&task, 1, RunStatus::Passed, "ok");
        db.insert_run(&run).expect("run");
        let mut app = App::new(dir.path().into(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.selected_col = 2;
        app.handle_key(key(KeyCode::Char('a')));
        app.selected_col = 3;
        app.handle_key(key(KeyCode::Char('W')));
        assert_eq!(app.input_mode, InputMode::Wiki);
        app.handle_key(key(KeyCode::Enter));
        assert!(render_to_string(&app, 80, 24).contains("Publish"));
        app.handle_key(key(KeyCode::Esc));
        app.handle_key(key(KeyCode::Esc));
        assert!(!dir.path().join("wiki").exists());
        for _ in 0..2 {
            app.handle_key(key(KeyCode::Char('W')));
            app.handle_key(key(KeyCode::Enter));
            app.handle_key(key(KeyCode::Char('y')));
            assert_eq!(app.input_mode, InputMode::Normal, "{}", app.status_message);
        }
        assert!(dir.path().join(format!("wiki/{}.md", run.id)).is_file());
        assert_eq!(
            app.db
                .list_memory_nodes(Some(&task.project_id))
                .expect("nodes")
                .iter()
                .filter(|n| n.key == format!("wiki:{}", run.id))
                .count(),
            1
        );
    }

    #[test]
    fn review_approval_from_board_and_saved_output() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut task = Task::new("First", "", "codex", "implementer");
        db.insert_task(&task).expect("insert");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(
            app.selected_task().expect("task").status,
            TaskStatus::Backlog
        );
        app.db
            .update_task_status(&task.id, TaskStatus::Review)
            .expect("review");
        app.reload().expect("reload");
        app.selected_col = 2;
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.tasks_in_col(2)[0].id, task.id);
        app.db
            .insert_run(&fixture_run(&task, 1, RunStatus::Passed, "passed"))
            .expect("first run");
        let first_id = task.id;
        task = Task::new("Second", "", "codex", "implementer");
        task.status = TaskStatus::Review;
        app.db.insert_task(&task).expect("second");
        app.db
            .insert_run(&fixture_run(&task, 1, RunStatus::Passed, "passed"))
            .expect("run");
        app.reload().expect("reload");
        app.selected_col = 2;
        assert!(render_to_string(&app, 80, 24).contains("Approve"));
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.tasks_in_col(3)[0].id, first_id);
        assert_eq!(app.selected_task().expect("second").id, task.id);
        app.handle_key(key(KeyCode::Enter));
        assert!(render_to_string(&app, 80, 24).contains("Approve"));
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.tasks_in_col(3).len(), 2);
        assert!(
            app.db
                .list_tasks()
                .expect("tasks")
                .iter()
                .all(|t| t.status == TaskStatus::Done)
        );
    }

    #[test]
    fn edit_task_preserves_metadata_and_cancels_both_fields() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut task = Task::new("Old", "Details", "codex", "implementer");
        task.attachments.push("brief.md".into());
        db.insert_task(&task).expect("insert");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('e')));
        assert!(render_to_string(&app, 80, 24).contains("Edit Task"));
        assert_eq!(app.input_buffer, "Old");
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        app.handle_key(key(KeyCode::Enter));
        assert!(app.input_buffer.is_empty());
        app.handle_paste("แก้ไข");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_buffer, "Details");
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.db.get_task(&task.id).expect("read"), Some(task.clone()));
        app.handle_key(key(KeyCode::Char('e')));
        app.handle_paste(" title");
        app.handle_key(key(KeyCode::Enter));
        app.handle_paste(" ใหม่");
        app.handle_key(key(KeyCode::Enter));
        let saved = app.db.get_task(&task.id).expect("read").expect("task");
        task.title = "Old title".into();
        task.description = "Details ใหม่".into();
        task.updated_at = saved.updated_at;
        assert_eq!(saved, task);
    }

    #[test]
    fn renders_all_three_tabs_and_handles_full_rsi_keyboard_flow() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");

        // Seed 2 failures so pressing `R` generates a proposal
        let task = Task::new("Build auth", "Token validation", "claude", "implementer");
        db.insert_task(&task).expect("insert task");
        let now = Utc::now();
        let run = RunRecord {
            id: new_id("run"),
            task_id: task.id.clone(),
            agent: "claude".to_string(),
            model: "sonnet".to_string(),
            role: "implementer".to_string(),
            attempt: 1,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: Some(1),
            duration_ms: 850,
            tokens_in: 100,
            tokens_out: 50,
            cost_usd: 0.01,
            harness_version: Some("v1".to_string()),
            log_excerpt: "missing context".to_string(),
            started_at: now,
            finished_at: Some(now),
        };
        db.insert_run(&run).expect("insert run");
        for idx in 0..2 {
            let ev = RunEvent {
                id: 0,
                run_id: run.id.clone(),
                task_id: task.id.clone(),
                event_type: RunEventType::GateFail,
                failure_tag: Some(FailureTag::MissingContext),
                summary: format!("missing symbol #{idx}"),
                error_sig: "E0425".to_string(),
                created_at: now,
            };
            db.insert_run_event(&ev).expect("insert event");
        }

        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        // Tab 1: Board at 100x28
        let board_view = render_to_string(&app, 100, 28);
        assert!(board_view.contains("PILOTBOARD"));
        assert!(board_view.contains("Backlog"));
        assert!(board_view.contains("Build auth"));

        // Create a new task via keyboard (`n`, type, Enter)
        app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        for ch in "New TUI card".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.tasks.len(), 2);

        // Move task to In Progress (`]`)
        app.handle_key(KeyEvent::new(KeyCode::Char(']'), KeyModifiers::NONE));
        assert_eq!(app.tasks_in_col(1).len(), 1);

        // Switch agent (`A`) on selected task in Backlog (`agy` -> `claude` -> `codex`) and pick model (`m`)
        app.handle_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
        assert_eq!(
            app.selected_task().map(|t| t.assigned_agent.as_str()),
            Some("claude")
        );
        app.handle_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
        assert_eq!(
            app.selected_task().map(|t| t.assigned_agent.as_str()),
            Some("codex")
        );
        app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        let picker_view = render_to_string(&app, 100, 30);
        assert!(picker_view.contains("Select Model for codex"));
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            app.selected_task().map(|t| t.model.as_str()),
            Some("gpt-5-codex")
        );

        // Run Retrospective (`R`) -> creates [RSI] proposal
        app.handle_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT));
        assert_eq!(app.proposals.len(), 1);

        // Tab 2: RSI & Metrics at 100x30 (includes Agent Routing Scoreboard)
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        let metrics_view = render_to_string(&app, 100, 30);
        assert!(metrics_view.contains("Agent / Role Performance"));
        assert!(metrics_view.contains("Agent Routing Scoreboard"));
        assert!(metrics_view.contains("missing_context"));

        // Register a golden task and press `e` in Tab 3 to run Shadow A/B Replay Eval
        let golden = GoldenTask::new(
            "Checklist mentions adlc-gate context",
            "grep -q 'adlc-gate context' \"$AIBOARD_HARNESS_DIR/skills/context-checklist.md\"",
            Some(FailureTag::MissingContext),
        );
        app.db.insert_golden_task(&golden).expect("insert golden");

        // Tab 3: Proposals at 120x35 -> run Shadow Eval (`e`), inspect A/B diff, approve (`a`), rollback (`u`)
        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE));
        let prop_view = render_to_string(&app, 120, 35);
        assert!(prop_view.contains("Proposal Diff & Trace Evidence"));
        assert!(prop_view.contains("context-checklist.md"));
        assert!(prop_view.contains("Shadow A/B Eval:"));
        assert!(prop_view.contains("passed"));

        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        assert_eq!(
            app.active_harness.as_ref().map(|h| h.version_tag.as_str()),
            Some("v2")
        );

        // Simulate quarantine flag on v2 and verify header displays red QUARANTINED banner
        let v2_id = app.active_harness.as_ref().expect("v2").id;
        app.db
            .set_harness_quarantined(v2_id, true)
            .expect("set quarantined");
        app.reload().expect("reload");
        let quarantined_view = render_to_string(&app, 120, 35);
        assert!(quarantined_view.contains("QUARANTINED"));

        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE));
        assert_eq!(
            app.active_harness.as_ref().map(|h| h.version_tag.as_str()),
            Some("v1")
        );

        // V4: Projects Sidebar + New Project (`P`) + Output Viewer (`o`)
        app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        let board_with_sidebar = render_to_string(&app, 110, 30);
        assert!(board_with_sidebar.contains("Projects (s/P)"));

        app.handle_key(KeyEvent::new(KeyCode::Char('P'), KeyModifiers::SHIFT));
        for ch in "demo-app".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.projects.len(), 2);
        assert_eq!(
            app.active_project().map(|p| p.name.as_str()),
            Some("demo-app")
        );
        assert!(app.tasks.is_empty());

        // Focus the inline task transcript and return to the Board.
        app.selected_task_output = "line 1\nline 2\nline 3\n".to_string();
        app.handle_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE));
        let viewer_screen = render_to_string(&app, 100, 30);
        assert!(viewer_screen.contains("Task Output"));
        assert!(viewer_screen.contains("line 3"));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.input_mode, InputMode::Normal);

        // Help modal (`?`) opens and closes cleanly
        app.handle_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        let help_screen = render_to_string(&app, 100, 30);
        assert!(help_screen.contains("Keyboard Shortcuts"));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(app.input_mode, InputMode::Normal);

        // V5: Tab 4 (Graph Memory) renders hubs & Detail Inspector + Full Detail Modal (`Enter`)
        app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE));
        let mem_view = render_to_string(&app, 110, 30);
        assert!(mem_view.contains("Graph Memory Hubs"));
        assert!(mem_view.contains("Memory Detail Inspector"));
        if !app.memory_hubs.is_empty() {
            app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            let detail_modal = render_to_string(&app, 110, 30);
            assert!(detail_modal.contains("Memory Node Detail"));
            app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        }

        // V6: Quick-jump `c` into Tab 5 (Project Control Chat), create task & remember lesson
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        assert_eq!(app.active_tab, ActiveTab::Chat);
        assert_eq!(app.input_mode, InputMode::ChatInput);
        for ch in "/task Chat created card".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.tasks.len(), 1);
        let chat_view = render_to_string(&app, 110, 30);
        assert!(chat_view.contains("Project Control Chat"));
        assert!(chat_view.contains("Chat created card"));

        // V7: Skill Picker (`S`) on Board attaches local project skill to task
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('1'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::SHIFT));
        let skill_view = render_to_string(&app, 110, 30);
        assert!(skill_view.contains("Attach Skill to Task"));
        assert!(skill_view.contains("context-checklist"));
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(
            app.selected_task().map(|t| t.skill.as_str()),
            Some("context-checklist")
        );

        // Collapse Sidebar (`b`) hides sidebar, expands board; pressing `b` again restores it
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(app.sidebar_collapsed);
        let collapsed_view = render_to_string(&app, 110, 30);
        assert!(!collapsed_view.contains("Projects (s/P)"));
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        assert!(!app.sidebar_collapsed);

        // Delete selected task (`d` -> confirm `y`)
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        let confirm_view = render_to_string(&app, 110, 30);
        assert!(confirm_view.contains("Confirm Delete Task"));
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        assert!(app.tasks.is_empty());
    }

    #[test]
    fn errors_render_prominently_in_chat_footer_and_output_preview() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        // 1. Chat error (even saved under Assistant role from earlier versions) renders red ✖ ERROR badge + ┃ bar
        app.active_tab = ActiveTab::Chat;
        app.db
            .insert_chat_message(
                &app.active_project_id,
                ChatRole::Assistant,
                "Failed to authenticate: this login reached its time limit",
            )
            .expect("insert chat error");
        app.status_message =
            "Error: Chat AI failed, exit 1 (120ms) — Failed to authenticate".into();
        app.reload().expect("reload");

        let chat_view = render_to_string(&app, 110, 24);
        assert!(chat_view.contains("✖ ERROR"));
        assert!(chat_view.contains("┃ Failed to authenticate"));
        assert!(!chat_view.contains("AI CONTROL"));

        // 2. Output preview highlights error output with ✖ ERROR title + ┃ bar
        app.active_tab = ActiveTab::Board;
        app.selected_task_output =
            "Error: invalid model selection (--model \"helium\")".to_string();
        let board_view = render_to_string(&app, 110, 24);
        assert!(board_view.contains("✖ ERROR"));
        assert!(board_view.contains("┃ Error: invalid model selection"));
    }

    #[test]
    fn proposals_tab_supports_manual_rsi_proposal_golden_benchmark_and_filter() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        // Switch to 3 Proposals tab — empty overview shows RSI pipeline & harness history
        app.handle_key(key(KeyCode::Char('3')));
        let empty_view = render_to_string(&app, 120, 32);
        assert!(empty_view.contains("RSI LOOP"));
        assert!(empty_view.contains("Closed-Loop RSI Pipeline"));
        assert!(empty_view.contains("Harness Version History"));

        // Press `g` to register a Golden Replay Benchmark
        app.handle_key(key(KeyCode::Char('g')));
        assert_eq!(app.input_mode, InputMode::NewGoldenTitle);
        for ch in "Smoke suite".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::NewGoldenPrompt);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.golden_tasks.len(), 1);
        assert_eq!(app.golden_tasks[0].title, "Smoke suite");

        // Press `n` to create a manual [RSI] proposal (3-step wizard)
        app.handle_key(key(KeyCode::Char('n')));
        assert_eq!(app.input_mode, InputMode::NewProposalCategory);
        let cat_view = render_to_string(&app, 120, 32);
        assert!(cat_view.contains("Prompt / Role Tuning"));
        app.handle_key(key(KeyCode::Char('j'))); // Skill / Checklist Update
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::NewProposalTitle);
        for ch in "Verify auth token".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::NewProposalRule);
        for ch in "Check token expiry before invoking agent CLI".chars() {
            app.handle_key(key(KeyCode::Char(ch)));
        }
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.proposals.len(), 1);
        assert_eq!(app.proposals[0].title, "Verify auth token");
        assert!(app.proposals[0].unified_diff.contains("Check token expiry"));

        let populated_view = render_to_string(&app, 120, 32);
        assert!(populated_view.contains("Verify auth token"));
        assert!(populated_view.contains("Golden: 1"));

        // Cycle filter `f`: All -> Pending (1) -> Promoted (0) -> Rejected (0) -> All (1)
        app.handle_key(key(KeyCode::Char('f')));
        assert_eq!(app.filtered_proposals().len(), 1);
        app.handle_key(key(KeyCode::Char('f')));
        assert_eq!(app.filtered_proposals().len(), 0);
        app.handle_key(key(KeyCode::Char('f')));
        assert_eq!(app.filtered_proposals().len(), 0);
        app.handle_key(key(KeyCode::Char('f')));
        assert_eq!(app.filtered_proposals().len(), 1);
    }

    #[test]
    fn goal_pulse_animates_and_new_runs_wait_for_output() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        let p0 = app.pulse_bar();
        app.tick_count = 4;
        let p4 = app.pulse_bar();
        assert_ne!(p0, p4);

        app.chat_started = Some(std::time::Instant::now());
        assert!(
            app.chat_activity_label()
                .contains("Waiting for first output")
        );
        assert!(
            app.task_activity_label()
                .contains("Waiting for first output")
        );
    }

    #[test]
    fn chat_jobs_monitor_toggles_and_renders_terminal_job() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        app.handle_key(key(KeyCode::Char('5')));
        app.handle_key(key(KeyCode::Char('M')));
        assert!(app.show_jobs_monitor);
        let empty_monitor = render_to_string(&app, 120, 30);
        assert!(empty_monitor.contains("Jobs Monitor"));

        let id = app.job_manager.spawn_terminal(
            app.active_project_id.clone(),
            tmp.path().to_path_buf(),
            "echo monitor-ok".to_string(),
        );
        for _ in 0..80 {
            app.poll_runner();
            if app.job_manager.running_count() == 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let populated = render_to_string(&app, 120, 30);
        assert!(populated.contains(&id));
        assert!(populated.contains("monitor-ok"));

        // Multi-line chat input auto-expands height and renders every line
        app.handle_key(key(KeyCode::Char('i')));
        app.handle_paste("First line\nSecond line\nThird line");
        let multiline_view = render_to_string(&app, 120, 30);
        assert!(multiline_view.contains("First line"));
        assert!(multiline_view.contains("Second line"));
        assert!(multiline_view.contains("Third line"));
    }

    #[test]
    fn chat_streams_live_text_and_scrolls_smoothly_with_keys_and_mouse() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        for i in 0..30 {
            db.insert_chat_message(
                aiboard_core::DEFAULT_PROJECT_ID,
                ChatRole::Assistant,
                &format!("Reply line {i}"),
            )
            .expect("msg");
        }
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('5')));

        // Streaming text appears live even in clean view (without needing `v`)
        let (_tx, rx) = std::sync::mpsc::channel();
        app.chat_rx = Some(rx);
        app.chat_started = Some(std::time::Instant::now());
        app.chat_run_project = Some(app.active_project_id.clone());
        app.chat_streaming = "[ACTION:ADD_MEMORY] hidden\nLIVE_DELTA_TOKEN".to_string();
        let screen = render_to_string(&app, 100, 24);
        assert!(screen.contains("LIVE_DELTA_TOKEN"));
        assert!(!screen.contains("[ACTION:ADD_MEMORY]"));

        let max_scroll = app.chat_max_scroll.get();
        assert!(max_scroll > 5, "expected scrollable transcript");
        assert_eq!(app.chat_scroll, None);

        // Pressing `k` from bottom steps up by 1 from actual max_scroll (not u16::MAX/2)
        app.handle_key(key(KeyCode::Char('k')));
        assert_eq!(app.chat_scroll, Some(max_scroll - 1));
        // Pressing `j` snaps cleanly back to auto-follow bottom (`None`)
        app.handle_key(key(KeyCode::Char('j')));
        assert_eq!(app.chat_scroll, None);

        // Mouse wheel scrolls smoothly even while composing in ChatInput
        app.handle_key(key(KeyCode::Char('i')));
        assert_eq!(app.input_mode, InputMode::ChatInput);
        app.handle_mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::ScrollUp,
            column: 20,
            row: 10,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.chat_scroll, Some(max_scroll.saturating_sub(3)));
        app.handle_mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::ScrollDown,
            column: 20,
            row: 10,
            modifiers: KeyModifiers::NONE,
        });
        assert_eq!(app.chat_scroll, None);
    }

    #[test]
    fn goal_crud_edit_switch_agent_and_delete_in_inspector() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let g1 = aiboard_core::Goal::new(
            app.active_project_id.clone(),
            "Goal One",
            "Goal One",
            "cargo test",
            "agy",
            "",
        );
        let g2 = aiboard_core::Goal::new(
            app.active_project_id.clone(),
            "Goal Two",
            "Goal Two",
            "cargo check",
            "codex",
            "",
        );
        app.db.insert_goal(&g1).expect("g1");
        app.db.insert_goal(&g2).expect("g2");
        app.reload().expect("reload");

        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        app.handle_key(key(KeyCode::Char('V')));
        assert_eq!(app.input_mode, InputMode::GoalDecision);

        // Edit current Goal title & verify_cmd
        app.handle_key(key(KeyCode::Char('e')));
        assert_eq!(app.input_mode, InputMode::EditGoalTitle);
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_paste("Updated Goal Title");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::EditGoalObjective);
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_paste("A distinct edited objective");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::EditGoalScope);
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_paste("src and tests");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::EditGoalOutOfScope);
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_paste("deployment");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::EditGoalVerifyCmd);
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_paste("cargo test -p aiboard-core");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::GoalDecision);
        assert!(app.goals.iter().any(|g| g.title == "Updated Goal Title"
            && g.objective == "A distinct edited objective"
            && g.scope == "src and tests"
            && g.out_of_scope == "deployment"
            && g.verify_cmd == "cargo test -p aiboard-core"));

        // Renaming leaves objective and both boundaries untouched.
        app.handle_key(key(KeyCode::Char('e')));
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_paste("Renamed only");
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_paste("cargo test -p aiboard-core");
        app.handle_key(key(KeyCode::Enter));
        let renamed = app
            .goals
            .iter()
            .find(|g| g.title == "Renamed only")
            .expect("renamed goal");
        assert_eq!(renamed.objective, "A distinct edited objective");
        assert_eq!(renamed.scope, "src and tests");
        assert_eq!(renamed.out_of_scope, "deployment");

        // Switch between multiple Goals with `]`
        let before_id = app
            .pinned_goal_decision
            .as_ref()
            .expect("pinned")
            .goal_id
            .clone();
        app.handle_key(key(KeyCode::Char(']')));
        let after_id = app
            .pinned_goal_decision
            .as_ref()
            .expect("pinned")
            .goal_id
            .clone();
        assert_ne!(before_id, after_id);

        // Cycle Goal agent with `A`
        let prev_agent = app.inspector_goal().expect("goal").agent.clone();
        app.handle_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
        let next_agent = app.inspector_goal().expect("goal").agent.clone();
        assert_ne!(prev_agent, next_agent);

        // Delete Goal with `D` + `y`
        let count_before = app.goals.len();
        app.handle_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::SHIFT));
        assert_eq!(app.input_mode, InputMode::ConfirmDeleteGoal);
        let confirm = render_to_string(&app, 100, 30);
        assert!(confirm.contains("Confirm Delete Goal"));
        app.handle_key(key(KeyCode::Char('y')));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.goals.len(), count_before - 1);
    }

    #[test]
    fn goal_list_modal_switches_and_focuses_selected_goal() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let g1 = aiboard_core::Goal::new(
            app.active_project_id.clone(),
            "Alpha Goal",
            "Alpha objective",
            "true",
            "agy",
            "",
        );
        let g2 = aiboard_core::Goal::new(
            app.active_project_id.clone(),
            "Beta Goal",
            "Beta objective",
            "cargo test",
            "codex",
            "",
        );
        app.db.insert_goal(&g1).expect("g1");
        app.db.insert_goal(&g2).expect("g2");
        app.reload().expect("reload");

        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        // Board banner shows `[L] 2 Goals`
        let board = render_to_string(&app, 120, 30);
        assert!(board.contains("[L] 2 Goals"));

        // Press `L` to open Goal List modal
        app.handle_key(KeyEvent::new(KeyCode::Char('L'), KeyModifiers::SHIFT));
        assert_eq!(app.input_mode, InputMode::GoalList);
        let modal = render_to_string(&app, 120, 30);
        assert!(modal.contains("Alpha Goal") && modal.contains("Beta Goal"));

        // Move selection and press Enter -> opens that Goal in Inspector & pins it as active_goal
        let initial_id = app.goals[app.selected_goal_idx].id.clone();
        app.handle_key(key(KeyCode::Down));
        let picked_id = app.goals[app.selected_goal_idx].id.clone();
        assert_ne!(initial_id, picked_id);
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::GoalDecision);
        assert_eq!(
            app.active_goal().map(|g| g.id.as_str()),
            Some(picked_id.as_str())
        );

        // Press `l` inside Goal Inspector -> returns to Goal List
        app.handle_key(key(KeyCode::Char('l')));
        assert_eq!(app.input_mode, InputMode::GoalList);
    }

    #[test]
    fn files_tab_browses_tree_edits_saves_and_requests_external_editor() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join("src")).expect("src");
        std::fs::write(tmp.path().join("src/lib.rs"), "pub fn hi() {}\n").expect("lib");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);

        // Open Tab `6 Files`
        app.handle_key(key(KeyCode::Char('6')));
        assert_eq!(app.active_tab, ActiveTab::Files);
        let screen = render_to_string(&app, 120, 30);
        assert!(screen.contains("Project Files"));
        assert!(screen.contains("src"));

        // Expand `src`, select `lib.rs`, open it
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.files_editor.rel_path, "src/lib.rs");
        let opened = render_to_string(&app, 120, 30);
        assert!(opened.contains("pub fn hi()"));

        // Enter built-in edit mode, edit, Ctrl+S save, Esc exit
        app.handle_key(key(KeyCode::Char('i')));
        assert_eq!(app.input_mode, InputMode::FileEdit);
        app.handle_key(key(KeyCode::End));
        app.handle_paste("\n// saved from TUI");
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        assert!(!app.files_editor.dirty);
        assert!(
            std::fs::read_to_string(tmp.path().join("src/lib.rs"))
                .expect("read")
                .contains("// saved from TUI")
        );
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::Normal);

        // Press `E` -> queues external $EDITOR path
        app.handle_key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::SHIFT));
        assert!(
            app.pending_external_editor
                .as_ref()
                .is_some_and(|p| p.ends_with("src/lib.rs"))
        );
    }

    #[test]
    fn chat_transcript_cache_reuses_rendered_lines_and_invalidates_on_change() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.active_tab = ActiveTab::Chat;
        app.db
            .insert_chat_message(
                &app.active_project_id,
                ChatRole::Assistant,
                "## Cached Reply\n\n| Col | Val |\n|---|---|\n| A | 1 |",
            )
            .expect("insert msg");
        app.reload().expect("reload");

        let _ = render_to_string(&app, 100, 30);
        assert_eq!(app.chat_transcript_cache.borrow().history_rebuilds(), 1);

        // Redrawing at same width/messages (e.g. while scrolling) must hit the cache.
        app.chat_scroll = Some(0);
        let _ = render_to_string(&app, 100, 30);
        let _ = render_to_string(&app, 100, 30);
        assert_eq!(app.chat_transcript_cache.borrow().history_rebuilds(), 1);

        // Toggling raw mode invalidates and rebuilds once.
        app.show_raw_chat = true;
        let _ = render_to_string(&app, 100, 30);
        assert_eq!(app.chat_transcript_cache.borrow().history_rebuilds(), 2);

        // Changing terminal width invalidates and rebuilds once.
        let _ = render_to_string(&app, 120, 30);
        assert_eq!(app.chat_transcript_cache.borrow().history_rebuilds(), 3);
    }

    #[test]
    fn mouse_click_focuses_tabs_board_cards_and_chat_panes() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

        let left_click = |column, row| MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column,
            row,
            modifiers: KeyModifiers::NONE,
        };

        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let mut review_task =
            aiboard_core::Task::new("Review Card", "details", "claude", "implementer");
        review_task.project_id = app.active_project_id.clone();
        review_task.status = TaskStatus::Review;
        app.db.insert_task(&review_task).expect("insert task");
        let thread = app
            .db
            .create_chat_thread(&app.active_project_id, "Perf Thread")
            .expect("create thread");
        app.reload().expect("reload");

        // Render Board to populate UiHitMap.
        let _ = render_to_string(&app, 120, 36);
        let (card_col, card_row, card_rect) = app
            .ui_hit_map
            .borrow()
            .board_cards
            .iter()
            .copied()
            .find(|(c, _, _)| *c == 2)
            .expect("review card rect");
        assert!(app.handle_mouse(left_click(card_rect.x + 1, card_rect.y)));
        assert_eq!(app.selected_col, card_col);
        assert_eq!(app.selected_row, card_row);

        // Click the "5 Chat" header tab.
        let chat_tab_rect = app
            .ui_hit_map
            .borrow()
            .header_tabs
            .iter()
            .find(|(tab, _)| *tab == ActiveTab::Chat)
            .map(|(_, rect)| *rect)
            .expect("chat tab rect");
        assert!(app.handle_mouse(left_click(chat_tab_rect.x + 1, chat_tab_rect.y)));
        assert_eq!(app.active_tab, ActiveTab::Chat);

        // Render Chat to populate Chat hit rects.
        let _ = render_to_string(&app, 120, 36);
        let input_rect = app.ui_hit_map.borrow().chat_input.expect("chat input rect");
        assert!(app.handle_mouse(left_click(input_rect.x + 2, input_rect.y + 1)));
        assert_eq!(app.input_mode, InputMode::ChatInput);

        // Type a draft, then click the transcript to focus transcript while keeping draft.
        app.handle_paste("keep my draft");
        let transcript_rect = app
            .ui_hit_map
            .borrow()
            .chat_transcript
            .expect("chat transcript rect");
        assert!(app.handle_mouse(left_click(transcript_rect.x + 2, transcript_rect.y + 2)));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.chat_draft, "keep my draft");

        // Click the named thread row in the Threads sidebar.
        let thread_rect = app
            .ui_hit_map
            .borrow()
            .chat_thread_rows
            .iter()
            .find(|(idx, _)| *idx == 1)
            .map(|(_, rect)| *rect)
            .expect("named thread rect");
        assert!(app.handle_mouse(left_click(thread_rect.x + 1, thread_rect.y)));
        assert_eq!(app.active_chat_thread.as_deref(), Some(thread.id.as_str()));
    }

    #[test]
    fn has_live_activity_tracks_idle_vs_active_state() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        assert!(!app.has_live_activity());

        let (_tx, rx) = std::sync::mpsc::channel();
        app.chat_rx = Some(rx);
        assert!(app.has_live_activity());

        app.chat_rx = None;
        assert!(!app.has_live_activity());
    }

    #[test]
    fn files_tab_find_grep_syntax_and_handoff() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join("src")).expect("mkdir");
        std::fs::write(
            tmp.path().join("src/lib.rs"),
            "pub fn alpha() -> i32 {\n    let target = 42;\n    target\n}\n",
        )
        .expect("write lib");
        std::fs::write(
            tmp.path().join("src/other.rs"),
            "// comment\npub fn needle_fn() -> bool {\n    true\n}\n",
        )
        .expect("write other");

        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.handle_key(KeyEvent::from(KeyCode::Char('6')));
        assert_eq!(app.active_tab, ActiveTab::Files);

        // Project-wide grep (`G`) -> type "needle_fn" -> Enter jumps directly to src/other.rs:2
        app.handle_key(KeyEvent::from(KeyCode::Char('G')));
        assert_eq!(app.input_mode, InputMode::FilesGrep);
        app.handle_paste("needle_fn");
        assert_eq!(app.files_grep_results.len(), 1);
        assert_eq!(app.files_grep_results[0].rel_path, "src/other.rs");
        assert_eq!(app.files_grep_results[0].line_no, 2);
        let grep_rendered = render_to_string(&app, 100, 30);
        assert!(grep_rendered.contains("src/other.rs:2"));

        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.files_editor.rel_path, "src/other.rs");
        assert_eq!(app.files_editor.cursor_row, 1);

        // In-file find (`Ctrl+F`) -> search "true" -> Enter jumps to line 3
        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        assert_eq!(app.input_mode, InputMode::FileFind);
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_key(KeyEvent::from(KeyCode::Backspace));
        app.handle_paste("true");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.files_editor.cursor_row, 2);

        // Render with syntax highlighting & search indicator
        let file_rendered = render_to_string(&app, 100, 30);
        assert!(file_rendered.contains("src/other.rs"));
        assert!(file_rendered.contains("/true"));

        // Handoff to Chat (`@`): attaches file, inserts @rel_path:line into draft, opens ChatInput
        app.handle_key(KeyEvent::from(KeyCode::Char('@')));
        assert_eq!(app.active_tab, ActiveTab::Chat);
        assert_eq!(app.input_mode, InputMode::ChatInput);
        assert!(app.chat_attachments.contains(&"src/other.rs".to_string()));
        assert!(app.input_buffer.contains("@src/other.rs:3"));

        // Switch back to Files and handoff to New Task (`T`)
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        app.handle_key(KeyEvent::from(KeyCode::Char('6')));
        app.handle_key(KeyEvent::from(KeyCode::Char('T')));
        assert_eq!(app.active_tab, ActiveTab::Board);
        assert_eq!(app.input_mode, InputMode::NewTaskTitle);
        assert!(app.input_buffer.contains("src/other.rs:3"));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.tasks.len(), 1);
        assert_eq!(app.tasks[0].attachments, vec!["src/other.rs".to_string()]);
    }

    #[test]
    fn s39_footer_hints_help_scroll_thai_input_and_memory_confirm() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        db.upsert_memory_node(
            aiboard_core::DEFAULT_PROJECT_ID,
            aiboard_core::MemoryNodeKind::Lesson,
            "lesson:retry-policy",
            "Always backoff before retrying payments",
            1.0,
        )
        .expect("memory node");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        // 80x24 and 120x40 render cleanly with primary hints visible
        let small = render_to_string(&app, 80, 24);
        let wide = render_to_string(&app, 120, 40);
        assert!(small.contains("[n] New") && small.contains("[?] More"));
        assert!(wide.contains("[n] New") && wide.contains("[?] More"));

        // Scrollable Help (`?`) -> j scrolls -> Esc returns to Normal
        app.handle_key(KeyEvent::from(KeyCode::Char('?')));
        assert_eq!(app.input_mode, InputMode::Help);
        app.handle_key(KeyEvent::from(KeyCode::Char('j')));
        assert_eq!(app.help_scroll, 1);
        let help_view = render_to_string(&app, 80, 24);
        assert!(help_view.contains("Help & Keyboard Shortcuts"));
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::Normal);

        // Thai typing & multi-line paste in ChatInput do not trigger shortcuts
        app.handle_key(KeyEvent::from(KeyCode::Char('5')));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::ChatInput);
        for ch in "ทดสอบภาษาไทย qdas".chars() {
            app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
        }
        app.handle_paste("\nบรรทัดสอง");
        assert!(!app.should_quit);
        assert_eq!(app.input_buffer, "ทดสอบภาษาไทย qdas\nบรรทัดสอง");
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::Normal);

        // S45 safety pulled into S39: single `d` or `a` in Memory opens confirmation modal;
        // Esc cancels with zero deletion and zero file writes.
        app.handle_key(KeyEvent::from(KeyCode::Char('4')));
        assert_eq!(app.active_tab, ActiveTab::Memory);
        assert_eq!(app.memory_hubs.len(), 1);

        app.handle_key(KeyEvent::from(KeyCode::Char('a')));
        assert_eq!(app.input_mode, InputMode::ConfirmPromoteMemory);
        let promote_modal = render_to_string(&app, 80, 24);
        assert!(promote_modal.contains("lesson:retry-policy"));
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert!(
            !tmp.path()
                .join(".aiboard/harness/skills/memory-lessons.md")
                .exists()
        );

        app.handle_key(KeyEvent::from(KeyCode::Char('d')));
        assert_eq!(app.input_mode, InputMode::ConfirmDeleteMemory);
        let del_modal = render_to_string(&app, 80, 24);
        assert!(del_modal.contains("lesson:retry-policy"));
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.memory_hubs.len(), 1);

        // Confirm delete with `y` actually deletes
        app.handle_key(KeyEvent::from(KeyCode::Char('d')));
        app.handle_key(KeyEvent::from(KeyCode::Char('y')));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert!(app.memory_hubs.is_empty());
    }

    #[test]
    fn s40_s41_s42_visual_plan_editor_review_fencing_and_provider_choice() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.handle_key(KeyEvent::from(KeyCode::Char('5')));
        assert_eq!(app.active_tab, ActiveTab::Chat);

        // S40: Toggle Plan mode, preserve draft across opening/closing Plan Editor
        app.handle_key(KeyEvent::from(KeyCode::Char('o')));
        assert!(app.chat_plan_mode);
        app.chat_draft = "keep draft".into();
        app.chat_draft_cursor = 10;
        app.chat_attachments = vec!["src/main.rs".into()];

        // Open visual Plan Editor with `p`
        app.handle_key(KeyEvent::from(KeyCode::Char('p')));
        assert_eq!(app.input_mode, InputMode::PlanEditor);
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.chat_draft, "keep draft");
        assert_eq!(app.chat_attachments, vec!["src/main.rs".to_string()]);

        // S40: Non-Codex provider in Plan mode prompts user instead of silently switching
        app.chat_agent = "claude".into();
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        app.handle_paste("Add payment retry");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::AskUserChoice);
        assert_eq!(app.chat_agent, "claude"); // never silently switched!
        let choice_view = render_to_string(&app, 100, 30);
        assert!(choice_view.contains("Continue with claude (warning: no CLI read-only sandbox)"));
        assert!(choice_view.contains("Plan / "));
        assert!(!choice_view.contains("Terminal confirmation"));
        app.handle_key(KeyEvent::from(KeyCode::Esc));

        // S41 + S42: Open Plan Editor, add 3 steps, set step 3 to wait for 1 & 2, swap 1 & 2,
        // save -> review -> approve -> create 3 tasks in Backlog -> open Board
        app.handle_key(KeyEvent::from(KeyCode::Char('p')));
        assert_eq!(app.input_mode, InputMode::PlanEditor);
        for title in [
            "Add retry policy",
            "Show retry status",
            "Test failed payments",
        ] {
            app.handle_key(KeyEvent::from(KeyCode::Char('a')));
            assert_eq!(app.input_mode, InputMode::PlanStepEdit);
            app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
            app.handle_key(KeyEvent::from(KeyCode::Backspace));
            app.handle_paste(title);
            app.handle_key(KeyEvent::from(KeyCode::Enter));
        }
        // Edit step 3 ("Test failed payments"): Tab -> Desc, Tab -> WaitFor, toggle both 1 & 2
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        app.handle_key(KeyEvent::from(KeyCode::Tab));
        app.handle_key(KeyEvent::from(KeyCode::Tab));
        app.handle_key(KeyEvent::from(KeyCode::Char(' ')));
        app.handle_key(KeyEvent::from(KeyCode::Down));
        app.handle_key(KeyEvent::from(KeyCode::Char(' ')));
        app.handle_key(KeyEvent::from(KeyCode::Enter));

        // Render Plan Editor at 80x24 and 120x40
        let plan_small = render_to_string(&app, 80, 24);
        let plan_wide = render_to_string(&app, 120, 40);
        assert!(plan_small.contains("Test failed payments"));
        assert!(plan_wide.contains("After 1, 2"));

        // Review (`r`) -> auto-saves rev 1 -> Approve (`a`) -> Create (`Enter`) -> Open Board (`Enter`)
        app.handle_key(KeyEvent::from(KeyCode::Char('r')));
        let review_view = render_to_string(&app, 100, 30);
        assert!(review_view.contains("No agent will run yet"));
        app.handle_key(KeyEvent::from(KeyCode::Char('a')));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.tasks.len(), 3);
        assert!(app.tasks.iter().all(|t| t.status == TaskStatus::Backlog));

        // Open tasks on Board
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.active_tab, ActiveTab::Board);
        assert_eq!(app.input_mode, InputMode::Normal);
    }

    #[test]
    fn s43_s44_s45_task_details_goal_save_without_start_and_memory_search_wiki() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        db.upsert_memory_node(
            aiboard_core::DEFAULT_PROJECT_ID,
            aiboard_core::MemoryNodeKind::Lesson,
            "lesson:payment-idempotency",
            "Use idempotency keys on payment retries",
            1.0,
        )
        .expect("lesson");
        db.upsert_memory_node(
            aiboard_core::DEFAULT_PROJECT_ID,
            aiboard_core::MemoryNodeKind::ErrorSig,
            "error:timeout",
            "Upstream gateway timeout",
            1.0,
        )
        .expect("error");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        // S43: New Task -> Tab opens Details panel -> Enter creates with description
        app.handle_key(KeyEvent::from(KeyCode::Char('n')));
        app.handle_paste("Retry worker");
        app.handle_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.input_mode, InputMode::EditTaskDescription);
        app.handle_paste("Handle transient 502s with exponential backoff");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.tasks.len(), 1);
        assert_eq!(
            app.tasks[0].description,
            "Handle transient 502s with exponential backoff"
        );

        // S44: New Goal -> Save goal (default) saves WITHOUT starting any background process
        app.handle_key(KeyEvent::from(KeyCode::Char('G')));
        app.handle_paste("Harden checkout retries");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::NewGoalObjective);
        let authoring = render_to_string(&app, 80, 24);
        assert!(authoring.contains("Objective"));
        app.handle_paste("Make retries safe and bounded");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::NewGoalScope);
        app.handle_paste("worker and persistence paths");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::NewGoalOutOfScope);
        app.handle_paste("UI redesign");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::NewGoalVerifyCmd);
        assert!(!app.new_goal_start_immediately);
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.goals.len(), 1);
        assert_eq!(app.goals[0].objective, "Make retries safe and bounded");
        assert_eq!(app.goals[0].scope, "worker and persistence paths");
        assert_eq!(app.goals[0].out_of_scope, "UI redesign");
        assert!(!app.is_goal_running());

        // S45: Memory search (/), kind filter (f), provenance label, and separate Project Wiki note (w)
        app.handle_key(KeyEvent::from(KeyCode::Char('4')));
        assert_eq!(app.active_tab, ActiveTab::Memory);
        let mem_small = render_to_string(&app, 80, 24);
        assert!(mem_small.contains("Legacy node (no provenance)"));

        app.handle_key(KeyEvent::from(KeyCode::Char('/')));
        assert_eq!(app.input_mode, InputMode::MemorySearch);
        app.handle_paste("idempotency");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.filtered_memory_hubs().len(), 1);

        // Write project Wiki note (`w`) does NOT touch .aiboard/harness/
        app.handle_key(KeyEvent::from(KeyCode::Char('w')));
        let wiki_entries: Vec<_> = std::fs::read_dir(tmp.path().join(".aiboard/wiki"))
            .expect("wiki dir")
            .flatten()
            .collect();
        assert_eq!(wiki_entries.len(), 1);
        assert!(
            wiki_entries[0]
                .file_name()
                .to_string_lossy()
                .starts_with("memory-lesson-payment-idempotency-")
        );
        assert!(
            !tmp.path()
                .join(".aiboard/harness/skills/memory-lessons.md")
                .exists()
        );
    }

    #[test]
    fn board_column_scrolls_to_keep_selected_card_visible() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        for i in 1..=15 {
            let task = Task::new(format!("Card #{i:02}"), "", "agy", "implementer");
            db.insert_task(&task).expect("insert");
        }
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        // At 80x24, top cards are visible and overflow indicator shows ↓
        let top = render_to_string(&app, 80, 24);
        assert!(top.contains("Card #01"));
        assert!(!top.contains("Card #15"));
        assert!(top.contains("↓"));

        // Move down to the 15th card — column scrolls down so Card #15 is visible and ↑ shows
        for _ in 0..14 {
            app.handle_key(KeyEvent::from(KeyCode::Down));
        }
        assert_eq!(app.selected_row, 14);
        let bottom = render_to_string(&app, 80, 24);
        assert!(bottom.contains("Card #15"));
        assert!(bottom.contains("↑"));
    }

    #[test]
    fn chat_composer_suggests_slash_commands_and_at_files() {
        let tmp = TempDir::new().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join("src")).expect("mkdir");
        std::fs::write(tmp.path().join("src/main.rs"), "fn main() {}\n").expect("write main");
        std::fs::write(tmp.path().join("src/auth.rs"), "pub fn login() {}\n").expect("write auth");

        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.handle_key(KeyEvent::from(KeyCode::Char('5')));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::ChatInput);

        // Type `/pl` -> command suggestion popup shows `/plan`, Tab completes `/plan `
        for ch in "/pl".chars() {
            app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
        }
        assert!(app.chat_suggest.is_some());
        let cmd_screen = render_to_string(&app, 100, 30);
        assert!(cmd_screen.contains("Commands (/)"));
        assert!(cmd_screen.contains("/plan"));
        app.handle_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.input_buffer, "/plan ");
        assert!(app.chat_suggest.is_none());

        // Type `@au` -> file suggestion popup shows `src/auth.rs`, Tab inserts `@src/auth.rs ` & attaches it
        for ch in "@au".chars() {
            app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
        }
        assert!(app.chat_suggest.is_some());
        let file_screen = render_to_string(&app, 100, 30);
        assert!(file_screen.contains("Files (@)"));
        assert!(file_screen.contains("src/auth.rs"));
        app.handle_key(KeyEvent::from(KeyCode::Tab));
        assert_eq!(app.input_buffer, "/plan @src/auth.rs ");
        assert!(app.chat_attachments.contains(&"src/auth.rs".to_string()));
    }

    #[test]
    fn s46_to_s50_goal_v2_no_true_preflight_criteria_and_separate_objective() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        // S46: Non-code folder leaves verify_cmd empty (`Not configured`), NOT `"true"`,
        // and allows saving as a draft without starting!
        app.handle_key(KeyEvent::from(KeyCode::Char('G')));
        app.handle_paste("Add Google Login");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        app.handle_paste("Users can sign in with Google");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::NewGoalVerifyCmd);
        assert!(app.input_buffer.is_empty());
        let modal_view = render_to_string(&app, 120, 40);
        assert!(modal_view.contains("Not configured"));

        // Save draft succeeds even when verify_cmd is empty
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.input_mode, InputMode::Normal);
        assert_eq!(app.goals.len(), 1);
        assert!(app.goals[0].verify_cmd.is_empty());
        assert!(!app.is_goal_running());

        // S49: Open Goal Inspector (`V`) -> open Criteria editor (`c`) -> add criterion -> toggle method -> save
        app.handle_key(KeyEvent::from(KeyCode::Char('V')));
        assert_eq!(app.input_mode, InputMode::GoalDecision);
        app.handle_key(KeyEvent::from(KeyCode::Char('c')));
        assert_eq!(app.input_mode, InputMode::GoalCriteria);
        app.handle_key(KeyEvent::from(KeyCode::Char('a')));
        assert_eq!(app.input_mode, InputMode::GoalCriterionAdd);
        app.handle_paste("Session persists after page refresh");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        app.handle_key(KeyEvent::from(KeyCode::Char('m'))); // Automated -> Integration
        let crit_small = render_to_string(&app, 80, 24);
        let crit_wide = render_to_string(&app, 120, 40);
        assert!(crit_small.contains("Session persists"));
        assert!(crit_wide.contains("Session persists after page refresh"));
        assert!(crit_wide.contains("[Integration]"));
        app.handle_key(KeyEvent::from(KeyCode::Char('e')));
        assert_eq!(app.input_mode, InputMode::GoalCriterionAdd);
        app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL));
        app.handle_paste("Session survives a browser refresh");
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert!(render_to_string(&app, 80, 24).contains("Session survives"));
        app.handle_key(KeyEvent::from(KeyCode::Char('s')));
        assert_eq!(app.input_mode, InputMode::GoalDecision);
        assert_eq!(app.goals[0].goal_revision, 2);
        assert_eq!(
            app.db
                .list_goal_criteria(&app.goals[0].id, 2)
                .expect("criteria")[0]
                .title,
            "Session survives a browser refresh"
        );
    }

    #[test]
    fn metrics_tab_redesign_renders_kpi_human_duration_and_jumps_to_task() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let task = Task::new("Fix login redirect loop", "", "codex", "implementer");
        db.insert_task(&task).expect("task");
        let now = chrono::Utc::now();
        let run = aiboard_core::RunRecord {
            id: aiboard_core::new_id("run"),
            task_id: task.id.clone(),
            agent: "codex".into(),
            model: String::new(),
            role: "implementer".into(),
            attempt: 1,
            status: aiboard_core::RunStatus::Failed,
            first_pass: false,
            exit_code: Some(1),
            duration_ms: 79_000,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: Some("v1".into()),
            log_excerpt: "boom".into(),
            started_at: now,
            finished_at: Some(now),
        };
        db.insert_run(&run).expect("run");

        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.handle_key(KeyEvent::from(KeyCode::Char('2')));
        assert_eq!(app.active_tab, ActiveTab::RsiMetrics);

        let wide = render_to_string(&app, 120, 40);
        let small = render_to_string(&app, 80, 24);
        assert!(wide.contains("Overview"));
        assert!(wide.contains("1m 19s"));
        assert!(wide.contains("Fix login redirect loop"));
        assert!(small.contains("Recent Runs"));

        // `f` toggles Failed only filter, Enter jumps directly to the Task on Board
        app.handle_key(KeyEvent::from(KeyCode::Char('f')));
        assert!(app.metrics_failed_only);
        assert_eq!(app.filtered_metrics_runs().len(), 1);
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(app.active_tab, ActiveTab::Board);
        assert_eq!(
            app.selected_task().map(|t| t.id.as_str()),
            Some(task.id.as_str())
        );
    }

    #[test]
    fn proposals_tab_redesign_renders_history_golden_and_contextual_actions() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let pending = aiboard_core::RsiProposal {
            id: aiboard_core::new_id("prop"),
            category: aiboard_core::ProposalCategory::PromptTuning,
            title: "Add loop breaker guardrail".into(),
            rationale: "Detected 2 occurrences of agent_loop".into(),
            target_path: ".aiboard/harness/prompts/loop-breaker.md".into(),
            failure_tag: aiboard_core::FailureTag::AgentLoop,
            recurrence_count: 2,
            evidence_event_ids: vec![5, 6],
            proposed_content: "# Loop breaker\n- Stop after 2 identical failures\n".into(),
            unified_diff: "--- a/loop-breaker.md\n+++ b/loop-breaker.md\n@@ -0,0 +1,2 @@\n+# Loop breaker\n+- Stop after 2 identical failures\n".into(),
            status: ProposalStatus::Pending,
            eval_status: EvalStatus::NotRun,
            decision_note: String::new(),
            created_at: chrono::Utc::now(),
            decided_at: None,
        };
        db.insert_proposal(&pending).expect("insert pending");

        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        app.handle_key(KeyEvent::from(KeyCode::Char('3')));
        assert_eq!(app.active_tab, ActiveTab::Proposals);

        let wide_pending = render_to_string(&app, 120, 40);
        let small_pending = render_to_string(&app, 80, 24);
        assert!(wide_pending.contains("Harness Version History"));
        assert!(wide_pending.contains("Golden Benchmarks"));
        assert!(wide_pending.contains("Proposal Diff & Trace Evidence"));
        assert!(wide_pending.contains("Approve"));
        assert!(wide_pending.contains("+2"));
        assert!(small_pending.contains("Add loop breaker"));

        // Approve -> status becomes Promoted, contextual bar switches to Rollback Harness
        app.handle_key(KeyEvent::from(KeyCode::Char('a')));
        let wide_promoted = render_to_string(&app, 120, 40);
        assert!(wide_promoted.contains("Rollback Harness"));
        assert!(wide_promoted.contains("Promoted"));
    }

    #[test]
    fn subtasks_manager_modal_add_reorder_and_parent_badge_render() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let parent = Task::new("Build Auth System", "Full auth flow", "codex", "reviewer");
        db.insert_task(&parent).expect("parent");

        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        // Open Sub-tasks Manager (`T`)
        app.handle_key(KeyEvent::new(KeyCode::Char('T'), KeyModifiers::SHIFT));
        assert_eq!(app.input_mode, InputMode::SubtasksManager);

        // Add sub-task 1 (`a` -> title -> Enter -> Enter)
        app.handle_key(KeyEvent::from(KeyCode::Char('a')));
        for ch in "DB Schema".chars() {
            app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
        }
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        app.handle_key(KeyEvent::from(KeyCode::Enter));

        // Add sub-task 2
        app.handle_key(KeyEvent::from(KeyCode::Char('a')));
        for ch in "Login API".chars() {
            app.handle_key(KeyEvent::from(KeyCode::Char(ch)));
        }
        app.handle_key(KeyEvent::from(KeyCode::Enter));
        app.handle_key(KeyEvent::from(KeyCode::Enter));

        assert_eq!(app.subtasks_for(&parent.id).len(), 2);
        // Sub-tasks stay hidden from top-level Kanban column clutter
        assert_eq!(app.tasks_in_col(0).len(), 1);

        // Reorder #2 up (`K`)
        app.handle_key(KeyEvent::new(KeyCode::Char('K'), KeyModifiers::SHIFT));
        let ordered: Vec<&str> = app
            .subtasks_for(&parent.id)
            .into_iter()
            .map(|t| t.title.as_str())
            .collect();
        assert_eq!(ordered, vec!["Login API", "DB Schema"]);

        let modal_wide = render_to_string(&app, 120, 40);
        let modal_small = render_to_string(&app, 80, 24);
        assert!(modal_wide.contains("Sub-tasks"));
        assert!(modal_wide.contains("SEQUENTIAL"));
        assert!(modal_wide.contains("Login API"));
        assert!(modal_wide.contains("DB Schema"));
        assert!(modal_small.contains("Sub-tasks"));

        // Close modal -> Board card shows ↳ 0/2 progress badge
        app.handle_key(KeyEvent::from(KeyCode::Esc));
        assert_eq!(app.input_mode, InputMode::Normal);
        let board_view = render_to_string(&app, 120, 40);
        assert!(board_view.contains("↳ 0/2"));
    }

    #[test]
    fn mouse_drag_selects_pane_bounded_text_without_sidebar_noise() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");
        let task = Task::new(
            "Copyable Task Title",
            "Detailed brief text",
            "agy",
            "implementer",
        );
        app.db.insert_task(&task).expect("task");
        app.reload().expect("reload");

        // Drag across header row 1 where PILOTBOARD title is rendered
        app.mouse_selection = Some(((1, 1), (30, 1)));
        let _ = render_to_string(&app, 100, 30);
        let extracted = app.selected_screen_text.borrow().clone();
        assert!(
            extracted.contains("PILOTBOARD"),
            "expected PILOTBOARD in selection, got: {extracted:?}"
        );
    }
}
