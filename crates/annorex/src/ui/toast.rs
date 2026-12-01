//! The toast: a short message in a box at the top right of the document area. Info and warning
//! close by themselves after `TOAST_LIFE`. An error and a sticky toast stay until a key or a click.

use std::time::{Duration, Instant};

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::app::App;
use super::cards::wrap_text;
use super::hits::Hit;
use super::theme::{BOLD, DANGER, FOCUS, WARN};

/// The time that an info or a warning toast stays on the screen.
pub const TOAST_LIFE: Duration = Duration::from_secs(3);

/// The most columns of the toast, with its border.
const MAX_WIDTH: u16 = 50;

/// The level of a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// A user action worked.
    Info,
    /// The app refused or changed a user action, with no fault.
    Warning,
    /// Something failed.
    Error,
}

impl Level {
    /// The sign in the title of the toast.
    fn sign(self) -> &'static str {
        match self {
            Self::Info => "i",
            Self::Warning => "!",
            Self::Error => "\u{2715}",
        }
    }

    fn color(self) -> Color {
        match self {
            Self::Info => FOCUS,
            Self::Warning => WARN,
            Self::Error => DANGER,
        }
    }
}

/// One message on the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub level: Level,
    pub text: String,
    pub shown_at: Instant,
    /// True when the toast stays until a key or a click, whatever its level.
    pub sticky: bool,
}

impl Toast {
    /// True when the toast closes at `now`. An error and a sticky toast never close by themselves.
    pub(super) fn expired(&self, now: Instant) -> bool {
        self.level != Level::Error
            && !self.sticky
            && now.saturating_duration_since(self.shown_at) >= TOAST_LIFE
    }
}

/// Draw the toast at the top right of `area`, the document area, and put it in the hit map.
pub(super) fn draw(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(toast) = app.toast() else { return };
    let most = MAX_WIDTH.min(area.width.saturating_sub(2));
    if most < 5 || area.height < 3 {
        return;
    }
    let lines = wrap_text(&toast.text, usize::from(most - 4));
    let text_width = lines.iter().map(|line| line.width()).max().unwrap_or(0);
    // The text, one cell of padding and one border on each side. The title needs room too.
    let width = u16::try_from(text_width).unwrap_or(u16::MAX).saturating_add(4).clamp(5, most);
    let rows = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let height = rows.saturating_add(2).min(area.height);
    let rect = Rect::new(area.right() - 1 - width, area.y, width, height);
    let color = toast.level.color();
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .padding(Padding::horizontal(1))
        .border_style(Style::new().fg(color))
        .title(Span::styled(format!(" {} ", toast.level.sign()), BOLD.fg(color)));
    let inner = block.inner(rect);
    let text: Vec<Line> = lines.into_iter().map(Line::from).collect();
    frame.render_widget(Clear, rect);
    frame.render_widget(block, rect);
    frame.render_widget(Paragraph::new(text), inner);
    app.hits.push(rect, Hit::Toast);
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests assert by panicking")]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::replies::Reply;
    use crate::safety::Safety;
    use crate::ui::{AgentState, Screen};

    fn app() -> App {
        let reply = Reply { id: "r".to_owned(), text: "text\n".to_owned(), at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        App::new(state, Screen::Viewer, vec![reply], &Config::default())
    }

    /// Open a toast of `level` and give the time when it opened.
    fn opened(app: &mut App, level: Level) -> Instant {
        app.notify(level, "message");
        app.toast().expect("a toast").shown_at
    }

    #[test]
    fn an_info_toast_closes_after_three_seconds() {
        let mut app = app();
        let t = opened(&mut app, Level::Info);
        assert!(!app.expire_toast(t + Duration::from_millis(2900)));
        assert!(app.toast().is_some(), "open at 2.9 s");
        assert!(app.expire_toast(t + Duration::from_secs(3)), "closed at 3 s");
        assert!(app.toast().is_none());
        assert!(!app.expire_toast(t + Duration::from_secs(4)), "nothing more to close");
    }

    #[test]
    fn a_warning_toast_closes_after_three_seconds() {
        let mut app = app();
        let t = opened(&mut app, Level::Warning);
        assert!(!app.expire_toast(t + Duration::from_millis(2900)));
        assert!(app.toast().is_some(), "open at 2.9 s");
        assert!(app.expire_toast(t + Duration::from_secs(3)), "closed at 3 s");
        assert!(app.toast().is_none());
    }

    #[test]
    fn a_sticky_toast_stays_with_its_level() {
        let mut app = app();
        app.notify_sticky(Level::Warning, "message");
        let toast = app.toast().expect("a toast");
        assert_eq!(toast.level, Level::Warning);
        let t = toast.shown_at;
        assert!(!app.expire_toast(t + Duration::from_secs(60)));
        assert!(app.toast().is_some(), "still open at 60 s");
    }

    #[test]
    fn an_error_toast_stays() {
        let mut app = app();
        let t = opened(&mut app, Level::Error);
        assert!(!app.expire_toast(t + Duration::from_secs(60)));
        assert_eq!(app.status(), Some("message"), "still open at 60 s");
    }
}
