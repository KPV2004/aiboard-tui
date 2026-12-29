use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use aiboard_core::RunStatus;
use aiboard_runner::{AgentCommandSpec, AgentRunner, RunRequest, SubprocessRunner};

use crate::app::strip_ansi;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobKind {
    SubAgent { agent: String, model: String },
    Terminal { command: String },
}

impl JobKind {
    pub const fn badge(&self) -> &'static str {
        match self {
            Self::SubAgent { .. } => "SUB",
            Self::Terminal { .. } => "TERM",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Running,
    Passed,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Running => "RUN",
            Self::Passed => "OK",
            Self::Failed => "ERR",
            Self::Cancelled => "STOP",
        }
    }
}

#[derive(Debug, Clone)]
pub struct BackgroundJob {
    pub id: String,
    pub kind: JobKind,
    pub label: String,
    pub project_id: String,
    pub status: JobStatus,
    pub started_at: Instant,
    pub duration_ms: u64,
    pub exit_code: Option<i32>,
    pub output: String,
    pub cancel_flag: Arc<AtomicBool>,
}

impl BackgroundJob {
    pub fn elapsed_label(&self) -> String {
        let secs = if self.status == JobStatus::Running {
            self.started_at.elapsed().as_secs()
        } else {
            self.duration_ms / 1000
        };
        format!("{:02}:{:02}", secs / 60, secs % 60)
    }
}

pub struct JobCompletedNotice {
    pub id: String,
    pub project_id: String,
    pub kind_badge: &'static str,
    pub label: String,
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub summary_tail: String,
}

enum JobEvent {
    Chunk {
        id: String,
        text: String,
    },
    Finished {
        id: String,
        status: JobStatus,
        exit_code: Option<i32>,
        duration_ms: u64,
        fallback_output: String,
    },
}

pub struct ChatJobManager {
    pub jobs: Vec<BackgroundJob>,
    pub selected_idx: usize,
    pub output_scroll: u16,
    tx: Sender<JobEvent>,
    rx: Receiver<JobEvent>,
    next_seq: u32,
}

impl Default for ChatJobManager {
    fn default() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            jobs: Vec::new(),
            selected_idx: 0,
            output_scroll: 0,
            tx,
            rx,
            next_seq: 1,
        }
    }
}

impl ChatJobManager {
    pub fn running_count(&self) -> usize {
        self.jobs
            .iter()
            .filter(|j| j.status == JobStatus::Running)
            .count()
    }

    pub fn selected(&self) -> Option<&BackgroundJob> {
        self.jobs.get(self.selected_idx)
    }

    pub fn select_next(&mut self) {
        if self.selected_idx + 1 < self.jobs.len() {
            self.selected_idx += 1;
            self.output_scroll = 0;
        }
    }

    pub fn select_prev(&mut self) {
        if self.selected_idx > 0 {
            self.selected_idx -= 1;
            self.output_scroll = 0;
        }
    }

    pub fn spawn_terminal(&mut self, project_id: String, cwd: PathBuf, command: String) -> String {
        let id = format!("term-{}", self.next_seq);
        self.next_seq += 1;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let job = BackgroundJob {
            id: id.clone(),
            kind: JobKind::Terminal {
                command: command.clone(),
            },
            label: command.clone(),
            project_id,
            status: JobStatus::Running,
            started_at: Instant::now(),
            duration_ms: 0,
            exit_code: None,
            output: String::new(),
            cancel_flag: cancel_flag.clone(),
        };
        self.jobs.insert(0, job);
        self.selected_idx = 0;
        self.output_scroll = 0;

        let tx = self.tx.clone();
        let job_id = id.clone();
        thread::spawn(move || {
            let req = RunRequest {
                task_id: job_id.clone(),
                agent: "terminal".to_string(),
                model: String::new(),
                role: "terminal".to_string(),
                command: {
                    #[cfg(windows)]
                    {
                        AgentCommandSpec {
                            program: "cmd".to_string(),
                            args: vec!["/C".to_string(), command],
                        }
                    }
                    #[cfg(not(windows))]
                    {
                        AgentCommandSpec {
                            program: "sh".to_string(),
                            args: vec!["-c".to_string(), command],
                        }
                    }
                },
                cwd,
                timeout: Duration::ZERO,
                harness_version: None,
                cancel_flag,
            };
            run_job_thread(job_id, req, tx);
        });
        id
    }

    pub fn spawn_subagent(
        &mut self,
        project_id: String,
        cwd: PathBuf,
        label: String,
        agent: String,
        model: String,
        prompt: String,
    ) -> String {
        let id = format!("sub-{}", self.next_seq);
        self.next_seq += 1;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let job = BackgroundJob {
            id: id.clone(),
            kind: JobKind::SubAgent {
                agent: agent.clone(),
                model: model.clone(),
            },
            label,
            project_id,
            status: JobStatus::Running,
            started_at: Instant::now(),
            duration_ms: 0,
            exit_code: None,
            output: String::new(),
            cancel_flag: cancel_flag.clone(),
        };
        self.jobs.insert(0, job);
        self.selected_idx = 0;
        self.output_scroll = 0;

        let tx = self.tx.clone();
        let job_id = id.clone();
        thread::spawn(move || {
            let req = RunRequest {
                task_id: job_id.clone(),
                agent: agent.clone(),
                model: model.clone(),
                role: "subagent".to_string(),
                command: AgentCommandSpec::for_agent_with_model(&agent, &model, &prompt),
                cwd,
                timeout: Duration::ZERO,
                harness_version: None,
                cancel_flag,
            };
            run_job_thread(job_id, req, tx);
        });
        id
    }

    pub fn kill_job(&mut self, id: &str) -> bool {
        if let Some(job) = self
            .jobs
            .iter_mut()
            .find(|j| j.id == id && j.status == JobStatus::Running)
        {
            job.cancel_flag.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn kill_selected(&mut self) -> Option<String> {
        let id = self.selected().map(|j| j.id.clone())?;
        if self.kill_job(&id) { Some(id) } else { None }
    }

    pub fn poll(&mut self) -> Vec<JobCompletedNotice> {
        const MAX_JOB_OUTPUT_BYTES: usize = 64 * 1024;
        let mut notices = Vec::new();

        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                JobEvent::Chunk { id, text } => {
                    if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
                        job.output.push_str(&strip_ansi(&text));
                        if job.output.len() > MAX_JOB_OUTPUT_BYTES {
                            let mut start = job.output.len() - MAX_JOB_OUTPUT_BYTES;
                            while start < job.output.len() && !job.output.is_char_boundary(start) {
                                start += 1;
                            }
                            job.output = job.output[start..].to_string();
                        }
                    }
                }
                JobEvent::Finished {
                    id,
                    status,
                    exit_code,
                    duration_ms,
                    fallback_output,
                } => {
                    if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id) {
                        job.status = status;
                        job.exit_code = exit_code;
                        job.duration_ms = duration_ms;
                        if job.output.trim().is_empty() && !fallback_output.trim().is_empty() {
                            job.output = strip_ansi(&fallback_output);
                        }
                        let tail: Vec<&str> = job
                            .output
                            .lines()
                            .filter(|l| !l.trim().is_empty())
                            .rev()
                            .take(6)
                            .collect();
                        let summary_tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
                        notices.push(JobCompletedNotice {
                            id: job.id.clone(),
                            project_id: job.project_id.clone(),
                            kind_badge: job.kind.badge(),
                            label: job.label.clone(),
                            status,
                            exit_code,
                            duration_ms,
                            summary_tail,
                        });
                    }
                }
            }
        }
        notices
    }
}

fn run_job_thread(job_id: String, req: RunRequest, tx: Sender<JobEvent>) {
    let runner = SubprocessRunner;
    let tx_chunk = tx.clone();
    let id_chunk = job_id.clone();
    match runner.execute(&req, &mut |chunk| {
        let _ = tx_chunk.send(JobEvent::Chunk {
            id: id_chunk.clone(),
            text: chunk.to_string(),
        });
    }) {
        Ok(out) => {
            let status = match out.status {
                RunStatus::Passed => JobStatus::Passed,
                RunStatus::Cancelled => JobStatus::Cancelled,
                _ => JobStatus::Failed,
            };
            let _ = tx.send(JobEvent::Finished {
                id: job_id,
                status,
                exit_code: out.exit_code,
                duration_ms: out.duration_ms,
                fallback_output: out.output,
            });
        }
        Err(err) => {
            let _ = tx.send(JobEvent::Finished {
                id: job_id,
                status: JobStatus::Failed,
                exit_code: None,
                duration_ms: 0,
                fallback_output: format!("Error: {err}"),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_job_streams_output_and_completes_cleanly() {
        let mut mgr = ChatJobManager::default();
        let id = mgr.spawn_terminal(
            "proj-1".to_string(),
            std::env::temp_dir(),
            "echo hello-from-term".to_string(),
        );
        assert_eq!(mgr.running_count(), 1);

        let mut completed = Vec::new();
        for _ in 0..100 {
            completed.extend(mgr.poll());
            if !completed.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].id, id);
        assert_eq!(completed[0].status, JobStatus::Passed);
        assert!(completed[0].summary_tail.contains("hello-from-term"));
        assert_eq!(mgr.running_count(), 0);
    }

    #[test]
    fn kill_job_stops_running_terminal_process_group() {
        let mut mgr = ChatJobManager::default();
        let id = mgr.spawn_terminal(
            "proj-1".to_string(),
            std::env::temp_dir(),
            "sleep 5".to_string(),
        );
        assert!(mgr.kill_job(&id));
        let mut completed = Vec::new();
        for _ in 0..100 {
            completed.extend(mgr.poll());
            if !completed.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].status, JobStatus::Cancelled);
    }
}
