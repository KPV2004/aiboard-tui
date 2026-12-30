use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Padding, Paragraph};

use crate::theme::{
    ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, BORDER_MUTED, SURFACE_MODAL, TEXT_MUTED,
    TEXT_PRIMARY, TEXT_SECONDARY,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffLayoutMode {
    #[default]
    Unified,
    SideBySide,
}

impl DiffLayoutMode {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Unified => Self::SideBySide,
            Self::SideBySide => Self::Unified,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Unified => "Unified",
            Self::SideBySide => "Side-by-Side",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiffPaneFocus {
    Files,
    #[default]
    Patch,
}

#[derive(Debug, Clone, Default)]
pub struct DiffViewState {
    pub selected_file: usize,
    pub focus: DiffPaneFocus,
    pub mode: DiffLayoutMode,
    pub scroll: usize,
}

impl DiffViewState {
    pub fn reset(&mut self) {
        self.selected_file = 0;
        self.focus = DiffPaneFocus::Patch;
        self.scroll = 0;
    }

    pub fn select_next_file(&mut self, file_count: usize) {
        if self.selected_file + 1 < file_count {
            self.selected_file += 1;
            self.scroll = 0;
        }
    }

    pub fn select_prev_file(&mut self) {
        if self.selected_file > 0 {
            self.selected_file -= 1;
            self.scroll = 0;
        }
    }

    pub fn toggle_mode(&mut self) {
        self.mode = self.mode.toggle();
        self.scroll = 0;
    }

    pub fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            DiffPaneFocus::Files => DiffPaneFocus::Patch,
            DiffPaneFocus::Patch => DiffPaneFocus::Files,
        };
    }

    pub fn jump_next_hunk(&mut self, parsed: &ParsedDiff) {
        let offsets = parsed.hunk_offsets_for_mode(self.selected_file, self.mode);
        if let Some(&next) = offsets.iter().find(|&&off| off > self.scroll) {
            self.scroll = next;
        }
    }

    pub fn jump_prev_hunk(&mut self, parsed: &ParsedDiff) {
        let offsets = parsed.hunk_offsets_for_mode(self.selected_file, self.mode);
        if let Some(&prev) = offsets.iter().rev().find(|&&off| off < self.scroll) {
            self.scroll = prev;
        } else {
            self.scroll = 0;
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffRow {
    Header(String),
    Hunk(String),
    Context {
        old_no: usize,
        new_no: usize,
        text: String,
    },
    Added {
        new_no: usize,
        text: String,
    },
    Removed {
        old_no: usize,
        text: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub added: usize,
    pub removed: usize,
    pub rows: Vec<DiffRow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDiff {
    pub files: Vec<DiffFile>,
}

impl ParsedDiff {
    pub fn parse(patch: &str) -> Self {
        let mut files: Vec<DiffFile> = Vec::new();
        let mut current: Option<DiffFile> = None;
        let mut old_line: usize = 0;
        let mut new_line: usize = 0;
        let mut in_hunk = false;

        for raw in patch.lines() {
            let line = raw.trim_end_matches('\r');
            if let Some(rest) = line.strip_prefix("diff --git ") {
                if let Some(file) = current.take() {
                    files.push(file);
                }
                let path = extract_diff_path(rest);
                current = Some(DiffFile {
                    path,
                    added: 0,
                    removed: 0,
                    rows: Vec::new(),
                });
                in_hunk = false;
                continue;
            }

            if current.is_none() {
                if line.trim().is_empty() {
                    continue;
                }
                current = Some(DiffFile {
                    path: "changes.patch".to_string(),
                    added: 0,
                    removed: 0,
                    rows: Vec::new(),
                });
            }

            let Some(file) = current.as_mut() else {
                continue;
            };

            if line.starts_with("@@ ") {
                if let Some((o, n)) = parse_hunk_start(line) {
                    old_line = o;
                    new_line = n;
                }
                in_hunk = true;
                file.rows.push(DiffRow::Hunk(line.to_string()));
            } else if line.starts_with("+++ ") || line.starts_with("--- ") {
                if let Some(p) = line.strip_prefix("+++ b/")
                    && !p.is_empty()
                {
                    file.path = p.to_string();
                }
                file.rows.push(DiffRow::Header(line.to_string()));
            } else if line.starts_with("new file:") || line.starts_with("index ") {
                file.rows.push(DiffRow::Header(line.to_string()));
            } else if let Some(rest) = line.strip_prefix('+') {
                file.added += 1;
                if new_line == 0 {
                    new_line = 1;
                }
                file.rows.push(DiffRow::Added {
                    new_no: new_line,
                    text: rest.to_string(),
                });
                new_line += 1;
            } else if let Some(rest) = line.strip_prefix('-') {
                file.removed += 1;
                if old_line == 0 {
                    old_line = 1;
                }
                file.rows.push(DiffRow::Removed {
                    old_no: old_line,
                    text: rest.to_string(),
                });
                old_line += 1;
            } else if line.starts_with('\\') && in_hunk {
                // Ignore `\ No newline at end of file` markers so line numbers stay exact.
                continue;
            } else if in_hunk {
                let text = line.strip_prefix(' ').unwrap_or(line).to_string();
                if old_line == 0 {
                    old_line = 1;
                }
                if new_line == 0 {
                    new_line = 1;
                }
                file.rows.push(DiffRow::Context {
                    old_no: old_line,
                    new_no: new_line,
                    text,
                });
                old_line += 1;
                new_line += 1;
            } else if !line.is_empty() {
                file.rows.push(DiffRow::Header(line.to_string()));
            }
        }

        if let Some(file) = current.take() {
            files.push(file);
        }

        Self { files }
    }

    pub fn hunk_offsets_for_mode(&self, file_idx: usize, mode: DiffLayoutMode) -> Vec<usize> {
        let Some(file) = self.files.get(file_idx) else {
            return Vec::new();
        };
        if mode == DiffLayoutMode::Unified {
            return file
                .rows
                .iter()
                .enumerate()
                .filter_map(|(i, row)| matches!(row, DiffRow::Hunk(_)).then_some(i))
                .collect();
        }
        // In Side-by-Side mode, consecutive Removed/Added runs collapse into max(rems, adds) rows.
        let mut offsets = Vec::new();
        let mut visual_row = 0;
        let mut i = 0;
        while i < file.rows.len() {
            match &file.rows[i] {
                DiffRow::Hunk(_) => {
                    offsets.push(visual_row);
                    visual_row += 1;
                    i += 1;
                }
                DiffRow::Header(_) | DiffRow::Context { .. } => {
                    visual_row += 1;
                    i += 1;
                }
                DiffRow::Removed { .. } | DiffRow::Added { .. } => {
                    let mut rems = 0;
                    let mut adds = 0;
                    while i < file.rows.len() {
                        match &file.rows[i] {
                            DiffRow::Removed { .. } => {
                                rems += 1;
                                i += 1;
                            }
                            DiffRow::Added { .. } => {
                                adds += 1;
                                i += 1;
                            }
                            _ => break,
                        }
                    }
                    visual_row += rems.max(adds);
                }
            }
        }
        offsets
    }

    #[cfg(test)]
    pub fn hunk_offsets(&self, file_idx: usize) -> Vec<usize> {
        self.hunk_offsets_for_mode(file_idx, DiffLayoutMode::Unified)
    }

    #[cfg(test)]
    pub fn total_stats(&self) -> (usize, usize, usize) {
        let added = self.files.iter().map(|f| f.added).sum();
        let removed = self.files.iter().map(|f| f.removed).sum();
        (self.files.len(), added, removed)
    }
}

fn extract_diff_path(rest: &str) -> String {
    if let Some((_, b_part)) = rest.split_once(" b/") {
        return b_part.trim().to_string();
    }
    rest.split_whitespace()
        .last()
        .map(|s| s.trim_start_matches("b/").trim_start_matches("a/"))
        .unwrap_or("patch")
        .to_string()
}

fn parse_hunk_start(line: &str) -> Option<(usize, usize)> {
    // Format: @@ -old_start[,old_count] +new_start[,new_count] @@ ...
    let rest = line.strip_prefix("@@ ")?;
    let header_end = rest.find(" @@")?;
    let mut parts = rest[..header_end].split_whitespace();
    let old_part = parts.next()?.strip_prefix('-')?;
    let new_part = parts.next()?.strip_prefix('+')?;
    let old_start = old_part.split(',').next()?.parse::<usize>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<usize>().ok()?;
    Some((old_start, new_start))
}

fn truncate_cols(s: &str, max_cols: usize) -> String {
    if Span::raw(s).width() <= max_cols {
        return s.to_string();
    }
    if max_cols <= 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut cols = 0;
    let mut buf = [0_u8; 4];
    for ch in s.chars() {
        let ch_str: &str = ch.encode_utf8(&mut buf);
        let w = Span::raw(ch_str).width();
        if cols + w + 1 > max_cols {
            break;
        }
        out.push(ch);
        cols += w;
    }
    out.push('…');
    out
}

fn pad_to_cols(s: &str, width: usize) -> String {
    let clipped = truncate_cols(s, width);
    let w = Span::raw(clipped.as_str()).width();
    if w < width {
        format!("{clipped}{}", " ".repeat(width - w))
    } else {
        clipped
    }
}

pub fn render_diff_explorer(
    frame: &mut Frame<'_>,
    parsed: &ParsedDiff,
    state: &DiffViewState,
    area: Rect,
) {
    if parsed.files.is_empty() {
        let empty = Paragraph::new(Line::from(Span::styled(
            "No code changes to display.",
            Style::default().fg(TEXT_MUTED),
        )))
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(Style::default().fg(BORDER_MUTED))
                .padding(Padding::horizontal(1))
                .title(" Code Diff "),
        );
        frame.render_widget(empty, area);
        return;
    }

    let selected_idx = state
        .selected_file
        .min(parsed.files.len().saturating_sub(1));
    let show_file_list = area.width >= 60;
    let (files_area, patch_area) = if show_file_list {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(28), Constraint::Percentage(72)])
            .split(area);
        (Some(cols[0]), cols[1])
    } else {
        (None, area)
    };

    if let Some(f_area) = files_area {
        let inner_w = usize::from(f_area.width.saturating_sub(4)).max(12);
        let file_lines: Vec<Line<'static>> = parsed
            .files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let is_sel = i == selected_idx;
                let stats = format!(" +{} -{}", f.added, f.removed);
                let name_budget = inner_w.saturating_sub(stats.len() + 2).max(6);
                let short_name = truncate_cols(&f.path, name_budget);
                let prefix = if is_sel { "▸ " } else { "  " };
                let bg = if is_sel {
                    SURFACE_MODAL
                } else {
                    ratatui::style::Color::Reset
                };
                Line::from(vec![
                    Span::styled(
                        prefix,
                        Style::default()
                            .fg(ACCENT_CYAN)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        short_name,
                        Style::default()
                            .fg(if is_sel { ACCENT_CYAN } else { TEXT_PRIMARY })
                            .bg(bg)
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(
                        format!(" +{}", f.added),
                        Style::default().fg(ACCENT_GREEN).bg(bg),
                    ),
                    Span::styled(
                        format!(" -{}", f.removed),
                        Style::default().fg(ACCENT_RED).bg(bg),
                    ),
                ])
            })
            .collect();
        let file_scroll = u16::try_from(selected_idx.saturating_sub(4)).unwrap_or(0);
        let files_block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(if state.focus == DiffPaneFocus::Files {
                ACCENT_CYAN
            } else {
                BORDER_MUTED
            }))
            .padding(Padding::horizontal(1))
            .title(format!(" Files ({}) ", parsed.files.len()));
        frame.render_widget(
            Paragraph::new(file_lines)
                .scroll((file_scroll, 0))
                .block(files_block),
            f_area,
        );
    }

    let file = &parsed.files[selected_idx];
    let effective_mode = if state.mode == DiffLayoutMode::SideBySide && area.width >= 96 {
        DiffLayoutMode::SideBySide
    } else {
        DiffLayoutMode::Unified
    };
    let inner_w = usize::from(patch_area.width.saturating_sub(4)).max(20);
    let rendered_lines = match effective_mode {
        DiffLayoutMode::Unified => render_unified_rows(&file.rows, inner_w),
        DiffLayoutMode::SideBySide => render_side_by_side_rows(&file.rows, inner_w),
    };
    let visible_h = usize::from(patch_area.height.saturating_sub(2)).max(1);
    let max_scroll = rendered_lines.len().saturating_sub(visible_h);
    let clamped_scroll = state.scroll.min(max_scroll);
    let end = (clamped_scroll + visible_h).min(rendered_lines.len());
    let slice: Vec<Line<'static>> = rendered_lines
        .get(clamped_scroll..end)
        .unwrap_or_default()
        .to_vec();

    let patch_title = format!(
        " Code Diff · {} (+{} -{}) · {} · [s] Mode ",
        truncate_cols(&file.path, 32),
        file.added,
        file.removed,
        effective_mode.label()
    );
    let patch_block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(if state.focus == DiffPaneFocus::Patch {
            ACCENT_CYAN
        } else {
            BORDER_MUTED
        }))
        .padding(Padding::horizontal(1))
        .title(patch_title);
    frame.render_widget(Paragraph::new(slice).block(patch_block), patch_area);
}

fn render_unified_rows(rows: &[DiffRow], width: usize) -> Vec<Line<'static>> {
    let code_w = width.saturating_sub(12).max(10);
    rows.iter()
        .map(|row| match row {
            DiffRow::Header(h) => Line::from(Span::styled(
                truncate_cols(h, width),
                Style::default()
                    .fg(ACCENT_CYAN)
                    .add_modifier(Modifier::BOLD),
            )),
            DiffRow::Hunk(h) => Line::from(Span::styled(
                truncate_cols(h, width),
                Style::default()
                    .fg(ACCENT_AMBER)
                    .add_modifier(Modifier::BOLD),
            )),
            DiffRow::Context {
                old_no,
                new_no,
                text,
            } => Line::from(vec![
                Span::styled(
                    format!("{old_no:>4} {new_no:>4}  "),
                    Style::default().fg(TEXT_MUTED),
                ),
                Span::styled(
                    truncate_cols(text, code_w),
                    Style::default().fg(TEXT_PRIMARY),
                ),
            ]),
            DiffRow::Added { new_no, text } => Line::from(vec![
                Span::styled(
                    format!("     {new_no:>4} +"),
                    Style::default().fg(ACCENT_GREEN),
                ),
                Span::styled(
                    truncate_cols(text, code_w),
                    Style::default().fg(ACCENT_GREEN),
                ),
            ]),
            DiffRow::Removed { old_no, text } => Line::from(vec![
                Span::styled(
                    format!("{old_no:>4}      -"),
                    Style::default().fg(ACCENT_RED),
                ),
                Span::styled(truncate_cols(text, code_w), Style::default().fg(ACCENT_RED)),
            ]),
        })
        .collect()
}

fn render_side_by_side_rows(rows: &[DiffRow], width: usize) -> Vec<Line<'static>> {
    let half = width.saturating_sub(3) / 2;
    let code_w = half.saturating_sub(6).max(8);
    let mut out = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        match &rows[i] {
            DiffRow::Header(h) => {
                out.push(Line::from(Span::styled(
                    truncate_cols(h, width),
                    Style::default()
                        .fg(ACCENT_CYAN)
                        .add_modifier(Modifier::BOLD),
                )));
                i += 1;
            }
            DiffRow::Hunk(h) => {
                out.push(Line::from(Span::styled(
                    truncate_cols(h, width),
                    Style::default()
                        .fg(ACCENT_AMBER)
                        .add_modifier(Modifier::BOLD),
                )));
                i += 1;
            }
            DiffRow::Context {
                old_no,
                new_no,
                text,
            } => {
                let left = format!("{old_no:>4}  {}", pad_to_cols(text, code_w));
                let right = format!("{new_no:>4}  {}", pad_to_cols(text, code_w));
                out.push(Line::from(vec![
                    Span::styled(left, Style::default().fg(TEXT_SECONDARY)),
                    Span::styled(" │ ", Style::default().fg(BORDER_MUTED)),
                    Span::styled(right, Style::default().fg(TEXT_PRIMARY)),
                ]));
                i += 1;
            }
            DiffRow::Removed { .. } | DiffRow::Added { .. } => {
                let mut rems = Vec::new();
                let mut adds = Vec::new();
                while i < rows.len() {
                    match &rows[i] {
                        DiffRow::Removed { old_no, text } => {
                            rems.push((*old_no, text.as_str()));
                            i += 1;
                        }
                        DiffRow::Added { new_no, text } => {
                            adds.push((*new_no, text.as_str()));
                            i += 1;
                        }
                        _ => break,
                    }
                }
                let pairs = rems.len().max(adds.len());
                for p in 0..pairs {
                    let left_span = if let Some((no, txt)) = rems.get(p) {
                        Span::styled(
                            format!("{no:>4} -{}", pad_to_cols(txt, code_w)),
                            Style::default().fg(ACCENT_RED),
                        )
                    } else {
                        Span::styled(" ".repeat(code_w + 6), Style::default().fg(TEXT_MUTED))
                    };
                    let right_span = if let Some((no, txt)) = adds.get(p) {
                        Span::styled(
                            format!("{no:>4} +{}", pad_to_cols(txt, code_w)),
                            Style::default().fg(ACCENT_GREEN),
                        )
                    } else {
                        Span::styled(" ".repeat(code_w + 6), Style::default().fg(TEXT_MUTED))
                    };
                    out.push(Line::from(vec![
                        left_span,
                        Span::styled(" │ ", Style::default().fg(BORDER_MUTED)),
                        right_span,
                    ]));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn parses_multi_file_unified_diff_with_line_numbers_and_counts() {
        let patch = "\
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,3 +10,4 @@ fn alpha() {
 let x = 1;
-let y = 2;
+let y = 3;
+let z = 4;
diff --git a/src/b.rs b/src/b.rs
--- a/src/b.rs
+++ b/src/b.rs
@@ -1,2 +1,2 @@
-old
+new
";
        let parsed = ParsedDiff::parse(patch);
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].path, "src/a.rs");
        assert_eq!(parsed.files[0].added, 2);
        assert_eq!(parsed.files[0].removed, 1);
        assert_eq!(parsed.files[1].path, "src/b.rs");
        assert_eq!(parsed.total_stats(), (2, 3, 2));
        assert!(!parsed.hunk_offsets(0).is_empty());
    }

    #[test]
    fn renders_unified_and_side_by_side_and_jumps_between_files_and_hunks() {
        let patch = "\
diff --git a/src/a.rs b/src/a.rs
@@ -1,2 +1,2 @@
-before_a
+after_a
diff --git a/src/b.rs b/src/b.rs
@@ -5,2 +5,2 @@
-before_b
+after_b
";
        let parsed = ParsedDiff::parse(patch);
        let mut state = DiffViewState::default();

        let render = |st: &DiffViewState| -> String {
            let backend = TestBackend::new(120, 24);
            let mut terminal = Terminal::new(backend).expect("term");
            terminal
                .draw(|f| render_diff_explorer(f, &parsed, st, f.area()))
                .expect("draw");
            let buf = terminal.backend().buffer();
            let mut out = String::new();
            for y in 0..24 {
                for x in 0..120 {
                    out.push_str(buf[(x, y)].symbol());
                }
                out.push('\n');
            }
            out
        };

        let unified = render(&state);
        assert!(unified.contains("Files (2)"));
        assert!(unified.contains("Unified"));
        assert!(unified.contains("after_a"));

        state.toggle_mode();
        let sbs = render(&state);
        assert!(sbs.contains("Side-by-Side"));
        assert!(sbs.contains("before_a"));
        assert!(sbs.contains("after_a"));

        state.select_next_file(parsed.files.len());
        let file2 = render(&state);
        assert!(file2.contains("after_b"));
    }
}
