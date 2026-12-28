use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType, Borders, Padding};

/// Calm, high-contrast Tokyo-Night / Slate TUI palette designed to stay crisp
/// over both solid and translucent terminal backgrounds.
pub const SURFACE_MODAL: Color = Color::Rgb(20, 24, 34);
pub const SURFACE_CARD_ACTIVE: Color = Color::Rgb(36, 44, 62);

pub const BORDER_MUTED: Color = Color::Rgb(68, 78, 102);
pub const BORDER_FOCUS: Color = Color::Rgb(122, 162, 247);
pub const BORDER_LIVE: Color = Color::Rgb(115, 218, 202);
pub const BORDER_DANGER: Color = Color::Rgb(247, 118, 142);

pub const TEXT_PRIMARY: Color = Color::Rgb(226, 232, 245);
pub const TEXT_SECONDARY: Color = Color::Rgb(154, 165, 192);
pub const TEXT_MUTED: Color = Color::Rgb(104, 115, 142);

pub const ACCENT_PRIMARY: Color = Color::Rgb(122, 162, 247);
pub const ACCENT_CYAN: Color = Color::Rgb(125, 207, 255);
pub const ACCENT_GREEN: Color = Color::Rgb(158, 206, 106);
pub const ACCENT_AMBER: Color = Color::Rgb(224, 175, 104);
pub const ACCENT_MAGENTA: Color = Color::Rgb(187, 154, 247);
pub const ACCENT_RED: Color = Color::Rgb(247, 118, 142);

pub fn panel_block(title: impl Into<String>, focused: bool) -> Block<'static> {
    let border_color = if focused { BORDER_FOCUS } else { BORDER_MUTED };
    let title_style = if focused {
        Style::default()
            .fg(ACCENT_PRIMARY)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(TEXT_SECONDARY)
            .add_modifier(Modifier::BOLD)
    };
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(border_color))
        .padding(Padding::horizontal(1))
        .title(title.into())
        .title_style(title_style)
}

pub fn modal_block(title: impl Into<String>, accent: Color) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(accent))
        .style(Style::default().bg(SURFACE_MODAL).fg(TEXT_PRIMARY))
        .padding(Padding::new(2, 2, 1, 1))
        .title(title.into())
        .title_style(Style::default().fg(accent).add_modifier(Modifier::BOLD))
}
