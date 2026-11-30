//! The questions: a box with a title, a text, and a button for each answer. A click on a button acts
//! as its key. In a small area the question stays in the footer.

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Padding, Paragraph};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{App, Confirm};
use super::cards::word;
use super::draw::centered_box;
use super::hits::Hit;
use crate::review::Review;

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
    let width = MAX_WIDTH.min(area.width - 4);
    // The borders and one column of space on each side.
    let inner_width = width - 4;
    let body = wrap(&question.body, inner_width);
    let rows = button_rows(&question.buttons, inner_width);
    let body_rows = u16::try_from(body.len()).unwrap_or(u16::MAX);
    let button_count = u16::try_from(rows.len()).unwrap_or(u16::MAX);
    // The borders, the text, an empty row, and the buttons.
    let height = body_rows.saturating_add(button_count).saturating_add(3).min(area.height);
    // The area behind the box goes dim.
    let buffer = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            if let Some(cell) = buffer.cell_mut((x, y)) {
                cell.modifier.insert(Modifier::DIM);
            }
        }
    }
    let rect = centered_box(area, width, height);
    frame.render_widget(Clear, rect);
    let color = if question.danger { Color::Red } else { Color::Yellow };
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .padding(Padding::horizontal(1))
        .border_style(Style::new().fg(color))
        .title(Span::styled(format!(" {} ", question.title), Style::new().add_modifier(Modifier::BOLD)));
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    app.hits.push(rect, Hit::BoxInside);
    // The buttons take the last rows. The text takes the rows above them.
    let button_top = inner.bottom().saturating_sub(button_count).max(inner.y);
    let text = Rect::new(inner.x, inner.y, inner.width, button_top - inner.y);
    frame.render_widget(Paragraph::new(body.into_iter().map(Line::from).collect::<Vec<_>>()), text);
    let bold = Style::new().add_modifier(Modifier::BOLD);
    for (index, row) in rows.iter().enumerate() {
        let y = button_top + u16::try_from(index).unwrap_or(u16::MAX);
        if y >= inner.bottom() {
            break;
        }
        let mut x = inner.x;
        for &(code, label) in row {
            let key = format!("[{}]", key_name(code));
            let button = Line::from(vec![Span::styled(key, bold), Span::raw(format!(" {label}"))]);
            let cells = button_width(code, label).min(inner.right().saturating_sub(x));
            let at = Rect::new(x, y, cells, 1);
            frame.render_widget(Paragraph::new(button), at);
            app.hits.push(at, Hit::Answer(code));
            x = x.saturating_add(cells).saturating_add(BUTTON_GAP);
            if x >= inner.right() {
                break;
            }
        }
    }
    true
}

/// The columns of one button: `[y] Close`.
fn button_width(code: KeyCode, label: &str) -> u16 {
    let width = key_name(code).width() + label.width() + 3;
    u16::try_from(width).unwrap_or(u16::MAX)
}

/// The buttons in rows of at most `width` columns, in order.
fn button_rows(buttons: &[(KeyCode, &'static str)], width: u16) -> Vec<Vec<(KeyCode, &'static str)>> {
    let mut rows = Vec::new();
    let mut row: Vec<(KeyCode, &'static str)> = Vec::new();
    let mut used = 0u16;
    for &(code, label) in buttons {
        let cells = button_width(code, label);
        if !row.is_empty() && used + BUTTON_GAP + cells > width {
            rows.push(std::mem::take(&mut row));
        }
        used = if row.is_empty() { cells } else { used + BUTTON_GAP + cells };
        row.push((code, label));
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

/// The lines of `text` in at most `width` columns. Words go to the next line when they do not fit;
/// a word wider than a line breaks at the edge.
fn wrap(text: &str, width: u16) -> Vec<String> {
    let width = usize::from(width.max(1));
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut line = String::new();
        for part in paragraph.split(' ') {
            let gap = usize::from(!line.is_empty());
            if !line.is_empty() && line.width() + gap + part.width() > width {
                lines.push(std::mem::take(&mut line));
            } else if gap == 1 {
                line.push(' ');
            }
            for c in part.chars() {
                if line.width() + c.width().unwrap_or(0) > width {
                    lines.push(std::mem::take(&mut line));
                }
                line.push(c);
            }
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrap_breaks_at_spaces_and_inside_long_words() {
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("a\nb", 10), ["a", "b"]);
    }

    #[test]
    fn buttons_flow_into_rows() {
        let buttons = [(KeyCode::Char('s'), "Send"), (KeyCode::Char('k'), "Keep the drafts")];
        assert_eq!(button_rows(&buttons, 40).len(), 1);
        assert_eq!(button_rows(&buttons, 20).len(), 2);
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
