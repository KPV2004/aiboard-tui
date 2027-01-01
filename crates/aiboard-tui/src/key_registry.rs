//! Single-source keybinding & Help registry shared by the footer bar and scrollable Help (`?`).

use aiboard_core::ProposalStatus;
use ratatui::layout::Rect;

use crate::app::{ActiveTab, App, BoardFocus, InputMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyHint {
    pub key: &'static str,
    pub label: &'static str,
}

impl KeyHint {
    pub const fn new(key: &'static str, label: &'static str) -> Self {
        Self { key, label }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelpSection {
    pub title: &'static str,
    pub items: Vec<KeyHint>,
}

/// Returns at most 4 primary actionable hints for the current screen, focus, and modal state.
pub fn footer_hints(app: &App) -> Vec<KeyHint> {
    let hints: &[KeyHint] = match app.input_mode {
        InputMode::Help => &[
            KeyHint::new("↑↓/jk", "Scroll"),
            KeyHint::new("PgUp/Dn", "Page"),
            KeyHint::new("g", "Top"),
            KeyHint::new("Esc", "Close"),
        ],
        InputMode::ConfirmDeleteTask
        | InputMode::ConfirmDeleteSubtask
        | InputMode::ConfirmDeleteGoal
        | InputMode::ConfirmDeleteMemory
        | InputMode::ConfirmPromoteMemory => &[
            KeyHint::new("y/Enter", "Confirm"),
            KeyHint::new("n/Esc", "Cancel"),
        ],
        InputMode::SubtasksManager => &[
            KeyHint::new("a", "Add"),
            KeyHint::new("K/J", "Reorder"),
            KeyHint::new("r", "Run Pipeline"),
            KeyHint::new("Esc", "Back"),
        ],
        InputMode::ChatInput => &[
            KeyHint::new("Enter", "Send"),
            KeyHint::new("Ctrl+J", "Newline"),
            KeyHint::new("Ctrl+K", "Context"),
            KeyHint::new("Esc", "Keep draft"),
        ],
        InputMode::ChatThreads => &[
            KeyHint::new("↑↓", "Select"),
            KeyHint::new("Enter", "Open"),
            KeyHint::new("n", "New"),
            KeyHint::new("Esc", "Back"),
        ],
        InputMode::FileEdit => &[
            KeyHint::new("Ctrl+S", "Save"),
            KeyHint::new("Ctrl+F", "Find"),
            KeyHint::new("Ctrl+Z", "Undo"),
            KeyHint::new("Esc", "Exit"),
        ],
        InputMode::FileFind | InputMode::FilesFilter => {
            &[KeyHint::new("Enter", "Apply"), KeyHint::new("Esc", "Clear")]
        }
        InputMode::FilesGrep => &[
            KeyHint::new("↑↓", "Select"),
            KeyHint::new("Enter", "Jump"),
            KeyHint::new("Esc", "Close"),
        ],
        InputMode::TaskDiff => {
            if app.can_approve_task() {
                &[
                    KeyHint::new("h/l", "Pane"),
                    KeyHint::new("s", "Split/Unified"),
                    KeyHint::new("a", "Approve"),
                    KeyHint::new("Esc", "Back"),
                ]
            } else {
                &[
                    KeyHint::new("h/l", "Pane"),
                    KeyHint::new("s", "Split/Unified"),
                    KeyHint::new("[/]", "Hunk"),
                    KeyHint::new("Esc", "Back"),
                ]
            }
        }
        InputMode::ViewOutput | InputMode::ViewLiveOutput => {
            if app.can_approve_task() {
                &[
                    KeyHint::new("D", "Diff"),
                    KeyHint::new("a", "Approve"),
                    KeyHint::new("H", "Runs"),
                    KeyHint::new("Esc", "Back"),
                ]
            } else {
                &[
                    KeyHint::new("↑↓", "Scroll"),
                    KeyHint::new("D", "Diff"),
                    KeyHint::new("H", "Runs"),
                    KeyHint::new("Esc", "Back"),
                ]
            }
        }
        InputMode::PlanEditor => &[
            KeyHint::new("↑↓", "Select"),
            KeyHint::new("Enter", "Edit"),
            KeyHint::new("r", "Review"),
            KeyHint::new("Esc", "Back"),
        ],
        InputMode::PlanStepEdit => &[
            KeyHint::new("Tab", "Field"),
            KeyHint::new("Space", "Wait-for"),
            KeyHint::new("Enter", "Save"),
            KeyHint::new("Esc", "Cancel"),
        ],
        InputMode::ViewMemoryDetail => &[
            KeyHint::new("↑↓", "Scroll"),
            KeyHint::new("a", "Promote"),
            KeyHint::new("d", "Delete"),
            KeyHint::new("Esc", "Back"),
        ],
        InputMode::Normal => match app.active_tab {
            ActiveTab::Board if app.board_focus == BoardFocus::Sidebar => &[
                KeyHint::new("↑↓", "Select"),
                KeyHint::new("Enter", "Open"),
                KeyHint::new("n", "New Project"),
                KeyHint::new("Esc", "Back"),
            ],
            ActiveTab::Board if app.can_approve_task() => &[
                KeyHint::new("Enter", "Open"),
                KeyHint::new("a", "Approve"),
                KeyHint::new("n", "New"),
                KeyHint::new("?", "More"),
            ],
            ActiveTab::Board => &[
                KeyHint::new("n", "New"),
                KeyHint::new("Enter", "Open"),
                KeyHint::new("r", "Run"),
                KeyHint::new("?", "More"),
            ],
            ActiveTab::Chat => &[
                KeyHint::new("Enter", "Type"),
                KeyHint::new("s", "Threads"),
                KeyHint::new("Ctrl+P", "Palette"),
                KeyHint::new("?", "More"),
            ],
            ActiveTab::Memory => &[
                KeyHint::new("↑↓", "Select"),
                KeyHint::new("Enter", "Detail"),
                KeyHint::new("a", "Promote"),
                KeyHint::new("d", "Delete"),
            ],
            ActiveTab::Proposals
                if app
                    .selected_proposal()
                    .is_some_and(|p| p.status == ProposalStatus::Pending) =>
            {
                &[
                    KeyHint::new("↑↓", "Select"),
                    KeyHint::new("e", "Eval A/B"),
                    KeyHint::new("a", "Approve"),
                    KeyHint::new("d", "Reject"),
                ]
            }
            ActiveTab::Proposals => &[
                KeyHint::new("↑↓", "Select"),
                KeyHint::new("n", "New"),
                KeyHint::new("R", "Retro"),
                KeyHint::new("u", "Rollback"),
            ],
            ActiveTab::Files if app.files_sidebar_focused => &[
                KeyHint::new("↑↓", "Select"),
                KeyHint::new("Enter", "Open"),
                KeyHint::new("/", "Filter"),
                KeyHint::new("?", "More"),
            ],
            ActiveTab::Files => &[
                KeyHint::new("i", "Edit"),
                KeyHint::new("Ctrl+F", "Find"),
                KeyHint::new("G", "Grep"),
                KeyHint::new("?", "More"),
            ],
            ActiveTab::RsiMetrics => &[
                KeyHint::new("↑↓", "Select Run"),
                KeyHint::new("Enter", "Open Task"),
                KeyHint::new("f", "All/Failed"),
                KeyHint::new("R", "Retro"),
            ],
        },
        _ => &[
            KeyHint::new("Enter", "Confirm"),
            KeyHint::new("Esc", "Cancel"),
        ],
    };
    hints.iter().copied().take(4).collect()
}

/// Builds the full scrollable Help sections from the same command definitions.
pub fn help_sections(app: &App) -> Vec<HelpSection> {
    let mut sections = vec![
        HelpSection {
            title: "Current Context",
            items: footer_hints(app),
        },
        HelpSection {
            title: "Global Navigation",
            items: vec![
                KeyHint::new(
                    "1-6 / Tab",
                    "Switch tabs (Board, Metrics, Proposals, Memory, Chat, Files)",
                ),
                KeyHint::new("↑↓ / j k", "Move selection or scroll outside text inputs"),
                KeyHint::new("Enter", "Open selected item or confirm"),
                KeyHint::new("Esc", "Go back one level and restore previous focus"),
                KeyHint::new("s / b", "Focus Sidebar / Collapse or expand Sidebar"),
                KeyHint::new(
                    "Ctrl+P",
                    "Command Palette (search commands, projects, tasks, plans)",
                ),
                KeyHint::new(
                    "! / Ctrl+G",
                    "Attention & Notification Center across all projects",
                ),
                KeyHint::new("? / q", "Open scrollable Help / Quit PilotBoard"),
                KeyHint::new(
                    "y / Option+Drag",
                    "Copy output (Chat/Task/Goal; Y copies full Chat thread) / terminal text select",
                ),
            ],
        },
        HelpSection {
            title: "Board, Tasks & Goals",
            items: vec![
                KeyHint::new(
                    "n / e / d",
                    "New Task / Edit Task / Delete Task (confirmed)",
                ),
                KeyHint::new("r / x", "Run selected Task / Cancel active run"),
                KeyHint::new(
                    "Enter / D",
                    "View Task Output / Open 2-column Task Diff Review",
                ),
                KeyHint::new("a / H", "Approve latest passed Review task / Run History"),
                KeyHint::new(
                    "T / Ctrl+D / Q",
                    "Manage ordered Sub-tasks (Supervised Pipeline) / Dependencies / Worktree Queue",
                ),
                KeyHint::new(
                    "Ctrl+R / W",
                    "Run Multi-Agent Review / Write Project Wiki Note (Done)",
                ),
                KeyHint::new("G / L / V", "New Goal / Goal List / Open Goal Inspector"),
                KeyHint::new(
                    "P / A / m / S / f",
                    "New Project / Agent / Model / Skill / Attach File",
                ),
            ],
        },
        HelpSection {
            title: "Chat & Plan Mode",
            items: vec![
                KeyHint::new(
                    "i / Enter",
                    "Start typing in Chat composer (Esc keeps draft)",
                ),
                KeyHint::new("Shift+Enter / Ctrl+J", "Insert newline in composer"),
                KeyHint::new(
                    "Ctrl+K / Ctrl+V / f",
                    "Context Inspector / Paste Image or File / Attach",
                ),
                KeyHint::new(
                    "s / b",
                    "Focus Threads Sidebar (n New, e Rename, p Pin, a Archive, / Search)",
                ),
                KeyHint::new(
                    "[ / ] / v / t / M",
                    "Older/Newer History / Raw Output / Timeline / Jobs Monitor",
                ),
                KeyHint::new(
                    "/plan",
                    "Plan mode: visual editor, /plan <request>, /plan show, /plan approve, /plan execute",
                ),
                KeyHint::new(
                    "/routing / /goal / /task",
                    "Provider fallback routing, create Goal, or create Task",
                ),
            ],
        },
        HelpSection {
            title: "Files (6) & Memory (4)",
            items: vec![
                KeyHint::new(
                    "Files: / · Ctrl+F · G",
                    "Filter tree · In-file find (n/N) · Project-wide grep",
                ),
                KeyHint::new(
                    "Files: i · Ctrl+S · d · E",
                    "Built-in editor · Atomic save · Git diff · External $EDITOR",
                ),
                KeyHint::new(
                    "Files: @ / T",
                    "Send file:line to Chat / Create Task with file attached",
                ),
                KeyHint::new(
                    "Memory: Enter / a / d",
                    "Inspect node detail / Promote (confirmed) / Delete (confirmed)",
                ),
            ],
        },
    ];
    if matches!(app.active_tab, ActiveTab::Chat) {
        sections.push(HelpSection {
            title: "Quick Start (Chat Control)",
            items: vec![
                KeyHint::new(
                    "Natural language",
                    "Ask normally to plan features, create tasks, or save memory lessons",
                ),
                KeyHint::new(
                    "Safe Plan flow",
                    "Switch to Plan mode → edit steps visually → Approve → Create tasks in Backlog",
                ),
            ],
        });
    }
    sections
}

/// Computes a centered modal Rect sized tightly to its line count (avoiding oversized empty boxes).
pub fn content_modal_rect(area: Rect, content_lines: u16, width_pct: u16) -> Rect {
    let w = ((u32::from(area.width) * u32::from(width_pct.clamp(30, 96))) / 100) as u16;
    let width = w.max(36).min(area.width.saturating_sub(2).max(1));
    let desired_h = content_lines.saturating_add(4); // borders + breathing room
    let height = desired_h.min(area.height.saturating_sub(2).max(3)).max(5);
    let x = area.x + area.width.saturating_sub(width) / 2;
    let y = area.y + area.height.saturating_sub(height) / 2;
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiboard_db::Database;
    use tempfile::TempDir;

    #[test]
    fn footer_hints_never_exceed_four_across_tabs_and_modes() {
        let tmp = TempDir::new().expect("tempdir");
        let db = Database::open_in_memory().expect("db");
        let mut app = App::new(tmp.path().to_path_buf(), db).expect("app");

        for tab in [
            ActiveTab::Board,
            ActiveTab::RsiMetrics,
            ActiveTab::Proposals,
            ActiveTab::Memory,
            ActiveTab::Chat,
            ActiveTab::Files,
        ] {
            app.active_tab = tab;
            for mode in [
                InputMode::Normal,
                InputMode::Help,
                InputMode::ChatInput,
                InputMode::ChatThreads,
                InputMode::FileEdit,
                InputMode::FileFind,
                InputMode::FilesGrep,
                InputMode::ViewOutput,
                InputMode::TaskDiff,
                InputMode::ViewMemoryDetail,
                InputMode::ConfirmDeleteMemory,
                InputMode::ConfirmPromoteMemory,
            ] {
                app.input_mode = mode;
                let hints = footer_hints(&app);
                assert!(!hints.is_empty(), "empty hints for {tab:?}/{mode:?}");
                assert!(
                    hints.len() <= 4,
                    "too many footer hints ({}) for {tab:?}/{mode:?}",
                    hints.len()
                );
            }
        }
        assert!(help_sections(&app).len() >= 5);
    }

    #[test]
    fn content_modal_rect_clamps_to_small_80x24_viewport() {
        let area = Rect::new(0, 0, 80, 24);
        let r = content_modal_rect(area, 6, 62);
        assert!(r.width <= 78);
        assert!(r.height <= 12);
        assert!(r.y + r.height <= 24);
    }
}
