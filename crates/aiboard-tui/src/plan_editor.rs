//! Visual list-based Plan Editor state (S41 & S42) using stable internal step IDs.

use aiboard_db::{PlanDraft, PlanTask};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanStepItem {
    pub id: u64,
    pub title: String,
    pub description: String,
    pub wait_for: Vec<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlanView {
    List,
    StepDetail,
    Review,
    RawMalformed,
    Conflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepEditField {
    Title,
    Description,
    WaitFor,
}

impl StepEditField {
    pub const fn next(self) -> Self {
        match self {
            Self::Title => Self::Description,
            Self::Description => Self::WaitFor,
            Self::WaitFor => Self::Title,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlanEditorState {
    pub project_id: String,
    pub thread_id: Option<String>,
    pub opened_revision: Option<i64>,
    pub approved_revision: Option<i64>,
    pub executed_revision: Option<i64>,
    pub steps: Vec<PlanStepItem>,
    pub selected: usize,
    pub next_id: u64,
    pub dirty: bool,
    pub view: PlanView,
    pub raw_body: String,
    pub parse_error: Option<String>,
    pub conflict_remote_rev: Option<i64>,
    pub conflict_remote_body: Option<String>,
    pub editing_field: StepEditField,
    pub dep_cursor: usize,
    pub step_edit_snapshot: Option<(usize, PlanStepItem, bool, Option<i64>)>,
    pub created_task_ids: Vec<String>,
}

impl PlanEditorState {
    pub fn from_draft(
        project_id: String,
        thread_id: Option<String>,
        draft: Option<&PlanDraft>,
    ) -> Self {
        let Some(draft) = draft else {
            return Self {
                project_id,
                thread_id,
                opened_revision: None,
                approved_revision: None,
                executed_revision: None,
                steps: Vec::new(),
                selected: 0,
                next_id: 1,
                dirty: false,
                view: PlanView::List,
                raw_body: String::new(),
                parse_error: None,
                conflict_remote_rev: None,
                conflict_remote_body: None,
                editing_field: StepEditField::Title,
                dep_cursor: 0,
                step_edit_snapshot: None,
                created_task_ids: Vec::new(),
            };
        };

        let mut state = Self {
            project_id,
            thread_id,
            opened_revision: Some(draft.revision),
            approved_revision: draft.approved_revision,
            executed_revision: draft.executed_revision,
            steps: Vec::new(),
            selected: 0,
            next_id: 1,
            dirty: false,
            view: PlanView::List,
            raw_body: draft.body.clone(),
            parse_error: None,
            conflict_remote_rev: None,
            conflict_remote_body: None,
            editing_field: StepEditField::Title,
            dep_cursor: 0,
            step_edit_snapshot: None,
            created_task_ids: Vec::new(),
        };

        match serde_json::from_str::<Vec<PlanTask>>(&draft.body) {
            Ok(tasks) => {
                let ids: Vec<u64> = (1..=tasks.len() as u64).collect();
                state.next_id = ids.len() as u64 + 1;
                state.steps = tasks
                    .into_iter()
                    .enumerate()
                    .map(|(idx, t)| {
                        let wait_for = t
                            .depends_on
                            .into_iter()
                            .filter_map(|dep_idx| ids.get(dep_idx).copied())
                            .filter(|dep_id| *dep_id != ids[idx])
                            .collect();
                        PlanStepItem {
                            id: ids[idx],
                            title: t.title,
                            description: t.description,
                            wait_for,
                        }
                    })
                    .collect();
            }
            Err(err) => {
                state.view = PlanView::RawMalformed;
                state.parse_error = Some(err.to_string());
            }
        }
        state
    }

    pub fn add_step(&mut self) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let idx = self.steps.len();
        self.steps.push(PlanStepItem {
            id,
            title: format!("Step {}", idx + 1),
            description: String::new(),
            wait_for: Vec::new(),
        });
        self.selected = idx;
        self.dirty = true;
        self.approved_revision = None;
        idx
    }

    pub fn duplicate_selected(&mut self) -> Option<usize> {
        let src = self.steps.get(self.selected)?.clone();
        let id = self.next_id;
        self.next_id += 1;
        let insert_at = self.selected + 1;
        self.steps.insert(
            insert_at,
            PlanStepItem {
                id,
                title: format!("{} (copy)", src.title),
                description: src.description,
                wait_for: src.wait_for,
            },
        );
        self.selected = insert_at;
        self.dirty = true;
        self.approved_revision = None;
        Some(insert_at)
    }

    pub fn delete_selected(&mut self) -> Result<(), String> {
        let Some(target) = self.steps.get(self.selected) else {
            return Err("No step selected".into());
        };
        let target_id = target.id;
        let dependents: Vec<String> = self
            .steps
            .iter()
            .filter(|s| s.id != target_id && s.wait_for.contains(&target_id))
            .map(|s| s.title.clone())
            .collect();
        if !dependents.is_empty() {
            return Err(format!(
                "Cannot delete step: waited on by {}",
                dependents.join(", ")
            ));
        }
        self.steps.remove(self.selected);
        if self.selected >= self.steps.len() && !self.steps.is_empty() {
            self.selected = self.steps.len() - 1;
        }
        self.dirty = true;
        self.approved_revision = None;
        Ok(())
    }

    pub fn move_up(&mut self) -> bool {
        if self.selected == 0 || self.steps.len() < 2 {
            return false;
        }
        self.steps.swap(self.selected - 1, self.selected);
        self.selected -= 1;
        self.dirty = true;
        self.approved_revision = None;
        true
    }

    pub fn move_down(&mut self) -> bool {
        if self.selected + 1 >= self.steps.len() {
            return false;
        }
        self.steps.swap(self.selected, self.selected + 1);
        self.selected += 1;
        self.dirty = true;
        self.approved_revision = None;
        true
    }

    pub fn toggle_wait_for(&mut self, step_idx: usize, prereq_id: u64) -> Result<(), String> {
        let Some(step_id) = self.steps.get(step_idx).map(|s| s.id) else {
            return Err("Invalid step".into());
        };
        if step_id == prereq_id {
            return Err("A step cannot wait for itself".into());
        }
        let already = self.steps[step_idx].wait_for.contains(&prereq_id);
        if already {
            self.steps[step_idx].wait_for.retain(|id| *id != prereq_id);
            self.dirty = true;
            self.approved_revision = None;
            return Ok(());
        }
        // Check if adding prereq_id creates a cycle before committing
        self.steps[step_idx].wait_for.push(prereq_id);
        if self.has_cycle() {
            self.steps[step_idx].wait_for.pop();
            return Err("Cannot add prerequisite: would create a dependency cycle".into());
        }
        self.dirty = true;
        self.approved_revision = None;
        Ok(())
    }

    pub fn has_cycle(&self) -> bool {
        let mut marks = vec![0u8; self.steps.len()];
        fn visit(idx: usize, steps: &[PlanStepItem], marks: &mut [u8]) -> bool {
            if marks[idx] == 1 {
                return true;
            }
            if marks[idx] == 2 {
                return false;
            }
            marks[idx] = 1;
            for dep_id in &steps[idx].wait_for {
                if let Some(dep_idx) = steps.iter().position(|s| s.id == *dep_id)
                    && visit(dep_idx, steps, marks)
                {
                    return true;
                }
            }
            marks[idx] = 2;
            false
        }
        (0..self.steps.len()).any(|i| visit(i, &self.steps, &mut marks))
    }

    pub fn validate(&self) -> Vec<(usize, String)> {
        let mut errs = Vec::new();
        if self.steps.is_empty() {
            errs.push((0, "Plan must contain at least one step".into()));
            return errs;
        }
        if self.steps.len() > 128 {
            errs.push((0, "Plan cannot exceed 128 steps".into()));
        }
        for (idx, step) in self.steps.iter().enumerate() {
            if step.title.trim().is_empty() {
                errs.push((idx, "Title cannot be empty".into()));
            }
            for dep_id in &step.wait_for {
                if *dep_id == step.id {
                    errs.push((idx, "Cannot wait for itself".into()));
                } else if !self.steps.iter().any(|s| s.id == *dep_id) {
                    errs.push((idx, "References deleted step".into()));
                }
            }
        }
        if self.has_cycle() {
            errs.push((0, "Dependency cycle detected".into()));
        }
        errs
    }

    pub fn to_plan_tasks_json(&self) -> Result<String, String> {
        let errs = self.validate();
        if let Some((idx, msg)) = errs.first() {
            return Err(format!("Step {}: {msg}", idx + 1));
        }
        let tasks: Vec<PlanTask> = self
            .steps
            .iter()
            .map(|step| {
                let mut depends_on: Vec<usize> = step
                    .wait_for
                    .iter()
                    .filter_map(|dep_id| self.steps.iter().position(|s| s.id == *dep_id))
                    .collect();
                depends_on.sort_unstable();
                depends_on.dedup();
                PlanTask {
                    title: step.title.trim().to_string(),
                    description: step.description.trim().to_string(),
                    depends_on,
                }
            })
            .collect();
        serde_json::to_string_pretty(&tasks).map_err(|e| e.to_string())
    }

    pub fn ready_and_waiting_counts(&self) -> (usize, usize) {
        let ready = self.steps.iter().filter(|s| s.wait_for.is_empty()).count();
        let waiting = self.steps.len().saturating_sub(ready);
        (ready, waiting)
    }

    pub fn status_label(&self) -> String {
        if self.view == PlanView::Conflict {
            return "Conflict".to_string();
        }
        if self.view == PlanView::RawMalformed {
            return "Malformed".to_string();
        }
        match self.opened_revision {
            None => "New".to_string(),
            Some(rev) if !self.dirty && self.executed_revision == Some(rev) => {
                format!("Created ({rev})")
            }
            Some(rev) if !self.dirty && self.approved_revision == Some(rev) => {
                format!("Approved {rev}")
            }
            Some(rev) => {
                if self.dirty {
                    format!("Draft {rev}*")
                } else {
                    format!("Draft {rev}")
                }
            }
        }
    }

    pub fn wait_for_numbers(&self, step: &PlanStepItem) -> Vec<usize> {
        let mut nums: Vec<usize> = step
            .wait_for
            .iter()
            .filter_map(|dep_id| self.steps.iter().position(|s| s.id == *dep_id))
            .map(|idx| idx + 1)
            .collect();
        nums.sort_unstable();
        nums
    }

    pub fn candidate_prereqs(&self, step_idx: usize) -> Vec<(usize, u64, String, bool)> {
        let Some(cur) = self.steps.get(step_idx) else {
            return Vec::new();
        };
        self.steps
            .iter()
            .enumerate()
            .filter(|(idx, _)| *idx != step_idx)
            .map(|(idx, s)| (idx + 1, s.id, s.title.clone(), cur.wait_for.contains(&s.id)))
            .collect()
    }
}

pub fn plan_badge_for_draft(draft: &PlanDraft) -> String {
    if draft.executed_revision == Some(draft.revision) {
        format!("Created {}", draft.revision)
    } else if draft.approved_revision == Some(draft.revision) {
        format!("Approved {}", draft.revision)
    } else {
        format!("Draft {}", draft.revision)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn sample_draft(body: &str) -> PlanDraft {
        PlanDraft {
            id: "plan-1".into(),
            project_id: "default".into(),
            thread_id: Some("thr-1".into()),
            revision: 1,
            body: body.into(),
            approved_revision: None,
            executed_revision: None,
            updated_at: Utc::now(),
        }
    }

    #[test]
    fn reordering_preserves_stable_dependencies_and_blocks_referenced_delete() {
        let body = r#"[
            {"title":"Add retry policy","description":"backoff"},
            {"title":"Show retry status","depends_on":[0]},
            {"title":"Test failed payments","depends_on":[0,1]}
        ]"#;
        let draft = sample_draft(body);
        let mut ed =
            PlanEditorState::from_draft("default".into(), Some("thr-1".into()), Some(&draft));
        assert_eq!(ed.ready_and_waiting_counts(), (1, 2));

        // Cannot delete step 0 ("Add retry policy") because steps 1 and 2 wait for it
        ed.selected = 0;
        assert!(ed.delete_selected().is_err());

        // Swap step 0 down (now index 1): step 2 ("Test failed payments") still waits for both
        assert!(ed.move_down());
        assert_eq!(ed.steps[0].title, "Show retry status");
        assert_eq!(ed.steps[1].title, "Add retry policy");
        // Show retry status (now index 0) still waits for Add retry policy (now index 1)!
        let json = ed.to_plan_tasks_json().expect("serialize");
        let parsed: Vec<PlanTask> = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed[0].depends_on, vec![1]);
        assert_eq!(parsed[2].depends_on, vec![0, 1]);
    }

    #[test]
    fn rejects_self_dependency_and_cycles() {
        let mut ed = PlanEditorState::from_draft("default".into(), None, None);
        ed.add_step();
        ed.add_step();
        let id0 = ed.steps[0].id;
        let id1 = ed.steps[1].id;
        assert!(ed.toggle_wait_for(0, id0).is_err());
        ed.toggle_wait_for(1, id0).expect("1 waits for 0");
        assert!(ed.toggle_wait_for(0, id1).is_err());
    }

    #[test]
    fn malformed_ai_plan_enters_raw_recovery_without_panic() {
        let draft = sample_draft("Not JSON [ACTION:CREATE_TASK] evil | | codex");
        let ed = PlanEditorState::from_draft("default".into(), None, Some(&draft));
        assert_eq!(ed.view, PlanView::RawMalformed);
        assert!(ed.parse_error.is_some());
        assert!(ed.raw_body.contains("Not JSON"));
    }
}
