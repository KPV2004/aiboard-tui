use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MAX_VISIBLE_ENTRIES: usize = 1_500;
const MAX_FILTER_DEPTH: usize = 6;
const MAX_FILTER_RESULTS: usize = 400;
const MAX_GREP_FILE_BYTES: u64 = 512 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrepMatch {
    pub rel_path: String,
    pub line_no: usize,
    pub snippet: String,
}

/// Pure-Rust bounded project-wide case-insensitive text search (skips `.git`, `.aiboard`,
/// `target`, `node_modules`, binaries, >512 KB files, and symlinks escaping `root`).
pub fn grep_project(root: &Path, query: &str, max_results: usize) -> Vec<GrepMatch> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() || max_results == 0 {
        return Vec::new();
    }
    let Ok(canon_root) = fs::canonicalize(root) else {
        return Vec::new();
    };
    let mut results = Vec::new();
    grep_dir(
        &canon_root,
        &canon_root,
        0,
        &needle,
        max_results,
        &mut results,
    );
    results
}

fn grep_dir(
    canon_root: &Path,
    dir: &Path,
    depth: usize,
    needle: &str,
    max_results: usize,
    out: &mut Vec<GrepMatch>,
) {
    if depth > MAX_FILTER_DEPTH || out.len() >= max_results {
        return;
    }
    for (path, _name, is_dir) in read_sorted_children(canon_root, dir) {
        if out.len() >= max_results {
            break;
        }
        if is_dir {
            if fs::symlink_metadata(&path)
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false)
            {
                continue;
            }
            grep_dir(canon_root, &path, depth + 1, needle, max_results, out);
            continue;
        }
        let Ok(meta) = fs::metadata(&path) else {
            continue;
        };
        if meta.len() > MAX_GREP_FILE_BYTES {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        if bytes.contains(&0) {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let Ok(rel) = path.strip_prefix(canon_root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        for (idx, line) in text.lines().enumerate() {
            if out.len() >= max_results {
                break;
            }
            if line.to_ascii_lowercase().contains(needle) {
                let snippet: String = line.trim().chars().take(100).collect();
                out.push(GrepMatch {
                    rel_path: rel_str.clone(),
                    line_no: idx + 1,
                    snippet,
                });
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeEntry {
    pub rel_path: String,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
    pub git_badge: Option<char>,
}

#[derive(Debug, Default)]
pub struct ProjectFileTree {
    pub root: PathBuf,
    pub expanded: BTreeSet<String>,
    pub entries: Vec<TreeEntry>,
    pub selected: usize,
    pub scroll: usize,
    pub filter: String,
    git_status: HashMap<String, char>,
}

impl ProjectFileTree {
    pub fn refresh(&mut self, root: &Path) {
        if self.root != root {
            self.root = root.to_path_buf();
            self.expanded.clear();
            self.selected = 0;
            self.scroll = 0;
            self.filter.clear();
        }
        self.git_status = load_git_status_map(root);
        self.rebuild_entries();
    }

    pub fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.selected = 0;
        self.scroll = 0;
        self.rebuild_entries();
    }

    pub fn rebuild_entries(&mut self) {
        self.entries.clear();
        let Ok(canon_root) = fs::canonicalize(&self.root) else {
            return;
        };
        let needle = self.filter.trim().to_ascii_lowercase();
        if needle.is_empty() {
            self.walk_expanded(&canon_root, &canon_root, 0);
        } else {
            self.walk_filtered(&canon_root, &canon_root, 0, &needle);
        }
        if !self.entries.is_empty() {
            self.selected = self.selected.min(self.entries.len() - 1);
        } else {
            self.selected = 0;
        }
    }

    fn walk_expanded(&mut self, canon_root: &Path, dir: &Path, depth: usize) {
        if self.entries.len() >= MAX_VISIBLE_ENTRIES {
            return;
        }
        let mut children = read_sorted_children(canon_root, dir);
        for (path, name, is_dir) in children.drain(..) {
            if self.entries.len() >= MAX_VISIBLE_ENTRIES {
                break;
            }
            let Ok(rel) = path.strip_prefix(canon_root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let expanded = is_dir && self.expanded.contains(&rel_str);
            let git_badge = self.git_status.get(&rel_str).copied();
            self.entries.push(TreeEntry {
                rel_path: rel_str.clone(),
                name,
                depth,
                is_dir,
                expanded,
                git_badge,
            });
            if expanded {
                self.walk_expanded(canon_root, &path, depth + 1);
            }
        }
    }

    fn walk_filtered(&mut self, canon_root: &Path, dir: &Path, depth: usize, needle: &str) {
        if depth > MAX_FILTER_DEPTH || self.entries.len() >= MAX_FILTER_RESULTS {
            return;
        }
        for (path, _name, is_dir) in read_sorted_children(canon_root, dir) {
            if self.entries.len() >= MAX_FILTER_RESULTS {
                break;
            }
            let Ok(rel) = path.strip_prefix(canon_root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            if rel_str.to_ascii_lowercase().contains(needle) {
                let git_badge = self.git_status.get(&rel_str).copied();
                self.entries.push(TreeEntry {
                    rel_path: rel_str.clone(),
                    name: rel_str.clone(),
                    depth: 0,
                    is_dir,
                    expanded: false,
                    git_badge,
                });
            }
            if is_dir {
                self.walk_filtered(canon_root, &path, depth + 1, needle);
            }
        }
    }

    pub fn select_next(&mut self) {
        if self.selected + 1 < self.entries.len() {
            self.selected += 1;
        }
    }

    pub fn select_prev(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    /// Expands/collapses a directory, or returns the safe canonical path if a file is selected.
    pub fn activate_selected(&mut self) -> Option<PathBuf> {
        let entry = self.entries.get(self.selected)?.clone();
        if entry.is_dir {
            if self.expanded.contains(&entry.rel_path) {
                self.expanded.remove(&entry.rel_path);
            } else {
                self.expanded.insert(entry.rel_path);
            }
            self.rebuild_entries();
            None
        } else {
            self.safe_abs_path(&entry.rel_path)
        }
    }

    pub fn collapse_or_parent(&mut self) {
        let Some(entry) = self.entries.get(self.selected).cloned() else {
            return;
        };
        if entry.is_dir && self.expanded.contains(&entry.rel_path) {
            self.expanded.remove(&entry.rel_path);
            self.rebuild_entries();
            return;
        }
        if let Some((parent, _)) = entry.rel_path.rsplit_once('/')
            && let Some(idx) = self.entries.iter().position(|e| e.rel_path == parent)
        {
            self.selected = idx;
        }
    }

    pub fn selected_file_path(&self) -> Option<PathBuf> {
        let entry = self.entries.get(self.selected)?;
        if entry.is_dir {
            return None;
        }
        self.safe_abs_path(&entry.rel_path)
    }

    pub fn safe_abs_path(&self, rel_path: &str) -> Option<PathBuf> {
        let canon_root = fs::canonicalize(&self.root).ok()?;
        let candidate = canon_root.join(rel_path);
        if is_symlink_or_escapes(&canon_root, &candidate) {
            return None;
        }
        let canon = fs::canonicalize(&candidate).ok()?;
        canon.starts_with(&canon_root).then_some(canon)
    }
}

fn should_skip_name(name: &str, rel_from_root: Option<&str>) -> bool {
    if matches!(
        name,
        ".git" | ".aiboard" | "target" | "node_modules" | ".DS_Store"
    ) {
        return true;
    }
    if let Some(rel) = rel_from_root
        && (rel == ".aiboard/worktrees" || rel.starts_with(".aiboard/worktrees/"))
    {
        return true;
    }
    false
}

fn is_symlink_or_escapes(canon_root: &Path, path: &Path) -> bool {
    if let Ok(meta) = fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        let Ok(resolved) = fs::canonicalize(path) else {
            return true;
        };
        return !resolved.starts_with(canon_root);
    }
    false
}

fn read_sorted_children(canon_root: &Path, dir: &Path) -> Vec<(PathBuf, String, bool)> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let rel_str = path
            .strip_prefix(canon_root)
            .ok()
            .map(|r| r.to_string_lossy().replace('\\', "/"));
        if should_skip_name(name, rel_str.as_deref()) {
            continue;
        }
        if is_symlink_or_escapes(canon_root, &path) {
            continue;
        }
        let name_owned = name.to_string();
        let is_dir = path.is_dir();
        items.push((path, name_owned, is_dir));
    }
    items.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then_with(|| a.1.to_ascii_lowercase().cmp(&b.1.to_ascii_lowercase()))
    });
    items
}

fn load_git_status_map(root: &Path) -> HashMap<String, char> {
    let mut map = HashMap::new();
    let Ok(out) = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .current_dir(root)
        .stdin(Stdio::null())
        .output()
    else {
        return map;
    };
    if !out.status.success() {
        return map;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if line.len() < 4 {
            continue;
        }
        let status_bytes = &line.as_bytes()[..2];
        let badge = if status_bytes == b"??" {
            '?'
        } else if status_bytes.contains(&b'A') {
            'A'
        } else if status_bytes.contains(&b'D') {
            'D'
        } else {
            'M'
        };
        let raw_path = line[3..].trim();
        let target_path = raw_path
            .rsplit_once(" -> ")
            .map_or(raw_path, |(_, new_p)| new_p);
        let rel = target_path
            .trim_matches('"')
            .trim_end_matches('/')
            .replace('\\', "/");
        if !rel.is_empty() {
            map.insert(rel, badge);
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn builds_tree_expands_collapses_filters_and_blocks_symlink_escapes() {
        let tmp = TempDir::new().expect("tempdir");
        let outside = TempDir::new().expect("outside");
        fs::create_dir_all(tmp.path().join("src")).expect("src");
        fs::create_dir_all(tmp.path().join("target")).expect("target");
        fs::write(tmp.path().join("src/main.rs"), "fn main() {}\n").expect("main");
        fs::write(tmp.path().join("README.md"), "# Hi\n").expect("readme");
        fs::write(outside.path().join("secret.txt"), "top-secret").expect("secret");
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            outside.path().join("secret.txt"),
            tmp.path().join("escape.txt"),
        )
        .expect("symlink");

        let mut tree = ProjectFileTree::default();
        tree.refresh(tmp.path());

        // `target/` and escaping symlink must NOT appear; dirs sort before files
        assert!(!tree.entries.iter().any(|e| e.name == "target"));
        assert!(!tree.entries.iter().any(|e| e.name == "escape.txt"));
        assert_eq!(tree.entries[0].name, "src");
        assert!(tree.entries[0].is_dir);

        // Expand `src`
        assert!(tree.activate_selected().is_none());
        assert!(tree.entries.iter().any(|e| e.rel_path == "src/main.rs"));

        // Select `src/main.rs` and open it
        tree.select_next();
        let opened = tree.activate_selected().expect("open main.rs");
        assert!(opened.ends_with("src/main.rs"));

        // Collapse back to parent `src`
        tree.collapse_or_parent();
        assert_eq!(tree.entries[tree.selected].name, "src");

        // Filter finds nested file
        tree.set_filter("main.rs".to_string());
        assert_eq!(tree.entries.len(), 1);
        assert_eq!(tree.entries[0].rel_path, "src/main.rs");
    }
}
