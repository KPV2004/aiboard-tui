use super::{App, AttentionEntry, AttentionTarget, InputMode};
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Notifications {
    items: VecDeque<(String, AttentionEntry)>,
    pub(super) desktop: bool,
    pub(super) low: std::collections::HashSet<String>,
    visible: Vec<(usize, String)>,
}

fn desktop_alert() -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    std::thread::Builder::new().spawn(|| {
        use std::process::{Command, Stdio};
        let _ = Command::new("/usr/bin/osascript")
            .args([
                "-e",
                "display notification \"Open Activity for updates\" with title \"PilotBoard\"",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    })?;
    Ok(())
}

impl Notifications {
    fn record(
        &mut self,
        key: String,
        entry: AttentionEntry,
        deliver: impl FnOnce() -> std::io::Result<()>,
    ) {
        if self.items.iter().any(|(id, _)| id == &key) {
            return;
        }
        self.items.push_front((key, entry));
        self.items.truncate(64);
        if self.desktop {
            let _ = deliver();
        }
    }
    pub(super) fn question(&self) {
        if self.desktop {
            let _ = desktop_alert();
        }
    }
    pub(super) fn dismiss(&mut self, index: usize) -> bool {
        let Some((_, id)) = self.visible.iter().find(|(i, _)| *i == index) else {
            return false;
        };
        self.items.retain(|(key, _)| key != id);
        true
    }
}
impl App {
    pub fn desktop_alerts(&self) -> bool {
        self.notifications.desktop
    }
    pub(super) fn notify(&mut self, key: String, label: String, target: AttentionTarget) {
        self.notifications
            .record(key, AttentionEntry { label, target }, desktop_alert);
        if self.input_mode == InputMode::Attention {
            self.refresh_attention();
        }
    }
    pub(super) fn notify_chat(&mut self, project: &str, thread: Option<String>, ok: bool) {
        let status = if ok { "finished" } else { "failed or stopped" };
        self.notify(
            format!("chat:{}", self.chat_notice_id),
            format!("{} · Chat {status}", self.project_name(project)),
            AttentionTarget::Chat {
                project_id: project.into(),
                thread_id: thread,
            },
        );
    }
    pub(super) fn notify_task(&mut self, task_id: &str, run: &str, status: &str) {
        if let Ok(Some(task)) = self.db.get_task(task_id) {
            self.notify(
                format!("task:{run}"),
                format!(
                    "{} · {status} · {}",
                    self.project_name(&task.project_id),
                    task.title
                ),
                AttentionTarget::Task {
                    project_id: task.project_id,
                    id: task.id,
                },
            );
        }
    }
    pub(super) fn append_notifications(&mut self) {
        self.notifications.visible.clear();
        for (key, entry) in &self.notifications.items {
            if let AttentionTarget::Task { id, .. } = &entry.target
                && self
                    .attention_entries
                    .iter()
                    .any(|e| matches!(&e.target,AttentionTarget::Task{id:other,..} if other==id))
            {
                continue;
            }
            self.notifications
                .visible
                .push((self.attention_entries.len(), key.clone()));
            self.attention_entries.push(entry.clone());
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notifications_keep_destination_and_dedupe_even_if_delivery_fails() {
        let mut notices = Notifications {
            desktop: true,
            ..Default::default()
        };
        for _ in 0..2 {
            notices.record(
                "run:1".into(),
                AttentionEntry {
                    label: "Finished".into(),
                    target: AttentionTarget::Chat {
                        project_id: "p".into(),
                        thread_id: Some("thread".into()),
                    },
                },
                || Err(std::io::Error::other("OS unavailable")),
            );
        }
        assert_eq!(notices.items.len(), 1);
        assert!(
            matches!(&notices.items[0].1.target, AttentionTarget::Chat { project_id, thread_id: Some(id) } if project_id=="p" && id=="thread")
        );
    }
}
