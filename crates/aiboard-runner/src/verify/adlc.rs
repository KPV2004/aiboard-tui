//! Only a trusted, host-installed gate may launch a Goal verifier.
use super::*;

fn trusted_binary(root: &Path, path: &Path) -> Result<String, RunnerError> {
    if !path.is_absolute() || !path.is_file() {
        return Err(unavailable(
            "install adlc-gate with restricted verify support or set ADLC_GATE_BIN to its absolute path",
        ));
    }
    let executable = path.canonicalize()?;
    let root = root.canonicalize()?;
    let project = root
        .ancestors()
        .find(|p| p.join(".aiboard").is_dir())
        .unwrap_or(&root);
    if executable.starts_with(project) {
        return Err(unavailable(
            "the verifier must be installed outside the project",
        ));
    }
    executable
        .into_os_string()
        .into_string()
        .map_err(|_| unavailable("invalid gate path"))
}

fn unavailable(reason: &str) -> RunnerError {
    std::io::Error::other(format!("ADLC verification blocked: {reason}")).into()
}

fn gate_command(program: String, cmd: Option<&str>) -> AgentCommandSpec {
    let mut args = vec!["verify".into(), "--profile".into(), "restricted".into()];
    match cmd {
        Some(cmd) => args.extend(["--cmd".into(), cmd.to_owned()]),
        None => args.push("--probe".into()),
    }
    AgentCommandSpec { program, args }
}

pub(super) fn command(root: &Path, cmd: Option<&str>) -> Result<AgentCommandSpec, RunnerError> {
    let path = std::env::var_os("ADLC_GATE_BIN")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .map(|home| Path::new(&home).join(".local/bin/adlc-gate"))
                .filter(|path| path.is_file())
        })
        .unwrap_or_else(|| "/usr/local/bin/adlc-gate".into());
    Ok(gate_command(trusted_binary(root, &path)?, cmd))
}

pub(super) fn probe(root: &Path) -> Result<(), RunnerError> {
    let spec = command(root, None)?;
    let result = SubprocessRunner.execute(
        &RunRequest {
            task_id: "adlc-probe".into(),
            agent: "verify".into(),
            model: String::new(),
            role: "verifier".into(),
            command: spec,
            cwd: root.into(),
            timeout: Duration::from_secs(10),
            harness_version: None,
            cancel_flag: Arc::new(AtomicBool::new(false)),
        },
        &mut |_| {},
    )?;
    if result.status != RunStatus::Passed {
        return Err(unavailable(
            "restricted sandbox probe failed. Check adlc-gate verify --profile restricted --probe",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_missing_relative_and_project_owned_gate() {
        let dir = tempfile::tempdir().expect("project");
        let candidate = dir.path().join("adlc-gate");
        assert!(trusted_binary(dir.path(), &candidate).is_err());
        fs::write(&candidate, "fixture").expect("fixture");
        assert!(trusted_binary(dir.path(), &candidate).is_err());
        assert!(trusted_binary(dir.path(), Path::new("adlc-gate")).is_err());
    }

    #[test]
    fn verification_passes_exactly_one_command_argument() {
        let spec = gate_command("/trusted/adlc-gate".into(), Some("printf 'one two'"));
        assert_eq!(
            spec.args,
            [
                "verify",
                "--profile",
                "restricted",
                "--cmd",
                "printf 'one two'"
            ]
        );
        assert_eq!(
            gate_command("/trusted/adlc-gate".into(), None)
                .args
                .last()
                .map(String::as_str),
            Some("--probe")
        );
    }
}
