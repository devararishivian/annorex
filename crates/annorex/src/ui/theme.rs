//! Colors and styles of the terminal UI. All values live in this file.

use ratatui::style::{Color, Modifier, Style};

use crate::doc::AlertKind;
use crate::review::Kind;

/// Background of the action bar strip.
pub(super) const STRIP: Color = Color::Indexed(238);
/// Color of the focused item.
pub(super) const FOCUS: Color = Color::Cyan;
/// Background of filled areas.
pub(super) const FILL: Color = Color::DarkGray;
/// Style of a search match.
pub(super) const MATCH: Style = Style::new().fg(Color::Black).bg(Color::Yellow);
/// Color of a link.
pub(super) const LINK: Color = Color::Blue;
/// Color of inline code.
pub(super) const CODE: Color = Color::Yellow;
/// Color of a dangerous action and of a delete note.
pub(super) const DANGER: Color = Color::Red;
/// Color of a warning and of a comment note.
pub(super) const WARN: Color = Color::Yellow;
/// Color of the `M` tag: the agent changed the file.
pub(super) const CHANGED: Color = Color::LightRed;
/// Color of a looks-good note.
pub(super) const GOOD: Color = Color::Green;
/// Color of a replace note.
pub(super) const REPLACE: Color = Color::Magenta;

/// Bold text.
pub(super) const BOLD: Style = Style::new().add_modifier(Modifier::BOLD);
/// Dim text.
pub(super) const DIM: Style = Style::new().add_modifier(Modifier::DIM);
/// Reversed text.
pub(super) const REVERSED: Style = Style::new().add_modifier(Modifier::REVERSED);

/// Symbol of the track of a scroll bar.
pub(super) const BAR_TRACK: &str = "│";
/// Symbol of the thumb of a scroll bar. Its style is the style of the border of the panel.
pub(super) const BAR_THUMB: &str = "┃";
/// Style of the track of a scroll bar.
pub(super) const BAR_TRACK_STYLE: Style = DIM;

/// Color of a note kind.
pub(super) fn kind_color(kind: Kind) -> Color {
    match kind {
        Kind::LooksGood => GOOD,
        Kind::Comment => WARN,
        Kind::Delete => DANGER,
        Kind::Replace => REPLACE,
    }
}

/// Color of the bar and the label of a GitHub alert.
pub(super) fn alert_color(kind: AlertKind) -> Color {
    match kind {
        AlertKind::Note => Color::Blue,
        AlertKind::Tip => Color::Green,
        AlertKind::Important => Color::Magenta,
        AlertKind::Warning => Color::Yellow,
        AlertKind::Caution => Color::Red,
    }
}
