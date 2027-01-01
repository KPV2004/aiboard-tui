pub mod agent_review;
pub mod errors;
pub mod traces;
pub mod verify;

pub use errors::{
    AgentErrorKind, ClassifiedAgentError, build_recovery_options, classify_agent_error,
};

pub use verify::{
    IntegrityReport, VerificationRunner, VerifyOutcome, check_post_run_integrity,
    compute_protected_manifest, git_workspace_fingerprint, normalized_error_sig, sha256_hex,
};

use std::env;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use aiboard_core::{FailureTag, RunEvent, RunEventType, RunRecord, RunStatus, Task, new_id};
use aiboard_db::{Database, DbError};
use chrono::Utc;
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum RunnerError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("pty error: {0}")]
    Pty(String),
    #[error("database error: {0}")]
    Db(#[from] DbError),
    #[error("json parse error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone)]
pub struct AgentCommandSpec {
    pub program: String,
    pub args: Vec<String>,
}

impl AgentCommandSpec {
    /// Build a planning command with a provider-enforced read-only boundary.
    /// Providers without an explicit read-only mode are rejected.
    pub fn for_plan(agent: &str, model: &str, prompt: &str) -> Result<Self, String> {
        if agent != "codex" {
            return Err(format!(
                "provider `{agent}` does not expose an enforced read-only planning mode"
            ));
        }
        let model = model.trim();
        let mut args = vec![
            "--ask-for-approval".to_string(),
            "never".to_string(),
            "exec".to_string(),
            "--sandbox".to_string(),
            "read-only".to_string(),
            "--ephemeral".to_string(),
        ];
        if !model.is_empty() {
            args.extend(["--model".to_string(), model.to_string()]);
        }
        args.push(prompt.to_string());
        Ok(Self {
            program: "codex".to_string(),
            args,
        })
    }

    pub fn for_agent(agent: &str, prompt: &str) -> Self {
        Self::for_agent_with_model(agent, "", prompt)
    }

    pub fn for_agent_with_model(agent: &str, model: &str, prompt: &str) -> Self {
        let model = model.trim();
        match agent {
            "claude" => {
                let mut args = vec![
                    "--output-format".to_string(),
                    "stream-json".to_string(),
                    "--verbose".to_string(),
                    "--include-partial-messages".to_string(),
                ];
                if !model.is_empty() {
                    args.push("--model".to_string());
                    args.push(model.to_string());
                }
                args.push("-p".to_string());
                args.push(prompt.to_string());
                Self {
                    program: "claude".to_string(),
                    args,
                }
            }
            "codex" => {
                let mut args = vec!["exec".to_string()];
                if !model.is_empty() {
                    args.push("--model".to_string());
                    args.push(model.to_string());
                }
                args.push(prompt.to_string());
                Self {
                    program: "codex".to_string(),
                    args,
                }
            }
            "agy" => {
                let mut args = vec!["--output-format".to_string(), "stream-json".to_string()];
                if !model.is_empty() {
                    args.push("--model".to_string());
                    args.push(model.to_string());
                }
                args.push("-p".to_string());
                args.push(prompt.to_string());
                Self {
                    program: "agy".to_string(),
                    args,
                }
            }
            custom => {
                let mut args = Vec::new();
                if !model.is_empty() {
                    args.push("--model".to_string());
                    args.push(model.to_string());
                }
                args.push(prompt.to_string());
                Self {
                    program: custom.to_string(),
                    args,
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunRequest {
    pub task_id: String,
    pub agent: String,
    pub model: String,
    pub role: String,
    pub command: AgentCommandSpec,
    pub cwd: PathBuf,
    pub timeout: Duration,
    pub harness_version: Option<String>,
    pub cancel_flag: Arc<AtomicBool>,
}

/// Default task timeout in seconds (`0` disables timeout; cancel anytime with `x` / `Ctrl+C`).
pub const DEFAULT_TASK_TIMEOUT_SECS: u64 = 0;
/// Default chat timeout in seconds (`0` disables timeout; cancel anytime with `x` / `Ctrl+C`).
pub const DEFAULT_CHAT_TIMEOUT_SECS: u64 = 0;

/// Resolves a timeout duration from an optional environment variable (in seconds).
/// Setting `0` disables the timeout (`Duration::ZERO`).
pub fn resolve_timeout_from_env(var_name: &str, default_secs: u64) -> Duration {
    let secs = env::var(var_name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(default_secs);
    Duration::from_secs(secs)
}

impl RunRequest {
    pub fn for_task(task: &Task, cwd: PathBuf, harness_version: Option<String>) -> Self {
        let prompt = if task.description.trim().is_empty() {
            task.title.clone()
        } else {
            format!("{}\n\n{}", task.title, task.description)
        };
        Self {
            task_id: task.id.clone(),
            agent: task.assigned_agent.clone(),
            model: task.model.clone(),
            role: task.role.clone(),
            command: AgentCommandSpec::for_agent_with_model(
                &task.assigned_agent,
                &task.model,
                &prompt,
            ),
            cwd,
            timeout: resolve_timeout_from_env(
                "AIBOARD_TASK_TIMEOUT_SECS",
                DEFAULT_TASK_TIMEOUT_SECS,
            ),
            harness_version,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub output: String,
}

pub trait AgentRunner: Send + Sync {
    fn execute(
        &self,
        req: &RunRequest,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<RunOutcome, RunnerError>;
}

/// Checks if a program exists either as an explicit path or on `PATH`.
pub fn resolve_binary(program: &str) -> Option<PathBuf> {
    let candidate = Path::new(program);
    if candidate.components().count() > 1 {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }

    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let full = dir.join(program);
        if full.is_file() {
            return Some(full);
        }
    }
    None
}

/// Real PTY-backed runner for interactive agent CLIs (`claude`, `codex`, `agy`).
#[derive(Debug, Default)]
pub struct PtyAgentRunner;

impl AgentRunner for PtyAgentRunner {
    fn execute(
        &self,
        req: &RunRequest,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<RunOutcome, RunnerError> {
        let started = Instant::now();
        let Some(binary) = resolve_binary(&req.command.program) else {
            let msg = format!(
                "agent CLI `{}` not found on PATH (status: unavailable)",
                req.command.program
            );
            on_chunk(&msg);
            return Ok(RunOutcome {
                status: RunStatus::Unavailable,
                exit_code: None,
                duration_ms: 0,
                output: msg,
            });
        };

        if req.cancel_flag.load(Ordering::Relaxed) {
            return Ok(RunOutcome {
                status: RunStatus::Cancelled,
                exit_code: None,
                duration_ms: 0,
                output: "Cancelled before launch".into(),
            });
        }
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: 32,
                cols: 120,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| RunnerError::Pty(err.to_string()))?;

        let mut cmd = CommandBuilder::new(binary);
        // Keep the final response separate from PTY diagnostics and echoed instructions.
        let final_message = if req.command.program == "codex"
            && matches!(req.role.as_str(), "planner" | "reviewer")
        {
            let file = tempfile::NamedTempFile::new()?;
            let Some((prompt, flags)) = req.command.args.split_last() else {
                return Err(RunnerError::Pty("Missing read-only prompt".into()));
            };
            cmd.args(flags);
            cmd.arg("--output-last-message");
            cmd.arg(file.path());
            cmd.arg(prompt);
            Some(file)
        } else {
            cmd.args(&req.command.args);
            None
        };
        cmd.cwd(&req.cwd);

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| RunnerError::Pty(err.to_string()))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| RunnerError::Pty(err.to_string()))?;

        let (tx, rx) = mpsc::channel::<String>();
        let reader_handle = thread::spawn(move || {
            let mut buf = [0_u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        let chunk = String::from_utf8_lossy(&buf[..n]).into_owned();
                        if tx.send(chunk).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        const MAX_SUBPROCESS_TAIL_BYTES: usize = 256 * 1024;
        let mut decoder = StreamJsonDecoder::new(uses_stream_json(&req.command.args));
        let mut output = String::new();
        let mut exit_code = None;
        let mut last_activity = started;

        let status = loop {
            while let Ok(chunk) = rx.try_recv() {
                last_activity = Instant::now();
                decoder.push(&chunk, &mut |text| {
                    on_chunk(text);
                    append_capped_tail(&mut output, text, MAX_SUBPROCESS_TAIL_BYTES);
                });
            }

            if req.cancel_flag.load(Ordering::Relaxed) {
                if let Some(pid) = child.process_id() {
                    kill_process_group(pid);
                }
                let _ = child.kill();
                let _ = child.wait();
                break RunStatus::Cancelled;
            }

            let elapsed = if req.task_id == "agent-review" || req.role == "planner" {
                started.elapsed()
            } else {
                last_activity.elapsed()
            };
            if !req.timeout.is_zero() && elapsed >= req.timeout {
                if let Some(pid) = child.process_id() {
                    kill_process_group(pid);
                }
                let _ = child.kill();
                let _ = child.wait();
                break RunStatus::Timeout;
            }

            match child.try_wait() {
                Ok(Some(exit_status)) => {
                    let code = i32::try_from(exit_status.exit_code()).unwrap_or(1);
                    exit_code = Some(code);
                    break if code == 0 {
                        RunStatus::Passed
                    } else {
                        RunStatus::Failed
                    };
                }
                Ok(None) => thread::sleep(Duration::from_millis(20)),
                Err(err) => return Err(RunnerError::Io(err)),
            }
        };

        drop(pair.master);
        let _ = reader_handle.join();
        while let Ok(chunk) = rx.try_recv() {
            decoder.push(&chunk, &mut |text| {
                on_chunk(text);
                append_capped_tail(&mut output, text, MAX_SUBPROCESS_TAIL_BYTES);
            });
        }
        decoder.finish(&mut |text| {
            on_chunk(text);
            append_capped_tail(&mut output, text, MAX_SUBPROCESS_TAIL_BYTES);
        });

        if let Some(file) = final_message
            && status == RunStatus::Passed
        {
            output.clear();
            std::fs::File::open(file.path())?
                .take(65537)
                .read_to_string(&mut output)?;
            if output.len() > 65536 || output.trim().is_empty() {
                return Err(RunnerError::Pty(
                    "Missing or oversized read-only result".into(),
                ));
            }
        }
        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(RunOutcome {
            status,
            exit_code,
            duration_ms,
            output,
        })
    }
}

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-9", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

/// Non-PTY subprocess runner for headless environments and deterministic tests.
#[derive(Debug, Default)]
pub struct SubprocessRunner;

impl AgentRunner for SubprocessRunner {
    fn execute(
        &self,
        req: &RunRequest,
        on_chunk: &mut dyn FnMut(&str),
    ) -> Result<RunOutcome, RunnerError> {
        let started = Instant::now();
        let Some(binary) = resolve_binary(&req.command.program) else {
            let msg = format!(
                "agent CLI `{}` not found on PATH (status: unavailable)",
                req.command.program
            );
            on_chunk(&msg);
            return Ok(RunOutcome {
                status: RunStatus::Unavailable,
                exit_code: None,
                duration_ms: 0,
                output: msg,
            });
        };

        let mut cmd = Command::new(binary);
        cmd.args(&req.command.args)
            .current_dir(&req.cwd)
            .env_remove("LD_PRELOAD")
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("DYLD_INSERT_LIBRARIES")
            .env_remove("DYLD_LIBRARY_PATH")
            .env_remove("BASH_ENV")
            .env_remove("ENV")
            .env_remove("PROMPT_COMMAND")
            .env_remove("GIT_SSH_COMMAND")
            .env_remove("GIT_ASKPASS")
            .env_remove("SSH_ASKPASS")
            .env_remove("AIBOARD_ADLC_EVIDENCE_DIR")
            .env("AIBOARD_WORKER_SUBPROCESS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn()?;
        let child_pid = child.id();

        let (tx, rx) = mpsc::channel::<String>();
        let mut handles = Vec::new();
        if let Some(stdout) = child.stdout.take() {
            let tx_out = tx.clone();
            handles.push(thread::spawn(move || {
                let reader = BufReader::new(stdout);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = tx_out.send(format!("{line}\n"));
                }
            }));
        }
        if let Some(stderr) = child.stderr.take() {
            let tx_err = tx.clone();
            handles.push(thread::spawn(move || {
                let reader = BufReader::new(stderr);
                for line in reader.lines().map_while(Result::ok) {
                    let _ = tx_err.send(format!("{line}\n"));
                }
            }));
        }
        drop(tx);

        const MAX_SUBPROCESS_TAIL_BYTES: usize = 256 * 1024;
        let mut decoder = StreamJsonDecoder::new(uses_stream_json(&req.command.args));
        let mut output = String::new();
        let mut exit_code = None;
        let mut last_activity = started;

        let status = loop {
            while let Ok(chunk) = rx.try_recv() {
                last_activity = Instant::now();
                decoder.push(&chunk, &mut |text| {
                    on_chunk(text);
                    append_capped_tail(&mut output, text, MAX_SUBPROCESS_TAIL_BYTES);
                });
            }

            if req.cancel_flag.load(Ordering::Relaxed) {
                kill_process_group(child_pid);
                let _ = child.kill();
                let _ = child.wait();
                break RunStatus::Cancelled;
            }

            // Goal verification has a wall-clock budget even when the command keeps printing.
            let elapsed = if req.role == "verifier" {
                started.elapsed()
            } else {
                last_activity.elapsed()
            };
            if !req.timeout.is_zero() && elapsed >= req.timeout {
                kill_process_group(child_pid);
                let _ = child.kill();
                let _ = child.wait();
                break RunStatus::Timeout;
            }

            match child.try_wait()? {
                Some(exit_status) => {
                    exit_code = exit_status.code();
                    break if exit_status.success() {
                        RunStatus::Passed
                    } else {
                        RunStatus::Failed
                    };
                }
                None => thread::sleep(Duration::from_millis(20)),
            }
        };

        for handle in handles {
            let _ = handle.join();
        }
        while let Ok(chunk) = rx.try_recv() {
            decoder.push(&chunk, &mut |text| {
                on_chunk(text);
                append_capped_tail(&mut output, text, MAX_SUBPROCESS_TAIL_BYTES);
            });
        }
        decoder.finish(&mut |text| {
            on_chunk(text);
            append_capped_tail(&mut output, text, MAX_SUBPROCESS_TAIL_BYTES);
        });

        let duration_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(RunOutcome {
            status,
            exit_code,
            duration_ms,
            output,
        })
    }
}

fn uses_stream_json(args: &[String]) -> bool {
    args.windows(2)
        .any(|w| w[0] == "--output-format" && w[1] == "stream-json")
}

fn append_capped_tail(output: &mut String, text: &str, max_bytes: usize) {
    output.push_str(text);
    if output.len() > max_bytes {
        let mut start = output.len() - max_bytes;
        while start < output.len() && !output.is_char_boundary(start) {
            start += 1;
        }
        *output = output[start..].to_string();
    }
}

/// Decodes NDJSON `--output-format stream-json` events from `agy` and `claude`
/// into incremental plain-text deltas while passing non-JSON error lines through verbatim.
pub struct StreamJsonDecoder {
    enabled: bool,
    line_buf: String,
    emitted_delta: bool,
    started: Instant,
    pending_tool_name: Option<String>,
    pending_tool_json: String,
    seen_active_steps: std::collections::HashSet<i64>,
}

impl StreamJsonDecoder {
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            line_buf: String::new(),
            emitted_delta: false,
            started: Instant::now(),
            pending_tool_name: None,
            pending_tool_json: String::new(),
            seen_active_steps: std::collections::HashSet::new(),
        }
    }

    pub fn push(&mut self, chunk: &str, emit: &mut dyn FnMut(&str)) {
        if !self.enabled {
            emit(chunk);
            return;
        }
        self.line_buf.push_str(chunk);
        while let Some(pos) = self.line_buf.find('\n') {
            let raw_line: String = self.line_buf.drain(..=pos).collect();
            self.process_line(&raw_line, emit);
        }
    }

    pub fn finish(&mut self, emit: &mut dyn FnMut(&str)) {
        if !self.enabled {
            return;
        }
        if !self.line_buf.is_empty() {
            let leftover = std::mem::take(&mut self.line_buf);
            self.process_line(&leftover, emit);
        }
        self.flush_pending_tool(emit);
    }

    fn emit_activity(&self, label: &str, detail: Option<String>, emit: &mut dyn FnMut(&str)) {
        let secs = self.started.elapsed().as_secs();
        match detail.filter(|d| !d.is_empty()) {
            Some(detail) => emit(&format!("\n[activity +{secs}s] {label} · {detail}\n")),
            None => emit(&format!("\n[activity +{secs}s] {label}\n")),
        }
    }

    fn flush_pending_tool(&mut self, emit: &mut dyn FnMut(&str)) {
        let Some(tool_name) = self.pending_tool_name.take() else {
            return;
        };
        let raw_json = std::mem::take(&mut self.pending_tool_json);
        let Some(label) = timeline_label(&tool_name) else {
            return;
        };
        let parsed = serde_json::from_str::<serde_json::Value>(&raw_json).ok();
        let detail = parsed
            .as_ref()
            .and_then(|v| extract_tool_detail(label, None, v));
        self.emit_activity(label, detail, emit);
    }

    fn process_line(&mut self, raw_line: &str, emit: &mut dyn FnMut(&str)) {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            // Preserve plain-text CLI errors (e.g. invalid model, AGY_ERROR, stderr) verbatim.
            emit(raw_line);
            return;
        };

        let is_input_delta = val["type"].as_str() == Some("stream_event")
            && val["event"]["type"].as_str() == Some("content_block_delta")
            && val["event"]["delta"]["type"].as_str() == Some("input_json_delta");
        if self.pending_tool_name.is_some() && !is_input_delta {
            self.flush_pending_tool(emit);
        }

        // Track Claude streaming tool_use blocks across start -> input_json_delta -> stop
        // so we can show the sanitized target file or command instead of a bare verb.
        if val["type"].as_str() == Some("stream_event") {
            match val["event"]["type"].as_str() {
                Some("content_block_start")
                    if val["event"]["content_block"]["type"] == "tool_use" =>
                {
                    self.flush_pending_tool(emit);
                    if let Some(name) = val["event"]["content_block"]["name"].as_str() {
                        let input = &val["event"]["content_block"]["input"];
                        let has_input = input.as_object().is_some_and(|m| !m.is_empty());
                        if has_input {
                            if let Some(label) = timeline_label(name) {
                                let detail = extract_tool_detail(label, None, input);
                                self.emit_activity(label, detail, emit);
                            }
                        } else {
                            self.pending_tool_name = Some(name.to_string());
                            self.pending_tool_json.clear();
                        }
                    }
                }
                Some("content_block_delta")
                    if val["event"]["delta"]["type"] == "input_json_delta" =>
                {
                    if self.pending_tool_name.is_some()
                        && self.pending_tool_json.len() < 4096
                        && let Some(part) = val["event"]["delta"]["partial_json"].as_str()
                    {
                        let remaining = 4096usize.saturating_sub(self.pending_tool_json.len());
                        let take: String = part.chars().take(remaining).collect();
                        self.pending_tool_json.push_str(&take);
                    }
                }
                Some("content_block_stop") => {
                    self.flush_pending_tool(emit);
                }
                _ => {}
            }
        }

        // Antigravity (`agy`) tool events (`step_update` / `tool_call`).
        match val["event"].as_str() {
            Some("step_update") => {
                let step = &val["step_update"];
                if let Some(name) = step["tool_name"].as_str()
                    && let Some(label) = timeline_label(name)
                {
                    let state = step["state"].as_str();
                    let step_idx = step["step_index"].as_i64();
                    let detail = extract_agy_step_detail(label, step);
                    match (state, step_idx) {
                        (Some("ACTIVE"), Some(idx)) => {
                            if self.seen_active_steps.insert(idx) {
                                self.emit_activity(label, detail, emit);
                            }
                        }
                        (Some("DONE" | "ERROR" | "FAILED"), Some(idx)) => {
                            let had_active = self.seen_active_steps.remove(&idx);
                            if !had_active {
                                self.emit_activity(label, detail, emit);
                            } else if label == "Run" {
                                let dur = step["duration_seconds"].as_f64().unwrap_or(0.0);
                                let output = step["tool_info"]["output"].as_str().unwrap_or("");
                                let failed = state != Some("DONE")
                                    || (output.contains("Command exited with code ")
                                        && !output.contains("Command exited with code 0."));
                                if failed || dur >= 1.5 {
                                    let kind = if failed { "Failed" } else { "Done" };
                                    let suffix = match detail {
                                        Some(d) => format!("{d} ({dur:.1}s)"),
                                        None => format!("{dur:.1}s"),
                                    };
                                    self.emit_activity(kind, Some(suffix), emit);
                                }
                            }
                        }
                        _ => {
                            self.emit_activity(label, detail, emit);
                        }
                    }
                }
            }
            Some("tool_call") => {
                if let Some(name) = val["tool_call"]["name"].as_str()
                    && let Some(label) = timeline_label(name)
                {
                    let detail = extract_agy_step_detail(label, &val["tool_call"]);
                    self.emit_activity(label, detail, emit);
                }
            }
            _ => {}
        }

        // 1. Antigravity CLI (`agy --output-format stream-json`)
        if let Some(event_name) = val.get("event").and_then(|v| v.as_str()) {
            match event_name {
                "step_update" => {
                    if let Some(delta) = val
                        .get("step_update")
                        .and_then(|s| s.get("text_delta"))
                        .and_then(|d| d.as_str())
                        && !delta.is_empty()
                    {
                        self.emitted_delta = true;
                        emit(delta);
                    }
                }
                "result" => {
                    if let Some(res) = val.get("result") {
                        if let Some(err) = res.get("error").and_then(|e| e.as_str())
                            && !err.is_empty()
                        {
                            emit(err);
                            if !err.ends_with('\n') {
                                emit("\n");
                            }
                        } else if !self.emitted_delta
                            && let Some(resp) = res.get("response").and_then(|r| r.as_str())
                            && !resp.is_empty()
                        {
                            self.emitted_delta = true;
                            emit(resp);
                        }
                    }
                }
                _ => {}
            }
            return;
        }

        // 2. Claude Code CLI (`claude -p --output-format stream-json --verbose --include-partial-messages`)
        if let Some(kind) = val.get("type").and_then(|v| v.as_str()) {
            match kind {
                "stream_event" => {
                    if let Some(delta) = val
                        .get("event")
                        .and_then(|e| e.get("delta"))
                        .and_then(|d| d.get("text"))
                        .and_then(|t| t.as_str())
                        && !delta.is_empty()
                    {
                        self.emitted_delta = true;
                        emit(delta);
                    }
                }
                "result" => {
                    let is_err = val
                        .get("is_error")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if (is_err || !self.emitted_delta)
                        && let Some(res) = val.get("result").and_then(|r| r.as_str())
                        && !res.is_empty()
                    {
                        self.emitted_delta = true;
                        emit(res);
                    }
                }
                _ => {}
            }
        }
    }
}

fn timeline_label(tool: &str) -> Option<&'static str> {
    match tool {
        "Read" | "read_file" | "view_file" | "list_dir" => Some("Read"),
        "Grep" | "Glob" | "grep_search" | "find_by_name" | "search" | "search_web" => {
            Some("Search")
        }
        "Edit"
        | "MultiEdit"
        | "edit_file"
        | "replace_file_content"
        | "multi_replace_file_content" => Some("Edit"),
        "Write" | "write_to_file" | "write_file" => Some("Write"),
        "Bash" | "run_command" | "execute_command" | "manage_task" => Some("Run"),
        "Task" | "Agent" | "invoke_subagent" => Some("Agent"),
        _ => None,
    }
}

fn extract_agy_step_detail(label: &str, obj: &serde_json::Value) -> Option<String> {
    let tool_info = obj.get("tool_info");
    let summary = first_non_empty_str(obj, &["tool_summary", "toolSummary", "summary", "title"])
        .or_else(|| {
            tool_info.and_then(|ti| {
                first_non_empty_str(ti, &["tool_summary", "toolSummary", "summary", "title"])
            })
        });
    let args_val = tool_info
        .and_then(|ti| {
            ti.get("parameters")
                .or_else(|| ti.get("args"))
                .or_else(|| ti.get("input"))
        })
        .or_else(|| obj.get("parameters"))
        .or_else(|| obj.get("args"))
        .or_else(|| obj.get("tool_args"))
        .or_else(|| obj.get("arguments"))
        .or_else(|| obj.get("input"));
    let parsed_str_args = args_val
        .and_then(|v| v.as_str())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok());
    let args_ref = parsed_str_args.as_ref().or(args_val).unwrap_or(obj);
    extract_tool_detail(label, summary, args_ref)
        .or_else(|| extract_tool_detail(label, summary, obj))
}

fn first_non_empty_str<'a>(obj: &'a serde_json::Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|k| obj.get(*k).and_then(|v| v.as_str()).map(str::trim))
        .filter(|s| !s.is_empty())
}

fn extract_tool_detail(
    label: &str,
    explicit_summary: Option<&str>,
    args: &serde_json::Value,
) -> Option<String> {
    let raw = match label {
        "Run" => {
            let cmd = first_non_empty_str(args, &["CommandLine", "command", "cmd"]);
            let desc = explicit_summary
                .or_else(|| first_non_empty_str(args, &["toolSummary", "description", "Action"]));
            match (desc, cmd) {
                (Some(d), Some(c)) if !c.eq_ignore_ascii_case(d) => format!("{d}: {c}"),
                (_, Some(c)) => c.to_string(),
                (Some(d), None) => d.to_string(),
                (None, None) => return None,
            }
        }
        "Read" | "Write" | "Edit" => {
            let path = first_non_empty_str(
                args,
                &[
                    "Path",
                    "TargetFile",
                    "AbsolutePath",
                    "file_path",
                    "path",
                    "DirectoryPath",
                ],
            );
            match path {
                Some(p) => shorten_activity_path(p),
                None => explicit_summary?.to_string(),
            }
        }
        "Search" => {
            let query = first_non_empty_str(args, &["Query", "query", "pattern", "Pattern"]);
            let path = first_non_empty_str(args, &["SearchPath", "SearchDirectory", "path"]);
            match (query, path) {
                (Some(q), Some(p)) => format!("{q} in {}", shorten_activity_path(p)),
                (Some(q), None) => q.to_string(),
                (None, Some(p)) => shorten_activity_path(p),
                (None, None) => explicit_summary?.to_string(),
            }
        }
        "Agent" => {
            let role = first_non_empty_str(args, &["Role", "subagent_type", "description"]);
            role.or(explicit_summary)?.to_string()
        }
        _ => explicit_summary?.to_string(),
    };
    let clean = sanitize_activity_detail(&raw);
    if clean.is_empty() { None } else { Some(clean) }
}

fn shorten_activity_path(path: &str) -> String {
    let trimmed = path.trim();
    let parts: Vec<&str> = trimmed
        .split(['/', '\\'])
        .filter(|seg| !seg.is_empty())
        .collect();
    if parts.len() <= 3 {
        trimmed.to_string()
    } else {
        let tail = &parts[parts.len() - 3..];
        format!("…/{}", tail.join("/"))
    }
}

fn sanitize_activity_detail(raw: &str) -> String {
    let collapsed: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut tokens: Vec<String> = Vec::new();
    let mut redact_next = false;
    for tok in collapsed.split_whitespace() {
        if redact_next {
            tokens.push("[REDACTED]".to_string());
            redact_next = false;
            continue;
        }
        if tok.eq_ignore_ascii_case("bearer") {
            tokens.push(tok.to_string());
            redact_next = true;
            continue;
        }
        if let Some((k, _)) = tok.split_once('=') {
            let k_upper = k.to_ascii_uppercase();
            if k_upper.contains("KEY")
                || k_upper.contains("TOKEN")
                || k_upper.contains("SECRET")
                || k_upper.contains("PASSWORD")
                || k_upper.contains("PASSWD")
            {
                tokens.push(format!("{k}=[REDACTED]"));
                continue;
            }
        }
        if tok.starts_with("sk-")
            || tok.starts_with("ghp_")
            || tok.starts_with("gho_")
            || tok.starts_with("AIza")
            || tok.starts_with("xoxb-")
            || tok.starts_with("xoxp-")
        {
            tokens.push("[REDACTED]".to_string());
            continue;
        }
        tokens.push(tok.to_string());
    }
    let joined = tokens.join(" ");
    let mut chars = joined.chars();
    let prefix: String = chars.by_ref().take(96).collect();
    if chars.next().is_some() {
        let cut: String = prefix.chars().take(95).collect();
        format!("{cut}…")
    } else {
        prefix
    }
}

pub fn classify_failure(outcome: &RunOutcome) -> Option<(RunEventType, FailureTag, String)> {
    let lower = outcome.output.to_ascii_lowercase();
    match outcome.status {
        RunStatus::Passed | RunStatus::Running => None,
        RunStatus::Timeout => Some((
            RunEventType::Timeout,
            FailureTag::AgentLoop,
            "run exceeded timeout threshold".to_string(),
        )),
        RunStatus::Cancelled => Some((
            RunEventType::HumanReject,
            FailureTag::BadPrompt,
            "run cancelled by operator".to_string(),
        )),
        RunStatus::Unavailable => Some((
            RunEventType::ToolError,
            FailureTag::WrongAgentChoice,
            "configured agent CLI binary unavailable on PATH".to_string(),
        )),
        RunStatus::Failed => {
            let tag = if lower.contains("flaky") || lower.contains("timed out") {
                FailureTag::TestFlaky
            } else if lower.contains("not found") || lower.contains("unresolved") {
                FailureTag::MissingContext
            } else if lower.contains("deprecated") || lower.contains("stale") {
                FailureTag::StaleDoc
            } else {
                FailureTag::WrongAssumption
            };
            let event_type = if lower.contains("clippy")
                || lower.contains("test result: failed")
                || lower.contains("gate")
            {
                RunEventType::GateFail
            } else {
                RunEventType::ToolError
            };
            let excerpt = outcome
                .output
                .lines()
                .rev()
                .find(|line| !line.trim().is_empty())
                .unwrap_or("command exited with non-zero status")
                .chars()
                .take(180)
                .collect();
            Some((event_type, tag, excerpt))
        }
    }
}

/// Executes a task using the given `AgentRunner` and records `RunRecord` + any failure `RunEvent`
/// into SQLite.
pub fn run_and_record(
    db: &Database,
    runner: &dyn AgentRunner,
    req: &RunRequest,
    on_chunk: &mut dyn FnMut(&str),
) -> Result<(RunRecord, Option<RunEvent>), RunnerError> {
    let attempt = db.next_attempt_for_task(&req.task_id)?;
    let started_at = Utc::now();
    let outcome = runner.execute(req, on_chunk)?;
    let finished_at = Utc::now();

    let excerpt: String = outcome.output.chars().take(1000).collect();
    let run = RunRecord {
        id: new_id("run"),
        task_id: req.task_id.clone(),
        agent: req.agent.clone(),
        model: req.model.clone(),
        role: req.role.clone(),
        attempt,
        status: outcome.status,
        first_pass: attempt == 1 && outcome.status == RunStatus::Passed,
        exit_code: outcome.exit_code,
        duration_ms: outcome.duration_ms,
        tokens_in: 0,
        tokens_out: 0,
        cost_usd: 0.0,
        harness_version: req.harness_version.clone(),
        log_excerpt: excerpt,
        started_at,
        finished_at: Some(finished_at),
    };
    db.insert_run(&run)?;

    let recorded_event =
        if let Some((event_type, failure_tag, summary)) = classify_failure(&outcome) {
            let mut event = RunEvent {
                id: 0,
                run_id: run.id.clone(),
                task_id: req.task_id.clone(),
                event_type,
                failure_tag: Some(failure_tag),
                summary,
                error_sig: outcome
                    .exit_code
                    .map(|c| format!("exit:{c}"))
                    .unwrap_or_else(|| outcome.status.as_str().to_string()),
                created_at: finished_at,
            };
            event.id = db.insert_run_event(&event)?;
            Some(event)
        } else {
            None
        };

    Ok((run, recorded_event))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planning_requires_enforced_read_only_provider() {
        let cmd = AgentCommandSpec::for_plan("codex", "o3", "inspect").expect("codex plan");
        assert_eq!(
            cmd.args,
            vec![
                "--ask-for-approval",
                "never",
                "exec",
                "--sandbox",
                "read-only",
                "--ephemeral",
                "--model",
                "o3",
                "inspect"
            ]
        );
        assert!(AgentCommandSpec::for_plan("claude", "", "inspect").is_err());
    }
    use std::env::current_dir;

    #[test]
    fn missing_binary_returns_unavailable_without_panic() {
        let runner = SubprocessRunner;
        let req = RunRequest {
            task_id: "task-1".to_string(),
            agent: "nonexistent".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            command: AgentCommandSpec {
                program: "definitely-not-installed-agent-cli-xyz".to_string(),
                args: vec![],
            },
            cwd: current_dir().expect("cwd"),
            timeout: Duration::from_secs(5),
            harness_version: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };

        let mut streamed = String::new();
        let outcome = runner
            .execute(&req, &mut |chunk| streamed.push_str(chunk))
            .expect("outcome");
        assert_eq!(outcome.status, RunStatus::Unavailable);
        assert!(streamed.contains("unavailable"));
    }

    #[test]
    fn subprocess_runner_captures_output_failure_and_timeout() {
        let db = Database::open_in_memory().expect("db");
        let task = Task::new("Echo check", "Run shell echo", "sh", "implementer");
        db.insert_task(&task).expect("insert task");

        let runner = SubprocessRunner;
        let ok_req = RunRequest {
            task_id: task.id.clone(),
            agent: "sh".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            command: AgentCommandSpec {
                program: "sh".to_string(),
                args: vec!["-c".to_string(), "echo hello-rsi".to_string()],
            },
            cwd: current_dir().expect("cwd"),
            timeout: Duration::from_secs(5),
            harness_version: Some("v1".to_string()),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };

        let (run_ok, ev_ok) = run_and_record(&db, &runner, &ok_req, &mut |_| {}).expect("ok run");
        assert_eq!(run_ok.status, RunStatus::Passed);
        assert!(run_ok.first_pass);
        assert!(run_ok.log_excerpt.contains("hello-rsi"));
        assert!(ev_ok.is_none());

        let fail_req = RunRequest {
            command: AgentCommandSpec {
                program: "sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    "echo 'error: unresolved import foo' >&2; exit 1".to_string(),
                ],
            },
            ..ok_req.clone()
        };
        let (run_fail, ev_fail) =
            run_and_record(&db, &runner, &fail_req, &mut |_| {}).expect("fail run");
        assert_eq!(run_fail.status, RunStatus::Failed);
        assert!(!run_fail.first_pass);
        let ev = ev_fail.expect("failure event");
        assert_eq!(ev.failure_tag, Some(FailureTag::MissingContext));

        let timeout_req = RunRequest {
            command: AgentCommandSpec {
                program: "sh".to_string(),
                args: vec!["-c".to_string(), "sleep 3".to_string()],
            },
            timeout: Duration::from_millis(120),
            ..ok_req
        };
        let (run_to, ev_to) =
            run_and_record(&db, &runner, &timeout_req, &mut |_| {}).expect("timeout run");
        assert_eq!(run_to.status, RunStatus::Timeout);
        assert_eq!(
            ev_to.expect("timeout event").event_type,
            RunEventType::Timeout
        );
    }

    #[test]
    fn pty_runner_executes_real_command() {
        let runner = PtyAgentRunner;
        let req = RunRequest {
            task_id: "task-pty".to_string(),
            agent: "sh".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            command: AgentCommandSpec {
                program: "sh".to_string(),
                args: vec!["-c".to_string(), "echo pty-ok".to_string()],
            },
            cwd: current_dir().expect("cwd"),
            timeout: Duration::from_secs(5),
            harness_version: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };
        let outcome = runner.execute(&req, &mut |_| {}).expect("pty execute");
        assert_eq!(outcome.status, RunStatus::Passed);
        assert!(outcome.output.contains("pty-ok"));
    }

    #[test]
    fn cancel_flag_terminates_running_subprocess() {
        let runner = SubprocessRunner;
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let flag_clone = cancel_flag.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(60));
            flag_clone.store(true, Ordering::Relaxed);
        });
        let req = RunRequest {
            task_id: "task-cancel".to_string(),
            agent: "sh".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            command: AgentCommandSpec {
                program: "sh".to_string(),
                args: vec!["-c".to_string(), "sleep 5".to_string()],
            },
            cwd: current_dir().expect("cwd"),
            timeout: Duration::from_secs(5),
            harness_version: None,
            cancel_flag,
        };
        let outcome = runner.execute(&req, &mut |_| {}).expect("cancel execute");
        assert_eq!(outcome.status, RunStatus::Cancelled);
    }

    #[test]
    fn command_spec_injects_model_flag_for_supported_agents() {
        let claude_default = AgentCommandSpec::for_agent_with_model("claude", "", "hi");
        assert_eq!(
            claude_default.args,
            vec![
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "-p",
                "hi"
            ]
        );

        let claude_model = AgentCommandSpec::for_agent_with_model("claude", "opus", "hi");
        assert_eq!(
            claude_model.args,
            vec![
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
                "--model",
                "opus",
                "-p",
                "hi"
            ]
        );

        let codex_model = AgentCommandSpec::for_agent_with_model("codex", "o3", "hi");
        assert_eq!(codex_model.args, vec!["exec", "--model", "o3", "hi"]);

        let agy_default = AgentCommandSpec::for_agent_with_model("agy", "", "hi");
        assert_eq!(
            agy_default.args,
            vec!["--output-format", "stream-json", "-p", "hi"]
        );

        let agy_model = AgentCommandSpec::for_agent_with_model("agy", "gemini-2.5-pro", "hi");
        assert_eq!(
            agy_model.args,
            vec![
                "--output-format",
                "stream-json",
                "--model",
                "gemini-2.5-pro",
                "-p",
                "hi"
            ]
        );
    }

    #[test]
    fn idle_timeout_resets_on_streaming_output_and_zero_disables_timeout() {
        let runner = SubprocessRunner;
        // Total runtime ~240ms (> 150ms timeout), but emits a line every 60ms so idle timeout resets
        let streaming_req = RunRequest {
            task_id: "t-stream".to_string(),
            agent: "codex".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            command: AgentCommandSpec {
                program: "sh".to_string(),
                args: vec![
                    "-c".to_string(),
                    "for i in 1 2 3 4; do echo step-$i; sleep 0.06; done".to_string(),
                ],
            },
            cwd: std::env::temp_dir(),
            timeout: Duration::from_millis(150),
            harness_version: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };
        let out = runner
            .execute(&streaming_req, &mut |_| {})
            .expect("streaming run");
        assert_eq!(out.status, RunStatus::Passed);
        assert!(out.output.contains("step-4"));

        // Duration::ZERO disables timeout completely
        let no_timeout_req = RunRequest {
            task_id: "t-zero".to_string(),
            agent: "codex".to_string(),
            model: String::new(),
            role: "implementer".to_string(),
            command: AgentCommandSpec {
                program: "sh".to_string(),
                args: vec!["-c".to_string(), "sleep 0.05; echo ok".to_string()],
            },
            cwd: std::env::temp_dir(),
            timeout: Duration::ZERO,
            harness_version: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        };
        let out_zero = runner
            .execute(&no_timeout_req, &mut |_| {})
            .expect("zero timeout run");
        assert_eq!(out_zero.status, RunStatus::Passed);
        assert!(out_zero.output.contains("ok"));
    }

    #[test]
    fn stream_json_decoder_extracts_agy_claude_deltas_and_preserves_errors() {
        let mut agy = StreamJsonDecoder::new(true);
        let mut chunks = Vec::new();
        agy.push(
            "{\"event\":\"init\"}\n{\"event\":\"step_update\",\"step_update\":{\"text_delta\":\"Hello \"}}\n",
            &mut |s| chunks.push(s.to_string()),
        );
        agy.push(
            "{\"event\":\"step_update\",\"step_update\":{\"text_delta\":\"world\"}}\n{\"event\":\"result\",\"result\":{\"response\":\"Hello world\"}}\n",
            &mut |s| chunks.push(s.to_string()),
        );
        agy.finish(&mut |s| chunks.push(s.to_string()));
        assert_eq!(chunks, vec!["Hello ", "world"]);

        let mut claude = StreamJsonDecoder::new(true);
        let mut claude_chunks = Vec::new();
        claude.push(
            "{\"type\":\"stream_event\",\"event\":{\"delta\":{\"text\":\"Hi\"}}}\nerror: invalid model\n",
            &mut |s| claude_chunks.push(s.to_string()),
        );
        claude.finish(&mut |s| claude_chunks.push(s.to_string()));
        assert_eq!(claude_chunks, vec!["Hi", "error: invalid model\n"]);
    }
}

#[cfg(test)]
mod timeline_tests {
    use super::*;
    #[test]
    fn timeline_structured_only() {
        let mut decoder = StreamJsonDecoder::new(true);
        let mut result = String::new();
        decoder.push(concat!(r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"Read"}}}"#,"\n",r#"{"event":"step_update","step_update":{"tool_name":"run_command"}}"#,"\n","bad json\n"),&mut|s|result.push_str(s));
        assert!(result.contains("Read") && result.contains("Run") && result.contains("bad json"));
        let mut plain = StreamJsonDecoder::new(false);
        let mut raw = String::new();
        plain.push("Read and Write", &mut |s| raw.push_str(s));
        assert_eq!(raw, "Read and Write");
    }

    #[test]
    fn timeline_extracts_sanitized_command_and_path_details() {
        let mut decoder = StreamJsonDecoder::new(true);
        let mut result = String::new();
        decoder.push(
            concat!(
                r#"{"type":"stream_event","event":{"type":"content_block_start","content_block":{"type":"tool_use","name":"Bash","input":{}}}}"#, "\n",
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"input_json_delta","partial_json":"{\"command\":\"API_KEY=secret123 npm run db:push\"}"}}}"#, "\n",
                r#"{"type":"stream_event","event":{"type":"content_block_stop"}}"#, "\n",
                r#"{"event":"step_update","step_update":{"tool_name":"write_file","args":{"Path":"/Users/kong/Documents/Project/learn-language-system/src/db/schema.ts"}}}"#, "\n",
                r#"{"event":"step_update","step_update":{"tool_name":"run_command","tool_summary":"Run Drizzle migration","args":{"CommandLine":"npx drizzle-kit push"}}}"#, "\n"
            ),
            &mut |s| result.push_str(s),
        );
        decoder.finish(&mut |s| result.push_str(s));
        assert!(result.contains("Run · API_KEY=[REDACTED] npm run db:push"));
        assert!(!result.contains("secret123"));
        assert!(result.contains("Write · …/src/db/schema.ts"));
        assert!(result.contains("Run · Run Drizzle migration: npx drizzle-kit push"));

        // Verify real `agy` `tool_info.parameters` schema and ACTIVE/DONE deduplication
        let mut agy_dec = StreamJsonDecoder::new(true);
        let mut agy_out = String::new();
        agy_dec.push(
            concat!(
                r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"npm run build"}}}}"#, "\n",
                r#"{"event":"step_update","step_update":{"step_index":2,"state":"DONE","step_type":"tool","tool_name":"run_command","duration_seconds":2.4,"tool_info":{"name":"run_command","parameters":{"CommandLine":"npm run build"},"output":"Command exited with code 0."}}}"#, "\n",
                r#"{"event":"step_update","step_update":{"step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","parameters":{"Path":"/repo/src/app/page.tsx"}}}}"#, "\n",
                r#"{"event":"step_update","step_update":{"step_index":3,"state":"DONE","step_type":"tool","tool_name":"read_file","duration_seconds":0.1,"tool_info":{"name":"read_file","parameters":{"Path":"/repo/src/app/page.tsx"}}}}"#, "\n"
            ),
            &mut |s| agy_out.push_str(s),
        );
        assert!(agy_out.contains("Run · npm run build"));
        assert!(agy_out.contains("Done · npm run build (2.4s)"));
        assert_eq!(agy_out.matches("Read · …/src/app/page.tsx").count(), 1);
    }
}
