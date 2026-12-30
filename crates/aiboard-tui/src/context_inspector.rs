use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SectionKind {
    Instructions,
    Skill,
    Brief,
    History,
    Memory,
    Files,
    Retry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextSection {
    pub kind: SectionKind,
    pub source: String,
    pub content: String,
    pub mandatory: bool,
}

impl ContextSection {
    pub fn estimated_tokens(&self) -> usize {
        self.content.len().div_ceil(4)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ContextInspector {
    pub sections: Vec<ContextSection>,
    pub excluded: BTreeSet<SectionKind>,
    pub selected: usize,
    pub scroll: u16,
}

impl ContextInspector {
    pub fn toggle_selected(&mut self) {
        let Some(section) = self.sections.get(self.selected) else {
            return;
        };
        if section.mandatory {
            return;
        }
        if !self.excluded.remove(&section.kind) {
            self.excluded.insert(section.kind);
        }
    }

    pub fn included(&self, kind: SectionKind) -> bool {
        !self.excluded.contains(&kind)
    }

    pub fn total_tokens(&self) -> usize {
        self.sections
            .iter()
            .filter(|section| self.included(section.kind))
            .map(ContextSection::estimated_tokens)
            .sum()
    }
}

impl super::App {
    pub(super) fn task_sections(
        &self,
        task: &aiboard_core::Task,
        reason: &str,
    ) -> Vec<ContextSection> {
        let root = self.project_root_for(&task.project_id);
        let mut sections = Vec::new();
        let mut add = |kind, source: String, content: String, mandatory| {
            if !content.is_empty() {
                sections.push(ContextSection {
                    kind,
                    source,
                    content,
                    mandatory,
                });
            }
        };
        let constraints = project_instructions(&root);
        add(
            SectionKind::Instructions,
            "Project instructions".into(),
            format!(
                "{constraints}\nIf you are blocked or need a decision from the user, emit one line:\n[ASK_USER] <question> | <option 1> | <option 2>\n"
            ),
            true,
        );
        if let Some(skill) = super::load_skill_instructions(&root, &task.skill) {
            add(
                SectionKind::Skill,
                format!("Skill · {}", task.skill),
                skill,
                false,
            );
        }
        add(
            SectionKind::Files,
            format!("{} attached file(s)", task.attachments.len()),
            super::load_attachments_prompt_block(&root, &task.attachments),
            false,
        );
        if let Ok(graph) = super::GraphMemory::load(&self.db, Some(&task.project_id)) {
            add(
                SectionKind::Memory,
                "Project memory".into(),
                graph
                    .retrieve_context(&task.title, 2, 4)
                    .format_prompt_prefix(),
                false,
            );
        }
        if let Ok(Some(run)) = self.db.latest_run_for_task(&task.id) {
            let tail = super::read_run_log_tail(&self.log_file_path(&run.id))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    super::tail_chars(&super::strip_ansi(&run.log_excerpt), 1500).to_owned()
                });
            let reason: String = reason.chars().take(300).collect();
            add(
                SectionKind::Retry,
                format!("Previous attempt #{}", run.attempt),
                format!(
                    "<previous_run_context attempt=\"{}\" status=\"{}\" exit_code=\"{:?}\">\nRetry reason: {reason}\n{}\n</previous_run_context>\n\n",
                    run.attempt,
                    run.status.as_str(),
                    run.exit_code,
                    tail.trim().replace('\0', "")
                ),
                false,
            );
        }
        add(
            SectionKind::Brief,
            format!("Task brief · {}", task.title),
            format!(
                "Task brief (takes precedence over historical context):\n{}",
                task.description
            ),
            true,
        );
        sections
    }
}

pub(crate) fn project_instructions(root: &std::path::Path) -> String {
    use std::io::Read;
    let path = root.join("CONSTRAINTS.md");
    if !path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_file())
    {
        return String::new();
    }
    let mut text = String::new();
    if std::fs::File::open(path)
        .and_then(|f| f.take(32768).read_to_string(&mut text))
        .is_ok()
    {
        return text;
    }
    String::new()
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mandatory_sections_cannot_be_excluded_and_optional_sections_toggle() {
        let mut inspector = ContextInspector {
            sections: vec![
                ContextSection {
                    kind: SectionKind::Instructions,
                    source: "CONSTRAINTS.md".into(),
                    content: "keep this locked".into(),
                    mandatory: true,
                },
                ContextSection {
                    kind: SectionKind::Memory,
                    source: "project graph memory".into(),
                    content: "optional project context".into(),
                    mandatory: false,
                },
            ],
            ..ContextInspector::default()
        };
        inspector.toggle_selected();
        assert!(inspector.included(SectionKind::Instructions));
        inspector.selected = 1;
        inspector.toggle_selected();
        assert!(!inspector.included(SectionKind::Memory));
        inspector.toggle_selected();
        assert!(inspector.included(SectionKind::Memory));
    }
}
