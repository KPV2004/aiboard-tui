use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use aiboard_core::{new_id, resolve_attachment_path};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardPayload {
    Files(Vec<String>),
    Text(String),
    Empty,
}

/// Inspects the OS clipboard (macOS: Finder file URL -> PNG/TIFF image -> plain text;
/// Linux/Windows: plain text / file path fallback).
/// Saved clipboard images are written under `<project_root>/.aiboard/attachments/`.
pub fn read_clipboard(project_root: &Path) -> Result<ClipboardPayload, String> {
    #[cfg(target_os = "macos")]
    {
        // 1. Check if clipboard holds a copied Finder file (`«class furl»`)
        if let Some(file_path) = try_read_macos_finder_file()
            && resolve_attachment_path(project_root, &file_path).is_some()
        {
            return Ok(ClipboardPayload::Files(vec![file_path]));
        }

        // 2. Check if clipboard holds an image (PNG or TIFF) and save it as a `.png` attachment
        if let Some(saved_rel) = try_save_macos_clipboard_image(project_root)? {
            return Ok(ClipboardPayload::Files(vec![saved_rel]));
        }
    }

    // 3. Fall back to plain text clipboard, detecting if the pasted text is a file path
    if let Some(text) = try_read_os_text() {
        let paths = extract_existing_paths(project_root, &text);
        if !paths.is_empty() {
            return Ok(ClipboardPayload::Files(paths));
        }
        if !text.is_empty() {
            return Ok(ClipboardPayload::Text(text));
        }
    }

    Ok(ClipboardPayload::Empty)
}

/// Parses pasted text (e.g. from `Cmd+V` or Finder drag-and-drop into terminal) to see if
/// every non-empty line/token is an existing file path on disk.
pub fn extract_existing_paths(project_root: &Path, pasted: &str) -> Vec<String> {
    let trimmed = pasted.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // Single path (possibly shell-escaped or quoted by terminal drag-and-drop)
    let unescaped = unescape_shell_path(trimmed);
    if resolve_attachment_path(project_root, &unescaped).is_some() {
        return vec![unescaped];
    }

    // Multi-line list of paths
    let mut found = Vec::new();
    let lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() > 1 {
        for line in &lines {
            let candidate = unescape_shell_path(line);
            if resolve_attachment_path(project_root, &candidate).is_some() {
                found.push(candidate);
            } else {
                return Vec::new();
            }
        }
    }
    found
}

fn unescape_shell_path(raw: &str) -> String {
    let s = raw.trim().trim_matches('\'').trim_matches('"');
    s.replace("\\ ", " ")
}

#[cfg(target_os = "macos")]
fn try_read_macos_finder_file() -> Option<String> {
    let out = Command::new("osascript")
        .args(["-e", "POSIX path of (the clipboard as «class furl»)"])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!path.is_empty()).then_some(path)
}

#[cfg(target_os = "macos")]
fn try_save_macos_clipboard_image(project_root: &Path) -> Result<Option<String>, String> {
    let info_out = Command::new("osascript")
        .args(["-e", "clipboard info"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    if !info_out.status.success() {
        return Ok(None);
    }
    let info = String::from_utf8_lossy(&info_out.stdout);
    let has_png = info.contains("«class PNGf»");
    let has_tiff = info.contains("TIFF picture");
    if !has_png && !has_tiff {
        return Ok(None);
    }

    let attach_dir = project_root.join(".aiboard/attachments");
    fs::create_dir_all(&attach_dir).map_err(|e| e.to_string())?;

    let base_name = new_id("clip");
    let png_path = attach_dir.join(format!("{base_name}.png"));

    if has_png {
        let script = format!(
            "set outFile to open for access POSIX file \"{}\" with write permission\n\
             set eof of outFile to 0\n\
             write (the clipboard as «class PNGf») to outFile\n\
             close access outFile",
            png_path.to_string_lossy().replace('"', "\\\"")
        );
        let out = Command::new("osascript")
            .args(["-e", &script])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
    } else {
        let tiff_path = attach_dir.join(format!("{base_name}.tiff"));
        let script = format!(
            "set outFile to open for access POSIX file \"{}\" with write permission\n\
             set eof of outFile to 0\n\
             write (the clipboard as TIFF picture) to outFile\n\
             close access outFile",
            tiff_path.to_string_lossy().replace('"', "\\\"")
        );
        let out = Command::new("osascript")
            .args(["-e", &script])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
        }
        let conv = Command::new("sips")
            .args([
                "-s",
                "format",
                "png",
                &tiff_path.to_string_lossy(),
                "--out",
                &png_path.to_string_lossy(),
            ])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        let _ = fs::remove_file(&tiff_path);
        if !conv.status.success() {
            return Err(String::from_utf8_lossy(&conv.stderr).trim().to_string());
        }
    }

    Ok(Some(format!(".aiboard/attachments/{base_name}.png")))
}

fn try_read_os_text() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("pbpaste").stdin(Stdio::null()).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        (!text.is_empty()).then_some(text)
    }
    #[cfg(target_os = "windows")]
    {
        let out = Command::new("powershell")
            .args(["-NoProfile", "-Command", "Get-Clipboard"])
            .stdin(Stdio::null())
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout)
            .trim_end_matches(&['\r', '\n'][..])
            .to_string();
        (!text.is_empty()).then_some(text)
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        for (prog, args) in [
            ("wl-paste", &["--no-newline"][..]),
            ("xclip", &["-selection", "clipboard", "-o"][..]),
            ("xsel", &["--clipboard", "--output"][..]),
        ] {
            if let Ok(out) = Command::new(prog).args(args).stdin(Stdio::null()).output()
                && out.status.success()
            {
                let text = String::from_utf8_lossy(&out.stdout).to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
        }
        None
    }
}

/// Copies plain text to the OS clipboard (macOS: `pbcopy`, Windows: `clip`,
/// Linux: `wl-copy` / `xclip` / `xsel`).
pub fn write_clipboard_text(text: &str) -> Result<(), String> {
    use std::io::Write;

    #[cfg(target_os = "macos")]
    let candidates: &[(&str, &[&str])] = &[("pbcopy", &[])];
    #[cfg(target_os = "windows")]
    let candidates: &[(&str, &[&str])] = &[("clip", &[])];
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    let candidates: &[(&str, &[&str])] = &[
        ("wl-copy", &[]),
        ("xclip", &["-selection", "clipboard"]),
        ("xsel", &["--clipboard", "--input"]),
    ];

    let mut last_err = "no clipboard utility found".to_string();
    for (prog, args) in candidates {
        match Command::new(prog)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(mut child) => {
                if let Some(mut stdin) = child.stdin.take()
                    && let Err(err) = stdin.write_all(text.as_bytes())
                {
                    last_err = err.to_string();
                    continue;
                }
                match child.wait() {
                    Ok(status) if status.success() => return Ok(()),
                    Ok(status) => last_err = format!("{prog} exited with {status}"),
                    Err(err) => last_err = err.to_string(),
                }
            }
            Err(err) => last_err = err.to_string(),
        }
    }
    Err(last_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn extracts_existing_single_and_escaped_file_paths() {
        let tmp = TempDir::new().expect("tempdir");
        let file = tmp.path().join("my shot.png");
        fs::write(&file, b"fake-png").expect("write");

        let escaped = format!("{}/my\\ shot.png", tmp.path().display());
        let found = extract_existing_paths(tmp.path(), &escaped);
        assert_eq!(found.len(), 1);
        assert!(found[0].ends_with("my shot.png"));

        let not_a_path = extract_existing_paths(tmp.path(), "just normal chat text");
        assert!(not_a_path.is_empty());
    }
}
