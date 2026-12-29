use aiboard_core::{ChatMessage, ChatRole, new_id};
use chrono::{DateTime, Utc};
use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};

use crate::{Database, DbError, parse_utc, row_to_chat_message};

/// Named Chat conversation belonging to one project. Main uses no thread row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatThread {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub created_at: DateTime<Utc>,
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
            "chat_messages",
            "thread_id",
            "ALTER TABLE chat_messages
             ADD COLUMN thread_id TEXT REFERENCES chat_threads(id) ON DELETE CASCADE",
        )?;
        migration.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_chat_messages_thread
             ON chat_messages(project_id, thread_id, id);",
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
                "SELECT id, project_id, title, created_at FROM chat_threads
                 WHERE project_id = ?1 AND id = ?2",
                params![project_id, thread_id],
                row_to_chat_thread,
            )
            .optional()?
            .transpose()
    }

    pub fn list_chat_threads(&self, project_id: &str) -> Result<Vec<ChatThread>, DbError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, title, created_at FROM chat_threads
             WHERE project_id = ?1 ORDER BY rowid ASC",
        )?;
        stmt.query_map(params![project_id], row_to_chat_thread)?
            .map(|row| row?)
            .collect()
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
        if let Some(thread_id) = thread_id
            && self.get_chat_thread(project_id, thread_id)?.is_none()
        {
            return Err(unknown_thread(project_id, thread_id));
        }
        let mut stmt = self.conn.prepare(
            "SELECT id, project_id, role, content, created_at
             FROM (
                 SELECT id, project_id, role, content, created_at
                 FROM chat_messages
                 WHERE project_id = ?1 AND thread_id IS ?2
                 ORDER BY id DESC
                 LIMIT ?3
             )
             ORDER BY id ASC",
        )?;
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        stmt.query_map(params![project_id, thread_id, limit], row_to_chat_message)?
            .map(|row| row?)
            .collect()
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
    Ok(parse_utc(&created_at).map(|created_at| ChatThread {
        id,
        project_id,
        title,
        created_at,
    }))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use aiboard_core::{ChatRole, DEFAULT_PROJECT_ID, Project, new_id};
    use rusqlite::Connection;

    use crate::Database;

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
