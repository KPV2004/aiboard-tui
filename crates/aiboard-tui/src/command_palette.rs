use aiboard_core::TaskStatus;
use aiboard_db::DbError;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use super::{ActiveTab, App, InputMode};
use crate::theme::{self, ACCENT_CYAN, SURFACE_CARD_ACTIVE, TEXT_MUTED, TEXT_PRIMARY};

#[derive(Clone)]
enum Target {
    Tab(ActiveTab),
    OpenPlan,
    Attention,
    ProviderLimits,
    Help,
    NewProject,
    BoardCommand(char),
    Project(String),
    Task {
        project_id: String,
        task_id: String,
    },
    Thread {
        project_id: String,
        thread_id: Option<String>,
    },
}

struct Entry {
    category: &'static str,
    title: String,
    context: String,
    search_text: String,
    target: Target,
}

impl Entry {
    fn new(
        category: &'static str,
        title: &str,
        context: &str,
        aliases: &str,
        target: Target,
    ) -> Self {
        Self {
            category,
            title: title.to_owned(),
            context: context.to_owned(),
            search_text: format!("{category} {title} {context} {aliases}").to_lowercase(),
            target,
        }
    }
}

pub(super) struct CommandPalette {
    previous_mode: InputMode,
    entries: Vec<Entry>,
    matches: Vec<usize>,
    query: String,
    selected: usize,
}

impl CommandPalette {
    fn load(app: &App) -> Result<Self, DbError> {
        let commands = [
            ("Open Board", "kanban", Target::Tab(ActiveTab::Board)),
            ("Open Chat", "conversation", Target::Tab(ActiveTab::Chat)),
            (
                "Open Plan",
                "plan editor steps tasks draft review",
                Target::OpenPlan,
            ),
            (
                "Open Metrics",
                "rsi stats",
                Target::Tab(ActiveTab::RsiMetrics),
            ),
            (
                "Open Proposals",
                "rsi harness",
                Target::Tab(ActiveTab::Proposals),
            ),
            (
                "Open Memory",
                "graph lessons",
                Target::Tab(ActiveTab::Memory),
            ),
            (
                "Needs Attention",
                "questions review approvals",
                Target::Attention,
            ),
            (
                "Provider Limits",
                "quota usage 5h 7d weekly",
                Target::ProviderLimits,
            ),
            ("New Project", "create", Target::NewProject),
            ("New Task", "create card", Target::BoardCommand('n')),
            ("New Goal", "create rsi", Target::BoardCommand('G')),
            (
                "Goals List (Switch / Run)",
                "goals list pick switch",
                Target::BoardCommand('L'),
            ),
            (
                "Files & Code Editor (6)",
                "files tree editor code browse",
                Target::Tab(ActiveTab::Files),
            ),
            ("Keyboard Shortcuts", "help", Target::Help),
        ];
        let mut entries: Vec<_> = commands
            .into_iter()
            .map(|(title, aliases, target)| Entry::new("Command", title, "", aliases, target))
            .collect();
        for project in app.db.list_projects()? {
            entries.push(Entry::new(
                "Project",
                &project.name,
                "",
                &format!("{} {}", project.id, project.root_path),
                Target::Project(project.id.clone()),
            ));
            entries.extend(
                app.db
                    .list_tasks_for_project(&project.id)?
                    .into_iter()
                    .map(|task| {
                        Entry::new(
                            "Task",
                            &task.title,
                            &project.name,
                            &task.id,
                            Target::Task {
                                project_id: project.id.clone(),
                                task_id: task.id.clone(),
                            },
                        )
                    }),
            );
            entries.push(Entry::new(
                "Thread",
                "Main",
                &project.name,
                "chat",
                Target::Thread {
                    project_id: project.id.clone(),
                    thread_id: None,
                },
            ));
            entries.extend(
                app.db
                    .list_chat_threads(&project.id)?
                    .into_iter()
                    .map(|thread| {
                        Entry::new(
                            "Thread",
                            &thread.title,
                            &project.name,
                            "chat",
                            Target::Thread {
                                project_id: project.id.clone(),
                                thread_id: Some(thread.id),
                            },
                        )
                    }),
            );
        }
        let matches = (0..entries.len()).collect();
        Ok(Self {
            previous_mode: app.input_mode,
            entries,
            matches,
            query: String::new(),
            selected: 0,
        })
    }

    fn filter(&mut self) {
        let query = self.query.to_lowercase();
        self.matches = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                query
                    .split_whitespace()
                    .all(|term| entry.search_text.contains(term))
            })
            .map(|(index, _)| index)
            .collect();
        self.selected = 0;
    }

    pub(super) fn paste(&mut self, text: &str) {
        self.query
            .push_str(&text.replace("\r\n", " ").replace(['\r', '\n', '\t'], " "));
        self.filter();
    }
}

impl App {
    pub(super) fn open_command_palette(&mut self) {
        match CommandPalette::load(self) {
            Ok(palette) => {
                self.command_palette = Some(palette);
                self.input_mode = InputMode::CommandPalette;
            }
            Err(err) => self.status_message = format!("Error loading command palette: {err}"),
        }
    }

    pub(super) fn handle_command_palette_key(&mut self, key: KeyEvent) {
        let Some(palette) = &mut self.command_palette else {
            self.input_mode = InputMode::Normal;
            return;
        };
        match key.code {
            KeyCode::Esc => {
                self.input_mode = palette.previous_mode;
                self.command_palette = None;
            }
            KeyCode::Up => palette.selected = palette.selected.saturating_sub(1),
            KeyCode::Down => {
                palette.selected =
                    (palette.selected + 1).min(palette.matches.len().saturating_sub(1));
            }
            KeyCode::Backspace => {
                palette.query.pop();
                palette.filter();
            }
            KeyCode::Enter => {
                if let Some(&index) = palette.matches.get(palette.selected) {
                    let target = palette.entries[index].target.clone();
                    let previous_mode = palette.previous_mode;
                    self.command_palette = None;
                    self.input_mode = InputMode::Normal;
                    if let Err(err) = self.open_palette_target(target, previous_mode) {
                        self.status_message = format!("Error opening palette result: {err}");
                    }
                }
            }
            KeyCode::Char(c)
                if !key
                    .modifiers
                    .intersects(KeyModifiers::CONTROL | KeyModifiers::SUPER) =>
            {
                palette.query.push(c);
                palette.filter();
            }
            _ => {}
        }
    }

    fn open_palette_target(
        &mut self,
        target: Target,
        previous_mode: InputMode,
    ) -> anyhow::Result<()> {
        match target {
            Target::Tab(tab) => self.switch_tab(tab),
            Target::OpenPlan => {
                self.switch_tab(ActiveTab::Chat);
                self.open_plan_editor();
            }
            Target::Attention => self.open_attention(),
            Target::ProviderLimits => self.open_provider_limits(previous_mode),
            Target::Help => self.input_mode = InputMode::Help,
            Target::NewProject => self.open_new_project_modal(),
            Target::BoardCommand(command) => {
                self.switch_tab(ActiveTab::Board);
                self.handle_board_key(KeyEvent::new(KeyCode::Char(command), KeyModifiers::NONE));
            }
            Target::Project(id) => {
                self.go_to_palette_project(&id)?;
                self.switch_tab(ActiveTab::Board);
            }
            Target::Task {
                project_id,
                task_id,
            } => {
                self.go_to_palette_project(&project_id)?;
                let task = self
                    .tasks
                    .iter()
                    .find(|task| task.id == task_id)
                    .ok_or_else(|| anyhow::anyhow!("Task is no longer available"))?;
                let column = TaskStatus::ALL
                    .iter()
                    .position(|status| *status == task.status)
                    .ok_or_else(|| anyhow::anyhow!("Task has no board column"))?;
                if let Some(row) = self
                    .tasks_in_col(column)
                    .iter()
                    .position(|task| task.id == task_id)
                {
                    self.switch_tab(ActiveTab::Board);
                    self.selected_col = column;
                    self.selected_row = row;
                    self.refresh_selected_task_output();
                }
            }
            Target::Thread {
                project_id,
                thread_id,
            } => {
                if let Some(id) = &thread_id {
                    self.db
                        .get_chat_thread(&project_id, id)?
                        .ok_or_else(|| anyhow::anyhow!("Thread is no longer available"))?;
                }
                self.go_to_palette_project(&project_id)?;
                self.switch_chat_context(project_id, thread_id);
                self.switch_tab(ActiveTab::Chat);
                self.reload()?;
                self.chat_thread_index = self
                    .chat_threads
                    .iter()
                    .position(|thread| self.active_chat_thread.as_deref() == Some(&thread.id))
                    .map_or(0, |index| index + 1);
            }
        }
        Ok(())
    }

    fn go_to_palette_project(&mut self, id: &str) -> anyhow::Result<()> {
        self.db
            .get_project(id)?
            .ok_or_else(|| anyhow::anyhow!("Project is no longer available"))?;
        self.switch_project_context(id.to_owned());
        self.reload()?;
        if let Some(index) = self.projects.iter().position(|project| project.id == id) {
            self.selected_project_idx = index;
        }
        Ok(())
    }

    pub(crate) fn draw_command_palette(&self, frame: &mut Frame<'_>) {
        let Some(palette) = &self.command_palette else {
            return;
        };
        let screen = frame.area();
        let width = screen.width.saturating_sub(4).min(75);
        let height = screen.height.saturating_sub(2).min(17);
        let area = ratatui::layout::Rect::new(
            screen.x + (screen.width - width) / 2,
            screen.y + (screen.height - height) / 3,
            width,
            height,
        );
        let block = theme::modal_block(" Command Palette · Ctrl+P ", ACCENT_CYAN);
        let inner = block.inner(area);
        frame.render_widget(Clear, area);
        frame.render_widget(block, area);
        let [query, results, footer] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(0),
            Constraint::Length(1),
        ])
        .areas(inner);
        frame.render_widget(
            Paragraph::new(format!("Search › {}│", palette.query))
                .style(Style::default().fg(TEXT_PRIMARY)),
            query,
        );
        let rows = usize::from(results.height);
        let start = (palette.selected + 1).saturating_sub(rows);
        let mut lines: Vec<_> = palette
            .matches
            .get(start..)
            .unwrap_or_default()
            .iter()
            .take(rows)
            .enumerate()
            .map(|(index, &entry)| {
                let entry = &palette.entries[entry];
                let selected = start + index == palette.selected;
                Line::from(vec![
                    Span::styled(
                        format!(
                            "{} {:<7}  ",
                            if selected { "›" } else { " " },
                            entry.category
                        ),
                        Style::default().fg(ACCENT_CYAN),
                    ),
                    Span::styled(entry.title.as_str(), Style::default().fg(TEXT_PRIMARY)),
                    Span::styled(
                        if entry.context.is_empty() {
                            String::new()
                        } else {
                            format!("  · {}", entry.context)
                        },
                        Style::default().fg(TEXT_MUTED),
                    ),
                ])
                .style(if selected {
                    Style::default().bg(SURFACE_CARD_ACTIVE)
                } else {
                    Style::default()
                })
            })
            .collect();
        if palette.matches.is_empty() {
            lines.push(Line::styled(
                "No matching results",
                Style::default().fg(TEXT_MUTED),
            ));
        }
        frame.render_widget(Paragraph::new(lines), results);
        frame.render_widget(
            Paragraph::new("↑↓ Select · Enter Open · Esc Close")
                .style(Style::default().fg(TEXT_MUTED)),
            footer,
        );
    }
}
