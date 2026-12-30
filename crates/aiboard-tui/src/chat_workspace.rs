use std::time::{Duration, Instant};

use aiboard_core::ChatMessage;
use aiboard_db::{ChatThread, DbError, SavedChatDraft};
use crossterm::event::{KeyCode, KeyEvent};

use super::{App, InputMode};

const CHAT_PAGE_SIZE: usize = 60;
const CHAT_DRAFT_SAVE_DELAY: Duration = Duration::from_millis(300);

impl App {
    pub(super) fn mark_chat_draft_dirty(&mut self) {
        self.chat_draft_dirty_since = Some(Instant::now());
    }

    pub(crate) fn flush_chat_draft(&mut self) -> Result<(), DbError> {
        if self.chat_draft_dirty_since.is_some() {
            self.db.save_chat_draft(
                &self.active_project_id,
                self.active_chat_thread.as_deref(),
                &SavedChatDraft {
                    text: self.chat_draft.clone(),
                    cursor: self.chat_draft_cursor,
                    attachments: self.chat_attachments.clone(),
                },
            )?;
            self.chat_draft_dirty_since = None;
        }
        Ok(())
    }

    pub(super) fn flush_chat_draft_or_report(&mut self) {
        if let Err(err) = self.flush_chat_draft() {
            self.status_message = format!("Error saving chat draft: {err}");
            self.mark_chat_draft_dirty();
        }
    }

    pub(super) fn persist_idle_chat_draft(&mut self) {
        if self
            .chat_draft_dirty_since
            .is_some_and(|since| since.elapsed() >= CHAT_DRAFT_SAVE_DELAY)
        {
            self.flush_chat_draft_or_report();
        }
    }

    pub(super) fn load_persisted_chat_draft(&mut self) -> Result<(), DbError> {
        self.chat_draft.clear();
        self.chat_draft_cursor = 0;
        self.chat_attachments.clear();
        self.chat_scroll = None;
        if let Some(saved) = self
            .db
            .load_chat_draft(&self.active_project_id, self.active_chat_thread.as_deref())?
        {
            self.chat_draft = saved.text;
            self.chat_draft_cursor = saved.cursor;
            self.chat_attachments = saved.attachments;
        }
        Ok(())
    }

    pub fn chat_is_viewing_older_history(&self) -> bool {
        !self.chat_history_pages.is_empty()
    }

    fn read_chat_history(&self, before: Option<i64>) -> Result<Vec<ChatMessage>, DbError> {
        let project = &self.active_project_id;
        let thread = self.active_chat_thread.as_deref();
        let limit = CHAT_PAGE_SIZE + 1;
        match before {
            Some(before) => self
                .db
                .list_chat_messages_before(project, thread, before, limit),
            None => self
                .db
                .list_chat_messages_for_thread(project, thread, limit),
        }
    }

    fn show_chat_history_page(&mut self, mut page: Vec<ChatMessage>) {
        self.chat_has_older_messages = page.len() > CHAT_PAGE_SIZE;
        if self.chat_has_older_messages {
            page.remove(0);
        }
        self.chat_messages = page;
    }

    pub(super) fn refresh_chat_history(&mut self) -> Result<(), DbError> {
        let page = self.read_chat_history(self.chat_history_pages.last().copied())?;
        self.show_chat_history_page(page);
        Ok(())
    }

    pub(super) fn open_older_chat_history(&mut self) {
        let Some(before) = self
            .chat_messages
            .first()
            .filter(|_| self.chat_has_older_messages)
            .map(|message| message.id)
        else {
            self.status_message = "No older messages in this thread".into();
            return;
        };
        match self.read_chat_history(Some(before)) {
            Ok(page) if !page.is_empty() => {
                self.chat_history_pages.push(before);
                self.show_chat_history_page(page);
                self.chat_scroll = None;
                self.status_message = "Older chat history · ] newer · G latest".into();
            }
            Ok(_) => {
                self.chat_has_older_messages = false;
                self.status_message = "No older messages in this thread".into();
            }
            Err(err) => self.status_message = format!("Error loading older messages: {err}"),
        }
    }

    pub(super) fn open_newer_chat_history(&mut self) {
        let Some(previous) = self.chat_history_pages.pop() else {
            self.status_message = "Already showing latest messages".into();
            return;
        };
        match self.refresh_chat_history() {
            Ok(()) => {
                self.chat_scroll = if self.chat_is_viewing_older_history() {
                    Some(0)
                } else {
                    None
                };
                self.status_message = "Newer chat history".into();
            }
            Err(err) => {
                self.chat_history_pages.push(previous);
                self.status_message = format!("Error loading newer messages: {err}");
            }
        }
    }

    pub(super) fn follow_latest_chat_history(&mut self) {
        if !self.chat_history_pages.is_empty() {
            let previous = std::mem::take(&mut self.chat_history_pages);
            if let Err(err) = self.refresh_chat_history() {
                self.chat_history_pages = previous;
                self.status_message = format!("Error loading latest messages: {err}");
                return;
            }
        }
        self.chat_scroll = None;
        self.status_message = "Following latest chat messages".into();
    }

    pub fn visible_chat_threads(&self) -> Vec<&ChatThread> {
        let filter = self.chat_thread_filter.trim().to_lowercase();
        self.chat_threads
            .iter()
            .filter(|thread| self.show_archived_chat_threads || !thread.archived)
            .filter(|thread| {
                filter.is_empty()
                    || thread.title.to_lowercase().contains(&filter)
                    || self.chat_thread_history_matches.contains(&thread.id)
            })
            .collect()
    }

    pub(super) fn refresh_chat_thread_search(&mut self) -> Result<(), DbError> {
        self.chat_thread_history_matches = self
            .db
            .find_chat_threads_by_history(&self.active_project_id, &self.chat_thread_filter)?;
        Ok(())
    }

    pub(super) fn selected_chat_thread(&self) -> Option<&ChatThread> {
        self.chat_thread_index
            .checked_sub(1)
            .and_then(|index| self.visible_chat_threads().get(index).copied())
    }

    fn reselect_chat_thread(&mut self, thread_id: &str) {
        self.chat_thread_index = self
            .visible_chat_threads()
            .iter()
            .position(|thread| thread.id == thread_id)
            .map_or(0, |index| index + 1);
    }

    pub(super) fn handle_chat_thread_management_key(&mut self, key: KeyEvent) -> bool {
        match self.input_mode {
            InputMode::SearchChatThreads => {
                match key.code {
                    KeyCode::Esc => self.input_mode = InputMode::ChatThreads,
                    KeyCode::Enter => {
                        let query = self.input_buffer.trim();
                        match self
                            .db
                            .find_chat_threads_by_history(&self.active_project_id, query)
                        {
                            Ok(matches) => {
                                self.chat_thread_filter = query.to_owned();
                                self.chat_thread_history_matches = matches;
                                self.chat_thread_index = 0;
                                self.input_mode = InputMode::ChatThreads;
                            }
                            Err(err) => {
                                self.status_message = format!("Error searching threads: {err}")
                            }
                        }
                    }
                    _ => {
                        self.edit_input_key(key);
                    }
                }
                true
            }
            InputMode::RenameChatThread => {
                match key.code {
                    KeyCode::Esc => {
                        self.chat_rename_thread_id = None;
                        self.input_mode = InputMode::ChatThreads;
                    }
                    KeyCode::Enter => {
                        if let Some(thread_id) = self.chat_rename_thread_id.clone() {
                            match self.db.rename_chat_thread(
                                &self.active_project_id,
                                &thread_id,
                                &self.input_buffer,
                            ) {
                                Ok(()) => {
                                    self.chat_rename_thread_id = None;
                                    self.input_mode = InputMode::ChatThreads;
                                    self.reload_or_report();
                                    self.reselect_chat_thread(&thread_id);
                                    self.status_message = "Thread renamed".into();
                                }
                                Err(err) => {
                                    self.status_message = format!("Error renaming thread: {err}")
                                }
                            }
                        }
                    }
                    _ => {
                        self.edit_input_key(key);
                    }
                }
                true
            }
            InputMode::ChatThreads => match key.code {
                KeyCode::Char('/') => {
                    self.set_input(self.chat_thread_filter.clone());
                    self.input_mode = InputMode::SearchChatThreads;
                    true
                }
                KeyCode::Char('z') => {
                    self.show_archived_chat_threads = !self.show_archived_chat_threads;
                    self.chat_thread_index = 0;
                    true
                }
                KeyCode::Char('e' | 'p' | 'a') => {
                    self.manage_selected_chat_thread(key.code);
                    true
                }
                _ => false,
            },
            _ => false,
        }
    }

    fn manage_selected_chat_thread(&mut self, action: KeyCode) {
        let Some(thread) = self.selected_chat_thread().cloned() else {
            self.status_message = "Main has no rename, pin, or archive actions".into();
            return;
        };
        let (result, status) = match action {
            KeyCode::Char('e') => {
                self.chat_rename_thread_id = Some(thread.id);
                self.set_input(thread.title);
                self.input_mode = InputMode::RenameChatThread;
                return;
            }
            KeyCode::Char('p') => (
                self.db
                    .set_chat_thread_pinned(&thread.project_id, &thread.id, !thread.pinned),
                if thread.pinned {
                    "Thread unpinned"
                } else {
                    "Thread pinned"
                },
            ),
            KeyCode::Char('a') => (
                self.db
                    .set_chat_thread_archived(&thread.project_id, &thread.id, !thread.archived),
                if thread.archived {
                    "Thread restored"
                } else {
                    "Thread archived · z shows archived threads"
                },
            ),
            _ => return,
        };
        match result {
            Ok(()) => {
                if action == KeyCode::Char('a')
                    && !thread.archived
                    && self.active_chat_thread.as_deref() == Some(thread.id.as_str())
                {
                    self.switch_chat_context(self.active_project_id.clone(), None);
                }
                self.reload_or_report();
                self.reselect_chat_thread(&thread.id);
                self.status_message = status.into();
            }
            Err(err) => self.status_message = format!("Error updating thread: {err}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc;

    use aiboard_core::ChatRole;
    use aiboard_db::Database;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::{Terminal, backend::TestBackend};
    use tempfile::TempDir;

    use super::{App, InputMode};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn chat_workspace_finds_threads_by_title_and_history_and_marks_live_origin() {
        let tmp = TempDir::new().expect("temporary root");
        fs::write(tmp.path().join(".aiboard"), "").expect("harness blocker");
        let mut app = App::new(
            tmp.path().to_owned(),
            Database::open_in_memory().expect("db"),
        )
        .expect("app");
        let project = app.active_project_id.clone();
        let origin = app
            .db
            .create_chat_thread(&project, "Origin")
            .expect("thread");
        app.db
            .create_chat_thread(&project, "Needle in title")
            .expect("thread");
        let other = app
            .db
            .create_chat_thread(&project, "Unrelated")
            .expect("thread");
        app.db
            .insert_chat_message_for_thread(
                &project,
                Some(&origin.id),
                ChatRole::Assistant,
                "Useful needle from an earlier message",
            )
            .expect("message");
        app.reload().expect("load threads");
        app.switch_chat_context(project.clone(), Some(other.id));
        let (_worker, rx) = mpsc::channel();
        app.chat_rx = Some(rx);
        app.chat_run_project = Some(project);
        app.chat_run_thread = Some(origin.id.clone());

        app.handle_key(key(KeyCode::Char('5')));
        app.handle_key(key(KeyCode::Char('s')));
        app.handle_key(key(KeyCode::Char('/')));
        app.handle_paste("needle");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(
            app.visible_chat_threads()
                .iter()
                .map(|thread| thread.title.as_str())
                .collect::<Vec<_>>(),
            ["Origin", "Needle in title"]
        );
        assert!(app.is_chat_thread_running(Some(&origin.id)));
        assert!(!app.is_active_project_chat_running());

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| crate::ui::draw(frame, &app))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let screen: String = buffer.content().iter().map(|cell| cell.symbol()).collect();
        assert!(screen.contains("RUN Origin"));
        assert!(!screen.contains("RUN Needle"));
        assert!(!screen.contains("RUN Main"));

        app.chat_rx = None;
        terminal
            .draw(|frame| crate::ui::draw(frame, &app))
            .expect("draw");
        let buffer = terminal.backend().buffer();
        let screen: String = buffer.content().iter().map(|cell| cell.symbol()).collect();
        assert!(!screen.contains("RUN Origin"));
    }

    #[test]
    fn chat_drafts_restore_after_reopen_and_clear_when_sent() {
        let tmp = TempDir::new().expect("temporary root");
        fs::write(tmp.path().join(".aiboard"), "").expect("harness blocker");
        let path = tmp.path().join("fixture.db");
        let mut app = App::new(
            tmp.path().to_owned(),
            Database::open(&path).expect("database"),
        )
        .expect("app");
        let project = app.active_project_id.clone();
        let topic = app
            .db
            .create_chat_thread(&project, "Notes")
            .expect("thread");
        app.handle_key(key(KeyCode::Char('c')));
        app.handle_paste("Main draft");
        app.handle_key(key(KeyCode::Esc));
        app.switch_chat_context(project.clone(), Some(topic.id.clone()));
        app.reload().expect("open topic");
        app.handle_key(key(KeyCode::Enter));
        app.handle_paste("/help");
        app.handle_key(key(KeyCode::Left));
        app.flush_chat_draft().expect("flush before exit");
        drop(app);

        let mut app = App::new(
            tmp.path().to_owned(),
            Database::open(&path).expect("reopen"),
        )
        .expect("app");
        assert_eq!(app.chat_draft, "Main draft");
        app.switch_chat_context(project.clone(), Some(topic.id.clone()));
        app.reload().expect("load topic");
        app.handle_key(key(KeyCode::Char('c')));
        assert_eq!(app.input_buffer, "/help");
        assert_eq!(app.input_cursor, 4);
        app.handle_key(key(KeyCode::Enter));
        assert!(app.chat_draft.is_empty());
        assert_eq!(
            app.db
                .load_chat_draft(&project, Some(&topic.id))
                .expect("cleared draft"),
            None
        );
        app.handle_key(key(KeyCode::Esc));
        app.switch_chat_context(project, None);
        assert_eq!(app.chat_draft, "Main draft");
    }

    #[test]
    fn chat_workspace_pages_and_thread_management_follow_keyboard_scope() {
        let tmp = TempDir::new().expect("temporary root");
        fs::write(tmp.path().join(".aiboard"), "").expect("harness blocker");
        let mut app = App::new(
            tmp.path().to_owned(),
            Database::open_in_memory().expect("db"),
        )
        .expect("app");
        let project = app.active_project_id.clone();
        let topic = app
            .db
            .create_chat_thread(&project, "Alpha")
            .expect("thread");
        app.db
            .create_chat_thread(&project, "Beta")
            .expect("other thread");
        for i in 1..=66 {
            app.db
                .insert_chat_message_for_thread(
                    &project,
                    Some(&topic.id),
                    ChatRole::User,
                    &format!("Topic message {i}"),
                )
                .expect("message");
        }
        app.reload().expect("threads");
        app.handle_key(key(KeyCode::Char('5')));
        app.handle_key(key(KeyCode::Char('s')));
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Char('p')));
        assert!(app.selected_chat_thread().expect("thread").pinned);
        app.handle_key(key(KeyCode::Char('e')));
        assert_eq!(app.input_mode, InputMode::RenameChatThread);
        app.set_input("Green".into());
        app.handle_key(key(KeyCode::Enter));
        app.handle_key(key(KeyCode::Char('/')));
        app.handle_paste("green");
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.visible_chat_threads().len(), 1);
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.chat_thread_title(), "Green");
        assert_eq!(app.chat_messages.len(), 60);
        assert_eq!(app.chat_messages[0].content, "Topic message 7");
        app.handle_key(key(KeyCode::Char('[')));
        assert_eq!(app.chat_messages.len(), 6);
        assert_eq!(app.chat_messages[0].content, "Topic message 1");
        app.reload().expect("reload current history page");
        assert_eq!(app.chat_messages.len(), 6);
        app.handle_key(key(KeyCode::Char(']')));
        assert_eq!(
            app.chat_messages.last().expect("newest").content,
            "Topic message 66"
        );
        app.handle_key(key(KeyCode::Char('s')));
        app.handle_key(key(KeyCode::Char('a')));
        assert_eq!(app.chat_thread_title(), "Main");
        assert!(app.visible_chat_threads().is_empty());
        app.handle_key(key(KeyCode::Char('z')));
        assert!(app.visible_chat_threads()[0].archived);
        app.handle_key(key(KeyCode::Down));
        app.handle_key(key(KeyCode::Enter));
        assert_eq!(app.chat_thread_title(), "Green");
        assert_eq!(app.chat_messages.len(), 60);
        app.handle_key(key(KeyCode::Char('s')));
        app.handle_key(key(KeyCode::Char('a')));
        assert!(!app.visible_chat_threads()[0].archived);
    }
}
