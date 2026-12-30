use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::NamedTempFile;

use crate::diff_view::{DiffViewState, ParsedDiff};

const MAX_EDITABLE_BYTES: u64 = 512 * 1024;
const MAX_UNDO_HISTORY: usize = 100;

#[derive(Debug, Clone)]
struct EditorSnapshot {
    lines: Vec<String>,
    cursor_row: usize,
    cursor_col: usize,
}

#[derive(Debug, Default)]
pub struct CodeEditor {
    pub file_path: Option<PathBuf>,
    pub rel_path: String,
    pub lines: Vec<String>,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub scroll_row: usize,
    pub dirty: bool,
    pub editing: bool,
    pub show_diff: bool,
    pub read_only_notice: Option<String>,
    pub file_diff_parsed: ParsedDiff,
    pub file_diff_state: DiffViewState,
    undo_stack: Vec<EditorSnapshot>,
    redo_stack: Vec<EditorSnapshot>,
}

impl CodeEditor {
    pub fn open_file(&mut self, project_root: &Path, abs_path: &Path) -> Result<(), String> {
        let canon_root = fs::canonicalize(project_root).map_err(|e| e.to_string())?;
        let canon_file = fs::canonicalize(abs_path).map_err(|e| e.to_string())?;
        if !canon_file.starts_with(&canon_root) {
            return Err("Refused to open file outside active project root".to_string());
        }
        let rel = canon_file
            .strip_prefix(&canon_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_else(|_| canon_file.display().to_string());

        let meta = fs::metadata(&canon_file).map_err(|e| e.to_string())?;
        self.file_path = Some(canon_file.clone());
        self.rel_path = rel.clone();
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.scroll_row = 0;
        self.dirty = false;
        self.editing = false;
        self.show_diff = false;
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.refresh_file_diff(&canon_root);

        if meta.len() > MAX_EDITABLE_BYTES {
            self.lines.clear();
            self.read_only_notice = Some(format!(
                "File is too large for built-in viewer ({} KB > 512 KB). Press E to open in external $EDITOR.",
                meta.len() / 1024
            ));
            return Ok(());
        }

        let bytes = fs::read(&canon_file).map_err(|e| e.to_string())?;
        if bytes.contains(&0) {
            self.lines.clear();
            self.read_only_notice =
                Some("Binary file cannot be edited in-app. Press E for external editor.".into());
            return Ok(());
        }
        let text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(_) => {
                self.lines.clear();
                self.read_only_notice = Some(
                    "Non-UTF-8 file cannot be edited in-app. Press E for external editor.".into(),
                );
                return Ok(());
            }
        };

        self.read_only_notice = None;
        let mut loaded: Vec<String> = text
            .lines()
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect();
        if loaded.is_empty() {
            loaded.push(String::new());
        }
        self.lines = loaded;
        Ok(())
    }

    pub fn refresh_file_diff(&mut self, project_root: &Path) {
        if self.rel_path.is_empty() {
            self.file_diff_parsed = ParsedDiff::default();
            return;
        }
        let patch = Command::new("git")
            .args(["diff", "--no-color", "HEAD", "--", &self.rel_path])
            .current_dir(project_root)
            .stdin(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
            .unwrap_or_default();
        self.file_diff_parsed = ParsedDiff::parse(&patch);
        self.file_diff_state.reset();
    }

    pub fn can_edit(&self) -> bool {
        self.file_path.is_some() && self.read_only_notice.is_none()
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(EditorSnapshot {
            lines: self.lines.clone(),
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        });
        if self.undo_stack.len() > MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(EditorSnapshot {
            lines: self.lines.clone(),
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        });
        self.lines = prev.lines;
        self.cursor_row = prev.cursor_row;
        self.cursor_col = prev.cursor_col;
        self.dirty = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(EditorSnapshot {
            lines: self.lines.clone(),
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        });
        self.lines = next.lines;
        self.cursor_row = next.cursor_row;
        self.cursor_col = next.cursor_col;
        self.dirty = true;
        true
    }

    pub fn insert_char(&mut self, ch: char) {
        if !self.can_edit() {
            return;
        }
        self.ensure_non_empty();
        self.push_undo();
        let line = &mut self.lines[self.cursor_row];
        let byte_idx = char_to_byte_idx(line, self.cursor_col);
        line.insert(byte_idx, ch);
        self.cursor_col += 1;
        self.dirty = true;
    }

    pub fn insert_str(&mut self, text: &str) {
        if !self.can_edit() || text.is_empty() {
            return;
        }
        self.ensure_non_empty();
        self.push_undo();
        for ch in text.chars() {
            if ch == '\r' {
                continue;
            }
            if ch == '\n' {
                let line = &mut self.lines[self.cursor_row];
                let byte_idx = char_to_byte_idx(line, self.cursor_col);
                let tail = line.split_off(byte_idx);
                self.cursor_row += 1;
                self.lines.insert(self.cursor_row, tail);
                self.cursor_col = 0;
            } else {
                let line = &mut self.lines[self.cursor_row];
                let byte_idx = char_to_byte_idx(line, self.cursor_col);
                line.insert(byte_idx, ch);
                self.cursor_col += 1;
            }
        }
        self.dirty = true;
    }

    pub fn insert_newline(&mut self) {
        if !self.can_edit() {
            return;
        }
        self.ensure_non_empty();
        self.push_undo();
        let line = &mut self.lines[self.cursor_row];
        let byte_idx = char_to_byte_idx(line, self.cursor_col);
        let tail = line.split_off(byte_idx);
        self.cursor_row += 1;
        self.lines.insert(self.cursor_row, tail);
        self.cursor_col = 0;
        self.dirty = true;
    }

    pub fn backspace(&mut self) {
        if !self.can_edit() {
            return;
        }
        self.ensure_non_empty();
        if self.cursor_col > 0 {
            self.push_undo();
            let line = &mut self.lines[self.cursor_row];
            let end_b = char_to_byte_idx(line, self.cursor_col);
            let start_b = char_to_byte_idx(line, self.cursor_col - 1);
            line.replace_range(start_b..end_b, "");
            self.cursor_col -= 1;
            self.dirty = true;
        } else if self.cursor_row > 0 {
            self.push_undo();
            let current = self.lines.remove(self.cursor_row);
            self.cursor_row -= 1;
            let prev_len = self.lines[self.cursor_row].chars().count();
            self.lines[self.cursor_row].push_str(&current);
            self.cursor_col = prev_len;
            self.dirty = true;
        }
    }

    pub fn delete_forward(&mut self) {
        if !self.can_edit() {
            return;
        }
        self.ensure_non_empty();
        let cur_len = self.lines[self.cursor_row].chars().count();
        if self.cursor_col < cur_len {
            self.push_undo();
            let line = &mut self.lines[self.cursor_row];
            let start_b = char_to_byte_idx(line, self.cursor_col);
            let end_b = char_to_byte_idx(line, self.cursor_col + 1);
            line.replace_range(start_b..end_b, "");
            self.dirty = true;
        } else if self.cursor_row + 1 < self.lines.len() {
            self.push_undo();
            let next = self.lines.remove(self.cursor_row + 1);
            self.lines[self.cursor_row].push_str(&next);
            self.dirty = true;
        }
    }

    pub fn move_up(&mut self) {
        if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.clamp_col();
        }
    }

    pub fn move_down(&mut self) {
        if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.clamp_col();
        }
    }

    pub fn move_left(&mut self) {
        if self.cursor_col > 0 {
            self.cursor_col -= 1;
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
            self.cursor_col = self.lines[self.cursor_row].chars().count();
        }
    }

    pub fn move_right(&mut self) {
        if self.lines.is_empty() {
            return;
        }
        let len = self.lines[self.cursor_row].chars().count();
        if self.cursor_col < len {
            self.cursor_col += 1;
        } else if self.cursor_row + 1 < self.lines.len() {
            self.cursor_row += 1;
            self.cursor_col = 0;
        }
    }

    pub fn move_home(&mut self) {
        self.cursor_col = 0;
    }

    pub fn move_end(&mut self) {
        if let Some(line) = self.lines.get(self.cursor_row) {
            self.cursor_col = line.chars().count();
        }
    }

    pub fn ensure_cursor_visible(&mut self, viewport_rows: usize) {
        let vh = viewport_rows.max(1);
        if self.cursor_row < self.scroll_row {
            self.scroll_row = self.cursor_row;
        } else if self.cursor_row >= self.scroll_row + vh {
            self.scroll_row = self.cursor_row + 1 - vh;
        }
    }

    pub fn save(&mut self, project_root: &Path) -> Result<String, String> {
        let Some(target) = self.file_path.clone() else {
            return Err("No file open".to_string());
        };
        let canon_root = fs::canonicalize(project_root).map_err(|e| e.to_string())?;
        let canon_target = fs::canonicalize(&target).map_err(|e| e.to_string())?;
        if !canon_target.starts_with(&canon_root) {
            return Err("Refused to save outside active project root".to_string());
        }
        if let Ok(meta) = fs::symlink_metadata(&target)
            && meta.file_type().is_symlink()
        {
            return Err("Refused to overwrite symlink target".to_string());
        }
        let rel = canon_target
            .strip_prefix(&canon_root)
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if is_protected_editor_path(&rel) {
            return Err(format!("Refused to modify protected path `{rel}`"));
        }

        let parent = canon_target
            .parent()
            .ok_or_else(|| "Target has no parent directory".to_string())?;
        let mut content = self.lines.join("\n");
        content.push('\n');

        let mut tmp = NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        tmp.write_all(content.as_bytes())
            .map_err(|e| e.to_string())?;
        tmp.flush().map_err(|e| e.to_string())?;
        tmp.persist(&canon_target)
            .map_err(|e| e.error.to_string())?;

        self.dirty = false;
        self.refresh_file_diff(&canon_root);
        Ok(format!("Saved `{}`", self.rel_path))
    }

    fn ensure_non_empty(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(String::new());
            self.cursor_row = 0;
            self.cursor_col = 0;
        }
    }

    fn clamp_col(&mut self) {
        if let Some(line) = self.lines.get(self.cursor_row) {
            self.cursor_col = self.cursor_col.min(line.chars().count());
        } else {
            self.cursor_col = 0;
        }
    }
}

fn is_protected_editor_path(rel: &str) -> bool {
    let low = rel.trim_start_matches("./").to_ascii_lowercase();
    low == ".aiboard/harness"
        || low.starts_with(".aiboard/harness/")
        || low == ".git"
        || low.starts_with(".git/")
}

fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map_or(s.len(), |(byte_idx, _)| byte_idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn edits_undoes_redoes_saves_atomically_and_blocks_protected_paths() {
        let tmp = TempDir::new().expect("tempdir");
        let file = tmp.path().join("hello.rs");
        fs::write(&file, "fn main() {}\n").expect("write");

        let mut ed = CodeEditor::default();
        ed.open_file(tmp.path(), &file).expect("open");
        assert!(ed.can_edit());
        assert_eq!(ed.lines, vec!["fn main() {}"]);

        ed.move_end();
        ed.insert_newline();
        ed.insert_str("// edited");
        assert!(ed.dirty);
        assert_eq!(ed.lines, vec!["fn main() {}", "// edited"]);

        assert!(ed.undo());
        assert_eq!(ed.lines, vec!["fn main() {}", ""]);
        assert!(ed.redo());
        assert_eq!(ed.lines, vec!["fn main() {}", "// edited"]);

        let msg = ed.save(tmp.path()).expect("save");
        assert!(msg.contains("hello.rs"));
        assert!(!ed.dirty);
        assert_eq!(
            fs::read_to_string(&file).expect("read"),
            "fn main() {}\n// edited\n"
        );

        // Protected `.aiboard/harness/` path is rejected on save
        let harness_dir = tmp.path().join(".aiboard/harness");
        fs::create_dir_all(&harness_dir).expect("harness");
        let protected = harness_dir.join("rules.md");
        fs::write(&protected, "safe\n").expect("write protected");
        ed.open_file(tmp.path(), &protected)
            .expect("open protected");
        ed.insert_char('x');
        assert!(ed.save(tmp.path()).is_err());
    }
}
