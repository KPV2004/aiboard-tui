use super::*;
use crate::task_queue::{IsolatedTaskWorktree, MAX_PARALLEL_TASKS, apply_review_patch};

impl App {
    pub fn is_task_queued(&self, task_id: &str) -> bool {
        self.queued_tasks.iter().any(|id| id == task_id)
    }

    pub fn is_task_running(&self, task_id: &str) -> bool {
        self.parallel_tasks.contains_key(task_id)
            || self.running_rx.is_some() && self.running_task_id.as_deref() == Some(task_id)
    }

    pub fn parallel_task_count(&self) -> usize {
        self.parallel_tasks.len()
    }

    pub(super) fn selected_parallel_task(&self) -> Option<&ParallelTaskRun> {
        self.output_task_id()
            .and_then(|id| self.parallel_tasks.get(id))
    }

    pub(super) fn toggle_selected_task_queue(&mut self) {
        let Some(task) = self
            .selected_task()
            .filter(|task| task.kind == TaskKind::Task)
        else {
            self.status_message = "Select a regular task to queue".into();
            return;
        };
        if self.is_task_running(&task.id) {
            self.status_message = "This task already has an active run".into();
            return;
        }
        let result = if self.is_task_queued(&task.id) {
            self.db
                .remove_queued_task(&task.id)
                .map(|_| format!("Removed {} from the queue", task.title))
        } else {
            self.db.enqueue_task(&task.id).map(|queued| {
                if queued {
                    format!("Queued {} for isolated execution", task.title)
                } else {
                    "Only Backlog and In Progress tasks can be queued".into()
                }
            })
        };
        match result {
            Ok(message) => {
                self.status_message = message;
                self.queue_polled = None;
                self.reload_or_report();
            }
            Err(err) => self.status_message = format!("Task queue error: {err}"),
        }
    }

    pub fn dependency_candidates(&self) -> impl Iterator<Item = &Task> {
        self.tasks.iter().filter(|task| {
            task.kind == TaskKind::Task
                && self.dependency_task_id.as_deref() != Some(task.id.as_str())
        })
    }

    pub(super) fn open_task_dependencies(&mut self) {
        let Some(task) = self
            .selected_task()
            .filter(|task| task.kind == TaskKind::Task)
        else {
            self.status_message = "Select a regular task to manage prerequisites".into();
            return;
        };
        if self.is_task_running(&task.id) {
            self.status_message =
                "Wait for this task to finish before editing prerequisites".into();
            return;
        }
        match self.db.task_dependencies(&task.id) {
            Ok(ids) => {
                self.dependency_task_id = Some(task.id.clone());
                self.dependency_selection = ids;
                self.dependency_index = 0;
                self.input_mode = InputMode::EditTaskDependencies;
            }
            Err(err) => self.status_message = format!("Could not load prerequisites: {err}"),
        }
    }

    pub(super) fn handle_task_dependencies_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.dependency_task_id = None;
                self.input_mode = InputMode::Normal;
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.dependency_index = self.dependency_index.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let last = self.dependency_candidates().count().saturating_sub(1);
                self.dependency_index = (self.dependency_index + 1).min(last);
            }
            KeyCode::Char(' ') => {
                let id = self
                    .dependency_candidates()
                    .nth(self.dependency_index)
                    .map(|task| task.id.clone());
                if let Some(id) = id {
                    if let Some(index) = self
                        .dependency_selection
                        .iter()
                        .position(|chosen| chosen == &id)
                    {
                        self.dependency_selection.remove(index);
                    } else {
                        self.dependency_selection.push(id);
                    }
                }
            }
            KeyCode::Enter => {
                let Some(task_id) = self.dependency_task_id.as_deref() else {
                    self.input_mode = InputMode::Normal;
                    return;
                };
                match self
                    .db
                    .set_task_dependencies(task_id, &self.dependency_selection)
                {
                    Ok(()) => {
                        self.dependency_task_id = None;
                        self.input_mode = InputMode::Normal;
                        self.status_message = "Saved task prerequisites".into();
                        self.queue_polled = None;
                        self.reload_or_report();
                    }
                    Err(err) => {
                        self.status_message = format!("Could not save prerequisites: {err}")
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn poll_task_queue(&mut self) {
        if self.parallel_tasks.len() >= MAX_PARALLEL_TASKS
            || self
                .queue_polled
                .is_some_and(|time| time.elapsed() < std::time::Duration::from_millis(500))
        {
            return;
        }
        self.queue_polled = Some(Instant::now());
        let result = self.start_ready_tasks();
        if let Err(err) = result {
            self.status_message = format!("Task queue error: {err}");
        }
    }

    fn start_ready_tasks(&mut self) -> Result<()> {
        for task_id in self.db.list_ready_queued_tasks()? {
            if self.parallel_tasks.len() >= MAX_PARALLEL_TASKS {
                break;
            }
            if self.is_task_running(&task_id)
                || self.dependency_task_id.as_deref() == Some(task_id.as_str())
            {
                continue;
            }
            let Some(task) = self.db.get_task(&task_id)? else {
                continue;
            };
            let settings = self.db.agent_review_settings(&task.project_id)?;
            if settings.enabled {
                if !self.is_running() && self.db.claim_queued_task(&task_id)? {
                    self.spawn_agent_review_task(task, settings);
                }
                continue;
            }
            if let Some(project) = self.db.get_project(&task.project_id)?
                && self.db.claim_queued_task(&task_id)?
            {
                self.spawn_isolated_task(task, PathBuf::from(project.root_path));
            }
        }
        Ok(())
    }

    fn spawn_isolated_task(&mut self, mut task: Task, project_root: PathBuf) {
        let destination =
            self.routing_candidate(&task.project_id, &task.assigned_agent, &task.model);
        let announcement = destination
            .as_ref()
            .map(|(agent, model)| self.routes.enqueue(format!("Queue → {agent} · {model}")));
        if let Some((provider, model)) = destination {
            task.assigned_agent = provider;
            task.model = model;
        }
        let (mut run_request, harness_version) =
            self.build_enriched_task_request(&task, "Run from task queue");
        run_request.cwd = project_root;
        let cancel = Arc::clone(&run_request.cancel_flag);
        let (sender, receiver) = mpsc::channel();
        let run_id = new_id("run");
        self.parallel_tasks.insert(
            task.id.clone(),
            ParallelTaskRun {
                receiver,
                cancel,
                started: Instant::now(),
                last_output: None,
                output: String::new(),
                output_context: crate::markdown::OutputContext::default(),
            },
        );
        self.status_message = format!(
            "Running {} · {} {} · isolated",
            task.title, task.assigned_agent, task.model
        );
        self.reload_or_report();
        let storage = self.project_root.join(".aiboard/logs/task-worktrees");
        thread::spawn(move || {
            if let Some(ready) = announcement
                && ready.recv().is_err()
            {
                return;
            }
            let started_at = Utc::now();
            let result = run_isolated_task(run_request, &storage, &run_id, &sender);
            let (outcome, review_patch) = match result {
                Ok((outcome, patch)) => (Ok(outcome), patch),
                Err(err) => (
                    Ok(aiboard_runner::RunOutcome {
                        status: RunStatus::Failed,
                        exit_code: None,
                        duration_ms: u64::try_from((Utc::now() - started_at).num_milliseconds())
                            .unwrap_or_default(),
                        output: format!("Isolated task could not run: {err:#}"),
                    }),
                    None,
                ),
            };
            let _ = sender.send(RunnerMessage::Finished(Box::new(FinishedTaskRun {
                run_id,
                task_id: task.id,
                agent: task.assigned_agent,
                model: task.model,
                role: task.role,
                harness_version,
                started_at,
                outcome,
                review_patch,
                agent_review: None,
                isolated: true,
            })));
        });
    }

    pub(super) fn poll_parallel_tasks(&mut self) {
        let mut finished = Vec::new();
        for (task_id, run) in &mut self.parallel_tasks {
            loop {
                match run.receiver.try_recv() {
                    Ok(RunnerMessage::Chunk(chunk)) => {
                        Self::append_task_output(
                            &mut run.output,
                            &mut run.output_context,
                            &mut run.last_output,
                            &chunk,
                        );
                    }
                    Ok(message @ RunnerMessage::Finished(_)) => {
                        finished.push((task_id.clone(), Some(message)));
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        finished.push((task_id.clone(), None));
                        break;
                    }
                }
            }
        }
        for (task_id, message) in finished {
            let Some(run) = self.parallel_tasks.remove(&task_id) else {
                continue;
            };
            if let Some(message) = message {
                self.finish_task_run(message, true, run.output);
            } else {
                let message = "Error: Isolated task runner stopped without a result";
                self.interrupted_task_output =
                    Some((task_id, format!("{message}\n{}", run.output)));
                self.status_message = message.into();
            }
        }
    }

    pub fn review_run_diff(&self, run_id: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .task_run_artifact(run_id)?
            .map(|artifact| String::from_utf8_lossy(&artifact.patch).into_owned()))
    }

    pub(super) fn task_latest_is_isolated(&self, task_id: &str) -> Result<bool> {
        let Some(run) = self.db.latest_run_for_task(task_id)? else {
            return Ok(false);
        };
        Ok(self
            .db
            .task_run_artifact(&run.id)?
            .is_some_and(|artifact| artifact.isolated))
    }

    pub(super) fn resume_task_run_or_queue(&mut self, task: Task, reason: &str) {
        match self.db.agent_review_settings(&task.project_id) {
            Ok(settings) if settings.enabled && task.kind == TaskKind::Task => {
                self.spawn_task_direct(task, reason);
                return;
            }
            Err(e) => {
                self.status_message = format!("Cannot read review settings: {e}");
                return;
            }
            _ => {}
        }
        match self.task_latest_is_isolated(&task.id) {
            Ok(false) => self.spawn_task_direct(task, reason),
            Ok(true) => {
                if self.is_task_running(&task.id) {
                    self.status_message = "This task already has an active run".into();
                    return;
                }
                match self.db.requeue_isolated_task(&task.id) {
                    Ok(true) => {
                        self.status_message =
                            format!("Queued {} for another isolated run", task.title);
                        self.queue_polled = None;
                        self.reload_or_report();
                    }
                    Ok(false) => self.status_message = "This task cannot be requeued".into(),
                    Err(err) => self.status_message = format!("Task queue error: {err}"),
                }
            }
            Err(err) => self.status_message = format!("Could not check the previous run: {err}"),
        }
    }

    pub fn integrate_review_run(&self, task: &Task, run_id: &str) -> Result<bool> {
        let reviewed = self.db.agent_review_attempt(run_id)?;
        let latest = self.db.latest_run_for_task(&task.id)?;
        let needs_review = latest
            .as_ref()
            .is_some_and(|run| run.id == run_id && run.role == "agent-review");
        if needs_review && reviewed.is_none() {
            anyhow::bail!("Missing review record");
        }
        let Some(artifact) = self
            .db
            .task_run_artifact(run_id)?
            .filter(|artifact| artifact.isolated)
        else {
            if needs_review || reviewed.is_some() {
                anyhow::bail!("Missing reviewed patch");
            }
            return Ok(false);
        };
        if let Some(review) = reviewed
            && (review.task_id != task.id
                || review.status != RunStatus::Passed.as_str()
                || review.diff_hash != aiboard_runner::sha256_hex(&artifact.patch))
        {
            anyhow::bail!("Saved review does not match this attempt and patch");
        }
        let current = self
            .db
            .get_task(&task.id)?
            .ok_or_else(|| anyhow::anyhow!("task no longer exists"))?;
        if current.status != TaskStatus::Review
            || current.kind != TaskKind::Task
            || current.project_id != task.project_id
            || self
                .db
                .latest_run_for_task(&task.id)?
                .is_none_or(|run| run.id != run_id || run.status != RunStatus::Passed)
        {
            anyhow::bail!("task or latest run changed before integration");
        }
        let project = self
            .db
            .get_project(&task.project_id)?
            .ok_or_else(|| anyhow::anyhow!("task project no longer exists"))?;
        if let Some(id) = &self.running_task_id
            && self
                .db
                .get_task(id)?
                .is_some_and(|task| task.project_id == project.id)
        {
            anyhow::bail!("wait for the direct task run in this project to finish");
        }
        if let Some(id) = &self.running_goal_id
            && self
                .db
                .get_goal(id)?
                .is_some_and(|goal| goal.project_id == project.id)
        {
            anyhow::bail!("wait for the active Goal in this project to finish");
        }
        apply_review_patch(Path::new(&project.root_path), &artifact.patch)?;
        Ok(true)
    }
}

fn run_isolated_task(
    mut request: RunRequest,
    storage: &Path,
    run_id: &str,
    sender: &mpsc::Sender<RunnerMessage>,
) -> Result<(aiboard_runner::RunOutcome, Option<Vec<u8>>)> {
    let worktree = IsolatedTaskWorktree::create(&request.cwd, storage, run_id)?;
    request.cwd = worktree.path.clone();
    let runner = PtyAgentRunner;
    let mut outcome = runner.execute(&request, &mut |chunk| {
        let _ = sender.send(RunnerMessage::Chunk(chunk.to_owned()));
    })?;
    let review_patch = match worktree.capture() {
        Ok(patch) => Some(patch),
        Err(err) => {
            if outcome.status == RunStatus::Passed {
                outcome.status = RunStatus::Failed;
            }
            use std::fmt::Write;
            let _ = write!(
                outcome.output,
                "\nError: Could not record isolated task changes: {err:#}\n"
            );
            None
        }
    };
    Ok((outcome, review_patch))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_queue_keeps_parallel_streams_and_completions_on_their_tasks() {
        let workspace = tempfile::tempdir().expect("workspace");
        let db = Database::open_in_memory().expect("db");
        let mut left = Task::new("Task A", "", "agy", "implementer");
        left.status = TaskStatus::InProgress;
        let mut right = Task::new("Task B", "", "agy", "implementer");
        right.status = TaskStatus::InProgress;
        let waiting = Task::new("Waiting", "", "agy", "implementer");
        for task in [&left, &right, &waiting] {
            db.insert_task(task).expect("task");
        }
        db.set_task_dependencies(&waiting.id, std::slice::from_ref(&left.id))
            .expect("dependency");
        db.enqueue_task(&waiting.id).expect("enqueue");
        let mut app = App::new(workspace.path().to_path_buf(), db).expect("app");

        let mut stream = |task: &Task, output: &str| {
            let (sender, receiver) = mpsc::channel();
            app.parallel_tasks.insert(
                task.id.clone(),
                ParallelTaskRun {
                    receiver,
                    cancel: Arc::new(AtomicBool::new(false)),
                    started: Instant::now(),
                    last_output: None,
                    output: String::new(),
                    output_context: crate::markdown::OutputContext::default(),
                },
            );
            sender
                .send(RunnerMessage::Chunk(output.into()))
                .expect("stream");
            sender
        };
        let left_sender = stream(&left, "Left live");
        let _right_sender = stream(&right, "Right live");
        app.poll_parallel_tasks();
        app.selected_col = 1;
        assert_eq!(app.active_output_text(), "Left live");
        app.selected_row = 1;
        assert_eq!(app.active_output_text(), "Right live");
        app.selected_row = 0;
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));

        let run_id = new_id("run");
        left_sender
            .send(RunnerMessage::Finished(Box::new(FinishedTaskRun {
                run_id: run_id.clone(),
                task_id: left.id.clone(),
                agent: left.assigned_agent.clone(),
                model: left.model.clone(),
                role: left.role.clone(),
                harness_version: None,
                started_at: Utc::now(),
                outcome: Ok(aiboard_runner::RunOutcome {
                    status: RunStatus::Passed,
                    exit_code: Some(0),
                    duration_ms: 42,
                    output: "Left result".into(),
                }),
                review_patch: Some(Vec::new()),
                agent_review: None,
                isolated: true,
            })))
            .expect("finish");
        app.poll_runner();
        assert_eq!(app.parallel_task_count(), 1);
        assert_eq!(app.active_output_text(), "Left result");
        assert_eq!(app.input_mode, InputMode::ViewOutput);
        assert_eq!(
            app.db
                .get_task(&left.id)
                .expect("lookup left")
                .expect("left")
                .status,
            TaskStatus::Review
        );
        assert!(app.is_task_running(&right.id));
        assert!(app.is_task_queued(&waiting.id));
        assert!(
            app.db
                .task_run_artifact(&run_id)
                .expect("artifact")
                .expect("saved")
                .isolated
        );
        assert_eq!(
            app.db
                .list_runs_for_task(&right.id)
                .expect("other runs")
                .len(),
            0
        );
    }

    #[test]
    fn direct_task_run_respects_unfinished_dependencies() {
        let workspace = tempfile::tempdir().expect("workspace");
        let db = Database::open_in_memory().expect("db");
        let first = Task::new("Prerequisite", "", "agy", "implementer");
        let second = Task::new("Dependent", "", "agy", "implementer");
        db.insert_task(&first).expect("prerequisite");
        db.insert_task(&second).expect("dependent");
        db.set_task_dependencies(&second.id, std::slice::from_ref(&first.id))
            .expect("dependency");
        let mut app = App::new(workspace.path().to_path_buf(), db).expect("app");
        app.spawn_task_direct(second, "User requested run");
        assert!(!app.is_running());
        assert!(app.status_message.contains("prerequisites"));
    }
}
