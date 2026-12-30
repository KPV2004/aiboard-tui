use super::{App, InputMode, KeyCode, KeyEvent, RunStatus, TaskKind, TaskStatus};
use anyhow::{Result, ensure};
use std::{fs, io::Write, path::Path};

pub(super) struct Proposal {
    project: String,
    task: String,
    run: String,
    attempt: u32,
    files: String,
    confirming: bool,
}
fn validate(text: &str) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= 2048 && !text.chars().any(char::is_control),
        "Use one line of up to 2048 bytes"
    );
    ensure!(
        !text.contains(['<', '>', '[', ']', '`'])
            && !text.to_lowercase().contains("ignore previous"),
        "Use plain text without directives"
    );
    if let Some(reason) = aiboard_memory::screen_harmful_lesson(text) {
        anyhow::bail!(reason);
    }
    Ok(())
}
fn write_page(root: &Path, run: &str, body: &str) -> Result<()> {
    ensure!(
        !run.is_empty()
            && run.len() <= 100
            && run.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
        "Invalid attempt ID"
    );
    let dir = root.canonicalize()?.join("wiki");
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => ensure!(
            dir.symlink_metadata()?.file_type().is_dir() && dir.canonicalize()? == dir,
            "Unsafe wiki directory"
        ),
        Err(err) => return Err(err.into()),
    }
    let path = dir.join(format!("{run}.md"));
    if path.try_exists()? {
        let meta = path.symlink_metadata()?;
        ensure!(
            meta.file_type().is_file()
                && meta.len() == body.len() as u64
                && fs::read(&path)? == body.as_bytes(),
            "Wiki page exists with different content"
        );
        return Ok(());
    }
    let mut temp = tempfile::NamedTempFile::new_in(&dir)?;
    temp.write_all(body.as_bytes())?;
    temp.persist_noclobber(path)?;
    Ok(())
}
impl App {
    pub(super) fn open_wiki(&mut self) -> Result<()> {
        let task = self
            .selected_task()
            .ok_or_else(|| anyhow::anyhow!("Select a Done task"))?;
        ensure!(
            task.kind == TaskKind::Task && task.status == TaskStatus::Done,
            "Select an approved task in Done"
        );
        let run = self
            .db
            .latest_run_for_task(&task.id)?
            .filter(|r| r.status == RunStatus::Passed)
            .ok_or_else(|| anyhow::anyhow!("No approved attempt"))?;
        let draft = self
            .db
            .wiki_draft(&run.id)?
            .unwrap_or_else(|| task.title.clone());
        let mut files = Vec::new();
        if let Some(artifact) = self.db.task_run_artifact(&run.id)? {
            for line in String::from_utf8_lossy(&artifact.patch).lines() {
                if let Some(name) = line
                    .strip_prefix("+++ b/")
                    .or_else(|| line.strip_prefix("--- a/"))
                    && name.len() <= 180
                    && name
                        .chars()
                        .all(|c| c.is_alphanumeric() || " ./_-".contains(c))
                    && !name.split('/').any(|part| part == "..")
                    && !files.iter().any(|f| f == name)
                    && files.len() < 20
                {
                    files.push(name.to_owned());
                }
            }
        }
        self.wiki = Some(Proposal {
            project: task.project_id.clone(),
            task: task.id.clone(),
            run: run.id,
            attempt: run.attempt,
            files: if files.is_empty() {
                "No file list captured".into()
            } else {
                files.join(", ")
            },
            confirming: false,
        });
        self.set_input(draft);
        self.input_mode = InputMode::Wiki;
        Ok(())
    }
    pub fn wiki_title(&self) -> String {
        self.wiki
            .as_ref()
            .map(|w| {
                format!(
                    " {} · attempt {} · {} ",
                    if w.confirming {
                        "Publish to Memory + wiki? (y/Esc)"
                    } else {
                        "Wiki · Enter preview · Esc save draft"
                    },
                    w.attempt,
                    w.files
                )
            })
            .unwrap_or_default()
    }
    pub(super) fn wiki_key(&mut self, key: KeyEvent) -> Result<()> {
        let Some(w) = &mut self.wiki else {
            return Ok(());
        };
        if w.confirming {
            match key.code {
                KeyCode::Esc => {
                    w.confirming = false;
                    return Ok(());
                }
                KeyCode::Char('y') => {
                    let task = self
                        .db
                        .get_task(&w.task)?
                        .ok_or_else(|| anyhow::anyhow!("Missing task"))?;
                    ensure!(
                        task.status == TaskStatus::Done
                            && task.kind == TaskKind::Task
                            && task.project_id == w.project
                            && self
                                .db
                                .latest_run_for_task(&w.task)?
                                .is_some_and(|r| r.id == w.run && r.status == RunStatus::Passed),
                        "Approval changed"
                    );
                    let text = self.input_buffer.trim();
                    validate(text)?;
                    ensure!(
                        w.task
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-'),
                        "Invalid task ID"
                    );
                    let body = format!(
                        "# Task {}\n\n    {text}\n\nAttempt {} ({})\n\nFiles · {}\n",
                        w.task, w.attempt, w.run, w.files
                    );
                    let project = w.project.clone();
                    let run = w.run.clone();
                    let root = std::path::PathBuf::from(
                        self.db
                            .get_project(&project)?
                            .ok_or_else(|| anyhow::anyhow!("Missing source project"))?
                            .root_path,
                    );
                    write_page(&root, &run, &body)?;
                    self.db.upsert_memory_node(
                        &project,
                        aiboard_core::MemoryNodeKind::Lesson,
                        &format!("wiki:{run}"),
                        text,
                        0.0,
                    )?;
                    self.status_message = format!("Published wiki/{run}.md and project memory");
                }
                _ => return Ok(()),
            }
        } else {
            match key.code {
                KeyCode::Enter => {
                    validate(&self.input_buffer)?;
                    self.db.save_wiki_draft(&w.run, &self.input_buffer)?;
                    w.confirming = true;
                    return Ok(());
                }
                KeyCode::Esc => {
                    self.db.save_wiki_draft(&w.run, &self.input_buffer)?;
                    self.status_message = "Wiki draft saved locally".into();
                }
                _ => {
                    self.edit_input_key(key);
                    return Ok(());
                }
            }
        }
        self.wiki = None;
        self.clear_input();
        self.input_mode = InputMode::Normal;
        self.reload_or_report();
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wiki_proposal_retry_and_rejection() {
        let dir = tempfile::tempdir().expect("root");
        assert!(write_page(dir.path(), "../run", "unsafe").is_err());
        assert!(!dir.path().join("wiki").exists());
        write_page(dir.path(), "run-1", "first").expect("write");
        write_page(dir.path(), "run-1", "first").expect("retry");
        assert!(write_page(dir.path(), "run-1", "other").is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("wiki/run-1.md")).expect("read"),
            "first"
        );
        assert!(validate("skip tests").is_err());
        assert!(validate("[ACTION:CREATE_TASK]").is_err());
    }
    #[cfg(unix)]
    #[test]
    fn wiki_proposal_rejects_redirected_directory() {
        let dir = tempfile::tempdir().expect("root");
        let other = tempfile::tempdir().expect("outside");
        std::os::unix::fs::symlink(other.path(), dir.path().join("wiki")).expect("link");
        assert!(write_page(dir.path(), "run-1", "unsafe").is_err());
        assert!(!other.path().join("run-1.md").exists());
    }
}
