//! Optional, operator-owned approval policy. The repository cannot select its verifier.
use super::*;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const POLICY_DIR: &str = "AIBOARD_ADLC_EVIDENCE_DIR";

pub fn enforced() -> bool {
    std::env::var_os(POLICY_DIR).is_some()
}

fn blocked(reason: impl std::fmt::Display) -> RsiError {
    RsiError::GoalTransitionRejected(format!("ADLC approval blocked: {reason}"))
}

fn evidence_file(dir: &Path, root: &Path, id: &str) -> Result<PathBuf, RsiError> {
    if !dir.is_absolute()
        || id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(blocked("invalid evidence directory or goal ID"));
    }
    let base = dir.canonicalize().map_err(blocked)?;
    let path = base.join(format!("{id}.json"));
    if base.starts_with(root.canonicalize().map_err(blocked)?)
        || path.is_symlink()
        || !path.is_file()
    {
        return Err(blocked(format!(
            "supply a trusted {id}.json outside the project"
        )));
    }
    Ok(path)
}

pub(crate) fn check(db: &Database, goal: &Goal, root: &Path) -> Result<(), RsiError> {
    let Some(dir) = std::env::var_os(POLICY_DIR) else {
        return Ok(());
    };
    let file = evidence_file(Path::new(&dir), root, &goal.id)?;
    let report = goal_report(db, &goal.id)?;
    let gate = aiboard_runner::VerificationRunner::gate_path(root).map_err(blocked)?;
    let action = if goal.status == GoalStatus::PendingMerge {
        "validate"
    } else {
        "approval-check"
    };
    let mut child = Command::new(gate)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/opt/homebrew/bin:/usr/local/bin")
        .current_dir(&dir)
        .args(["goal", action, "--json", "--evidence"])
        .arg(&file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(blocked)?;
    let send = child
        .stdin
        .take()
        .ok_or_else(|| blocked("missing gate input"))?
        .write_all(report.json.to_string().as_bytes());
    let output = child.wait_with_output().map_err(blocked)?;
    send.map_err(blocked)?;
    let response: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| blocked("invalid gate response; update adlc-gate"))?;
    if !output.status.success()
        || response["ok"] != true
        || response["status"] != "PASS"
        || response["action"] != action
    {
        return Err(blocked(format!(
            "missing, failed or stale evidence for {}. Run adlc-gate goal {action}.",
            goal.id
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_repository_evidence_and_invalid_ids() {
        let dir = tempfile::tempdir().expect("temp");
        let project = dir.path().join("project");
        std::fs::create_dir(&project).expect("project");
        std::fs::write(project.join("g.json"), "{}").expect("fixture");
        assert!(evidence_file(&project, &project, "g").is_err());
        assert!(evidence_file(dir.path(), &project, "project/g").is_err());
        assert!(evidence_file(dir.path(), &project, "g").is_err());
        std::fs::write(dir.path().join("g.json"), "{}").expect("operator file");
        assert!(evidence_file(dir.path(), &project, "g").is_ok());
    }
}
