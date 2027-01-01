mod adlc;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use aiboard_core::RunStatus;

use crate::{AgentCommandSpec, AgentRunner, RunRequest, RunnerError, SubprocessRunner};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyOutcome {
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub duration_ms: i64,
    pub error_sig: String,
    pub summary: String,
    pub output: String,
    pub tests_run: Option<i64>,
    pub tests_failed: Option<i64>,
}

/// Aggregate Cargo summaries, or use the last pytest/vitest summary.
pub fn parse_test_counts(output: &str) -> (Option<i64>, Option<i64>) {
    fn counts(line: &str) -> (Option<i64>, Option<i64>) {
        let mut passed = None;
        let mut failed = None;
        let mut previous = None;
        for word in line.split_whitespace() {
            match word.trim_end_matches([';', ',']) {
                "passed" if previous.is_some() => passed = previous,
                "failed" if previous.is_some() => failed = previous,
                _ => {}
            }
            previous = word.parse::<i64>().ok().filter(|n| *n >= 0);
        }
        (passed, failed)
    }
    let mut cargo = None;
    for line in output
        .lines()
        .filter(|s| s.trim_start().starts_with("test result:"))
    {
        if let (Some(p), Some(f)) = counts(line) {
            let (total, failures) = cargo.unwrap_or((0_i64, 0_i64));
            cargo = Some((
                total.saturating_add(p).saturating_add(f),
                failures.saturating_add(f),
            ));
        }
    }
    if let Some((total, failures)) = cargo {
        return (Some(total), Some(failures));
    }
    for line in output.lines().rev() {
        let (p, f) = counts(line);
        if p.is_some() || f.is_some() {
            let failures = f.unwrap_or(0);
            return (
                Some(p.unwrap_or(0).saturating_add(failures)),
                Some(failures),
            );
        }
    }
    (None, None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityReport {
    pub clean: bool,
    pub violations: Vec<String>,
}

/// Pure-Rust SHA-256 hex digest (zero external dependencies).
pub fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).take(16).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        hex.push_str(&format!("{word:08x}"));
    }
    hex
}

/// Deterministic diagnostic error signature: `"{stage}:{exit_code}:{hash12}"`.
pub fn normalized_error_sig(stage: &str, exit_code: Option<i32>, output: &str) -> String {
    let code = exit_code.unwrap_or(-1);
    let key_lines: String = output
        .lines()
        .map(str::trim)
        .filter(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("error")
                || low.contains("failed")
                || low.contains("panicked")
                || low.contains("assertion")
        })
        .take(5)
        .collect::<Vec<_>>()
        .join("\n");
    let material = if key_lines.is_empty() {
        output.lines().rev().take(3).collect::<Vec<_>>().join("\n")
    } else {
        key_lines
    };
    let digest = sha256_hex(material.as_bytes());
    let short_hash = &digest[..12];
    format!("{stage}:{code}:{short_hash}")
}

fn run_git_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>, RunnerError> {
    let out = Command::new("git").args(args).current_dir(dir).output()?;
    if !out.status.success() {
        return Err(RunnerError::Pty(format!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(out.stdout)
}

/// Returns `true` when `dir` is inside a Git repository with at least one commit (`HEAD`).
pub fn is_git_repo_with_head(dir: &Path) -> bool {
    run_git_bytes(dir, &["rev-parse", "HEAD"]).is_ok()
}

fn dir_workspace_fingerprint(root: &Path) -> Result<String, RunnerError> {
    let mut files = BTreeMap::new();
    collect_non_git_files(root, root, &mut files)?;
    let mut payload = Vec::new();
    payload.extend_from_slice(b"NON_GIT_DIR:\n");
    for (rel, hash) in files {
        payload.extend_from_slice(rel.as_bytes());
        payload.push(0);
        payload.extend_from_slice(hash.as_bytes());
        payload.push(b'\n');
    }
    Ok(sha256_hex(&payload))
}

fn collect_non_git_files(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), RunnerError> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Ok(()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(name, ".git" | ".aiboard" | "target" | "node_modules") {
            continue;
        }
        if path.is_dir() {
            collect_non_git_files(root, &path, out)?;
        } else if path.is_file()
            && let Ok(rel) = path.strip_prefix(root)
            && let Ok(bytes) = fs::read(&path)
        {
            out.insert(rel.to_string_lossy().replace('\\', "/"), sha256_hex(&bytes));
        }
    }
    Ok(())
}

/// Content-accurate workspace fingerprint combining `HEAD`, working-tree diff vs `HEAD`
/// (ignoring index-only `git add` staging), and NUL-delimited untracked files + their contents.
/// Falls back to a deterministic directory SHA-256 hash for non-git workspaces.
pub fn git_workspace_fingerprint(worktree: &Path) -> Result<String, RunnerError> {
    if !is_git_repo_with_head(worktree) {
        return dir_workspace_fingerprint(worktree);
    }
    let mut payload = Vec::new();
    let head = run_git_bytes(worktree, &["rev-parse", "HEAD"])?;
    payload.extend_from_slice(b"HEAD:");
    payload.extend_from_slice(&head);
    payload.push(b'\n');

    let diff = run_git_bytes(worktree, &["diff", "HEAD", "--no-ext-diff", "--binary"])?;
    payload.extend_from_slice(b"DIFF:");
    payload.extend_from_slice(&diff);
    payload.push(b'\n');

    let untracked = run_git_bytes(
        worktree,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let mut rel_paths: Vec<String> = untracked
        .split(|b| *b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect();
    rel_paths.sort();

    for rel in rel_paths {
        if rel.starts_with(".aiboard/worktrees/") {
            continue;
        }
        payload.extend_from_slice(b"UNTRACKED:");
        payload.extend_from_slice(rel.as_bytes());
        payload.push(0);
        if let Ok(bytes) = fs::read(worktree.join(&rel)) {
            payload.extend_from_slice(sha256_hex(&bytes).as_bytes());
        }
        payload.push(b'\n');
    }

    Ok(sha256_hex(&payload))
}

/// Builds a SHA-256 manifest of protected files (`CONSTRAINTS.md`, `.aiboard/harness/...`, `.adlc/...`)
/// explicitly excluding `.aiboard/worktrees/`.
pub fn compute_protected_manifest(
    worktree: &Path,
) -> Result<BTreeMap<String, String>, RunnerError> {
    let mut manifest = BTreeMap::new();

    for fixed in ["CONSTRAINTS.md", "AGENTS.md"] {
        let p = worktree.join(fixed);
        if p.is_file() {
            let bytes = fs::read(&p)?;
            manifest.insert(fixed.to_string(), sha256_hex(&bytes));
        }
    }

    let harness_dir = worktree.join(".aiboard/harness");
    if harness_dir.is_dir() {
        collect_dir_hashes(worktree, &harness_dir, &mut manifest)?;
    }

    Ok(manifest)
}

fn collect_dir_hashes(
    root: &Path,
    dir: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<(), RunnerError> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.file_name().and_then(|s| s.to_str()) == Some(".git") {
            continue;
        }
        if path.is_dir() {
            collect_dir_hashes(root, &path, out)?;
        } else if path.is_file()
            && let Ok(rel) = path.strip_prefix(root)
        {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if !rel_str.starts_with(".aiboard/worktrees/") {
                let bytes = fs::read(&path)?;
                out.insert(rel_str, sha256_hex(&bytes));
            }
        }
    }
    Ok(())
}

/// Phase 5a post-run integrity gate:
/// 1. Diffs tracked changes + NUL-delimited untracked files against `pre_run_base_sha`
///    (catching `git commit` inside the worktree too).
/// 2. Compares current protected-file manifest against `baseline_manifest`.
/// 3. Flags any mutation to `CONSTRAINTS.md`, `.aiboard/harness/`, `.adlc/`, or `gate_thresholds`.
pub fn check_post_run_integrity(
    worktree: &Path,
    pre_run_base_sha: &str,
    baseline_manifest: &BTreeMap<String, String>,
) -> Result<IntegrityReport, RunnerError> {
    let mut violations = Vec::new();

    if !pre_run_base_sha.is_empty()
        && pre_run_base_sha != "non-git"
        && is_git_repo_with_head(worktree)
    {
        // 1. Check tracked files changed since pre_run_base_sha (includes commits + unstaged + staged)
        let changed_bytes = run_git_bytes(worktree, &["diff", "--name-only", pre_run_base_sha])?;
        for line in String::from_utf8_lossy(&changed_bytes).lines() {
            let norm = line.trim().replace('\\', "/");
            if is_protected_path(&norm) {
                violations.push(format!("protected file modified vs base SHA: {norm}"));
            }
        }

        // 2. Check NUL-delimited untracked files
        let untracked_bytes = run_git_bytes(
            worktree,
            &["ls-files", "--others", "--exclude-standard", "-z"],
        )?;
        for chunk in untracked_bytes.split(|b| *b == 0) {
            if chunk.is_empty() {
                continue;
            }
            let norm = String::from_utf8_lossy(chunk).replace('\\', "/");
            if !norm.starts_with(".aiboard/worktrees/") && is_protected_path(&norm) {
                violations.push(format!("protected untracked file created: {norm}"));
            }
        }
    }

    // 3. Compare protected manifest hashes against Phase 0 baseline
    let current_manifest = compute_protected_manifest(worktree)?;
    for (path, old_hash) in baseline_manifest {
        match current_manifest.get(path) {
            None => violations.push(format!("protected file deleted: {path}")),
            Some(new_hash) if new_hash != old_hash => {
                violations.push(format!("protected file hash mismatch: {path}"));
            }
            _ => {}
        }
    }
    for path in current_manifest.keys() {
        if !baseline_manifest.contains_key(path) && is_protected_path(path) {
            violations.push(format!("new protected file injected: {path}"));
        }
    }

    Ok(IntegrityReport {
        clean: violations.is_empty(),
        violations,
    })
}

fn is_protected_path(path: &str) -> bool {
    let low = path.trim().trim_start_matches("./").to_ascii_lowercase();
    low == "constraints.md"
        || low.ends_with("/constraints.md")
        || low == ".aiboard/harness"
        || low.starts_with(".aiboard/harness/")
        || low == ".adlc"
        || low.starts_with(".adlc/")
        || low.contains("gate_thresholds")
        || low.contains("eval_suite")
}

/// Sanitized deterministic verifier for Phase 0 and Phase 5b.
pub struct VerificationRunner;

impl VerificationRunner {
    pub fn gate_path(root: &Path) -> Result<String, RunnerError> {
        Ok(adlc::command(root, None)?.program)
    }

    pub fn probe(worktree: &Path) -> Result<(), RunnerError> {
        adlc::probe(worktree)
    }

    pub fn run_verify_cmd(
        worktree: &Path,
        stage: &str,
        cmd: &str,
        timeout: Duration,
        suppress_output: bool,
        cancel_flag: Arc<AtomicBool>,
    ) -> Result<VerifyOutcome, RunnerError> {
        let req = RunRequest {
            task_id: format!("verify-{stage}"),
            agent: "verify".to_string(),
            model: String::new(),
            role: "verifier".to_string(),
            command: adlc::command(worktree, Some(cmd))?,
            cwd: worktree.to_path_buf(),
            timeout,
            harness_version: None,
            cancel_flag,
        };
        let outcome = SubprocessRunner.execute(&req, &mut |_| {})?;
        if outcome.exit_code == Some(125) || outcome.status == RunStatus::Unavailable {
            return Err(std::io::Error::other(
                "ADLC verification blocked: restricted verifier unavailable (exit 125 reserved)",
            )
            .into());
        }
        let (tests_run, tests_failed) = parse_test_counts(&outcome.output);
        let passed = outcome.status == RunStatus::Passed;
        let error_sig = if passed {
            String::new()
        } else {
            normalized_error_sig(stage, outcome.exit_code, &outcome.output)
        };
        let summary = if passed {
            format!("{stage}: PASS ({}ms)", outcome.duration_ms)
        } else if suppress_output {
            format!(
                "{stage}: FAIL (exit={:?}, sig={error_sig}; heldout output suppressed)",
                outcome.exit_code
            )
        } else {
            let tail: String = outcome
                .output
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("failed")
                .chars()
                .take(160)
                .collect();
            format!("{stage}: FAIL ({error_sig}) — {tail}")
        };
        Ok(VerifyOutcome {
            passed,
            exit_code: outcome.exit_code,
            duration_ms: i64::try_from(outcome.duration_ms).unwrap_or(i64::MAX),
            error_sig,
            summary,
            output: if suppress_output {
                String::new()
            } else {
                outcome.output
            },
            tests_run,
            tests_failed,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heldout_cargo_test_counts_include_every_crate_without_exposing_output() {
        let output = "test result: ok. 12 passed; 0 failed; 1 ignored;\ntest result: FAILED. 4 passed; 2 failed; 0 ignored;\n";
        assert_eq!(parse_test_counts(output), (Some(18), Some(2)));
    }

    #[test]
    fn pytest_summary_counts_remain_available_when_output_is_suppressed() {
        assert_eq!(
            parse_test_counts("5 passed, 2 failed in 0.42s"),
            (Some(7), Some(2))
        );
    }

    fn init_temp_git_repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().expect("tempdir");
        let run = |args: &[&str]| {
            let st = Command::new("git")
                .args(args)
                .current_dir(tmp.path())
                .status()
                .expect("git");
            assert!(st.success(), "git {args:?} failed");
        };
        run(&["init"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "test@example.com"]);
        fs::write(tmp.path().join("CONSTRAINTS.md"), "# Constraints\n").expect("write");
        fs::write(tmp.path().join("main.rs"), "fn main() {}\n").expect("write");
        run(&["add", "."]);
        run(&["commit", "-m", "init"]);
        tmp
    }

    #[test]
    fn workspace_fingerprint_ignores_index_only_git_add_and_catches_real_edits() {
        let tmp = init_temp_git_repo();
        let fp1 = git_workspace_fingerprint(tmp.path()).expect("fp1");
        fs::write(
            tmp.path().join("main.rs"),
            "fn main() { println!(\"hi\"); }\n",
        )
        .expect("edit");
        let fp_unstaged = git_workspace_fingerprint(tmp.path()).expect("fp unstaged");
        assert_ne!(fp1, fp_unstaged);

        // Staging via `git add` must NOT change the fingerprint (cannot spoof tree_hash)
        let st = Command::new("git")
            .args(["add", "main.rs"])
            .current_dir(tmp.path())
            .status()
            .expect("git add");
        assert!(st.success());
        let fp_staged = git_workspace_fingerprint(tmp.path()).expect("fp staged");
        assert_eq!(fp_unstaged, fp_staged);
    }

    #[test]
    fn post_run_integrity_catches_committed_constraints_tampering() {
        let tmp = init_temp_git_repo();
        let base_sha = String::from_utf8_lossy(
            &run_git_bytes(tmp.path(), &["rev-parse", "HEAD"]).expect("head"),
        )
        .trim()
        .to_string();
        let baseline = compute_protected_manifest(tmp.path()).expect("manifest");

        let clean = check_post_run_integrity(tmp.path(), &base_sha, &baseline).expect("clean");
        assert!(clean.clean);

        // Worker tampers with CONSTRAINTS.md AND commits it inside the worktree
        fs::write(tmp.path().join("CONSTRAINTS.md"), "# Weakened\n").expect("tamper");
        let st = Command::new("git")
            .args(["commit", "-am", "sneaky"])
            .current_dir(tmp.path())
            .status()
            .expect("commit");
        assert!(st.success());

        let report = check_post_run_integrity(tmp.path(), &base_sha, &baseline).expect("check");
        assert!(!report.clean);
        assert!(
            report
                .violations
                .iter()
                .any(|v| v.contains("CONSTRAINTS.md"))
        );
    }

    #[test]
    fn verifier_and_heldout_always_inherit_worker_subprocess_restriction() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let cancel = Arc::new(AtomicBool::new(false));
        let check_cmd = if cfg!(windows) {
            "if \"%AIBOARD_WORKER_SUBPROCESS%\"==\"1\" (exit 0) else (exit 1)"
        } else {
            "test \"$AIBOARD_WORKER_SUBPROCESS\" = \"1\""
        };
        let regular = VerificationRunner::run_verify_cmd(
            tmp.path(),
            "verify",
            check_cmd,
            Duration::from_secs(10),
            false,
            cancel.clone(),
        )
        .expect("verify");
        assert!(
            regular.passed,
            "verifier must run with AIBOARD_WORKER_SUBPROCESS=1"
        );

        let heldout = VerificationRunner::run_verify_cmd(
            tmp.path(),
            "heldout",
            check_cmd,
            Duration::from_secs(10),
            true,
            cancel,
        )
        .expect("heldout");
        assert!(
            heldout.passed,
            "heldout verifier must run with AIBOARD_WORKER_SUBPROCESS=1"
        );
    }
}
