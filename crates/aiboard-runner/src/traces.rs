use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;

use aiboard_core::{
    FailureTag, RunEvent, RunEventType, RunRecord, RunStatus, Task, TaskStatus, new_id,
};
use aiboard_db::Database;
use chrono::{DateTime, Utc};
use serde::Deserialize;

use crate::RunnerError;

#[derive(Debug, Deserialize)]
struct AdlcTraceLine {
    at: Option<String>,
    cmd: Option<String>,
    exit_code: Option<i32>,
    error_sig: Option<String>,
    slice: Option<String>,
}

/// Imports failure records from `.adlc/traces.jsonl` into SQLite (`tasks`, `runs`, `run_events`).
pub fn import_adlc_traces(path: &Path, db: &Database) -> Result<usize, RunnerError> {
    if !path.is_file() {
        return Ok(0);
    }

    let file = File::open(path)?;
    let reader = BufReader::new(file);
    let mut imported = 0_usize;

    let import_task_id = "task-adlc-trace-import";
    if db.get_task(import_task_id)?.is_none() {
        let mut task = Task::new(
            "Imported ADLC Gate Traces",
            "Auto-created container task for events imported from .adlc/traces.jsonl",
            "adlc-gate",
            "verifier",
        );
        task.id = import_task_id.to_string();
        task.status = TaskStatus::Review;
        db.insert_task(&task)?;
    }

    for line in reader.lines() {
        let line = line?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: AdlcTraceLine = serde_json::from_str(trimmed)?;
        let ts = parsed
            .at
            .as_deref()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(Utc::now);

        let cmd_str = parsed.cmd.unwrap_or_else(|| "adlc-gate".to_string());
        let error_sig = parsed.error_sig.unwrap_or_default();
        let slice = parsed.slice.unwrap_or_else(|| "unknown".to_string());
        let summary = format!("[{slice}] {cmd_str} failed ({error_sig})");

        if db.run_event_exists(ts, &error_sig, &summary)? {
            continue;
        }

        let attempt = db.next_attempt_for_task(import_task_id)?;
        let run_id = new_id("run");
        let run = RunRecord {
            id: run_id.clone(),
            task_id: import_task_id.to_string(),
            agent: "adlc-gate".to_string(),
            model: String::new(),
            role: "verifier".to_string(),
            attempt,
            status: RunStatus::Failed,
            first_pass: false,
            exit_code: parsed.exit_code,
            duration_ms: 0,
            tokens_in: 0,
            tokens_out: 0,
            cost_usd: 0.0,
            harness_version: None,
            log_excerpt: format!("[{slice}] {cmd_str}"),
            started_at: ts,
            finished_at: Some(ts),
        };
        db.insert_run(&run)?;

        let failure_tag = tag_from_error_sig(&error_sig, &cmd_str);
        let event = RunEvent {
            id: 0,
            run_id,
            task_id: import_task_id.to_string(),
            event_type: RunEventType::GateFail,
            failure_tag: Some(failure_tag),
            summary,
            error_sig,
            created_at: ts,
        };
        db.insert_run_event(&event)?;
        imported += 1;
    }

    Ok(imported)
}

fn tag_from_error_sig(sig: &str, cmd: &str) -> FailureTag {
    let combined = format!("{sig} {cmd}").to_ascii_lowercase();
    if combined.contains("timeout") {
        FailureTag::AgentLoop
    } else if combined.contains("flaky") {
        FailureTag::TestFlaky
    } else if combined.contains("not found") || combined.contains("missing") {
        FailureTag::MissingContext
    } else {
        FailureTag::WrongAssumption
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::NamedTempFile;

    #[test]
    fn imports_adlc_traces_jsonl_into_sqlite() {
        let db = Database::open_in_memory().expect("db");
        let mut tmp = NamedTempFile::new().expect("tmpfile");
        writeln!(
            tmp,
            r#"{{"at":"2026-12-28T10:00:00Z","cmd":"cargo test","exit_code":1,"error_sig":"missing_field","slice":"S2"}}"#
        )
        .expect("write line 1");
        writeln!(
            tmp,
            r#"{{"at":"2026-12-28T10:05:00Z","cmd":"cargo clippy","exit_code":1,"error_sig":"clippy_warn","slice":"S2"}}"#
        )
        .expect("write line 2");

        let count = import_adlc_traces(tmp.path(), &db).expect("import");
        assert_eq!(count, 2);

        // Second import of the exact same file must be idempotent (0 new duplicates)
        let second = import_adlc_traces(tmp.path(), &db).expect("re-import");
        assert_eq!(second, 0);

        let events = db.list_run_events(10).expect("events");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type, RunEventType::GateFail);
    }
}
