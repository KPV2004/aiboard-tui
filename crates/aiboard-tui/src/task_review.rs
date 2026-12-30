use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

const PATCH_LIMIT: usize = 128 * 1024;

fn git(root: &Path, args: &[&str], limit: usize, allow_difference: bool) -> Option<Vec<u8>> {
    let mut child = Command::new("git")
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .and_then(|out| out.take((limit + 1) as u64).read_to_end(&mut bytes).ok());
    if read.is_none() || bytes.len() > limit {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let status = child.wait().ok()?;
    (status.success() || (allow_difference && status.code() == Some(1))).then_some(bytes)
}

/// Direct runs can only attribute changes when their project starts clean.
pub(crate) fn baseline(root: &Path) -> Option<String> {
    let status = git(
        root,
        &[
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--",
            ".",
            ":(exclude).aiboard",
        ],
        4096,
        false,
    )?;
    if !status.is_empty() {
        return None;
    }
    let head = git(root, &["rev-parse", "--verify", "HEAD"], 128, false)?;
    Some(String::from_utf8(head).ok()?.trim().to_owned())
}

pub(crate) fn capture(root: &Path, base: &str) -> Option<Vec<u8>> {
    let mut patch = git(
        root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--relative",
            base,
            "--",
            ".",
            ":(exclude).aiboard",
        ],
        PATCH_LIMIT,
        false,
    )?;
    let untracked = git(
        root,
        &[
            "ls-files",
            "-z",
            "--others",
            "--exclude-standard",
            "--",
            ".",
            ":(exclude).aiboard",
        ],
        PATCH_LIMIT,
        false,
    )?;
    for path in untracked
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        let path = std::str::from_utf8(path).ok()?;
        let addition = git(
            root,
            &[
                "diff",
                "--no-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--",
                "/dev/null",
                path,
            ],
            PATCH_LIMIT.saturating_sub(patch.len()),
            true,
        )?;
        patch.extend(addition);
    }
    Some(patch)
}

pub(crate) fn index_patch(patch: &str) -> (Vec<std::ops::Range<usize>>, String) {
    let mut offset = 0;
    let mut files = 0;
    let mut added = 0;
    let mut removed = 0;
    let mut lines = Vec::new();
    for line in patch.split_inclusive('\n') {
        let end = offset + line.trim_end_matches(['\n', '\r']).len();
        lines.push(offset..end);
        offset += line.len();
        if line.starts_with("diff --git ") {
            files += 1;
        } else if line.starts_with('+') && !line.starts_with("+++ ") {
            added += 1;
        } else if line.starts_with('-') && !line.starts_with("--- ") {
            removed += 1;
        }
    }
    (lines, format!("{files} files · +{added} -{removed}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captures_tracked_and_new_files_only_from_clean_baseline() {
        let tmp = tempfile::tempdir().expect("test repo");
        let root = tmp.path();
        for args in [
            vec!["init"],
            vec![
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "user.name=Test",
                "commit",
                "--allow-empty",
                "-m",
                "initial",
            ],
        ] {
            assert!(git(root, &args, 4096, false).is_some());
        }
        std::fs::create_dir(root.join(".aiboard")).expect("runtime dir");
        std::fs::write(root.join(".aiboard/aiboard.db"), "runtime").expect("runtime data");
        let head = baseline(root).expect("clean baseline");
        std::fs::write(root.join("new.txt"), "first addition\n").expect("new file");
        assert!(baseline(root).is_none());
        let patch = String::from_utf8(capture(root, &head).expect("review patch")).expect("text");
        assert!(patch.contains("+first addition"));
        assert!(!patch.contains(".aiboard"));
    }
}
