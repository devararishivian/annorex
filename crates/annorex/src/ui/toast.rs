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
    // The toast leaves one cell at the right, when the column is wide enough to spare it.
    let edge = u16::from(area.width >= 8);
    let most = MAX_WIDTH.min(area.width.saturating_sub(edge));
    if most < 5 || area.height < 3 {
        return;
    }
    let mut lines = wrap_text(&toast.text, usize::from(most - 4));
    let text_width = lines.iter().map(|line| line.width()).max().unwrap_or(0);
    // The text, one cell of padding and one border on each side. The title needs room too.
    let width = u16::try_from(text_width).unwrap_or(u16::MAX).saturating_add(4).clamp(5, most);
    let rows = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let height = rows.saturating_add(2).min(area.height);
    // A text that does not fit ends with an ellipsis on the last row.
    let room = usize::from(height - 2);
    if lines.len() > room {
        lines.truncate(room);
        if let Some(last) = lines.last_mut() {
            *last = cut_with_ellipsis(last, usize::from(width - 4));
        }
    }
    let rect = Rect::new(area.right() - edge - width, area.y, width, height);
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

/// `line` with its end replaced by `…` so that it fits `width` columns.
fn cut_with_ellipsis(line: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in line.chars() {
        let size = unicode_width::UnicodeWidthChar::width(c).unwrap_or(0);
        if used + size + 1 > width {
            break;
        }
        out.push(c);
        used += size;
    }
    out.push('\u{2026}');
    out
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

    /// The rows of the screen that the toast draws on `area`, as text.
    fn drawn(text: &str, area: Rect) -> Vec<String> {
        let mut app = app();
        app.notify(Level::Error, text);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(area.right(), area.bottom()))
                .expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app, area)).expect("draw");
        let buffer = terminal.backend().buffer();
        (0..area.bottom())
            .map(|y| (0..area.right()).map(|x| buffer[(x, y)].symbol().to_owned()).collect::<String>())
            .collect()
    }

    #[test]
    fn long_toast_wraps_at_spaces() {
        let text = "alpha beta gamma delta epsilon zeta theta iota kappa lambda omega sigma";
        let rows = drawn(text, Rect::new(0, 0, 30, 20));
        let words: Vec<&str> = text.split(' ').collect();
        let mut seen = Vec::new();
        for row in rows.iter().skip(1).take(3) {
            let inner = row.trim_matches(|c: char| {
                c == ' ' || "\u{256d}\u{256e}\u{2570}\u{256f}\u{2502}\u{2500}".contains(c)
            });
            seen.extend(inner.split(' ').filter(|word| !word.is_empty()).map(str::to_owned));
        }
        assert_eq!(seen, words, "{rows:#?}");
    }

    #[test]
    fn narrow_column_shows_a_cut_line() {
        let rows = drawn("a long message", Rect::new(0, 0, 6, 5));
        let text = rows.join("\n");
        assert!(text.contains('\u{2502}') && text.contains('\u{2026}'), "{text}");
    }
}
