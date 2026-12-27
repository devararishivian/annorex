//! The note menu: a list of the notes of the action bar. Each row shows its digit, the key of its
//! action, its icon, and its name.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph};
use unicode_width::UnicodeWidthStr;

use super::app::{App, Effect};
use super::cards::icon;
use super::draw::centered_box;
use super::hits::Hit;
use super::modal::dim;
use super::theme::{BOLD, FOCUS, REVERSED, kind_color};
use crate::keys::{Action, KeyChord};
use crate::review::Kind;

/// The notes of the menu, in the order of the action bar: the action of the key, the note type,
/// the name.
const NOTES: [(Action, Kind, &str); 4] = [
    (Action::LooksGood, Kind::LooksGood, "Looks good"),
    (Action::Comment, Kind::Comment, "Comment"),
    (Action::Delete, Kind::Delete, "Remove"),
    (Action::Replace, Kind::Replace, "Replace"),
];

/// The keys of the menu, on its bottom border.
const MENU_KEYS: &str = " enter choose · esc close ";

impl App {
    /// A note key, a strip item, or a row of the menu: a note of `kind` on the current range.
    /// Looks good and remove save at once. Comment and replace open the note box.
    pub(super) fn add_note(&mut self, kind: Kind) -> Effect {
        self.bar_open = false;
        if matches!(kind, Kind::LooksGood | Kind::Delete) {
            self.add_instant(kind)
        } else {
            self.begin_new(kind)
        }
    }

    /// A key while the note menu shows. `enter` chooses the focused row. A digit or the key of a
    /// note chooses its row. The move keys move the focus. `esc` and the menu key close the menu.
    /// Each other key does nothing.
    pub(super) fn note_menu_key(&mut self, key: KeyEvent) -> Effect {
        let at = self.note_menu.unwrap_or(0);
        match (key.code, row_of(self, key)) {
            (KeyCode::Esc, _) => self.note_menu = None,
            (KeyCode::Enter, _) => return self.pick_note(at),
            (_, Some(index)) => return self.pick_note(index),
            _ => self.note_menu_move(key, at),
        }
        Effect::None
    }

    /// A move key or the menu key in the note menu.
    fn note_menu_move(&mut self, key: KeyEvent, at: usize) {
        match self.action_of(key) {
            Some(Action::Down) => self.note_menu = Some((at + 1).min(NOTES.len() - 1)),
            Some(Action::Up) => self.note_menu = Some(at.saturating_sub(1)),
            Some(Action::NoteMenu) => self.note_menu = None,
            _ => {}
        }
    }

    /// Close the menu and add the note of the row at `index`, as its key does.
    fn pick_note(&mut self, index: usize) -> Effect {
        self.note_menu = None;
        match NOTES.get(index) {
            Some((_, kind, _)) => self.add_note(*kind),
            None => Effect::None,
        }
    }

    /// A mouse event while the note menu shows: a left press on a row chooses it, and a left press
    /// outside the menu closes it. Each other event does nothing.
    pub(super) fn note_menu_mouse(&mut self, event: MouseEvent) -> Effect {
        if event.kind != MouseEventKind::Down(MouseButton::Left) {
            return Effect::None;
        }
        match self.hits.at(event.column, event.row).copied() {
            Some(Hit::NoteRow(index)) => return self.pick_note(index),
            Some(Hit::BoxInside) => {}
            _ => self.note_menu = None,
        }
        Effect::None
    }
}

/// The digit of the row at `index`: `1` for the first row. `None` when the digit is the key of a
/// note, because that key chooses the row of its note.
fn digit_of(app: &App, index: usize) -> Option<char> {
    let digit = u32::try_from(index + 1).ok().and_then(|digit| char::from_digit(digit, 10))?;
    let action = app.config.keys.action(KeyEvent::new(KeyCode::Char(digit), KeyModifiers::NONE));
    let taken = NOTES.iter().any(|(note, ..)| Some(*note) == action);
    (!taken).then_some(digit)
}

/// The row that a key chooses: the row of the note of its action, else the row of its digit.
fn row_of(app: &App, key: KeyEvent) -> Option<usize> {
    let action = app.config.keys.action(key);
    let digit = |index: &usize| {
        key.modifiers.is_empty() && digit_of(app, *index).map(KeyCode::Char) == Some(key.code)
    };
    NOTES.iter().position(|(note, ..)| Some(*note) == action).or_else(|| (0..NOTES.len()).find(digit))
}

/// One row of the menu: the digit and the key, then the icon and the name in the color of the note.
struct Row {
    keys: String,
    name: String,
    look: Style,
}

impl Row {
    fn width(&self) -> usize {
        self.keys.width() + self.name.width()
    }

    /// The row as a line of `cells` cells. The focused row is in reverse video: one bar, in the
    /// color of its note.
    fn line(&self, cells: usize, focused: bool) -> Line<'_> {
        let bar = Style { fg: self.look.fg, ..REVERSED };
        let rest = " ".repeat(cells.saturating_sub(self.width()));
        let spans =
            vec![Span::raw(self.keys.as_str()), Span::styled(self.name.as_str(), self.look), Span::raw(rest)];
        Line::from(spans).style(if focused { bar } else { Style::new() })
    }
}

/// The rows of the menu. An action without a key shows no key.
fn menu_rows(app: &App) -> Vec<Row> {
    let key = |action| app.config.keys.chord(action).map(KeyChord::text).unwrap_or_default();
    let keys: Vec<String> = NOTES.iter().map(|(action, ..)| key(*action)).collect();
    let key_width = keys.iter().map(|key| key.width()).max().unwrap_or(0);
    NOTES
        .iter()
        .zip(keys)
        .enumerate()
        .map(|(index, ((_, kind, name), key))| {
            let digit = digit_of(app, index).map(String::from).unwrap_or_default();
            Row {
                keys: format!(" {digit:1}  {key:key_width$}  "),
                name: format!("{} {name} ", icon(*kind)),
                look: Style::new().fg(kind_color(*kind)),
            }
        })
        .collect()
}

/// Draw the note menu when it is open: a box in the middle of `area` with one row for each note.
/// The focused row is in reverse video. In a low window, the rows scroll with the focus.
pub(super) fn draw_menu(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(selected) = app.note_menu else { return };
    let rows = menu_rows(app);
    let visible = rows.len().min(usize::from(area.height.saturating_sub(2)));
    if visible == 0 {
        return;
    }
    let title = " Note ";
    let widest = rows.iter().map(Row::width).max().unwrap_or(0).max(MENU_KEYS.width());
    let width = u16::try_from(widest + 2).unwrap_or(u16::MAX);
    let rect = centered_box(area, width, u16::try_from(visible + 2).unwrap_or(u16::MAX));
    dim(frame, area);
    frame.render_widget(Clear, rect);
    app.hits.push(area, Hit::BoxOutside);
    app.hits.push(rect, Hit::BoxInside);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(FOCUS))
        .title(Span::styled(title, BOLD))
        .title_bottom(MENU_KEYS);
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    let top = (selected + 1).saturating_sub(visible);
    let shown = rows.iter().enumerate().skip(top).take(usize::from(inner.height));
    let cells = usize::from(inner.width);
    for (y, (index, row)) in (inner.y..).zip(shown) {
        let at = Rect::new(inner.x, y, inner.width, 1);
        frame.render_widget(Paragraph::new(row.line(cells, index == selected)), at);
        app.hits.push(at, Hit::NoteRow(index));
    }
}
