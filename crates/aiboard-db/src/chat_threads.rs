use aiboard_core::{ChatMessage, ChatRole, new_id};
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{Database, DbError, parse_utc, row_to_chat_message};

const THREAD_HISTORY_SEARCH_WINDOW: i64 = 500;

/// Named Chat conversation belonging to one project. Main uses no thread row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatThread {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
    pub pinned: bool,
    pub archived: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedChatDraft {
    pub text: String,
    pub cursor: usize,
    pub attachments: Vec<String>,
}

impl Database {
    pub(crate) fn init_chat_thread_migrations(&self) -> Result<(), DbError> {
        let migration = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        migration.execute_batch(
            "CREATE TABLE IF NOT EXISTS chat_threads (
                id TEXT PRIMARY KEY NOT NULL,
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                title TEXT NOT NULL CHECK (length(trim(title)) > 0),
                created_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_chat_threads_project ON chat_threads(project_id);",
        )?;
        self.ensure_column(
            "chat_threads",
            "pinned",
            "ALTER TABLE chat_threads ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0 CHECK (pinned IN (0, 1))",
        )?;
        self.ensure_column(
            "chat_threads",
            "archived",
            "ALTER TABLE chat_threads ADD COLUMN archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1))",
        )?;
        self.ensure_column(
            "chat_messages",
            "thread_id",
            "ALTER TABLE chat_messages
             ADD COLUMN thread_id TEXT REFERENCES chat_threads(id) ON DELETE CASCADE",
        )?;
        migration.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_chat_messages_thread
             ON chat_messages(project_id, thread_id, id);
             CREATE TABLE IF NOT EXISTS chat_drafts (
                project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
                thread_id TEXT REFERENCES chat_threads(id) ON DELETE CASCADE,
                text TEXT NOT NULL,
                cursor INTEGER NOT NULL,
                attachments TEXT NOT NULL
             );
             CREATE UNIQUE INDEX IF NOT EXISTS idx_chat_drafts_scope
             ON chat_drafts(project_id, ifnull(thread_id, ''));",
        )?;
        migration.commit()?;
        Ok(())
    }

    pub fn create_chat_thread(&self, project_id: &str, title: &str) -> Result<ChatThread, DbError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(DbError::EmptyChatThreadTitle);
        }
        let thread = ChatThread {
            id: new_id("thread"),
            project_id: project_id.to_string(),
            title: title.to_string(),
            created_at: Utc::now(),
            pinned: false,
            archived: false,
        };
        self.conn.execute(
            "INSERT INTO chat_threads (id, project_id, title, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                thread.id,
                thread.project_id,
                thread.title,
                thread.created_at.to_rfc3339(),
            ],
        )?;
        Ok(thread)
    }

    pub fn get_chat_thread(
        &self,
        project_id: &str,
        thread_id: &str,
    ) -> Result<Option<ChatThread>, DbError> {
        self.conn
            .query_row(
                "SELECT id, project_id, title, created_at, pinned, archived FROM chat_threads
                 WHERE project_id = ?1 AND id = ?2",
                params![project_id, thread_id],
                row_to_chat_thread,
            )
            .optional()?
            .transpose()
    }

    pub fn list_chat_threads(&self, project_id: &str) -> Result<Vec<ChatThread>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, created_at, pinned, archived FROM chat_threads
             WHERE project_id = ?1 ORDER BY pinned DESC, rowid ASC",
        )?;
        stmt.query_map(params![project_id], row_to_chat_thread)?
            .map(|row| row?)
            .collect()
    }

    /// Search the first and last 8,192 characters of the project's latest named-thread messages.
    pub fn find_chat_threads_by_history(
        &self,
        project_id: &str,
        query: &str,
    ) -> Result<Vec<String>, DbError> {
        let query = query.trim();
        if query.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT DISTINCT recent.thread_id
             FROM (
                 SELECT thread_id, content FROM chat_messages
                 WHERE project_id = ?1 AND thread_id IS NOT NULL
                 ORDER BY id DESC LIMIT ?3
             ) AS recent
             JOIN chat_threads AS thread ON thread.id = recent.thread_id AND thread.project_id = ?1
             WHERE instr(lower(substr(recent.content, 1, 8192)), lower(?2)) > 0
                OR instr(lower(substr(recent.content, -8192)), lower(?2)) > 0
             ORDER BY recent.thread_id",
        )?;
        stmt.query_map(
            params![project_id, query, THREAD_HISTORY_SEARCH_WINDOW],
            |row| row.get(0),
        )?
        .collect::<Result<_, _>>()
        .map_err(Into::into)
    }

    pub fn rename_chat_thread(
        &self,
        project_id: &str,
        thread_id: &str,
        title: &str,
    ) -> Result<(), DbError> {
        let title = title.trim();
        if title.is_empty() {
            return Err(DbError::EmptyChatThreadTitle);
        }
        let changed = self.conn.execute(
            "UPDATE chat_threads SET title = ?3 WHERE project_id = ?1 AND id = ?2",
            params![project_id, thread_id, title],
        )?;
        require_updated_thread(changed, project_id, thread_id)
    }

    pub fn set_chat_thread_pinned(
        &self,
        project_id: &str,
        thread_id: &str,
        pinned: bool,
    ) -> Result<(), DbError> {
        let changed = self.conn.execute(
            "UPDATE chat_threads SET pinned = ?3 WHERE project_id = ?1 AND id = ?2",
            params![project_id, thread_id, pinned],
        )?;
        require_updated_thread(changed, project_id, thread_id)
    }

    pub fn set_chat_thread_archived(
        &self,
        project_id: &str,
        thread_id: &str,
        archived: bool,
    ) -> Result<(), DbError> {
        let changed = self.conn.execute(
            "UPDATE chat_threads SET archived = ?3 WHERE project_id = ?1 AND id = ?2",
            params![project_id, thread_id, archived],
        )?;
        require_updated_thread(changed, project_id, thread_id)
    }

    pub fn save_chat_draft(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        draft: &SavedChatDraft,
    ) -> Result<(), DbError> {
        if draft.text.is_empty() && draft.attachments.is_empty() {
            self.validate_chat_thread(project_id, thread_id)?;
            self.conn.execute(
                "DELETE FROM chat_drafts WHERE project_id = ?1 AND thread_id IS ?2",
                params![project_id, thread_id],
            )?;
            return Ok(());
        }
        let attachments = serde_json::to_string(&draft.attachments)?;
        let cursor = draft.cursor.min(draft.text.chars().count());
        let cursor = i64::try_from(cursor).unwrap_or(i64::MAX);
        let changed = self.conn.execute(
            "INSERT INTO chat_drafts (project_id, thread_id, text, cursor, attachments)
             SELECT ?1, ?2, ?3, ?4, ?5
             WHERE ?2 IS NULL OR EXISTS (
                 SELECT 1 FROM chat_threads WHERE project_id = ?1 AND id = ?2
             )
             ON CONFLICT DO UPDATE SET
                 text = excluded.text, cursor = excluded.cursor, attachments = excluded.attachments",
            params![project_id, thread_id, draft.text, cursor, attachments],
        )?;
        require_updated_thread(changed, project_id, thread_id.unwrap_or_default())
    }

    pub fn load_chat_draft(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
    ) -> Result<Option<SavedChatDraft>, DbError> {
        self.validate_chat_thread(project_id, thread_id)?;
        self.conn
            .query_row(
                "SELECT text, cursor, attachments FROM chat_drafts
                 WHERE project_id = ?1 AND thread_id IS ?2",
                params![project_id, thread_id],
                |row| {
                    let text: String = row.get(0)?;
                    let cursor: i64 = row.get(1)?;
                    let attachments: String = row.get(2)?;
                    let cursor = usize::try_from(cursor)
                        .unwrap_or_default()
                        .min(text.chars().count());
                    Ok(
                        serde_json::from_str(&attachments).map(|attachments| SavedChatDraft {
                            text,
                            cursor,
                            attachments,
                        }),
                    )
                },
            )
            .optional()?
            .transpose()
            .map_err(Into::into)
    }

    pub fn insert_chat_message_for_thread(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        role: ChatRole,
        content: &str,
    ) -> Result<ChatMessage, DbError> {
        let now = Utc::now();
        // Check ownership within the INSERT, so a foreign thread can never receive a message.
        let changed = self.conn.execute(
            "INSERT INTO chat_messages (project_id, thread_id, role, content, created_at)
             SELECT ?1, ?2, ?3, ?4, ?5
             WHERE ?2 IS NULL OR EXISTS (
                 SELECT 1 FROM chat_threads WHERE project_id = ?1 AND id = ?2
             )",
            params![
                project_id,
                thread_id,
                role.as_str(),
                content,
                now.to_rfc3339()
            ],
        )?;
        if changed == 0 {
            return Err(unknown_thread(project_id, thread_id.unwrap_or_default()));
        }
        Ok(ChatMessage {
            id: self.conn.last_insert_rowid(),
            project_id: project_id.to_string(),
            role,
            content: content.to_string(),
            created_at: now,
        })
    }

    pub fn list_chat_messages_for_thread(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, DbError> {
        self.chat_message_page(project_id, thread_id, None, limit)
    }

    pub fn list_chat_messages_before(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        before: i64,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, DbError> {
        self.chat_message_page(project_id, thread_id, Some(before), limit)
    }

    fn chat_message_page(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
        before: Option<i64>,
        limit: usize,
    ) -> Result<Vec<ChatMessage>, DbError> {
        self.validate_chat_thread(project_id, thread_id)?;
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, role, content, created_at
             FROM (
                 SELECT id, project_id, role, content, created_at
                 FROM chat_messages
                 WHERE project_id = ?1 AND thread_id IS ?2 AND (?3 IS NULL OR id < ?3)
                 ORDER BY id DESC
                 LIMIT ?4
             )
             ORDER BY id ASC",
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        stmt.query_map(
            params![project_id, thread_id, before, limit],
            row_to_chat_message,
        )?
        .map(|row| row?)
        .collect()
    }

    fn validate_chat_thread(
        &self,
        project_id: &str,
        thread_id: Option<&str>,
    ) -> Result<(), DbError> {
        if let Some(thread_id) = thread_id
            && self.get_chat_thread(project_id, thread_id)?.is_none()
        {
            return Err(unknown_thread(project_id, thread_id));
        }
        Ok(())
    }
}

fn require_updated_thread(
    changed: usize,
    project_id: &str,
    thread_id: &str,
) -> Result<(), DbError> {
    if changed == 0 {
        Err(unknown_thread(project_id, thread_id))
    } else {
        Ok(())
    }
}

fn unknown_thread(project_id: &str, thread_id: &str) -> DbError {
    DbError::UnknownChatThread {
        project_id: project_id.to_string(),
        thread_id: thread_id.to_string(),
    }
}

fn row_to_chat_thread(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ChatThread, DbError>> {
    let created_at: String = row.get(3)?;
    let (id, project_id, title) = (row.get(0)?, row.get(1)?, row.get(2)?);
    let (pinned, archived) = (row.get(4)?, row.get(5)?);
    Ok(parse_utc(&created_at).map(|created_at| ChatThread {
        id,
        project_id,
        title,
        created_at,
        pinned,
        archived,
    }))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use aiboard_core::{ChatRole, DEFAULT_PROJECT_ID, Project, new_id};
    use rusqlite::Connection;

    use crate::Database;

    #[test]
    fn chat_thread_history_search_is_bounded_and_project_scoped() {
        let db = Database::open_in_memory().expect("database");
        db.ensure_default_project("First", "/first")
            .expect("project");
        let other = Project::new("Second", "/second");
        db.insert_project(&other).expect("second project");
        let local = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "Local")
            .expect("thread");
        let foreign = db.create_chat_thread(&other.id, "Foreign").expect("thread");
        for _ in 0..2 {
            db.insert_chat_message_for_thread(
                DEFAULT_PROJECT_ID,
                Some(&local.id),
                ChatRole::Assistant,
                "Revenue grew by 24%: duplicate history hit",
            )
            .expect("local message");
        }
        db.insert_chat_message_for_thread(
            &other.id,
            Some(&foreign.id),
            ChatRole::User,
            "24% should never appear in the first project",
        )
        .expect("foreign message");
        db.insert_chat_message(DEFAULT_PROJECT_ID, ChatRole::User, "Main message with 24%")
            .expect("main message");
        assert_eq!(
            db.find_chat_threads_by_history(DEFAULT_PROJECT_ID, "24%")
                .expect("search"),
            std::slice::from_ref(&local.id)
        );
        assert_eq!(
            db.find_chat_threads_by_history(DEFAULT_PROJECT_ID, "REVENUE")
                .expect("search"),
            std::slice::from_ref(&local.id)
        );
        assert!(
            db.find_chat_threads_by_history(DEFAULT_PROJECT_ID, "24_")
                .expect("literal query")
                .is_empty()
        );
        for _ in 0..super::THREAD_HISTORY_SEARCH_WINDOW {
            db.insert_chat_message_for_thread(
                DEFAULT_PROJECT_ID,
                Some(&local.id),
                ChatRole::User,
                "newer message",
            )
            .expect("newer message");
        }
        assert!(
            db.find_chat_threads_by_history(DEFAULT_PROJECT_ID, "24%")
                .expect("bounded search")
                .is_empty()
        );
    }

    #[test]
    fn chat_thread_management_and_drafts_survive_reopen() {
        let dir = std::env::temp_dir().join(new_id("aiboard-thread-state"));
        fs::create_dir(&dir).expect("temporary database directory");
        let path = dir.join("state.db");
        let db = Database::open(&path).expect("open database");
        db.ensure_default_project("Notebook", "/notebook")
            .expect("project");
        let other = Project::new("Other", "/other");
        db.insert_project(&other).expect("other project");
        let original = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "Original")
            .expect("thread");
        let pinned = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "Pinned")
            .expect("second thread");
        db.rename_chat_thread(DEFAULT_PROJECT_ID, &original.id, " Renamed ")
            .expect("rename");
        db.set_chat_thread_pinned(DEFAULT_PROJECT_ID, &pinned.id, true)
            .expect("pin");
        db.set_chat_thread_archived(DEFAULT_PROJECT_ID, &original.id, true)
            .expect("archive");
        assert!(
            db.rename_chat_thread(&other.id, &original.id, "Wrong project")
                .is_err()
        );
        let draft = super::SavedChatDraft {
            text: "สวัสดี".into(),
            cursor: 3,
            attachments: vec!["note.md".into()],
        };
        db.save_chat_draft(DEFAULT_PROJECT_ID, Some(&original.id), &draft)
            .expect("save");
        assert!(
            db.save_chat_draft(&other.id, Some(&original.id), &draft)
                .is_err()
        );
        drop(db);

        let db = Database::open(&path).expect("reopen database");
        let threads = db.list_chat_threads(DEFAULT_PROJECT_ID).expect("threads");
        assert_eq!(threads[0].id, pinned.id);
        assert!(threads[0].pinned);
        assert_eq!(threads[1].title, "Renamed");
        assert!(threads[1].archived);
        assert_eq!(
            db.load_chat_draft(DEFAULT_PROJECT_ID, Some(&original.id))
                .expect("draft"),
            Some(draft)
        );
        assert_eq!(
            db.load_chat_draft(DEFAULT_PROJECT_ID, None).expect("main"),
            None
        );
        db.set_chat_thread_archived(DEFAULT_PROJECT_ID, &original.id, false)
            .expect("restore");
        db.save_chat_draft(DEFAULT_PROJECT_ID, Some(&original.id), &Default::default())
            .expect("clear");
        assert_eq!(
            db.load_chat_draft(DEFAULT_PROJECT_ID, Some(&original.id))
                .expect("draft"),
            None
        );
        drop(db);
        fs::remove_dir_all(dir).expect("remove test directory");
    }

    #[test]
    fn chat_history_pages_use_exclusive_thread_local_boundaries() {
        let db = Database::open_in_memory().expect("database");
        db.ensure_default_project("Test", "/test").expect("project");
        let thread = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "Topic")
            .expect("thread");
        for i in 1..=5 {
            db.insert_chat_message_for_thread(
                DEFAULT_PROJECT_ID,
                Some(&thread.id),
                ChatRole::User,
                &format!("Message {i}"),
            )
            .expect("thread message");
            db.insert_chat_message(DEFAULT_PROJECT_ID, ChatRole::User, "Main")
                .expect("main message");
        }
        let latest = db
            .list_chat_messages_for_thread(DEFAULT_PROJECT_ID, Some(&thread.id), 2)
            .expect("latest");
        assert_eq!(
            latest
                .iter()
                .map(|msg| msg.content.as_str())
                .collect::<Vec<_>>(),
            ["Message 4", "Message 5"]
        );
        let previous = db
            .list_chat_messages_before(DEFAULT_PROJECT_ID, Some(&thread.id), latest[0].id, 2)
            .expect("previous");
        assert_eq!(
            previous
                .iter()
                .map(|msg| msg.content.as_str())
                .collect::<Vec<_>>(),
            ["Message 2", "Message 3"]
        );
        let first = db
            .list_chat_messages_before(DEFAULT_PROJECT_ID, Some(&thread.id), previous[0].id, 2)
            .expect("first");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].content, "Message 1");
    }

    #[test]
    fn chat_threads_migrate_legacy_main_and_isolate_after_reopen() {
        let dir = std::env::temp_dir().join(new_id("aiboard-thread-migration"));
        fs::create_dir(&dir).expect("temporary database directory");
        let path = dir.join("legacy.db");
        let legacy = Connection::open(&path).expect("legacy connection");
        legacy
            .execute_batch(
                "CREATE TABLE chat_messages (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    project_id TEXT NOT NULL DEFAULT 'proj-default',
                    role TEXT NOT NULL CHECK (role IN ('user', 'assistant', 'system')),
                    content TEXT NOT NULL,
                    created_at TEXT NOT NULL
                );
                INSERT INTO chat_messages VALUES
                    (17, 'proj-default', 'user', 'Existing Main message', '2026-12-29T00:00:00Z');",
            )
            .expect("legacy schema and message");
        drop(legacy);

        let db = Database::open(&path).expect("migrate legacy database");
        db.ensure_default_project("First", "/first")
            .expect("default project");
        let other = Project::new("Second", "/second");
        db.insert_project(&other).expect("second project");

        let first_thread = db
            .create_chat_thread(DEFAULT_PROJECT_ID, " First topic ")
            .expect("first thread");
        let second_thread = db
            .create_chat_thread(DEFAULT_PROJECT_ID, "Second topic")
            .expect("second thread");
        let foreign_thread = db
            .create_chat_thread(&other.id, "First topic")
            .expect("other project's thread");

        db.insert_chat_message_for_thread(
            DEFAULT_PROJECT_ID,
            Some(&first_thread.id),
            ChatRole::User,
            "First thread question",
        )
        .expect("first thread message");
        db.insert_chat_message_for_thread(
            DEFAULT_PROJECT_ID,
            Some(&second_thread.id),
            ChatRole::Assistant,
            "Second thread answer",
        )
        .expect("second thread message");
        db.insert_chat_message(
            DEFAULT_PROJECT_ID,
            ChatRole::System,
            "Old caller Main message",
        )
        .expect("project-only caller stays in Main");
        assert!(
            db.insert_chat_message_for_thread(
                DEFAULT_PROJECT_ID,
                Some(&foreign_thread.id),
                ChatRole::User,
                "Cross-project write",
            )
            .is_err()
        );
        assert!(
            db.list_chat_messages_for_thread(DEFAULT_PROJECT_ID, Some(&foreign_thread.id), 10)
                .is_err()
        );
        drop(db);

        let db = Database::open(&path).expect("reopen and rerun migration");
        let main = db
            .list_chat_messages_for_project(DEFAULT_PROJECT_ID, 10)
            .expect("main messages");
        assert_eq!(main.len(), 2);
        assert_eq!(main[0].id, 17);
        assert_eq!(main[0].content, "Existing Main message");
        assert_eq!(main[1].content, "Old caller Main message");
        let threads = db.list_chat_threads(DEFAULT_PROJECT_ID).expect("threads");
        assert_eq!(threads, vec![first_thread.clone(), second_thread.clone()]);
        assert_eq!(threads[0].title, "First topic");
        assert!(
            db.get_chat_thread(DEFAULT_PROJECT_ID, &foreign_thread.id)
                .expect("lookup")
                .is_none()
        );
        let first = db
            .list_chat_messages_for_thread(DEFAULT_PROJECT_ID, Some(&first_thread.id), 10)
            .expect("first thread history");
        let second = db
            .list_chat_messages_for_thread(DEFAULT_PROJECT_ID, Some(&second_thread.id), 10)
            .expect("second thread history");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].content, "First thread question");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].content, "Second thread answer");
        drop(db);
        fs::remove_dir_all(&dir).expect("remove temporary database directory");
    }
}
