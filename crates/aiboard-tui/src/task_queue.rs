use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, anyhow, bail};

pub(crate) const MAX_PARALLEL_TASKS: usize = 2;
const MAX_PATCH_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct IsolatedTaskWorktree {
    pub(crate) path: PathBuf,
    base: String,
}

impl IsolatedTaskWorktree {
    pub(crate) fn create(project: &Path, storage: &Path, run_id: &str) -> Result<Self> {
        let project = fs::canonicalize(project).context("resolve task project")?;
        let root = git_text(&project, &["rev-parse", "--show-toplevel"])?;
        if fs::canonicalize(root.trim())? != project {
            bail!("isolated runs require the project directory to be its Git root");
        }
        let base = git_text(&project, &["rev-parse", "--verify", "HEAD^{commit}"])?;
        let base = base.trim().to_owned();
        fs::create_dir_all(storage)?;
        let path = fs::canonicalize(storage)?.join(run_id);
        let output = Command::new("git")
            .current_dir(&project)
            .args(["worktree", "add", "--detach", "--"])
            .arg(&path)
            .arg(&base)
            .output()
            .context("start git worktree add")?;
        if !output.status.success() {
            bail!(
                "create task worktree: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(Self { path, base })
    }

    pub(crate) fn capture(&self) -> Result<Vec<u8>> {
        git_text(&self.path, &["add", "-A", "--", "."])?;
        let paths = git_text(
            &self.path,
            &[
                "diff",
                "--cached",
                "--no-renames",
                "--name-only",
                "-z",
                &self.base,
                "--",
            ],
        )?;
        if paths.split('\0').any(protected_path) {
            bail!("isolated task changed protected paths");
        }
        let mut child = Command::new("git")
            .current_dir(&self.path)
            .args([
                "diff",
                "--cached",
                "--binary",
                "--full-index",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                &self.base,
                "--",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("start git diff for isolated task")?;
        let Some(stdout) = child.stdout.take() else {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Git did not provide a pipe for its diff");
        };
        let mut patch = Vec::new();
        let read = stdout
            .take((MAX_PATCH_BYTES + 1) as u64)
            .read_to_end(&mut patch);
        if read.is_err() || patch.len() > MAX_PATCH_BYTES {
            let _ = child.kill();
            let _ = child.wait();
            read?;
            bail!("isolated task patch exceeds the 8 MiB review limit");
        }
        if !child.wait()?.success() {
            bail!("failed to capture isolated task patch");
        }
        Ok(patch)
    }
}

pub(crate) fn apply_review_patch(root: &Path, patch: &[u8]) -> Result<()> {
    if patch.is_empty() {
        return Ok(());
    }
    if git_apply(root, patch, &[])? {
        return Ok(());
    }
    if git_apply(root, patch, &["--reverse", "--check"])? {
        return Ok(());
    }
    bail!("isolated patch conflicts with the working tree; resolve the overlap before approving")
}

fn protected_path(path: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path == "constraints.md" || path == ".aiboard" || path.starts_with(".aiboard/")
}

fn git_apply(root: &Path, patch: &[u8], flags: &[&str]) -> Result<bool> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args(["apply", "--whitespace=nowarn"])
        .args(flags)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("start git apply for isolated task")?;
    let write = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("Git did not provide a pipe for its patch"))?
        .write_all(patch);
    let success = child.wait()?.success();
    if success {
        write?;
    }
    Ok(success)
}

fn git_text(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .output()
        .context("start Git for isolated task")?;
    if !output.status.success() {
        bail!(
            "git {}: {}",
            args[0],
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    String::from_utf8(output.stdout).context("Git returned a path that is not valid UTF-8")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use super::{IsolatedTaskWorktree, apply_review_patch};

    fn git(root: &std::path::Path, args: &[&str]) {
        let result = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .expect("git");
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }

    #[test]
    fn isolated_task_worktrees_capture_independent_results_and_require_apply() {
        let repo = tempfile::tempdir().expect("repo");
        let storage = tempfile::tempdir().expect("isolated worktree storage");
        let root = repo.path();
        git(root, &["init"]);
        fs::write(root.join("first.txt"), "base first\n").expect("first file");
        fs::write(root.join("second.txt"), "base second\n").expect("second file");
        git(root, &["add", "."]);
        git(
            root,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-m",
                "base",
            ],
        );
        let first =
            IsolatedTaskWorktree::create(root, storage.path(), "first").expect("first worktree");
        let second =
            IsolatedTaskWorktree::create(root, storage.path(), "second").expect("second worktree");
        fs::write(first.path.join("first.txt"), "first change\n").expect("change first");
        fs::write(second.path.join("second.txt"), "second change\n").expect("change second");
        fs::write(second.path.join("new.txt"), "untracked change\n").expect("new file");
        assert_eq!(
            fs::read_to_string(root.join("first.txt")).expect("original"),
            "base first\n"
        );
        assert_eq!(
            fs::read_to_string(second.path.join("first.txt")).expect("other checkout"),
            "base first\n"
        );
        let first_patch = first.capture().expect("first patch");
        let second_patch = second.capture().expect("second patch");
        assert!(!String::from_utf8_lossy(&second_patch).contains("first.txt"));
        apply_review_patch(root, &first_patch).expect("apply first");
        apply_review_patch(root, &first_patch).expect("retry idempotent");
        assert_eq!(
            fs::read_to_string(root.join("first.txt")).expect("integrated"),
            "first change\n"
        );
        fs::write(root.join("second.txt"), "local change\n").expect("create conflict");
        assert!(apply_review_patch(root, &second_patch).is_err());
        assert!(!root.join("new.txt").exists());
        assert_eq!(
            fs::read_to_string(root.join("second.txt")).expect("unchanged conflict"),
            "local change\n"
        );
        fs::write(first.path.join("CONSTRAINTS.md"), "change protected\n").expect("protected file");
        assert!(first.capture().is_err());
    }
}
