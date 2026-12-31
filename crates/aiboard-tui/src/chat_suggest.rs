//! Slash-command (`/`) and file-mention (`@`) autocomplete suggestions for the Chat composer.

use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuggestKind {
    Command,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub kind: SuggestKind,
    /// Display/inserted value (e.g. `/plan` or `src/main.rs`).
    pub value: String,
    /// Short description shown beside the suggestion.
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSuggest {
    pub kind: SuggestKind,
    /// Char index where the trigger (`/` or `@`) begins in `input_buffer`.
    pub start_char: usize,
    /// Char index of the caret where the token ends.
    pub end_char: usize,
    pub query: String,
    pub items: Vec<Suggestion>,
}

const SLASH_COMMANDS: &[(&str, &str)] = &[
    ("/plan", "Draft or manage a step-by-step plan"),
    ("/task", "Create a new Backlog task"),
    ("/goal", "Create a Goal-Driven RSI loop"),
    ("/goals", "List project goals"),
    ("/term", "Run a background terminal command"),
    ("/subagent", "Spawn a background sub-agent"),
    ("/jobs", "List background jobs in this thread"),
    ("/kill", "Stop a running background job"),
    ("/routing", "Configure automatic provider fallback"),
    ("/remember", "Save a durable lesson to Graph Memory"),
    ("/memory", "Query Graph Memory or list hubs"),
    ("/project", "Switch active project"),
    ("/retro", "Run RSI Retrospective engine"),
    ("/status", "Show project & board status"),
    ("/help", "Show all Chat commands"),
];

const MAX_SUGGESTIONS: usize = 8;
const MAX_INDEXED_FILES: usize = 2000;
const MAX_WALK_DEPTH: usize = 6;

/// Collects project-relative file paths (sorted, bounded, skipping build/VCS dirs and escaping symlinks).
pub fn collect_project_files(root: &Path) -> Vec<String> {
    let Ok(canon_root) = fs::canonicalize(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    walk_files(&canon_root, &canon_root, 0, &mut out);
    out.sort_by_key(|p| p.to_ascii_lowercase());
    out
}

fn walk_files(canon_root: &Path, dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_WALK_DEPTH || out.len() >= MAX_INDEXED_FILES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if out.len() >= MAX_INDEXED_FILES {
            break;
        }
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if matches!(
            name,
            ".git" | ".aiboard" | "target" | "node_modules" | ".DS_Store" | "dist" | "build"
        ) {
            continue;
        }
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            continue;
        }
        if path.is_dir() {
            walk_files(canon_root, &path, depth + 1, out);
        } else if let Ok(rel) = path.strip_prefix(canon_root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Computes active `/` command or `@` file suggestions for the composer text and caret char index.
pub fn compute_suggestions(
    text: &str,
    cursor_char: usize,
    project_files: &[String],
) -> Option<ActiveSuggest> {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor_char.min(chars.len());
    let before = &chars[..cursor];

    // 1. Slash-command trigger: starts at index 0 with `/` and contains no whitespace before caret.
    if before.first() == Some(&'/') && !before.iter().any(|c| c.is_whitespace()) {
        let token: String = before.iter().collect();
        let needle = token.to_ascii_lowercase();
        let items: Vec<Suggestion> = SLASH_COMMANDS
            .iter()
            .filter(|(cmd, desc)| {
                cmd.to_ascii_lowercase().starts_with(&needle)
                    || (needle.len() > 1
                        && desc
                            .to_ascii_lowercase()
                            .contains(needle.trim_start_matches('/')))
            })
            .take(MAX_SUGGESTIONS)
            .map(|(cmd, desc)| Suggestion {
                kind: SuggestKind::Command,
                value: (*cmd).to_string(),
                detail: (*desc).to_string(),
            })
            .collect();
        if !items.is_empty() {
            return Some(ActiveSuggest {
                kind: SuggestKind::Command,
                start_char: 0,
                end_char: cursor,
                query: token,
                items,
            });
        }
    }

    // 2. File-mention trigger: scan backwards from caret for `@` preceded by start-of-input or whitespace.
    let mut i = cursor;
    while i > 0 {
        let ch = chars[i - 1];
        if ch.is_whitespace() {
            break;
        }
        if ch == '@' {
            let preceded_ok = i == 1 || chars[i - 2].is_whitespace();
            if preceded_ok {
                let query: String = chars[i..cursor].iter().collect();
                let needle = query.to_ascii_lowercase();
                let mut scored: Vec<(u8, &String)> = project_files
                    .iter()
                    .filter_map(|rel| {
                        let lower = rel.to_ascii_lowercase();
                        if needle.is_empty() {
                            return Some((1, rel));
                        }
                        let file_name = lower.rsplit('/').next().unwrap_or(&lower);
                        if file_name.starts_with(&needle) {
                            Some((0, rel))
                        } else if lower.contains(&needle) {
                            Some((1, rel))
                        } else {
                            None
                        }
                    })
                    .collect();
                scored.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.len().cmp(&b.1.len())));
                let items: Vec<Suggestion> = scored
                    .into_iter()
                    .take(MAX_SUGGESTIONS)
                    .map(|(_, rel)| Suggestion {
                        kind: SuggestKind::File,
                        value: rel.clone(),
                        detail: "Attach & reference file".to_string(),
                    })
                    .collect();
                if !items.is_empty() {
                    return Some(ActiveSuggest {
                        kind: SuggestKind::File,
                        start_char: i - 1,
                        end_char: cursor,
                        query,
                        items,
                    });
                }
            }
            break;
        }
        i -= 1;
    }

    None
}

/// Applies the chosen suggestion into `text`, returning `(new_text, new_cursor_char, attached_file)`.
pub fn apply_suggestion(
    text: &str,
    active: &ActiveSuggest,
    selected_idx: usize,
) -> Option<(String, usize, Option<String>)> {
    let item = active.items.get(selected_idx)?;
    let chars: Vec<char> = text.chars().collect();
    let start = active.start_char.min(chars.len());
    let end = active.end_char.min(chars.len());
    let prefix: String = chars[..start].iter().collect();
    let suffix: String = chars[end..].iter().collect();

    let (inserted, attached) = match item.kind {
        SuggestKind::Command => (format!("{} ", item.value), None),
        SuggestKind::File => (format!("@{} ", item.value), Some(item.value.clone())),
    };
    let new_cursor = prefix.chars().count() + inserted.chars().count();
    let new_text = format!("{prefix}{inserted}{suffix}");
    Some((new_text, new_cursor, attached))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slash_command_suggestions_filter_and_apply() {
        let files = vec!["src/main.rs".to_string()];
        let active = compute_suggestions("/pl", 3, &files).expect("suggest");
        assert_eq!(active.kind, SuggestKind::Command);
        assert_eq!(active.items[0].value, "/plan");

        let (text, cursor, attached) = apply_suggestion("/pl", &active, 0).expect("apply");
        assert_eq!(text, "/plan ");
        assert_eq!(cursor, 6);
        assert_eq!(attached, None);

        // Once a space is typed, slash popup closes so Enter sends normally
        assert!(compute_suggestions("/plan add auth", 14, &files).is_none());
    }

    #[test]
    fn file_mention_suggestions_work_with_thai_prefix_and_attach_file() {
        let files = vec![
            "README.md".to_string(),
            "crates/aiboard-tui/src/app.rs".to_string(),
            "crates/aiboard-tui/src/ui.rs".to_string(),
        ];
        let draft = "ช่วยดูไฟล์ @ui";
        let caret = draft.chars().count();
        let active = compute_suggestions(draft, caret, &files).expect("file suggest");
        assert_eq!(active.kind, SuggestKind::File);
        assert_eq!(active.items[0].value, "crates/aiboard-tui/src/ui.rs");

        let (text, cursor, attached) = apply_suggestion(draft, &active, 0).expect("apply");
        assert_eq!(text, "ช่วยดูไฟล์ @crates/aiboard-tui/src/ui.rs ");
        assert_eq!(cursor, text.chars().count());
        assert_eq!(attached.as_deref(), Some("crates/aiboard-tui/src/ui.rs"));
    }
}
