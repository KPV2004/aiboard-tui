use std::borrow::Cow;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

/// Renders Markdown (including pipe tables with Thai/Unicode alignment, headings,
/// horizontal rules, bullets, code fences, and inline `**bold**` / `` `code` ``)
/// into styled Ratatui `Line`s fitted to `max_width`.
pub fn render_markdown(input: &str, max_width: usize) -> Vec<Line<'static>> {
    let width = max_width.max(24);
    let raw_lines: Vec<&str> = input.lines().collect();
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut idx = 0;
    let mut in_code_block = false;

    while idx < raw_lines.len() {
        let line = raw_lines[idx];
        let trimmed = line.trim();

        if trimmed.starts_with("```") {
            in_code_block = !in_code_block;
            let label = trimmed.trim_start_matches('`').trim();
            let bar = if in_code_block && !label.is_empty() {
                format!("─── {label} ───")
            } else {
                "───────────".to_string()
            };
            out.push(Line::from(Span::styled(
                bar,
                Style::default().fg(Color::DarkGray),
            )));
            idx += 1;
            continue;
        }

        if in_code_block {
            out.push(Line::from(Span::styled(
                format!("  {line}"),
                Style::default().fg(Color::Cyan),
            )));
            idx += 1;
            continue;
        }

        // Detect Markdown table block: header row with `|` followed by separator `|---|`
        if is_table_row(trimmed)
            && idx + 1 < raw_lines.len()
            && is_table_separator(raw_lines[idx + 1].trim())
        {
            let mut table_lines = vec![trimmed];
            idx += 2; // skip header + separator
            while idx < raw_lines.len() && is_table_row(raw_lines[idx].trim()) {
                table_lines.push(raw_lines[idx].trim());
                idx += 1;
            }
            out.extend(render_table(&table_lines, width));
            continue;
        }

        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            let rule_len = width.min(60);
            out.push(Line::from(Span::styled(
                "─".repeat(rule_len),
                Style::default().fg(Color::DarkGray),
            )));
            idx += 1;
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("### ") {
            out.push(Line::from(Span::styled(
                strip_inline_markers(rest),
                Style::default()
                    .fg(Color::Yellow)
                    .add_modifier(Modifier::BOLD),
            )));
            idx += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("## ") {
            out.push(Line::from(Span::styled(
                strip_inline_markers(rest),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            )));
            idx += 1;
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# ") {
            out.push(Line::from(Span::styled(
                strip_inline_markers(rest),
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            )));
            idx += 1;
            continue;
        }

        if let Some(activity_line) = render_activity_line(trimmed) {
            out.push(activity_line);
            idx += 1;
            continue;
        }

        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("• "))
        {
            let mut spans = vec![Span::styled("  • ", Style::default().fg(Color::Cyan))];
            spans.extend(parse_inline_spans(rest));
            out.push(Line::from(spans));
            idx += 1;
            continue;
        }

        out.push(Line::from(parse_inline_spans(line)));
        idx += 1;
    }

    out
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct OutputContext {
    closing_tags: Vec<&'static str>,
}

impl OutputContext {
    pub fn advance(&mut self, removed_lines: &str) {
        for line in removed_lines.lines() {
            self.hide_line(line.trim().trim_start_matches("- ").trim());
        }
    }

    fn hide_line(&mut self, line: &str) -> bool {
        const BLOCKS: [(&str, &str); 5] = [
            ("<recent_chat_history>", "</recent_chat_history>"),
            ("<previous_run_context", "</previous_run_context>"),
            ("[RSI Graph Memory Context", "[End Memory Context]"),
            ("[ACTIVE SKILL:", "[END ACTIVE SKILL]"),
            ("[ATTACHED FILES]", "[END ATTACHED FILES]"),
        ];
        if let Some((_, end)) = BLOCKS.iter().find(|(start, _)| line.starts_with(start)) {
            if !line.contains(end) {
                self.closing_tags.push(*end);
            }
            return true;
        }
        if let Some(end) = self.closing_tags.last() {
            if line.starts_with(end) {
                self.closing_tags.pop();
            }
            return true;
        }
        line.starts_with("[ACTION:") || line.starts_with("[ASK_USER]")
    }
}

/// Hide protocol records and prompt context from the presentation without changing the transcript.
pub fn visible_agent_output(source: &str) -> Cow<'_, str> {
    visible_output_from(source, OutputContext::default())
}

fn visible_output_from(source: &str, mut context: OutputContext) -> Cow<'_, str> {
    let mut visible = None;
    let mut offset = 0;
    for line in source.split_inclusive('\n') {
        let trimmed = line.trim().trim_start_matches("- ").trim();
        if trimmed == "**Executed Project Actions:**"
            && context
                .closing_tags
                .last()
                .is_some_and(|end| !source[offset..].contains(end))
        {
            context.closing_tags.clear();
        }
        if !(offset == 0 && trimmed == "Error: Task runner stopped without a result")
            && context.hide_line(trimmed)
        {
            visible.get_or_insert_with(|| source[..offset].to_owned());
        } else if let Some(visible) = visible.as_mut() {
            visible.push_str(line);
        }
        offset += line.len();
    }
    visible.map_or(Cow::Borrowed(source), Cow::Owned)
}

#[derive(Default)]
pub struct OutputLayout {
    source: String,
    width: usize,
    hide_context: bool,
    prefix: OutputContext,
    lines: Vec<Line<'static>>,
}

impl OutputLayout {
    pub fn rows(
        &mut self,
        source: &str,
        width: usize,
        hide_context: bool,
        prefix: &OutputContext,
    ) -> &[Line<'static>] {
        if self.width != width
            || self.source != source
            || self.hide_context != hide_context
            || self.prefix != *prefix
        {
            self.source.clear();
            self.source.push_str(source);
            self.width = width;
            self.hide_context = hide_context;
            self.prefix = prefix.clone();
            self.lines.clear();
            let text = if hide_context {
                visible_output_from(source, prefix.clone())
            } else {
                Cow::Borrowed(source)
            };
            let text = if text.trim().is_empty() && !source.trim().is_empty() {
                "Technical context hidden"
            } else {
                text.as_ref()
            };
            for line in render_markdown(text, width) {
                if line.width() <= width {
                    self.lines.push(line);
                } else {
                    wrap_output_line(&line, width, &mut self.lines);
                }
            }
        }
        &self.lines
    }
}

#[derive(Clone, PartialEq, Eq)]
struct ChatHistoryCacheKey {
    width: usize,
    show_raw: bool,
    msg_count: usize,
    fingerprint: u64,
}

#[derive(Clone, PartialEq, Eq)]
struct ChatStreamingCacheKey {
    width: usize,
    show_raw: bool,
    len: usize,
    fingerprint: u64,
}

#[derive(Default)]
pub struct ChatHistoryCache {
    key: Option<ChatHistoryCacheKey>,
    lines: Vec<Line<'static>>,
    visual_lines: usize,
    #[cfg(test)]
    rebuilds: usize,
}

impl ChatHistoryCache {
    pub fn lines<F, V>(
        &mut self,
        width: usize,
        show_raw: bool,
        messages: &[aiboard_core::ChatMessage],
        build: F,
        count_visual: V,
    ) -> (&[Line<'static>], usize)
    where
        F: FnOnce() -> Vec<Line<'static>>,
        V: FnOnce(&[Line<'static>], usize) -> usize,
    {
        let mut hasher = DefaultHasher::new();
        for msg in messages {
            msg.id.hash(&mut hasher);
            msg.role.as_str().hash(&mut hasher);
            msg.content.hash(&mut hasher);
        }
        let key = ChatHistoryCacheKey {
            width,
            show_raw,
            msg_count: messages.len(),
            fingerprint: hasher.finish(),
        };
        if self.key.as_ref() != Some(&key) {
            self.lines = build();
            self.visual_lines = count_visual(&self.lines, width);
            self.key = Some(key);
            #[cfg(test)]
            {
                self.rebuilds += 1;
            }
        }
        (&self.lines, self.visual_lines)
    }

    #[cfg(test)]
    pub fn rebuilds(&self) -> usize {
        self.rebuilds
    }
}

#[derive(Default)]
pub struct ChatStreamingCache {
    key: Option<ChatStreamingCacheKey>,
    lines: Vec<Line<'static>>,
    visual_lines: usize,
}

impl ChatStreamingCache {
    pub fn lines<F, V>(
        &mut self,
        width: usize,
        show_raw: bool,
        streaming: &str,
        build: F,
        count_visual: V,
    ) -> (&[Line<'static>], usize)
    where
        F: FnOnce() -> Vec<Line<'static>>,
        V: FnOnce(&[Line<'static>], usize) -> usize,
    {
        let mut hasher = DefaultHasher::new();
        streaming.hash(&mut hasher);
        let key = ChatStreamingCacheKey {
            width,
            show_raw,
            len: streaming.len(),
            fingerprint: hasher.finish(),
        };
        if self.key.as_ref() != Some(&key) {
            self.lines = build();
            self.visual_lines = count_visual(&self.lines, width);
            self.key = Some(key);
        }
        (&self.lines, self.visual_lines)
    }
}

/// Caches rendered Chat transcript lines and precomputed visual line counts so
/// scrolling, typing, and live streaming avoid re-parsing Markdown on every frame.
#[derive(Default)]
pub struct ChatTranscriptCache {
    pub history: ChatHistoryCache,
    pub streaming: ChatStreamingCache,
}

impl ChatTranscriptCache {
    #[cfg(test)]
    pub fn history_rebuilds(&self) -> usize {
        self.history.rebuilds()
    }
}

/// Borrows cached `'static` lines into frame-scoped `Line<'a>` without cloning span strings.
pub fn borrow_cached_lines<'a>(lines: &'a [Line<'static>]) -> Vec<Line<'a>> {
    lines
        .iter()
        .map(|line| {
            let spans: Vec<Span<'a>> = line
                .spans
                .iter()
                .map(|span| Span::styled(span.content.as_ref(), span.style))
                .collect();
            Line::from(spans).style(line.style)
        })
        .collect()
}

fn wrap_output_line(line: &Line<'_>, width: usize, rows: &mut Vec<Line<'static>>) {
    let mut row = Vec::new();
    let mut used = 0;
    let mut word_break = None;

    for grapheme in line.styled_graphemes(Style::default()) {
        let span = Span::styled(grapheme.symbol, grapheme.style);
        let size = span.width();
        if used + size > width && !row.is_empty() {
            let wrap_at = word_break.unwrap_or(row.len());
            let remainder = row.split_off(wrap_at);
            push_output_row(rows, row);
            row = remainder;
            used = row.iter().map(Span::width).sum();
            word_break = None;
            if used + size > width && !row.is_empty() {
                push_output_row(rows, std::mem::take(&mut row));
                used = 0;
            }
        }
        row.push(span);
        used += size;
        if grapheme.symbol.chars().all(char::is_whitespace) {
            word_break = Some(row.len());
        }
    }
    push_output_row(rows, row);
}

fn push_output_row(rows: &mut Vec<Line<'static>>, spans: Vec<Span<'_>>) {
    let mut merged: Vec<Span<'static>> = Vec::new();
    for span in spans {
        if let Some(last) = merged.last_mut().filter(|last| last.style == span.style) {
            last.content.to_mut().push_str(&span.content);
        } else {
            merged.push(Span::styled(span.content.into_owned(), span.style));
        }
    }
    rows.push(Line::from(merged));
}

fn is_table_row(trimmed: &str) -> bool {
    trimmed.starts_with('|') && trimmed.matches('|').count() >= 2
}

fn is_table_separator(trimmed: &str) -> bool {
    if !trimmed.contains('-') || !trimmed.contains('|') {
        return false;
    }
    trimmed
        .chars()
        .all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn split_table_cells(row: &str) -> Vec<String> {
    let trimmed = row.trim().trim_start_matches('|').trim_end_matches('|');
    trimmed
        .split('|')
        .map(|cell| strip_inline_markers(cell.trim()))
        .collect()
}

fn render_table(rows: &[&str], max_width: usize) -> Vec<Line<'static>> {
    let parsed: Vec<Vec<String>> = rows.iter().map(|r| split_table_cells(r)).collect();
    let col_count = parsed.iter().map(Vec::len).max().unwrap_or(0);
    if col_count == 0 {
        return Vec::new();
    }

    let mut col_widths = vec![3_usize; col_count];
    for row in &parsed {
        for (c, cell) in row.iter().enumerate() {
            let w = display_width(cell);
            if w > col_widths[c] {
                col_widths[c] = w;
            }
        }
    }

    // Fit total table width (`1 + sum(w + 3)`) into `max_width` by proportionally shrinking widest columns.
    let overhead = 1 + col_count * 3;
    let budget = max_width.saturating_sub(overhead).max(col_count * 4);
    let total_content: usize = col_widths.iter().sum();
    if total_content > budget {
        while col_widths.iter().sum::<usize>() > budget {
            if let Some((idx, &max_w)) = col_widths.iter().enumerate().max_by_key(|&(_, w)| w) {
                if max_w <= 6 {
                    break;
                }
                col_widths[idx] -= 1;
            } else {
                break;
            }
        }
    }

    let border_style = Style::default().fg(Color::Rgb(84, 96, 126));
    let header_style = Style::default()
        .fg(Color::Rgb(224, 175, 104))
        .add_modifier(Modifier::BOLD);
    let first_col_style = Style::default()
        .fg(Color::Rgb(125, 207, 255))
        .add_modifier(Modifier::BOLD);
    let cell_style = Style::default().fg(Color::Rgb(226, 232, 245));

    let mut out = Vec::new();
    out.push(build_border_line(&col_widths, '┌', '┬', '┐', border_style));

    for (row_idx, row) in parsed.iter().enumerate() {
        let wrapped_cols: Vec<Vec<String>> = (0..col_count)
            .map(|c| {
                let text = row.get(c).map(String::as_str).unwrap_or("");
                wrap_cell(text, col_widths[c])
            })
            .collect();
        let row_height = wrapped_cols.iter().map(Vec::len).max().unwrap_or(1);

        for line_i in 0..row_height {
            let mut spans = vec![Span::styled("│", border_style)];
            for (c, col_lines) in wrapped_cols.iter().enumerate() {
                let segment = col_lines.get(line_i).map(String::as_str).unwrap_or("");
                let pad = col_widths[c].saturating_sub(display_width(segment));
                let style = if row_idx == 0 {
                    header_style
                } else if c == 0 {
                    first_col_style
                } else {
                    cell_style
                };
                spans.push(Span::styled(
                    format!(" {segment}{} ", " ".repeat(pad)),
                    style,
                ));
                spans.push(Span::styled("│", border_style));
            }
            out.push(Line::from(spans));
        }

        if row_idx + 1 < parsed.len() {
            out.push(build_border_line(&col_widths, '├', '┼', '┤', border_style));
        }
    }

    out.push(build_border_line(&col_widths, '└', '┴', '┘', border_style));
    out
}

fn build_border_line(
    col_widths: &[usize],
    left: char,
    mid: char,
    right: char,
    style: Style,
) -> Line<'static> {
    let mut s = String::new();
    s.push(left);
    for (idx, &w) in col_widths.iter().enumerate() {
        s.push_str(&"─".repeat(w + 2));
        if idx + 1 < col_widths.len() {
            s.push(mid);
        }
    }
    s.push(right);
    Line::from(Span::styled(s, style))
}

fn wrap_cell(text: &str, max_w: usize) -> Vec<String> {
    if max_w == 0 {
        return vec![String::new()];
    }
    if display_width(text) <= max_w {
        return vec![text.to_string()];
    }

    let mut lines = Vec::new();
    let mut current = String::new();
    let mut current_w = 0_usize;

    for word in text.split_inclusive(' ') {
        let word_w = display_width(word);
        if current_w > 0 && current_w + word_w > max_w {
            lines.push(current.trim_end().to_string());
            current.clear();
            current_w = 0;
        }
        if word_w > max_w {
            for ch in word.chars() {
                let cw = char_display_width(ch);
                if current_w + cw > max_w && !current.is_empty() {
                    lines.push(current.trim_end().to_string());
                    current.clear();
                    current_w = 0;
                }
                current.push(ch);
                current_w += cw;
            }
        } else {
            current.push_str(word);
            current_w += word_w;
        }
    }

    if !current.is_empty() || lines.is_empty() {
        lines.push(current.trim_end().to_string());
    }
    lines
}

/// Terminal cell width accounting for Thai combining vowels/tone marks & CJK/emoji wide chars.
fn char_display_width(ch: char) -> usize {
    let cp = ch as u32;
    // Zero-width combining marks (including Thai above/below vowels & tone marks)
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x0E31
            | 0x0E34..=0x0E3A
            | 0x0E47..=0x0E4E
            | 0x200B..=0x200D
            | 0xFE00..=0xFE0F
    ) {
        return 0;
    }
    // Wide CJK & emoji ranges
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0x1F300..=0x1FAFF
    ) {
        return 2;
    }
    1
}

fn display_width(s: &str) -> usize {
    s.chars().map(char_display_width).sum()
}

fn render_activity_line(trimmed: &str) -> Option<Line<'static>> {
    let rest = trimmed.strip_prefix("[activity +")?;
    let (secs, body) = rest.split_once("s] ")?;
    if secs.parse::<u64>().is_err() {
        return None;
    }
    let (kind, detail) = match body.split_once(" · ") {
        Some((k, d)) => (k, Some(d)),
        None => (body, None),
    };
    let (icon, color) = match kind {
        "Run" => ("⚡", Color::Yellow),
        "Done" => ("✓", Color::Green),
        "Failed" => ("✖", Color::Red),
        "Write" | "Edit" => ("✎", Color::Green),
        "Read" => ("▸", Color::Cyan),
        "Search" => ("⌕", Color::Magenta),
        "Agent" => ("◈", Color::Blue),
        _ => return None,
    };
    let mut spans = vec![
        Span::styled(format!("[+{secs}s] "), Style::default().fg(Color::DarkGray)),
        Span::styled(
            format!("{icon} {kind}"),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
    ];
    if let Some(d) = detail {
        spans.push(Span::styled(" · ", Style::default().fg(Color::DarkGray)));
        spans.push(Span::styled(
            d.to_string(),
            Style::default().fg(Color::White),
        ));
    }
    Some(Line::from(spans))
}

fn strip_inline_markers(s: &str) -> String {
    s.replace("**", "").replace('`', "")
}

fn parse_inline_spans(line: &str) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    let mut rest = line;

    while !rest.is_empty() {
        let bold_pos = rest.find("**");
        let code_pos = rest.find('`');

        let next_token = match (bold_pos, code_pos) {
            (Some(b), Some(c)) if b <= c => Some((b, "**")),
            (Some(_), Some(c)) => Some((c, "`")),
            (Some(b), None) => Some((b, "**")),
            (None, Some(c)) => Some((c, "`")),
            (None, None) => None,
        };

        let Some((pos, delim)) = next_token else {
            spans.push(Span::raw(rest.to_string()));
            break;
        };

        if pos > 0 {
            spans.push(Span::raw(rest[..pos].to_string()));
        }
        let after_open = &rest[pos + delim.len()..];
        if let Some(end) = after_open.find(delim) {
            let inner = &after_open[..end];
            let style = if delim == "**" {
                Style::default()
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(Color::Cyan)
            };
            spans.push(Span::styled(inner.to_string(), style));
            rest = &after_open[end + delim.len()..];
        } else {
            spans.push(Span::raw(rest[pos..].to_string()));
            break;
        }
    }

    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_filter_handles_nested_blocks_and_a_partial_run() {
        let raw = "Answer\n<recent_chat_history>\n<recent_chat_history>\nnested\n</recent_chat_history>\nouter\n</recent_chat_history>\nError: actual failure\n<previous_run_context attempt=\"1\">\npartial chunk";
        assert_eq!(visible_agent_output(raw), "Answer\nError: actual failure\n");
        let recovered = format!("{raw}\n**Executed Project Actions:**\n- Created task");
        assert!(visible_agent_output(&recovered).contains("Created task"));
        assert!(matches!(
            visible_agent_output("Plain reply"),
            Cow::Borrowed(_)
        ));
    }

    #[test]
    fn renders_thai_markdown_table_with_unicode_borders() {
        let md = "\
### 1. สรุปโมเดล

| หัวข้อ | Claude Opus 5.6 | Claude Sonnet 5.6 |
|---|---|---|
| **Context** | 1,000,000 tokens | 1,000,000 tokens |
| **ราคา** | $4 / $20 | $2 / $10 |
";
        let lines = render_markdown(md, 80);
        let rendered: Vec<String> = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        let joined = rendered.join("\n");
        assert!(joined.contains("┌"));
        assert!(joined.contains("├"));
        assert!(joined.contains("└"));
        assert!(joined.contains("│ หัวข้อ"));
        assert!(joined.contains("1,000,000 tokens"));
        assert!(!joined.contains("|---|---|---|"));
    }
}
