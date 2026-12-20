//! The questions and the whole-file dialog: a box with a title, a text, and a button for each
//! answer. A click on a button acts as its key. In a small area a question stays in the footer.

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{App, Confirm};
use super::cards::{word, wrap_text};
use super::draw::centered_box;
use super::hits::Hit;
use super::theme::{BOLD, DANGER, FOCUS, WARN};
use crate::keys::Action;
use crate::review::{Kind, Review, Scope};

/// The smallest area that shows the box. A smaller area keeps the question in the footer.
const MIN_WIDTH: u16 = 30;
const MIN_HEIGHT: u16 = 5;

/// The most columns of the box, with its borders.
const MAX_WIDTH: u16 = 64;

/// The columns between two buttons.
const BUTTON_GAP: u16 = 2;

/// One question: the title, the text, and the buttons. Each button is a key and a word.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Question {
    pub(super) title: &'static str,
    /// The text. A line break starts a new line in the box and gives ` · ` in the footer.
    pub(super) body: String,
    pub(super) buttons: Vec<(KeyCode, &'static str)>,
    /// True when the answer removes notes: the border is red.
    pub(super) danger: bool,
}

/// The text of a question in 3 parts: the start, the part that the footer can cut, and the end.
pub(super) fn body_parts(app: &App, what: Confirm) -> (String, String, String) {
    let plain = |text: &str| (text.to_owned(), String::new(), String::new());
    match what {
        Confirm::Annotation(id) => {
            let annotation = app.review().and_then(|review| review.annotations.iter().find(|a| a.id == id));
            let Some(annotation) = annotation else { return plain("Remove this note?") };
            // A whole-file note has no quote: the question names the whole file.
            if annotation.scope == Scope::File && annotation.note.trim().is_empty() {
                return plain(&format!("Remove this {}? the whole file", word(annotation.kind)));
            }
            // The first line of the note, or of the quote when the note has no text.
            let text = if annotation.note.trim().is_empty() { &annotation.quote } else { &annotation.note };
            let text = text.lines().next().unwrap_or_default().trim();
            (format!("Remove this {}? \"", word(annotation.kind)), text.to_owned(), "\"".to_owned())
        }
        Confirm::Discard if app.review().is_none_or(Review::is_empty) => {
            plain("Remove the draft file that Annorex cannot read?")
        }
        Confirm::Discard if app.shown_file().is_some() => plain("Discard the notes of this file?"),
        Confirm::Discard => plain("Discard the notes of this reply?"),
        Confirm::CloseFile => {
            let path = app.shown_file().map_or_else(String::new, |path| path.display().to_string());
            ("Close ".to_owned(), path, "? It has unsent notes".to_owned())
        }
        Confirm::Send => {
            let (notes, documents) = app.send_counts();
            let agent = app.state.agent.map_or("the agent", |agent| agent.host().display_name());
            let count = format!("{notes} {}", if notes == 1 { "note" } else { "notes" });
            if documents > 1 {
                plain(&format!("Send {count} in {documents} documents to {agent}?"))
            } else {
                plain(&format!("Send {count} to {agent}?"))
            }
        }
        Confirm::Paste => plain("Paste without Enter? Annorex closes after"),
        Confirm::Quit => {
            let count = app.unsent_file_count();
            let (head, draft) = if count > 1 {
                (format!("Unsent notes in {count} documents"), "drafts")
            } else {
                ("Unsent notes".to_owned(), "draft")
            };
            match &app.save_error {
                Some(error) => plain(&format!("{head}\nThe {draft} cannot be saved: {error}")),
                None => plain(&head),
            }
        }
    }
}

/// The question for a pending confirmation.
pub(super) fn question(app: &App, what: Confirm) -> Question {
    let (head, middle, tail) = body_parts(app, what);
    let body = format!("{head}{middle}{tail}");
    let (y, n, esc) = (KeyCode::Char('y'), KeyCode::Char('n'), KeyCode::Esc);
    let (title, buttons, danger) = match what {
        Confirm::Annotation(_) => ("Remove note", vec![(y, "Remove"), (n, "Keep")], true),
        Confirm::Discard if app.review().is_none_or(Review::is_empty) => {
            ("Discard notes", vec![(y, "Remove"), (n, "Keep")], true)
        }
        Confirm::Discard => ("Discard notes", vec![(y, "Discard"), (n, "Keep")], true),
        Confirm::CloseFile => ("Close file", vec![(y, "Close"), (n, "Keep open")], false),
        Confirm::Send => ("Send notes", vec![(y, "Send"), (n, "Cancel")], false),
        Confirm::Paste => ("Paste notes", vec![(y, "Paste"), (n, "Cancel")], false),
        Confirm::Quit => {
            let keep = if app.unsent_file_count() > 1 { "Keep the drafts" } else { "Keep the draft" };
            let mut buttons = vec![(KeyCode::Char('s'), "Send")];
            // With an unreadable draft the notes are not on disk, so `k` does nothing.
            if app.save_error.is_none() {
                buttons.push((KeyCode::Char('k'), keep));
            }
            buttons.extend([(KeyCode::Char('d'), "Discard"), (esc, "Back")]);
            ("Unsent notes", buttons, false)
        }
    };
    Question { title, body, buttons, danger }
}

/// The name of a key on a button and in the footer.
pub(super) fn key_name(code: KeyCode) -> String {
    match code {
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Esc => "esc".to_owned(),
        other => other.to_string().to_lowercase(),
    }
}

/// The keys of a question for the footer: ` · y close · n keep open`.
pub(super) fn footer_keys(buttons: &[(KeyCode, &'static str)]) -> String {
    let mut out = String::new();
    for &(code, label) in buttons {
        out.push_str(" · ");
        out.push_str(&key_name(code));
        out.push(' ');
        out.push_str(&label.to_lowercase());
    }
    out
}

/// One button of a box: the key, the word, and the target of a click.
struct Button {
    key: String,
    label: &'static str,
    hit: Hit,
}

impl Button {
    /// A button that acts as the key `code`.
    fn answer(code: KeyCode, label: &'static str) -> Self {
        Self { key: key_name(code), label, hit: Hit::Answer(code) }
    }
}

/// True when `area` is large enough for the box.
pub(super) fn fits(area: Rect) -> bool {
    area.width >= MIN_WIDTH && area.height >= MIN_HEIGHT
}

/// Draw the open question as a box over `area`. Returns false when no question is open or `area` is
/// too small: then the footer shows the question.
pub(super) fn draw_question(frame: &mut Frame, app: &mut App, area: Rect) -> bool {
    let Some(what) = app.confirm else { return false };
    if !fits(area) {
        return false;
    }
    let question = question(app, what);
    let body = wrap_text(&question.body, usize::from(inner_width(area)));
    let buttons = question.buttons.iter().map(|&(code, label)| Button::answer(code, label)).collect();
    let color = if question.danger { DANGER } else { WARN };
    draw_box(frame, app, area, question.title, body, buttons, color);
    true
}

/// Draw the dialog for a whole-file note when it is open. The text is the path of the file, cut to
/// one row. The note buttons show the bound keys.
pub(super) fn draw_file_dialog(frame: &mut Frame, app: &mut App, area: Rect) {
    if !app.file_dialog || !fits(area) {
        return;
    }
    let path = app.shown_file().map_or_else(String::new, |path| path.display().to_string());
    let body = vec![fit_end(&path, inner_width(area))];
    let keys = &app.config.keys;
    let note = |action, kind, label| Button { key: keys.label(action), label, hit: Hit::Action(kind) };
    let buttons = vec![
        note(Action::LooksGood, Kind::LooksGood, "Looks good"),
        note(Action::Comment, Kind::Comment, "Comment"),
        note(Action::Delete, Kind::Delete, "Remove"),
        Button::answer(KeyCode::Esc, "Cancel"),
    ];
    draw_box(frame, app, area, "Note on the whole file", body, buttons, FOCUS);
}

/// `text` cut to `width` columns from the start, so that its end stays. A cut starts with `…`.
fn fit_end(text: &str, width: u16) -> String {
    let width = usize::from(width);
    if text.width() <= width {
        return text.to_owned();
    }
    let mut tail = Vec::new();
    let mut used = 0;
    for ch in text.chars().rev() {
        let cell = UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cell + 1 > width {
            break;
        }
        used += cell;
        tail.push(ch);
    }
    tail.push('\u{2026}');
    tail.iter().rev().collect()
}

/// The columns of the box in `area`, with its borders.
pub(super) fn box_width(area: Rect) -> u16 {
    MAX_WIDTH.min(area.width.saturating_sub(4))
}

/// The columns of the text in the box: the borders and one column of space on each side.
fn inner_width(area: Rect) -> u16 {
    box_width(area).saturating_sub(4)
}

/// Make `area` dim: the area behind a box in the middle.
pub(super) fn dim(frame: &mut Frame, area: Rect) {
    let buffer = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buffer.cell_mut((x, y)) {
                cell.modifier.insert(Modifier::DIM);
            }
        }
    }
}

/// Draw a box in the middle of `area` with a dim area behind it. The box has the `title`, the rows
/// of `body`, an empty row, and the buttons.
fn draw_box(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    title: &str,
    body: Vec<String>,
    buttons: Vec<Button>,
    color: Color,
) {
    let rows = button_rows(buttons, inner_width(area));
    let body_rows = u16::try_from(body.len()).unwrap_or(u16::MAX);
    let button_count = u16::try_from(rows.len()).unwrap_or(u16::MAX);
    // The borders, the text, an empty row, and the buttons.
    let height = body_rows.saturating_add(button_count).saturating_add(3).min(area.height);
    dim(frame, area);
    let rect = centered_box(area, box_width(area), height);
    frame.render_widget(Clear, rect);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .padding(Padding::horizontal(1))
        .border_style(Style::new().fg(color))
        .title(Span::styled(format!(" {title} "), BOLD));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    app.hits.push(rect, Hit::BoxInside);
    // The buttons take the last rows. The text takes the rows above them.
    let button_top = inner.bottom().saturating_sub(button_count).max(inner.y);
    let text = Rect::new(inner.x, inner.y, inner.width, button_top - inner.y);
    frame.render_widget(Paragraph::new(body.into_iter().map(Line::from).collect::<Vec<_>>()), text);
    for (index, row) in rows.iter().enumerate() {
        let y = button_top + u16::try_from(index).unwrap_or(u16::MAX);
        if y >= inner.bottom() {
            break;
        }
        let mut x = inner.x;
        for button in row {
            let key = format!("[{}]", button.key);
            let line = Line::from(vec![Span::styled(key, BOLD), Span::raw(format!(" {}", button.label))]);
            let cells = button_width(button).min(inner.right().saturating_sub(x));
            let at = Rect::new(x, y, cells, 1);
            frame.render_widget(Paragraph::new(line), at);
            app.hits.push(at, button.hit);
            x = x.saturating_add(cells).saturating_add(BUTTON_GAP);
            if x >= inner.right() {
                break;
            }
        }
    }
}

/// The columns of one button: `[y] Close`.
fn button_width(button: &Button) -> u16 {
    let width = button.key.width() + button.label.width() + 3;
    u16::try_from(width).unwrap_or(u16::MAX)
}

/// The buttons in rows of at most `width` columns, in order.
fn button_rows(buttons: Vec<Button>, width: u16) -> Vec<Vec<Button>> {
    let mut rows = Vec::new();
    let mut row: Vec<Button> = Vec::new();
    let mut used = 0u16;
    for button in buttons {
        let cells = button_width(&button);
        if !row.is_empty() && used + BUTTON_GAP + cells > width {
            rows.push(std::mem::take(&mut row));
        }
        used = if row.is_empty() { cells } else { used + BUTTON_GAP + cells };
        row.push(button);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_flow_into_rows() {
        let buttons = || {
            vec![
                Button::answer(KeyCode::Char('s'), "Send"),
                Button::answer(KeyCode::Char('k'), "Keep the drafts"),
            ]
        };
        assert_eq!(button_rows(buttons(), 40).len(), 1);
        assert_eq!(button_rows(buttons(), 20).len(), 2);
    }

    #[test]
    fn the_box_needs_thirty_by_five() {
        assert!(fits(Rect::new(0, 0, 30, 5)));
        assert!(!fits(Rect::new(0, 0, 29, 5)));
        assert!(!fits(Rect::new(0, 0, 30, 4)));
    }

    #[test]
    fn footer_keys_use_lower_case_words() {
        let keys = footer_keys(&[(KeyCode::Char('y'), "Close"), (KeyCode::Esc, "Keep open")]);
        assert_eq!(keys, " · y close · esc keep open");
    }
}
