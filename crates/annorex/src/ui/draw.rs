//! Drawing of the viewer with ratatui.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use ratatui::Frame;
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::app::{
    App, BoxView, Confirm, Docked, Focus, OpenFile, ReplySource, Screen, StartView, match_ranges,
};
use super::bar::{draw_action_bar, shown_rows};
use super::cards::{Side, draw_side, kind_color, range_style, rank, split_markers};
use super::editor::MAX_ROWS;
use super::focus::{Mode, View};
use super::hits::Hit;
use super::modal;
use super::scroll::{beside, draw_bar, right_border};
use super::theme::{BOLD, CHANGED, CODE, DIM, FILL, FOCUS, LINK, MATCH, REVERSED, WARN, alert_color};
use super::toast;
use crate::agent::Agent;
use crate::doc::{Doc, DocKind, DocSpan, SpanStyle};
use crate::files::{FileNotice, TREE_LIMIT};
use crate::keys::Action;
use crate::layout::{Layout, RAIL_WIDTH, compute};
use crate::replies::{Candidate, Reply};
use crate::review::{Kind, Review, Scope};
use crate::safety::Safety;
use crate::wrap::{VisualLine, fit, gutter_width};

/// One hint of the footer: the action that a click does, when there is one, and the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Hint {
    pub(super) action: Option<Action>,
    /// The key and the word: `c comment`.
    pub(super) text: String,
    /// The length in bytes of the key at the start of the text. It is 0 when the hint has no key.
    pub(super) key: usize,
}

impl Hint {
    /// A hint with a key and a word: `KEY WORD`.
    fn new(action: Option<Action>, key: &str, word: &str) -> Self {
        Self { action, text: format!("{key} {word}"), key: key.len() }
    }

    /// A hint with no key: `type to filter`.
    fn words(text: &str) -> Self {
        Self { action: None, text: text.to_owned(), key: 0 }
    }
}

/// The text between two hints of the footer.
const HINT_GAP: &str = " · ";

/// A number with a comma between the thousands: `20,000`.
fn thousands(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The hints of the footer for the current mode, most important first. They show the keys that are
/// bound now. `? help` is last wherever the help key works.
#[allow(clippy::too_many_lines, reason = "one list of hints for each mode")]
pub(super) fn footer_hints(app: &App) -> Vec<Hint> {
    let k = |action| app.config.keys.label(action);
    let hint = |action: Action, key: &str, word: &str| Hint::new(Some(action), key, word);
    let plain = |key: &str, word: &str| Hint::new(None, key, word);
    let help = hint(Action::Help, &k(Action::Help), "help");
    let up_down = format!("{}/{}", k(Action::Down), k(Action::Up));
    let notes = format!(
        "{} {} {} {}",
        k(Action::LooksGood),
        k(Action::Comment),
        k(Action::Delete),
        k(Action::Replace)
    );
    match &app.screen {
        Screen::Error(_) => {
            return vec![
                hint(Action::Reload, &k(Action::Reload), "try again"),
                hint(Action::Quit, &k(Action::Quit), "quit"),
            ];
        }
        Screen::Picker(_) => {
            return vec![
                hint(Action::Down, &up_down, "move"),
                plain("enter", "open"),
                hint(Action::Quit, &k(Action::Quit), "quit"),
            ];
        }
        Screen::Viewer => {}
    }
    if app.editor.is_some() {
        let newline = if app.shift_enter { "shift+enter" } else { "ctrl+j" };
        return vec![plain("enter", "save"), plain(newline, "new line"), plain("esc", "cancel")];
    }
    // The keys of the document on the screen: a file has the file keys, a reply has the reply keys.
    // With no document on the screen, the view that the viewer started as decides.
    let file_keys = app.has_root()
        && match app.shown_file() {
            Some(_) => true,
            None => app.shown_id().is_none() && app.start_view() == StartView::Files,
        };
    // `S send`, `P paste`, and `Y copy` stay together in each footer that has them.
    let send_keys = || {
        [
            hint(Action::Send, &k(Action::Send), "send"),
            hint(Action::Paste, &k(Action::Paste), "paste"),
            hint(Action::Copy, &k(Action::Copy), "copy"),
        ]
    };
    let lists = |out: &mut Vec<Hint>| {
        out.extend(send_keys());
        out.push(hint(Action::Annotations, &k(Action::Annotations), "notes"));
        let list = hint(Action::Replies, &k(Action::Replies), "documents");
        let tree = hint(Action::Tree, &k(Action::Tree), "tree");
        if file_keys {
            out.extend([tree, hint(Action::FindFile, &k(Action::FindFile), "find"), list]);
        } else if app.has_root() {
            out.extend([list, tree]);
        } else {
            out.push(list);
        }
    };
    let mut out = match app.focus {
        Focus::Box if app.boxed == Some(BoxView::Finder) => {
            return vec![
                Hint::words("type to filter"),
                plain("enter", "open"),
                plain("ctrl+n/ctrl+p", "move"),
                plain("esc", "close"),
            ];
        }
        Focus::Box if app.start_box => {
            vec![hint(Action::Down, &up_down, "move"), plain("enter", "open"), plain("esc", "quit")]
        }
        Focus::Box => {
            vec![hint(Action::Down, &up_down, "move"), plain("enter", "open"), plain("esc", "close")]
        }
        Focus::Tree => {
            let mut out = vec![
                hint(Action::Down, &up_down, "move"),
                plain("enter", "open"),
                hint(Action::Left, &format!("{}/{}", k(Action::Left), k(Action::Right)), "close/open"),
                hint(Action::Find, &k(Action::Find), "filter"),
                plain("esc", "back"),
                hint(Action::Hidden, &k(Action::Hidden), "hidden"),
            ];
            // The send keys come after the keys of the tree, so a narrow footer keeps the way back first.
            out.push(hint(Action::Tree, &k(Action::Tree), "hide"));
            out.extend(send_keys());
            out
        }
        Focus::Rail if let Some((count, remove)) = app.rail_hint => {
            let (action, verb) = if remove { (Action::Remove, "remove") } else { (Action::Edit, "edit") };
            return vec![
                Hint::words(&format!("{count} notes here")),
                hint(Action::Down, "↑↓", "choose"),
                hint(action, &k(action), verb),
                plain("esc", "back"),
            ];
        }
        Focus::Rail => {
            let mut out = vec![
                hint(Action::Down, &up_down, "note"),
                plain("enter", "go"),
                hint(Action::Edit, &k(Action::Edit), "edit"),
                hint(Action::Remove, &k(Action::Remove), "remove"),
                plain("esc", "back"),
            ];
            out.extend(send_keys());
            out
        }
        Focus::Doc => match app.mode {
            Mode::Browse => {
                let mut out = vec![hint(Action::Down, &up_down, "choose a block")];
                lists(&mut out);
                out
            }
            Mode::Block(_) => {
                let mut out = vec![hint(Action::Comment, &notes, "note")];
                lists(&mut out);
                // A narrow footer keeps the essential hints first: the note keys and the send keys. The
                // moves and the other hints follow, in order of use.
                out.insert(4.min(out.len()), hint(Action::Down, &up_down, "block"));
                out.insert(5.min(out.len()), plain("esc", "unselect"));
                out.insert(6.min(out.len()), hint(Action::Select, &k(Action::Select), "text"));
                out.insert(
                    7.min(out.len()),
                    hint(Action::Edit, &format!("{}/{}", k(Action::Edit), k(Action::Remove)), "edit"),
                );
                // The least important hint: a narrow footer leaves it out first.
                out.push(plain("enter", "actions"));
                out
            }
            Mode::Text if app.selection.is_some() => {
                let mut out = vec![
                    hint(Action::Comment, &notes, "note"),
                    hint(Action::Select, &k(Action::Select), "end"),
                    plain("esc", "unselect"),
                ];
                out.extend(send_keys());
                out
            }
            Mode::Text => {
                let moves = [Action::Left, Action::Down, Action::Up, Action::Right].map(k).join("/");
                let mut out = vec![hint(Action::Comment, &notes, "note")];
                lists(&mut out);
                // The essential hints first, as in block mode.
                out.insert(4.min(out.len()), hint(Action::Down, &moves, "move"));
                out.insert(5.min(out.len()), hint(Action::Select, &k(Action::Select), "select"));
                out.insert(6.min(out.len()), plain("esc", "unselect"));
                out
            }
        },
    };
    // In file mode the whole-file key is the second hint, so a narrow footer keeps it.
    if app.focus == Focus::Doc && app.shown_file().is_some() {
        out.insert(1.min(out.len()), hint(Action::FileNote, &k(Action::FileNote), "whole file"));
    }
    out.push(help);
    // `q quit` ends the footer of the document views. The footer keeps it before all other hints.
    if matches!(app.focus, Focus::Doc | Focus::Tree | Focus::Rail) {
        out.push(hint(Action::Quit, &k(Action::Quit), "quit"));
    }
    out
}

/// Draw the whole viewer.
pub fn draw(frame: &mut Frame, app: &mut App) {
    app.hits.clear();
    let area = frame.area();
    // The footer comes first: its hints decide how many rows it needs.
    let viewer = matches!(app.screen, Screen::Viewer);
    let asking = viewer && (app.confirm.is_some() || app.find_input.is_some() || app.file_dialog);
    // A question, the whole-file dialog, and the find input take the keys, so the footer shows no
    // hints with them.
    let hints = if asking { Vec::new() } else { footer_hints(app) };
    let tree_shown = match compute(area, app.has_root(), app.tree_open, 1) {
        Layout::Wide { tree, .. } => tree.is_some(),
        Layout::Single { .. } => app.focus == Focus::Tree,
        Layout::TooSmall => false,
    };
    let left = footer_left(app, tree_shown, area);
    // A long left text must not push `? help` and `q quit` out: the footer cuts the text instead.
    let kept_width: u16 = hints
        .iter()
        .filter(|hint| matches!(hint.action, Some(Action::Help | Action::Quit)))
        .map(|hint| text_width(&hint.text) + text_width(HINT_GAP))
        .sum();
    let left_width =
        left.as_ref().map_or(0, |(text, _)| text_width(text).min(area.width.saturating_sub(kept_width + 2)));
    let rows = flow_hints(area.width, left_width, hints, 1);
    let layout = compute(area, app.has_root(), app.tree_open, u16::try_from(rows.len()).unwrap_or(1));
    let Some((header, footer)) = layout.header_footer() else {
        app.docked = Docked::default();
        draw_too_small(frame, area);
        return;
    };
    let body = Rect::new(area.x, header.bottom(), area.width, footer.y - header.bottom());
    match app.screen.clone() {
        Screen::Error(message) => {
            draw_header(
                frame,
                app,
                header,
                &[format!("Annorex · {} · {}", title_of(app), app.state.header_text())],
                None,
            );
            let paragraph = Paragraph::new(format!("Annorex: {message}")).wrap(Wrap { trim: true });
            frame.render_widget(paragraph, body);
            draw_footer(frame, app, footer, left, rows);
        }
        Screen::Picker(candidates) => {
            draw_header(
                frame,
                app,
                header,
                &[format!("Annorex · choose the session · {}", app.state.header_text())],
                None,
            );
            let rect = open_box(frame, app, area, body, candidates.len() + 2);
            let block = Block::new()
                .borders(Borders::ALL)
                .border_type(BorderType::Rounded)
                .border_style(focus_border(true))
                .title(Span::styled(" Sessions ", BOLD));
            let inner = block.inner(rect);
            frame.render_widget(block, rect);
            draw_picker(frame, app, inner, &candidates, app.picker_index);
            let place = (candidates.len(), picker_rows(inner), app.tops.boxed);
            let track = beside(right_border(rect, inner), inner.y + PICKER_TEXT_ROWS, place.1);
            draw_bar(frame.buffer_mut(), track, place, focus_border(true));
            draw_footer(frame, app, footer, left, rows);
        }
        Screen::Viewer => {
            let doc_area = draw_viewer(frame, app, layout, header);
            draw_footer(frame, app, footer, left, rows);
            // The toast lies over the document. The help, the dialog, and the question lie over it.
            if let Some(doc_area) = doc_area {
                toast::draw(frame, app, doc_area);
                // The reply list and the finder lie over the toast.
                draw_open_box(frame, app, header, footer);
            }
            if app.help_open {
                draw_help(frame, area, app);
            }
            if whole_file_editor(app) {
                modal::dim(frame, area);
                draw_editor(frame, app, area, true);
            }
            modal::draw_file_dialog(frame, app, area);
            super::menu::draw_menu(frame, app, area);
            modal::draw_question(frame, app, area);
        }
    }
}

/// The rectangle of `width` × `height` in the middle of `area`. A box larger than `area` gets the size
/// of `area`.
pub(super) fn centered_box(area: Rect, width: u16, height: u16) -> Rect {
    let (width, height) = (width.min(area.width), height.min(area.height));
    Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 2, width, height)
}

/// The most rows of a centered box, with its borders.
const BOX_ROWS: u16 = 20;

/// The width of the centered box over `body`, with its borders.
fn box_width(body: Rect) -> u16 {
    body.width.saturating_sub(4).min(76)
}

/// Clear the centered box over `body` and put it in the hit map: a click outside it reaches nothing
/// below. `screen` is the whole frame. The box is high enough for `rows` rows of content, up to
/// `BOX_ROWS`.
fn open_box(frame: &mut Frame, app: &mut App, screen: Rect, body: Rect, rows: usize) -> Rect {
    let width = box_width(body);
    let wanted = u16::try_from(rows).unwrap_or(u16::MAX).saturating_add(2).clamp(6, BOX_ROWS);
    let height = body.height.saturating_sub(2).min(wanted);
    let rect = centered_box(body, width, height);
    frame.render_widget(Clear, rect);
    app.hits.push(screen, Hit::BoxOutside);
    app.hits.push(rect, Hit::BoxInside);
    rect
}

/// The groups of the help screen. The file group shows only when the viewer has a work directory.
const HELP_MOVE: &[Action] = &[
    Action::Down,
    Action::Up,
    Action::Left,
    Action::Right,
    Action::WordNext,
    Action::WordPrev,
    Action::LineStart,
    Action::LineEnd,
    Action::HalfPageDown,
    Action::HalfPageUp,
    Action::Top,
    Action::Bottom,
];
const HELP_NOTE: &[Action] = &[
    Action::Select,
    Action::SelectLines,
    Action::Comment,
    Action::LooksGood,
    Action::FileNote,
    Action::Delete,
    Action::Replace,
    Action::NoteMenu,
    Action::Label,
];
const HELP_SEND: &[Action] =
    &[Action::Send, Action::SendWithNote, Action::Paste, Action::Copy, Action::Discard];
const HELP_LISTS: &[Action] =
    &[Action::Replies, Action::Annotations, Action::Edit, Action::Remove, Action::Reload];
const HELP_FILES: &[Action] =
    &[Action::Tree, Action::Hidden, Action::FindFile, Action::PrevFile, Action::NextFile, Action::CloseFile];
const HELP_OTHER: &[Action] = &[Action::Find, Action::FindNext, Action::FindPrev, Action::Help, Action::Quit];

/// The lines of one help column: a bold title, then one line for each key.
fn help_column(app: &App, groups: &[(&str, &[Action])]) -> Vec<Line<'static>> {
    let bold = BOLD;
    let mut lines = Vec::new();
    for (index, (title, actions)) in groups.iter().enumerate() {
        if index > 0 {
            lines.push(Line::default());
        }
        lines.push(Line::styled((*title).to_owned(), bold));
        for action in *actions {
            let key = app.config.keys.label(*action);
            lines.push(Line::from(vec![Span::styled(format!("{key:>7}  "), bold), Span::raw(action.help())]));
        }
    }
    lines
}

/// The help screen: every key from the live key map, over the viewer. Any key closes it.
fn draw_help(frame: &mut Frame, area: Rect, app: &mut App) {
    let mut right: Vec<(&str, &[Action])> = vec![("Send", HELP_SEND), ("Lists", HELP_LISTS)];
    if app.has_root() {
        right.push(("Files", HELP_FILES));
    }
    right.push(("Other", HELP_OTHER));
    let mut left = help_column(app, &[("Move", HELP_MOVE), ("Select and annotate", HELP_NOTE)]);
    // `enter` is not a key of the config, so it has a fixed line: the first one of its group, after the
    // title and the blank line that end the group before it.
    let bold = BOLD;
    let enter =
        Line::from(vec![Span::styled(format!("{:>7}  ", "enter"), bold), Span::raw("show the action bar")]);
    left.insert((HELP_MOVE.len() + 3).min(left.len()), enter);
    if app.has_root() {
        left.push(Line::default());
        left.push(Line::styled("Marks in the tree".to_owned(), bold));
        for (mark, style, text) in [
            ("▎", shown_style(), "the file on the screen"),
            ("●", unsent_style(), "unsent notes"),
            ("M", changed_style(), "changed by the agent"),
            ("gray", DIM, "a file that is not open"),
        ] {
            left.push(Line::from(vec![
                Span::styled(format!("{mark:>7}"), style),
                Span::raw(format!("  {text}")),
            ]));
        }
    }
    let mut right = help_column(app, &right);
    // `esc` is not a key of the config either. It steps back, and it quits with nothing selected.
    for (key, text) in [("esc", "step back; with nothing"), ("", "selected, it quits")] {
        right.push(Line::from(vec![Span::styled(format!("{key:>7}  "), bold), Span::raw(text)]));
    }
    let two = area.width >= 78;
    let rows = if two { left.len().max(right.len()) } else { left.len() + 1 + right.len() };
    let width = if two { 80 } else { 44 };
    let height = u16::try_from(rows + 3).unwrap_or(u16::MAX);
    let rect = centered_box(area, width, height);
    frame.render_widget(Clear, rect);
    app.hits.push(area, Hit::BoxOutside);
    app.hits.push(rect, Hit::BoxInside);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .title(Span::styled(" Keys ", BOLD))
        .title_bottom(" any key closes ");
    let inner = block.inner(rect);
    frame.render_widget(block, rect);
    if two {
        let half = inner.width / 2;
        frame.render_widget(Paragraph::new(left), Rect::new(inner.x + 1, inner.y, half - 1, inner.height));
        frame.render_widget(
            Paragraph::new(right),
            Rect::new(inner.x + half, inner.y, inner.width - half, inner.height),
        );
    } else {
        let mut lines = left;
        lines.push(Line::default());
        lines.extend(right);
        frame.render_widget(
            Paragraph::new(lines),
            Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(1), inner.height),
        );
    }
}

fn draw_too_small(frame: &mut Frame, area: Rect) {
    if area.height == 0 {
        return;
    }
    let row = Rect::new(area.x, area.y + area.height / 2, area.width, 1);
    let text = fit("pane too small", area.width);
    frame.render_widget(Paragraph::new(text).centered(), row);
}

fn text_width(text: &str) -> u16 {
    u16::try_from(text.width()).unwrap_or(u16::MAX)
}

/// The header: the view, the agent, and the position on the left, the send button on the right.
/// `lefts` are the texts for the left side, the preferred one first. The first that fits beside the
/// button stays. When none fits, the last one is cut. The button stays while it fits.
fn draw_header(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    lefts: &[String],
    button: Option<(String, Style)>,
) {
    let bold = BOLD;
    let shortest = lefts.last().cloned().unwrap_or_default();
    let Some((label, style)) = button.filter(|(label, _)| text_width(label) + 11 <= area.width) else {
        frame.render_widget(Paragraph::new(Line::styled(fit(&shortest, area.width), bold)), area);
        return;
    };
    let room = area.width - text_width(&label) - 1;
    let left =
        lefts.iter().find(|left| text_width(left) <= room).cloned().unwrap_or_else(|| fit(&shortest, room));
    let gap = usize::from(area.width - text_width(&left) - text_width(&label));
    let line = Line::from(vec![
        Span::styled(left, bold),
        Span::raw(" ".repeat(gap)),
        Span::styled(label.clone(), style),
    ]);
    frame.render_widget(Paragraph::new(line), area);
    let width = text_width(&label);
    app.hits.push(Rect::new(area.right() - width, area.y, width, 1), Hit::Send);
}

/// `HH:MM` in the time zone of the app for an RFC 3339 time.
fn clock(at: &str, zone: &jiff::tz::TimeZone) -> String {
    at.parse::<jiff::Timestamp>().map_or_else(
        |_| at.to_owned(),
        |time| time.to_zoned_datetime(zone.clone()).strftime("%H:%M").to_string(),
    )
}

/// The send button: `[ Send N → AGENT ▸ ]`, with the effect of a message while the agent works, or
/// `[ Sent HH:MM ]` after a send. Dim with no notes, and when the agent shows a dialog.
fn send_button(app: &App) -> (String, Style) {
    let bold = BOLD;
    let dim = DIM;
    if let Some(at) = app.shown_sent() {
        return (format!("[ Sent {} ]", clock(at, &app.zone)), bold);
    }
    // The same count as the send question: a general note counts as one note.
    let (count, _) = app.send_counts();
    if count == 0 {
        return ("[ Send ▸ ]".to_owned(), dim);
    }
    let effect = match (&app.state.safety, app.state.agent) {
        (Safety::Clear { state: Some(state) }, Some(Agent::Antigravity | Agent::ClaudeCode))
            if state == "working" =>
        {
            " · queued"
        }
        (
            Safety::Clear { state: Some(state) },
            Some(Agent::Pi | Agent::OpenCode | Agent::Codex | Agent::OhMyPi),
        ) if state == "working" => " · steers",
        _ => "",
    };
    let agent =
        app.state.agent.map_or_else(String::new, |agent| format!(" → {}", agent.host().display_name()));
    let style = if matches!(app.state.safety, Safety::Blocked { .. }) { dim } else { bold };
    (format!("[ Send {count}{effect}{agent} ▸ ]"), style)
}

/// The hints of the footer in rows, top to bottom. `left` is the width of the left text. The bottom row
/// holds the left text, then the hints that fit in order, then `? help` and `q quit` at the right end.
/// `? help` and `q quit` stay while they fit. Each hint that does not fit goes to the row above, in
/// order. When that row is full, the next hints go to the row above it. The footer has at most
/// `max_rows` rows, and the hints that do not fit in them are left out.
fn flow_hints(width: u16, left: u16, hints: Vec<Hint>, max_rows: u16) -> Vec<Vec<Hint>> {
    let used = if left == 0 { 0 } else { left + 2 };
    let gap = text_width(HINT_GAP);
    let (keep, rest): (Vec<Hint>, Vec<Hint>) =
        hints.into_iter().partition(|hint| matches!(hint.action, Some(Action::Help | Action::Quit)));
    let mut room = width.saturating_sub(used);
    // `q quit` first, then `? help`: both stay while they fit. They show last, with `q quit` at the end.
    let mut kept: Vec<Hint> = Vec::new();
    let mut keep_hints = keep;
    keep_hints.sort_by_key(|hint| u8::from(hint.action == Some(Action::Help)));
    for hint in keep_hints {
        let hint_width = text_width(&hint.text) + if kept.is_empty() { 0 } else { gap };
        if hint_width <= room {
            room -= hint_width;
            kept.push(hint);
        }
    }
    kept.sort_by_key(|hint| u8::from(hint.action == Some(Action::Quit)));
    let mut rest = rest.into_iter().peekable();
    let mut bottom: Vec<Hint> = Vec::new();
    while let Some(hint) = rest.next_if(|hint| text_width(&hint.text) + gap <= room) {
        room -= text_width(&hint.text) + gap;
        bottom.push(hint);
    }
    bottom.extend(kept);
    let mut rows = vec![bottom];
    let mut row: Vec<Hint> = Vec::new();
    let mut room = width;
    for hint in rest {
        let hint_width = text_width(&hint.text);
        if !row.is_empty() && hint_width + gap > room {
            rows.push(std::mem::take(&mut row));
            room = width;
        }
        // A hint wider than the pane ends the footer too.
        if rows.len() >= usize::from(max_rows) || hint_width > room {
            break;
        }
        room -= hint_width + if row.is_empty() { 0 } else { gap };
        row.push(hint);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows.reverse();
    rows
}

/// The footer: the status or a message on the left of the bottom row, and the rows of hints from
/// [`flow_hints`], right-aligned. The rows fill the footer from the bottom. Each hint with an action is
/// in the hit map at its row.
fn draw_footer(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    left: Option<(String, Style)>,
    rows: Vec<Vec<Hint>>,
) {
    let count = u16::try_from(rows.len()).unwrap_or(u16::MAX);
    let top = area.bottom().saturating_sub(count);
    let mut left = left;
    for (y, hints) in (top..).zip(rows) {
        if y < area.y {
            continue;
        }
        let row_left = if y + 1 == area.bottom() { left.take() } else { None };
        draw_hint_row(frame, app, Rect::new(area.x, y, area.width, 1), row_left, hints);
    }
}

/// One row of the footer: the left text, then the hints at the right end.
fn draw_hint_row(
    frame: &mut Frame,
    app: &mut App,
    area: Rect,
    left: Option<(String, Style)>,
    hints: Vec<Hint>,
) {
    let (left, left_style) = left.unwrap_or_default();
    let gap = text_width(HINT_GAP);
    let hints_width: u16 = hints.iter().map(|hint| text_width(&hint.text)).sum::<u16>()
        + gap * u16::try_from(hints.len().saturating_sub(1)).unwrap_or(0);
    let left = fit(&left, area.width.saturating_sub(hints_width + u16::from(hints_width > 0) * 2));
    let dim = DIM;
    let filler = usize::from(area.width.saturating_sub(text_width(&left) + hints_width));
    let mut spans = vec![Span::styled(left, left_style), Span::raw(" ".repeat(filler))];
    let mut x = area.right().saturating_sub(hints_width);
    for (index, Hint { action, text, key }) in hints.into_iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(HINT_GAP, dim));
            x += gap;
        }
        let width = text_width(&text);
        if let Some(action) = action {
            app.hits.push(Rect::new(x, area.y, width, 1), Hit::Hint(action));
        }
        x += width;
        // The key is bold and the word is normal.
        let (key, word) = text.split_at(key.min(text.len()));
        spans.push(Span::styled(key.to_owned(), BOLD));
        spans.push(Span::raw(word.to_owned()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The title follows the document on the screen.
fn title_of(app: &App) -> &'static str {
    if app.shown_file().is_some() || (app.shown_reply_id().is_none() && app.has_root()) {
        "files"
    } else {
        "last reply"
    }
}

/// The question in the footer for a pending confirmation. The footer is `width` columns wide.
fn prompt_text(app: &App, what: Confirm, width: u16) -> String {
    let question = modal::question(app, what);
    let (head, middle, tail) = modal::body_parts(app, what);
    let tail = format!("{tail}{}", modal::footer_keys(&question.buttons)).replace('\n', " · ");
    // A long note or path gives way, so that the keys stay on the screen.
    let room = width.saturating_sub(text_width(&head) + text_width(&tail));
    format!("{head}{}{tail}", fit(&middle, room))
}

impl App {
    /// The open question as the footer shows it in a footer of `width` columns. The footer shows it
    /// when the screen is too small for the question box.
    #[doc(hidden)]
    pub fn question_footer(&self, width: u16) -> Option<String> {
        self.confirm.map(|what| prompt_text(self, what, width))
    }
}

/// Where the document on the screen is: `reply 2/5`, or `file 1/3` among the open files.
fn position_text(app: &App) -> String {
    let (selected, count) = app.reply_position();
    if count == 0 {
        return if app.has_root() { "no file open" } else { "reply 1/0" }.to_owned();
    }
    let open_files = app.files.len();
    if app.shown_id().is_none() {
        return "no file open".to_owned();
    }
    if app.shown_file().is_some() {
        let before =
            app.replies.iter().take(selected).filter(|reply| app.files.contains_key(&reply.id)).count();
        format!("file {}/{open_files}", before + 1)
    } else {
        format!("reply {}/{}", selected + 1, count - open_files)
    }
}

/// The status on the left of the footer: the focused block, the line of the cursor, or the kind of a
/// binary or empty file, and the number of notes of the document.
fn doc_status(app: &App) -> String {
    // The block and the line belong to the document: the tree and the rail show only the notes.
    let notice = app.shown_id().and_then(|id| app.files.get(id)).and_then(|file| file.notice);
    let place = match app.mode {
        _ if app.focus != Focus::Doc => String::new(),
        // A binary or empty file has no blocks and no lines: the footer names its kind.
        _ if notice == Some(FileNotice::Binary) => "binary file".to_owned(),
        _ if notice == Some(FileNotice::Empty) => "empty file".to_owned(),
        Mode::Block(index) => match app.doc.blocks.len() {
            0 => "block 0/0".to_owned(),
            count => format!("block {}/{count}", index.min(count - 1) + 1),
        },
        Mode::Browse => match app.doc.blocks.len() {
            0 => "block 0/0".to_owned(),
            count => format!("block -/{count}"),
        },
        Mode::Text => {
            let lines = app.doc.source.lines().count().max(1);
            format!("line {}/{lines}", app.doc.line_of(app.cursor))
        }
    };
    let notes = match app.review().map_or(0, |review| review.annotations.len()) {
        0 => return place,
        1 => "1 note".to_owned(),
        count => format!("{count} notes"),
    };
    if place.is_empty() { notes } else { format!("{place} · {notes}") }
}

/// A size in binary units: `7 B`, `1.2 KiB`, `1.0 MiB`, `2.5 GiB`. A value that rounds to 1024 moves to
/// the next unit, so `1024.0 KiB` never shows.
fn size_text(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    for unit in ["KiB", "MiB"] {
        value /= 1024.0;
        if (value * 10.0).round() < 10240.0 {
            return format!("{value:.1} {unit}");
        }
    }
    format!("{:.1} GiB", value / 1024.0)
}

/// `path` in at most `room` columns. A cut drops whole folders at the start and puts `…/` there. The
/// file name always stays.
fn path_from_end(path: &Path, room: u16) -> String {
    let full = path.display().to_string();
    let names: Vec<String> = path.iter().map(|name| name.to_string_lossy().into_owned()).collect();
    if text_width(&full) <= room || names.len() < 2 {
        return full;
    }
    let shorts =
        (1..names.len()).map(|skip| format!("…/{}", names.get(skip..).unwrap_or_default().join("/")));
    let mut last = full;
    for short in shorts {
        let fits = text_width(&short) <= room;
        last = short;
        if fits {
            break;
        }
    }
    last
}

/// The row above an open file: path, language, lines, size, and `changed`. A narrow row cuts the path, then the end.
fn file_header(file: &OpenFile, language: Option<&str>, changed: bool, width: u16) -> Line<'static> {
    let mut lines = match file.lines {
        1 => "1 line".to_owned(),
        count => format!("{} lines", thousands(count)),
    };
    // A cut file shows only its first lines, but the size is the size of the whole file.
    if matches!(file.notice, Some(FileNotice::Head { .. })) {
        lines.insert_str(0, "first ");
    }
    let mut parts: Vec<(String, Style)> = Vec::new();
    parts.extend(language.map(|language| (language.to_owned(), DIM)));
    // A binary file has no lines to count.
    if file.notice != Some(FileNotice::Binary) {
        parts.push((lines, DIM));
    }
    parts.push((size_text(file.size), DIM));
    if let Some(reason) = file.no_colors {
        parts.push((format!("no colors: {reason}"), DIM));
    }
    if changed {
        parts.push(("changed".to_owned(), Style::new().fg(WARN)));
    }
    let rest: u16 = parts.iter().map(|(text, _)| text_width(HEADER_GAP) + text_width(text)).sum();
    let path = path_from_end(&file.relative, width.saturating_sub(rest));
    let mut pieces = vec![(path, BOLD)];
    for part in parts {
        pieces.push((HEADER_GAP.to_owned(), DIM));
        pieces.push(part);
    }
    let mut room = width;
    let mut spans = Vec::new();
    for (text, style) in pieces {
        let used = text_width(&text);
        if used > room {
            spans.push(Span::styled(fit(&text, room), style));
            break;
        }
        room -= used;
        spans.push(Span::styled(text, style));
    }
    Line::from(spans)
}

/// The mark in the line number gutter of a row that continues a wrapped line.
const WRAP_MARK: &str = "↪";

/// The text between two parts of the file header.
const HEADER_GAP: &str = " · ";

/// Put the parts of the viewer on the screen. Returns the document area, where the toast goes.
#[allow(clippy::too_many_lines, reason = "one place that puts the parts of the viewer on the screen")]
fn draw_viewer(frame: &mut Frame, app: &mut App, layout: Layout, header: Rect) -> Option<Rect> {
    let position = position_text(app);
    let state = app.state.header_text();
    let base = format!("Annorex · {} · {state} · {position}", title_of(app));
    let mut unsent = Vec::new();
    let replies = app.unsent_replies();
    if !replies.is_empty() {
        let numbers: Vec<String> = replies.iter().map(ToString::to_string).collect();
        unsent.push(format!("unsent in reply {}", numbers.join(",")));
    }
    match app.unsent_open_files() {
        0 => {}
        1 => unsent.push("unsent in 1 file".to_owned()),
        count => unsent.push(format!("unsent in {count} files")),
    }
    let mut lefts = Vec::new();
    if !unsent.is_empty() {
        lefts.push(format!("{base} · {}", unsent.join(" · ")));
        // The compact form: `unsent 1,3`, `unsent 2 files`, or both.
        let compact: Vec<String> = unsent
            .iter()
            .map(|part| part.replace("unsent in reply ", "").replace("unsent in ", ""))
            .collect();
        let compact = compact.join(" · ");
        lefts.push(format!("{base} · unsent {compact}"));
        // Then without the name of the view, so the unsent notice outlasts the longer agent name.
        lefts.push(format!("{state} · {position} · unsent {compact}"));
    }
    lefts.push(base);
    // A narrow header keeps the position and the agent before the name of the view.
    lefts.push(format!("{state} · {position}"));
    // The short agent name, so a very narrow header still shows the state.
    lefts.push(format!("{} · {position}", app.state.header_text_short()));
    lefts.push(position);
    draw_header(frame, app, header, &lefts, Some(send_button(app)));
    let (body, tree, rail) = match layout {
        Layout::Single { doc, .. } => (doc, None, None),
        Layout::Wide { doc, tree, rail, .. } => (doc, tree, rail),
        Layout::TooSmall => return None,
    };
    let narrow = matches!(layout, Layout::Single { .. });
    if tree.is_some() {
        app.tree_seen();
    }
    let shown_file = app.shown_id().and_then(|id| app.files.get(id));
    let doc_area = match shown_file {
        Some(file) if body.height > 1 => {
            let changed = app.tree.is_changed(&file.relative);
            let line = file_header(file, file.language.as_deref(), changed, body.width);
            frame.render_widget(Paragraph::new(line), Rect::new(body.x, body.y, body.width, 1));
            Rect::new(body.x, body.y + 1, body.width, body.height - 1)
        }
        _ => body,
    };
    // A large file says under the header that it shows only its first lines. A binary or empty file
    // has no text: a placeholder takes its place.
    let mut placeholder = None;
    let doc_area = match shown_file.and_then(|file| Some((file.notice?, notice_text(app, file)?))) {
        Some((FileNotice::Head { .. }, text)) if doc_area.height > 1 => {
            frame.render_widget(
                Paragraph::new(fit(&text, doc_area.width)).style(DIM),
                Rect { height: 1, ..doc_area },
            );
            Rect { y: doc_area.y + 1, height: doc_area.height - 1, ..doc_area }
        }
        Some((FileNotice::Binary | FileNotice::Empty, text)) => {
            placeholder = Some(text);
            doc_area
        }
        _ => doc_area,
    };
    let doc_area = match app.banner() {
        Some(text) if doc_area.height > 1 => {
            let row = Rect { height: 1, ..doc_area };
            let style = Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD);
            frame.render_widget(Paragraph::new(fit(&text, doc_area.width)).style(style), row);
            Rect { y: doc_area.y + 1, height: doc_area.height - 1, ..doc_area }
        }
        _ => doc_area,
    };
    // Where the window has no card rail, the annotation list opens at the right of the document.
    let list = (!narrow && rail.is_none() && app.list_open && doc_area.width > RAIL_WIDTH + 20)
        .then(|| Rect::new(doc_area.right() - RAIL_WIDTH, doc_area.y, RAIL_WIDTH, doc_area.height));
    let doc_area = match list {
        Some(list) => Rect { width: doc_area.width - list.width, ..doc_area },
        None => doc_area,
    };
    let toast_area = doc_area;
    let (doc_area, side) = match rail {
        // The rail starts at the first document row, so a card lines up with its note.
        Some(rail) => (doc_area, Side::Rail(Rect { y: doc_area.y, height: doc_area.height, ..rail })),
        None => split_markers(doc_area),
    };
    app.docked =
        Docked { tree: tree.is_some(), rail: rail.is_some() || list.is_some(), cards: rail.is_some() };
    // The last column of the document is always for the scroll bar, so the wrap width does not change
    // when the bar comes or goes. The bar column is not text: a click there reaches nothing.
    let bar = Rect { x: doc_area.right().saturating_sub(1), width: 1.min(doc_area.width), ..doc_area };
    let doc_area = Rect { width: doc_area.width - bar.width, ..doc_area };
    // The focus background also fills the bar column and the marker margin, so it reaches the end of
    // the row.
    let fill_width = match side {
        Side::Markers(column) => doc_area.width + bar.width + column.width,
        Side::Rail(_) | Side::Nothing => doc_area.width + bar.width,
    };
    draw_doc(frame, app, doc_area, fill_width);
    if bar.width > 0 && doc_area.width > 0 {
        let rows = app.cache.get(&app.doc, app.width).len();
        let place = (rows, usize::from(doc_area.height), app.top_row);
        draw_bar(frame.buffer_mut(), bar, place, Style::new());
    }
    if app.shown_id().is_none() && app.has_root() {
        draw_no_document(frame, app, doc_area);
    }
    if let Some(text) = placeholder {
        draw_placeholder(frame, doc_area, &text);
    }
    let (margin, gutter) = margin_and_gutter(&app.doc, doc_area);
    let text_area = Rect::new(
        doc_area.x + margin + gutter,
        doc_area.y,
        doc_area.width.saturating_sub(margin + gutter),
        doc_area.height,
    );
    if let Some(strip) = draw_action_bar(frame, text_area, app) {
        // The strip lies over the text of its row, so the line number of that row goes too.
        frame.render_widget(Clear, Rect::new(text_area.x - gutter, strip.y, gutter, 1));
    }
    if let Side::Rail(rail) = side {
        // The empty space right of a capped layout belongs to the rail pane: a click there does nothing
        // and the wheel scrolls the document.
        app.hits.push(Rect { width: header.right().saturating_sub(rail.x), ..rail }, Hit::RailPane);
    }
    draw_side(frame, app, side);
    if let Some(tree) = tree {
        app.hits.push(tree, Hit::TreePane);
        draw_tree(frame, app, tree, Borders::RIGHT);
    }
    if let Some(list) = list {
        app.hits.push(list, Hit::NotesPane);
        draw_annotation_list(frame, app, list, Borders::LEFT);
    }
    // In one column, the tree and the annotation list cover the document while they have the focus.
    // The cover goes in the hit map first, so no click reaches the document below; the rows of the
    // overlay go in after it and win.
    if narrow && app.focus == Focus::Tree && app.has_root() {
        frame.render_widget(Clear, body);
        app.hits.push(body, Hit::BoxInside);
        draw_tree(frame, app, body, Borders::ALL);
    }
    if narrow && app.focus == Focus::Rail {
        frame.render_widget(Clear, body);
        app.hits.push(body, Hit::BoxInside);
        draw_annotation_list(frame, app, body, Borders::ALL);
    }
    // The editor of a whole-file note goes in the middle of the screen, over the toast (see `draw`).
    if !whole_file_editor(app) {
        draw_editor(frame, app, text_area, false);
    }
    Some(toast_area)
}

/// Draw the reply list or the finder in the middle, over the toast.
fn draw_open_box(frame: &mut Frame, app: &mut App, header: Rect, footer: Rect) {
    if let Some(view) = app.boxed {
        let screen = Rect::new(header.x, header.y, header.width, footer.bottom() - header.y);
        let middle = Rect::new(header.x, header.bottom(), header.width, footer.y - header.bottom());
        let rows = match (view, &app.reply_source) {
            (BoxView::Finder, _) => usize::from(BOX_ROWS),
            (BoxView::Replies, ReplySource::Pick(candidates)) => candidates.len() + 2,
            (BoxView::Replies, ReplySource::Missing(_)) => documents_rows(app, box_width(middle)) + 2,
            (BoxView::Replies, ReplySource::Ready) => documents_rows(app, box_width(middle)),
        };
        let rect = open_box(frame, app, screen, middle, rows);
        match view {
            BoxView::Replies => draw_reply_list(frame, app, rect),
            BoxView::Finder => draw_finder(frame, app, rect),
        }
    }
}

/// The left text of the footer: the question, the find input, a state that lasts, or the status of
/// the document. The toast shows the messages. `tree_shown` is true when the tree is on the screen.
/// `screen` is the whole frame. The screens Error and Picker have no left text.
fn footer_left(app: &App, tree_shown: bool, screen: Rect) -> Option<(String, Style)> {
    if !matches!(app.screen, Screen::Viewer) {
        return None;
    }
    let bold = BOLD;
    // The question box shows the question when the screen is large enough for it.
    let question = app
        .confirm
        .filter(|_| !modal::fits(screen))
        .map(|what| prompt_text(app, what, screen.width))
        .or_else(|| app.find_input.as_ref().map(|input| format!("/{input}")));
    if let Some(question) = question {
        return Some((question, bold));
    }
    let message = app.save_error.as_ref().map(|error| format!("draft not saved: {error}")).or_else(|| {
        (tree_shown && app.tree.is_truncated())
            .then(|| format!("The tree shows the first {} entries.", thousands(TREE_LIMIT)))
    });
    Some(match message {
        Some(message) => (message, bold),
        None => (doc_status(app), DIM),
    })
}

/// The empty state of the files view while no document is on the screen.
fn draw_no_document(frame: &mut Frame, app: &App, area: Rect) {
    let keys = &app.config.keys;
    let text =
        format!("Open a file from the tree ({}), or find one ({}).", "enter", keys.label(Action::FindFile));
    draw_placeholder(frame, area, &text);
}

/// One dim row of text in the middle of `area`.
fn draw_placeholder(frame: &mut Frame, area: Rect, text: &str) {
    if area.height == 0 {
        return;
    }
    let row = Rect::new(area.x, area.y + area.height / 2, area.width, 1);
    frame.render_widget(Paragraph::new(fit(text, area.width)).style(DIM).alignment(Alignment::Center), row);
}

/// The text of the notice of an open file: why the viewer shows it in part or not at all.
fn notice_text(app: &App, file: &OpenFile) -> Option<String> {
    Some(match file.notice? {
        FileNotice::Binary => format!(
            "Binary file · {}. Press {} for a note on the whole file.",
            size_text(file.size),
            app.config.keys.label(Action::FileNote)
        ),
        FileNotice::Empty => "Empty file".to_owned(),
        FileNotice::Head { shown_lines } => {
            format!("Shows lines 1 to {} of a {} file.", thousands(shown_lines), size_text(file.size))
        }
    })
}

/// Draw the document in `area`. The focus background fills `fill_width` columns from the left of `area`.
fn draw_doc(frame: &mut Frame, app: &mut App, area: Rect, fill_width: u16) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let height = usize::from(area.height);
    app.page = height;
    let (margin, gutter) = margin_and_gutter(&app.doc, area);
    let text_width = area.width - margin - gutter;
    let cursor_line = app.cursor_line();
    let annotated: Vec<(std::ops::Range<usize>, Kind)> = app
        .review()
        .map(|review| {
            review.annotations.iter().filter(|a| !a.detached).map(|a| (a.range.clone(), a.kind)).collect()
        })
        .unwrap_or_default();
    let selection = app.selection_range();
    app.width = text_width;
    app.text_area = Rect::new(area.x + margin + gutter, area.y, text_width, area.height);
    let focused = match app.mode {
        Mode::Block(index) => app.doc.blocks.get(index).cloned(),
        Mode::Browse | Mode::Text => None,
    };
    let block_mode = matches!(app.mode, Mode::Block(_) | Mode::Browse);
    let rows = app.cache.get(&app.doc, text_width);
    let first_row = |doc_line: usize| rows.iter().position(|row| row.doc_line >= doc_line);
    let mut top_row = first_row(app.top).unwrap_or(0);
    if app.scroll.doc || app.mode == Mode::Browse {
        // The wheel moved the view, or no block has the focus: the view follows nothing.
    } else if let Some(block) = &focused {
        // Block mode: the focused block stays in view. A tall block can scroll inside.
        top_row = View { rows, top: top_row, height }.top_for(top_row, block);
    } else if let Some(cursor_row) = first_row(cursor_line) {
        if cursor_row < top_row {
            top_row = cursor_row;
        } else if cursor_row >= top_row + height {
            let wanted = cursor_row + 1 - height;
            let line = rows.get(wanted).map_or(0, |row| row.doc_line);
            top_row = first_row(line)
                .filter(|&row| row >= wanted)
                .or_else(|| first_row(line + 1))
                .unwrap_or(wanted);
        }
    }
    app.top = rows.get(top_row).map_or(0, |row| row.doc_line);
    app.top_row = top_row;
    let query = app.query.clone();
    // The cursor cell: the first row of the cursor line that shows the cursor stop.
    // Block mode has no cursor cell: the focus bar is the only focus mark.
    let cursor_cell = (app.focus == Focus::Doc && !block_mode)
        .then(|| {
            let start = first_row(cursor_line)?;
            rows.iter()
                .enumerate()
                .skip(start)
                .take_while(|(_, row)| row.doc_line == cursor_line)
                .find_map(|(index, row)| row.cell_of(app.cursor).map(|cell| (index, cell)))
        })
        .flatten();
    let mut group: RowMatches = None;
    let lines: Vec<Line<'static>> = rows
        .iter()
        .skip(top_row)
        .take(height)
        .enumerate()
        .map(|(offset, row)| {
            let matches = row_matches(&mut group, rows, top_row + offset, query.as_deref());
            let number_style = if !block_mode && row.doc_line == cursor_line { REVERSED } else { DIM };
            let number = match app.doc.lines.get(row.doc_line) {
                Some(line) if row.first && !line.is_blank() => line.line.to_string(),
                // A row that continues a wrapped line has a mark in place of the number.
                Some(_) if !row.first => WRAP_MARK.to_owned(),
                _ => String::new(),
            };
            let number_width = usize::from(gutter.saturating_sub(1));
            let in_focus = focused.as_ref().is_some_and(|block| block.lines.contains(&row.doc_line));
            let offsets = row.offsets();
            let kinds = note_kinds(&offsets, &annotated);
            let mut spans = vec![margin_span(in_focus, top_kind(&kinds), margin)];
            if gutter > 0 {
                spans.push(Span::styled(format!("{number:>number_width$}"), number_style));
                spans.push(Span::raw(" "));
            }
            let cursor = cursor_cell.filter(|&(index, _)| index == top_row + offset).map(|(_, cell)| cell);
            let flags = |ranges: &[std::ops::Range<usize>]| -> Vec<bool> {
                offsets
                    .iter()
                    .map(|at| at.is_some_and(|at| ranges.iter().any(|range| range.contains(&at))))
                    .collect()
            };
            let marks = Marks { kinds, selected: flags(selection.as_slice()) };
            spans.extend(row_spans(row, &matches, cursor, &marks));
            Line::from(spans)
        })
        .collect();
    if let Some(block) = &focused {
        fill_focus(
            frame,
            Rect { width: fill_width, ..area },
            rows.iter().skip(top_row).take(height).map(|row| block.lines.contains(&row.doc_line)),
        );
    }
    push_doc_hits(app, area, top_row, margin + gutter);
    frame.render_widget(Paragraph::new(lines), area);
}

/// The width of the margin and of the line number gutter in a document area. Column 0 is the
/// margin for the focus bar. Plain text and code keep the line number gutter.
fn margin_and_gutter(doc: &Doc, area: Rect) -> (u16, u16) {
    let margin = 1.min(area.width.saturating_sub(1));
    let gutter = if doc.kind == DocKind::Plain {
        gutter_width(doc).min(area.width.saturating_sub(1 + margin))
    } else {
        0
    };
    (margin, gutter)
}

/// The margin cell of a row: the cyan focus bar in a focused block, else a bar in the color of the
/// note under the row, else blanks.
fn margin_span(in_focus: bool, note: Option<Kind>, margin: u16) -> Span<'static> {
    if margin > 0 && (in_focus || note.is_some()) {
        let color = if in_focus { FOCUS } else { note.map_or(FOCUS, kind_color) };
        Span::styled("\u{258d}", Style::new().fg(color))
    } else {
        Span::raw(" ".repeat(usize::from(margin)))
    }
}

/// Give the rows of the focused block the focus background over the whole width, also the blank
/// rows inside the block. `inside` tells for each row on the screen if it is in the block.
fn fill_focus(frame: &mut Frame, area: Rect, inside: impl Iterator<Item = bool>) {
    let fill = Style::new().bg(FILL);
    for (offset, inside) in inside.enumerate() {
        if inside {
            let y = area.y + u16::try_from(offset).unwrap_or(0);
            frame.buffer_mut().set_style(Rect::new(area.x, y, area.width, 1), fill);
        }
    }
}

/// Push the hit areas of the document rows on the screen. A block reaches the whole row, and the
/// text area lies over it, so a click in the margin or the gutter gives the block and a click in the
/// text gives the cell. `DocCell` holds the index of the visual row and the column where the text starts.
fn push_doc_hits(app: &mut App, area: Rect, top_row: usize, left: u16) {
    let height = usize::from(area.height);
    let text_x = area.x + left;
    let text_width = area.width.saturating_sub(left);
    let rows = app.cache.get(&app.doc, app.width);
    let shown = rows.len().saturating_sub(top_row).min(height);
    let mut block_rects: Vec<(usize, u16, u16)> = Vec::new();
    for offset in 0..shown {
        let Some(row) = rows.get(top_row + offset) else { break };
        let y = area.y + u16::try_from(offset).unwrap_or(0);
        let Some(index) =
            app.doc.blocks.partition_point(|block| block.lines.start <= row.doc_line).checked_sub(1).filter(
                |&index| app.doc.blocks.get(index).is_some_and(|block| block.lines.end > row.doc_line),
            )
        else {
            continue;
        };
        match block_rects.last_mut() {
            Some((last, from, count)) if *last == index && *from + *count == y => *count += 1,
            _ => block_rects.push((index, y, 1)),
        }
    }
    for (index, y, count) in block_rects {
        app.hits.push(Rect::new(area.x, y, area.width, count), Hit::Block(index));
    }
    if text_width == 0 {
        return;
    }
    for offset in 0..shown {
        let row = top_row + offset;
        let y = area.y + u16::try_from(offset).unwrap_or(0);
        app.hits.push(Rect::new(text_x, y, text_width, 1), Hit::DocCell { row, col: text_x });
    }
}

fn style_of(style: SpanStyle) -> Style {
    let mut out = Style::new();
    if let Some(level) = style.heading {
        out = out.fg(FOCUS).add_modifier(Modifier::BOLD);
        if level == 1 {
            out = out.add_modifier(Modifier::UNDERLINED);
        }
    }
    if style.strong {
        out = out.add_modifier(Modifier::BOLD);
    }
    if style.emphasis {
        out = out.add_modifier(Modifier::ITALIC);
    }
    if style.code || style.code_block {
        // The syntax style of a colored block sets the foreground. A style without a color keeps the
        // default color of the terminal.
        out = match style.syntax {
            Some(syntax) => out.patch(syntax),
            None => out.fg(CODE),
        };
    } else if let Some(syntax) = style.syntax {
        // A source file has colors but no code style.
        out = out.patch(syntax);
    }
    if style.strike {
        out = out.add_modifier(Modifier::CROSSED_OUT);
    }
    if style.link {
        out = out.fg(LINK).add_modifier(Modifier::UNDERLINED);
    }
    if style.quote || style.rule {
        out = out.add_modifier(Modifier::DIM);
    }
    out
}

/// The style of a span. Display text in an alert (the bar and the label) has the color of the
/// alert. Display text in a code block (the language label) is dim.
fn span_style(span: &DocSpan) -> Style {
    let out = style_of(span.style);
    if span.source.is_some() {
        return out;
    }
    match span.style.alert {
        Some(kind) => out.fg(alert_color(kind)).remove_modifier(Modifier::DIM),
        None if span.style.code_block => out.add_modifier(Modifier::DIM),
        None => out,
    }
}

/// The first row of a `DocLine` and the matches of each of its rows.
type RowMatches = Option<(usize, Vec<Vec<std::ops::Range<usize>>>)>;

#[cfg(test)]
thread_local! {
    /// The number of searches over a joined `DocLine` on this thread. A test counts them.
    static MATCH_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static MATCH_RUNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The matches of `query` in each row of the `DocLine` that has row `index`, as character ranges of
/// each row, with the index of the first row of the group. A match can go over a wrap: the rows of
/// one `DocLine` are joined with the space that the wrap removed. The line is searched once.
fn group_matches(
    rows: &[VisualLine],
    index: usize,
    query: &str,
) -> (usize, Vec<Vec<std::ops::Range<usize>>>) {
    let Some(row) = rows.get(index) else { return (index, Vec::new()) };
    let start = rows.partition_point(|other| other.doc_line < row.doc_line);
    let group: Vec<&VisualLine> =
        rows.iter().skip(start).take_while(|other| other.doc_line == row.doc_line).collect();
    // A wrap that dropped its space needs one here. A wrap that kept it does not.
    let mut joined = String::new();
    let mut spans = Vec::with_capacity(group.len());
    // A wrapped row starts with the blank prefix of the hanging indent. It is not text of the line, so
    // the search skips it. It is never wider than the prefix of the first row.
    let lead = |row: &VisualLine| row.offsets().iter().take_while(|offset| offset.is_none()).count();
    let hang = group.first().map_or(0, |row| lead(row));
    let mut begin = 0;
    for (part, row) in group.iter().enumerate() {
        let skip = if part == 0 { 0 } else { lead(row).min(hang) };
        let text: String = row.plain().chars().skip(skip).collect();
        let length = text.chars().count();
        spans.push((begin, begin + length, skip));
        joined.push_str(&text);
        begin += length;
        if !text.ends_with(' ') {
            joined.push(' ');
            begin += 1;
        }
    }
    #[cfg(test)]
    MATCH_RUNS.with(|runs| runs.set(runs.get() + 1));
    let matches = match_ranges(&joined, query);
    // The matches are sorted and do not overlap: one index walks them for all rows.
    let mut next = 0;
    let per_row = spans
        .into_iter()
        .map(|(from, to, skip)| {
            while matches.get(next).is_some_and(|range| range.end <= from) {
                next += 1;
            }
            let mut row = Vec::new();
            for range in matches.iter().skip(next).take_while(|range| range.start < to) {
                #[cfg(test)]
                MATCH_VISITS.with(|visits| visits.set(visits.get() + 1));
                row.push(range.start.max(from) - from + skip..range.end.min(to) - from + skip);
            }
            row
        })
        .collect();
    (start, per_row)
}

/// The matches of row `index`. `group` holds the matches of the `DocLine` of the last row: the rows
/// of one `DocLine` follow each other, so each line is searched once for a frame.
fn row_matches(
    group: &mut RowMatches,
    rows: &[VisualLine],
    index: usize,
    query: Option<&str>,
) -> Vec<std::ops::Range<usize>> {
    let Some(query) = query else { return Vec::new() };
    let stale =
        group.as_ref().is_none_or(|(start, per_row)| index < *start || index >= start + per_row.len());
    if stale {
        *group = Some(group_matches(rows, index, query));
    }
    group.as_ref().and_then(|(start, per_row)| per_row.get(index - start)).cloned().unwrap_or_default()
}

/// For each character of a row: the type of the note over it. Where notes of two types overlap,
/// the type with the higher rank shows.
fn note_kinds(offsets: &[Option<usize>], annotated: &[(std::ops::Range<usize>, Kind)]) -> Vec<Option<Kind>> {
    offsets
        .iter()
        .map(|at| {
            let at = (*at)?;
            annotated
                .iter()
                .filter(|(range, _)| range.contains(&at))
                .map(|(_, kind)| *kind)
                .max_by_key(|kind| rank(*kind))
        })
        .collect()
}

/// The type that shows in the margin of a row: the highest rank under any character of the row.
fn top_kind(kinds: &[Option<Kind>]) -> Option<Kind> {
    kinds.iter().flatten().copied().max_by_key(|kind| rank(*kind))
}

/// Which characters of a row are under a note, of which type, and which are selected.
struct Marks {
    kinds: Vec<Option<Kind>>,
    selected: Vec<bool>,
}

/// The spans of a row, with the matches marked, the cursor cell reversed, the text under a note in
/// the style of its type, and the selection reversed.
fn row_spans(
    row: &VisualLine,
    matches: &[std::ops::Range<usize>],
    cursor: Option<usize>,
    marks: &Marks,
) -> Vec<Span<'static>> {
    let highlight = MATCH;
    let mut out = Vec::new();
    let mut position = 0;
    for span in &row.spans {
        let text = &span.text;
        let base = span_style(span);
        let style_at = |position: usize| {
            let noted = match marks.kinds.get(position) {
                Some(Some(kind)) => base.patch(range_style(*kind)),
                _ => base,
            };
            let selected = marks.selected.get(position) == Some(&true);
            if cursor == Some(position) || selected {
                noted.add_modifier(Modifier::REVERSED)
            } else if matches.iter().any(|range| range.contains(&position)) {
                highlight
            } else {
                noted
            }
        };
        let mut current = String::new();
        let mut current_style = base;
        for c in text.chars() {
            let style = style_at(position);
            if style != current_style && !current.is_empty() {
                out.push(Span::styled(std::mem::take(&mut current), current_style));
            }
            current_style = style;
            current.push(c);
            position += 1;
        }
        if !current.is_empty() {
            out.push(Span::styled(current, current_style));
        }
    }
    out
}

/// The first row on the screen of a list of `count` rows with `height` rows of room: `wanted` when
/// the wheel scrolled the list, else the first row that keeps `cursor` in view.
fn list_top(wanted: Option<usize>, cursor: usize, count: usize, height: usize) -> usize {
    match wanted {
        Some(top) => top.min(count.saturating_sub(height)),
        None => cursor.saturating_sub(height.saturating_sub(1)),
    }
}

/// After a draw, the wheel scroll of a list is the first row that the list shows. A wheel step past the
/// end then builds no hidden rows, so the next step back moves the view at once.
fn settle(wanted: &mut Option<usize>, shown: usize) {
    if wanted.is_some() {
        *wanted = Some(shown);
    }
}

/// The lines of a list: the first line is a header, and the rest scrolls with the cursor, or from
/// `wanted` after the wheel. The result is the index of the first row on the screen and the screen
/// row where it is.
fn draw_list(
    frame: &mut Frame,
    inner: Rect,
    header: Option<String>,
    rows: Vec<Line<'static>>,
    (cursor, wanted): (usize, Option<usize>),
    marked: bool,
) -> (usize, u16) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    if let Some(header) = header {
        lines.push(Line::styled(fit(&header, inner.width), BOLD));
    }
    let first_y = inner.y + u16::try_from(lines.len()).unwrap_or(0);
    let height = usize::from(inner.height).saturating_sub(lines.len());
    let offset = list_top(wanted, cursor, rows.len(), height);
    for (index, line) in rows.into_iter().enumerate().skip(offset).take(height) {
        lines.push(if marked && index == cursor { line.patch_style(REVERSED) } else { line });
    }
    frame.render_widget(Paragraph::new(lines), inner);
    (offset, first_y)
}

/// Put one hit for each row of a list on the screen, from the row `offset` at the screen row `first_y`.
fn push_rows(
    app: &mut App,
    inner: Rect,
    (offset, first_y): (usize, u16),
    count: usize,
    hit: fn(usize) -> Hit,
) {
    let shown = usize::from(inner.bottom().saturating_sub(first_y));
    for (row, index) in (offset..count).take(shown).enumerate() {
        let y = first_y + u16::try_from(row).unwrap_or(0);
        app.hits.push(Rect::new(inner.x, y, inner.width, 1), hit(index));
    }
}

/// The number of notes in the open files below each directory.
fn notes_by_directory(app: &App) -> HashMap<PathBuf, usize> {
    let mut counts: HashMap<PathBuf, usize> = HashMap::new();
    for (id, file) in &app.files {
        let count = app.reviews.get(id).map_or(0, |review| review.annotations.len());
        if count == 0 {
            continue;
        }
        for parent in file.relative.ancestors().skip(1).filter(|parent| !parent.as_os_str().is_empty()) {
            *counts.entry(parent.to_path_buf()).or_default() += count;
        }
    }
    counts
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |name| name.to_string_lossy().into_owned())
}

/// The border style of a part: the focus color when it has the focus.
fn focus_border(focused: bool) -> Style {
    if focused { Style::new().fg(FOCUS) } else { Style::new() }
}

fn draw_tree(frame: &mut Frame, app: &mut App, area: Rect, borders: Borders) {
    let border = focus_border(app.focus == Focus::Tree);
    let block = Block::new().borders(borders).border_style(border).title(Span::styled(" Tree ", BOLD));
    let outer = area;
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if !app.tree.is_loaded() {
        frame.render_widget(Paragraph::new(fit("Scanning…", inner.width)), inner);
        return;
    }
    // The legend takes the top of the area when the area is big enough. The rows go below it.
    let area = if legend_fits(inner) {
        draw_legend(frame, Rect { height: LEGEND_ROWS, ..inner });
        Rect { y: inner.y + LEGEND_ROWS, height: inner.height - LEGEND_ROWS, ..inner }
    } else {
        inner
    };
    let filtering = app.tree.filter().is_some_and(|text| !text.is_empty());
    let counts = notes_by_directory(app);
    let rows: Vec<Line<'static>> = app
        .tree
        .visible()
        .iter()
        .map(|row| {
            let path = &row.entry.path;
            if row.entry.is_dir {
                let arrow = if app.tree.is_expanded(path) { "▾" } else { "▸" };
                let count = counts.get(path).map_or_else(String::new, |count| format!(" {count}"));
                let text = format!("   {}{arrow} {}/", "  ".repeat(row.depth), file_name(path));
                let mut spans = vec![Span::raw(text)];
                if !count.is_empty() {
                    spans.push(Span::styled(count, Style::new().fg(WARN)));
                }
                Line::from(fit_spans(spans, area.width))
            } else {
                let name = if filtering || row.changed_section {
                    path.display().to_string()
                } else {
                    file_name(path)
                };
                let kind = if app.shown_file() == Some(path.as_path()) {
                    FileMark::Shown
                } else if app.is_open(path) {
                    FileMark::Open
                } else {
                    FileMark::Closed
                };
                file_row(
                    &"  ".repeat(row.depth),
                    &name,
                    kind,
                    app.is_marked(path),
                    app.tree.is_changed(path),
                    area.width,
                )
            }
        })
        .collect();
    let header = app.tree.filter().map(|text| format!("/{text}")).or_else(|| {
        let count = app.tree.changed_count();
        (count > 0).then(|| format!("changed by the agent: {count}"))
    });
    if rows.is_empty() {
        let note = if header.is_some() { "no match" } else { "no files" };
        let mut lines = Vec::new();
        if let Some(header) = header {
            lines.push(Line::styled(fit(&header, area.width), BOLD));
        }
        lines.push(Line::raw(fit(note, area.width)));
        frame.render_widget(Paragraph::new(lines), area);
        return;
    }
    // Without the focus, the tree shows no cursor.
    let cursor = (app.tree.index, app.scroll.tree);
    let count = rows.len();
    let place = draw_list(frame, area, header, rows, cursor, app.focus == Focus::Tree);
    app.tops.tree = place.0;
    settle(&mut app.scroll.tree, place.0);
    push_rows(app, area, place, count, Hit::TreeRow);
    if borders.contains(Borders::RIGHT) {
        let view = usize::from(area.bottom().saturating_sub(place.1));
        let track = beside(right_border(outer, inner), place.1, view);
        draw_bar(frame.buffer_mut(), track, (count, view, place.0), border);
    }
}

/// How a file shows in the tree.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FileMark {
    /// The file on the screen.
    Shown,
    /// An open file that is not on the screen.
    Open,
    /// A file that is not open.
    Closed,
}

/// The rows of the legend box: four text rows and a border above and below.
const LEGEND_ROWS: u16 = 6;
/// The least height of the tree area that has a legend.
const LEGEND_MIN_HEIGHT: u16 = 13;
/// The width of the longest text row of the legend, with its padding and borders, which is also the least width of the tree area.
const LEGEND_WIDTH: u16 = 22;

/// True when the area has room for the legend box and the tree rows below it.
fn legend_fits(area: Rect) -> bool {
    area.height >= LEGEND_MIN_HEIGHT && area.width >= LEGEND_WIDTH
}

/// The style of the shown mark and of the name of the shown file.
fn shown_style() -> Style {
    Style::new().fg(FOCUS).add_modifier(Modifier::BOLD)
}

/// The style of the `●` mark and of the note count of a directory.
fn unsent_style() -> Style {
    Style::new().fg(WARN)
}

/// The style of the `M` tag.
fn changed_style() -> Style {
    Style::new().fg(CHANGED)
}

/// A mark of the tree and of the documents list, with its style and the words of the legends.
#[derive(Clone, Copy)]
enum Mark {
    /// The document on the screen.
    Shown,
    /// A document with notes that no send took.
    Unsent,
    /// A file that the agent changed.
    Changed,
    /// An open file that changed on disk since it was read. Only the documents list has it.
    Disk,
}

impl Mark {
    fn span(self) -> Span<'static> {
        match self {
            Mark::Shown => Span::styled("▎", shown_style()),
            Mark::Unsent => Span::styled("●", unsent_style()),
            Mark::Changed => Span::styled("M", changed_style()),
            Mark::Disk => Span::raw("≠"),
        }
    }

    fn words(self) -> &'static str {
        match self {
            Mark::Shown => "shown",
            Mark::Unsent => "unsent notes",
            Mark::Changed => "changed by agent",
            Mark::Disk => "changed on disk",
        }
    }
}

/// A row of a file: the shown mark, the indent, the name, and on the right the `●` and `M` tags. A long
/// name is cut with `…` so the tags stay.
fn file_row(
    indent: &str,
    name: &str,
    kind: FileMark,
    unsent: bool,
    changed: bool,
    width: u16,
) -> Line<'static> {
    let tags = usize::from(unsent || changed) * 4;
    let prefix = format!("  {indent}  ");
    let room = usize::from(width).saturating_sub(1 + prefix.width() + tags);
    let name = fit(name, u16::try_from(room).unwrap_or(u16::MAX));
    let pad = usize::from(width).saturating_sub(1 + prefix.width() + name.width() + tags);
    let (lead, name_style) = match kind {
        FileMark::Shown => (Mark::Shown.span(), shown_style()),
        FileMark::Open => (Span::raw(" "), Style::new()),
        FileMark::Closed => (Span::raw(" "), DIM),
    };
    let mut spans = vec![lead, Span::raw(prefix), Span::styled(name, name_style)];
    if tags > 0 {
        spans.push(Span::raw(" ".repeat(pad + 1)));
        spans.push(if unsent { Mark::Unsent.span() } else { Span::raw(" ") });
        spans.push(Span::raw(" "));
        spans.push(if changed { Mark::Changed.span() } else { Span::raw(" ") });
    }
    Line::from(spans)
}

/// The spans cut to `width` columns. A cut ends with `…`, in the style of the span that it cuts.
fn fit_spans(spans: Vec<Span<'static>>, width: u16) -> Vec<Span<'static>> {
    let mut left = usize::from(width);
    let mut out = Vec::new();
    for span in spans {
        if left == 0 {
            break;
        }
        if span.content.width() <= left {
            left -= span.content.width();
            out.push(span);
        } else {
            let cut = fit(&span.content, u16::try_from(left).unwrap_or(u16::MAX));
            out.push(Span::styled(cut, span.style));
            break;
        }
    }
    out
}

/// The legend box: it explains the marks of the rows with the same colors.
fn draw_legend(frame: &mut Frame, area: Rect) {
    let block = Block::new().borders(Borders::ALL).title(Span::styled(" Legend ", BOLD));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut lines: Vec<Line<'static>> = [Mark::Shown, Mark::Unsent, Mark::Changed]
        .into_iter()
        .map(|mark| Line::from(vec![Span::raw(" "), mark.span(), Span::raw(format!(" {}", mark.words()))]))
        .collect();
    lines.push(Line::from(vec![Span::raw(" "), Span::styled("gray", DIM), Span::raw(": not open")]));
    frame.render_widget(Paragraph::new(lines), inner);
}

fn draw_finder(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(focus_border(true))
        .title(Span::styled(" Find file ", BOLD));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let rows: Vec<String> = app
        .finder
        .results()
        .map(|path| {
            let dot = if app.is_marked(Path::new(path)) { "●" } else { " " };
            format!("{dot} {path}")
        })
        .collect();
    let header = Some(format!("> {}", app.finder.query));
    if rows.is_empty() {
        let lines = vec![
            Line::styled(fit(&format!("> {}", app.finder.query), inner.width), BOLD),
            Line::raw(fit(if app.tree.is_loaded() { "no match" } else { "Scanning…" }, inner.width)),
        ];
        frame.render_widget(Paragraph::new(lines), inner);
        return;
    }
    let count = rows.len();
    let lines = rows.iter().map(|text| Line::raw(fit(text, inner.width))).collect();
    let place = draw_list(frame, inner, header, lines, (app.finder.index, app.scroll.boxed), true);
    app.tops.boxed = place.0;
    settle(&mut app.scroll.boxed, place.0);
    push_rows(app, inner, place, count, Hit::ListRow);
    let view = usize::from(inner.bottom().saturating_sub(place.1));
    let track = beside(right_border(area, inner), place.1, view);
    draw_bar(frame.buffer_mut(), track, (count, view, place.0), focus_border(true));
}

/// A row of the documents list.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ListLine {
    Blank,
    Header(&'static str),
    /// The document with this index in `app.replies`.
    Document(usize),
}

/// The rows of the documents list from the top: a blank row, then a header and the rows of each kind
/// of document, with a blank row between the kinds. The drawing, the clicks, and the scroll all use
/// these rows, so a row on the screen always maps to the same document.
fn document_lines(app: &App) -> Vec<ListLine> {
    let of_kind = |files: bool| -> Vec<usize> {
        let same = |reply: &Reply| app.files.contains_key(&reply.id) == files;
        app.replies.iter().enumerate().filter(|(_, reply)| same(reply)).map(|(index, _)| index).collect()
    };
    let mut lines = vec![ListLine::Blank];
    for (word, indexes) in [("Replies", of_kind(false)), ("Files", of_kind(true))] {
        if indexes.is_empty() {
            continue;
        }
        if lines.len() > 1 {
            lines.push(ListLine::Blank);
        }
        lines.push(ListLine::Header(word));
        lines.extend(indexes.into_iter().map(ListLine::Document));
    }
    lines
}

/// The legend row of the documents list, with the marks that its rows can have. `None` without documents.
fn documents_legend(app: &App) -> Option<Line<'static>> {
    if app.replies.is_empty() {
        return None;
    }
    let mut marks = vec![Mark::Shown, Mark::Unsent];
    if !app.files.is_empty() {
        marks.push(Mark::Changed);
    }
    if app.files.keys().any(|id| app.changes.contains_key(id)) {
        marks.push(Mark::Disk);
    }
    let mut spans = vec![Span::raw("  ")];
    for (position, mark) in marks.into_iter().enumerate() {
        if position > 0 {
            spans.push(Span::raw("   "));
        }
        spans.push(mark.span());
        spans.push(Span::raw(format!(" {}", mark.words())));
    }
    Some(Line::from(spans))
}

/// The least height of the documents list with its legend: three list rows, a blank row, and the legend.
const LIST_LEGEND_MIN_HEIGHT: u16 = 5;
/// Below this inner width of the box, the documents list shows no date.
const LIST_DATE_MIN_WIDTH: u16 = 60;

/// The legend of the documents list when it fits a body of `width` columns and `height` rows.
fn fitting_legend(app: &App, width: u16, height: u16) -> Option<Line<'static>> {
    documents_legend(app)
        .filter(|legend| legend.width() <= usize::from(width) && height >= LIST_LEGEND_MIN_HEIGHT)
}

/// The rows of content that the documents list wants in a box of `box_width` columns with borders.
fn documents_rows(app: &App, box_width: u16) -> usize {
    let body = box_width.saturating_sub(4);
    let legend = documents_legend(app).is_some_and(|legend| legend.width() <= usize::from(body));
    document_lines(app).len() + if legend { 2 } else { 0 }
}

/// The columns of the document rows that depend on all rows: the width of the number, the date, and
/// the width of the note count.
struct DocumentColumns {
    number: usize,
    dates: bool,
    count: usize,
    width: usize,
}

fn note_count(app: &App, index: usize) -> String {
    let count = app
        .replies
        .get(index)
        .and_then(|reply| app.reviews.get(&reply.id))
        .map_or(0, |r| r.annotations.len());
    match count {
        0 => String::new(),
        1 => "1 note".to_owned(),
        count => format!("{count} notes"),
    }
}

/// A row of the documents list: the shown mark, the number, the `●` mark, the `M` and `≠` marks of a
/// file or the date of a reply, the text, and on the right the note count. A long text is cut with `…` so the
/// count stays.
fn document_row(app: &App, index: usize, columns: &DocumentColumns) -> Line<'static> {
    let Some(reply) = app.replies.get(index) else { return Line::raw("") };
    let file = app.files.get(&reply.id);
    let shown = index == app.selected;
    let unsent = app.reviews.get(&reply.id).is_some_and(Review::has_unsent);
    let mut spans = vec![
        if shown { Mark::Shown.span() } else { Span::raw(" ") },
        Span::raw(format!(" {:>width$}  ", index + 1, width = columns.number)),
        if unsent { Mark::Unsent.span() } else { Span::raw(" ") },
        Span::raw("  "),
    ];
    let text = if let Some(file) = file {
        let changed = app.tree.is_changed(&file.relative);
        spans.push(if changed { Mark::Changed.span() } else { Span::raw(" ") });
        spans.push(Span::raw("  "));
        spans.push(if app.changes.contains_key(&reply.id) { Mark::Disk.span() } else { Span::raw(" ") });
        spans.push(Span::raw("  "));
        file.relative.display().to_string()
    } else {
        if columns.dates {
            let time = fit(&short_time(reply.at.as_deref(), &app.zone), 11);
            spans.push(Span::raw(format!("{time:<11}  ")));
        }
        reply.first_line().to_owned()
    };
    let count = if columns.count > 0 { columns.count + 2 } else { 0 };
    let used: usize = spans.iter().map(Span::width).sum();
    let room = columns.width.saturating_sub(used + count);
    let text = fit(&text, u16::try_from(room).unwrap_or(u16::MAX));
    let pad = room.saturating_sub(text.width());
    spans.push(Span::styled(text, if shown { BOLD } else { Style::new() }));
    if count > 0 {
        spans.push(Span::raw(format!(
            "{}  {:>width$}",
            " ".repeat(pad),
            note_count(app, index),
            width = columns.count
        )));
    }
    let line = Line::from(spans);
    if index == app.panel_index && app.focus == Focus::Box { line.patch_style(REVERSED) } else { line }
}

fn draw_reply_list(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(focus_border(true))
        .title(Span::styled(" Documents ", BOLD));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    if let ReplySource::Pick(candidates) = app.reply_source.clone() {
        draw_picker(frame, app, inner, &candidates, app.picker_index);
        let place = (candidates.len(), picker_rows(inner), app.tops.boxed);
        let track = beside(right_border(area, inner), inner.y + PICKER_TEXT_ROWS, place.1);
        draw_bar(frame.buffer_mut(), track, place, focus_border(true));
        return;
    }
    let reason: Vec<Line<'static>> = match &app.reply_source {
        ReplySource::Missing(message) => {
            vec![Line::raw(fit(message, inner.width)), Line::raw(fit("r looks again", inner.width))]
        }
        _ => Vec::new(),
    };
    let skip = u16::try_from(reason.len()).unwrap_or(u16::MAX).min(inner.height);
    frame.render_widget(Paragraph::new(reason), Rect { height: skip, ..inner });
    // One column of padding at each side.
    let body = Rect {
        x: inner.x + 1.min(inner.width),
        y: inner.y + skip,
        width: inner.width.saturating_sub(2),
        height: inner.height - skip,
    };
    let lines = document_lines(app);
    let legend = fitting_legend(app, body.width, body.height);
    let height = usize::from(body.height).saturating_sub(if legend.is_some() { 2 } else { 0 });
    let cursor = lines.iter().position(|&line| line == ListLine::Document(app.panel_index)).unwrap_or(0);
    let offset = list_top(app.scroll.boxed, cursor, lines.len(), height);
    app.tops.boxed = offset;
    settle(&mut app.scroll.boxed, offset);
    let documents = lines.iter().filter_map(|&line| match line {
        ListLine::Document(index) => Some(index),
        _ => None,
    });
    // The date drops before the legend (design rule 8): it shows only when the legend fits too.
    let legend_columns =
        documents_legend(app).map_or(0, |legend| u16::try_from(legend.width() + 2).unwrap_or(u16::MAX));
    let columns = DocumentColumns {
        number: app.replies.len().to_string().len().max(2),
        dates: inner.width >= LIST_DATE_MIN_WIDTH.max(legend_columns)
            && app.replies.iter().any(|reply| !app.files.contains_key(&reply.id) && reply.at.is_some()),
        count: documents.map(|index| note_count(app, index).width()).max().unwrap_or(0),
        width: usize::from(body.width),
    };
    let mut rows: Vec<Line<'static>> = Vec::new();
    for (row, &line) in lines.iter().enumerate().skip(offset).take(height) {
        rows.push(match line {
            ListLine::Blank => Line::raw(""),
            ListLine::Header(word) => Line::styled(fit(&format!("  {word}"), body.width), BOLD),
            ListLine::Document(index) => {
                let y = body.y + u16::try_from(row - offset).unwrap_or(u16::MAX);
                app.hits.push(Rect::new(inner.x, y, inner.width, 1), Hit::ListRow(index));
                document_row(app, index, &columns)
            }
        });
    }
    frame.render_widget(Paragraph::new(rows), body);
    if let Some(legend) = legend {
        frame.render_widget(Paragraph::new(legend), Rect { y: body.bottom() - 1, height: 1, ..body });
    }
    let place = (lines.len(), height, offset);
    let track = beside(right_border(area, inner), body.y, height);
    draw_bar(frame.buffer_mut(), track, place, focus_border(true));
}

fn kind_word(kind: Kind) -> &'static str {
    match kind {
        Kind::Comment => "comment",
        Kind::Delete => "delete",
        Kind::LooksGood => "looks good",
        Kind::Replace => "replace",
    }
}

fn draw_annotation_list(frame: &mut Frame, app: &mut App, area: Rect, borders: Borders) {
    let border = focus_border(app.focus == Focus::Rail);
    let block = Block::new().borders(borders).border_style(border).title(Span::styled(" Annotations ", BOLD));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    // With a right border, the bar is on it. Without one, the last column of the list is for the bar.
    let (inner, track) = if borders.contains(Borders::RIGHT) {
        (inner, right_border(area, inner))
    } else {
        let width = inner.width.saturating_sub(1);
        (Rect { width, ..inner }, Rect { x: inner.x + width, width: inner.width - width, ..inner })
    };
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let items = app.review().map(Review::in_order).unwrap_or_default();
    if items.is_empty() {
        frame.render_widget(Paragraph::new(fit("no annotations yet", inner.width)), inner);
        return;
    }
    let visible = usize::from(inner.height / 2).max(1);
    let offset = list_top(app.scroll.notes, app.annotation_index, items.len(), visible);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut rows: Vec<usize> = Vec::new();
    for (index, annotation) in items.iter().enumerate().skip(offset).take(visible) {
        let bang = if annotation.detached { "!" } else { " " };
        let label = annotation.label.as_ref().map_or_else(String::new, |label| format!("  [{label}]"));
        let place = match annotation.scope {
            Scope::File => "▣ file".to_owned(),
            Scope::Range => format!("l.{}", app.doc.line_of(annotation.range.start)),
        };
        let first = format!("{bang}{:>2}  {place}  {}{label}", index + 1, kind_word(annotation.kind));
        let detail = match annotation.kind {
            Kind::Replace => annotation.replacement.as_deref().unwrap_or_default(),
            _ if annotation.note.trim().is_empty() && annotation.scope == Scope::File => "the whole file",
            _ if annotation.note.trim().is_empty() => annotation.quote.as_str(),
            _ => annotation.note.as_str(),
        };
        let second = format!("    {}", detail.lines().next().unwrap_or_default());
        let active = app.active_note() == Some(annotation.id);
        let style = if active {
            Style::new().fg(kind_color(annotation.kind)).add_modifier(Modifier::REVERSED)
        } else {
            Style::new()
        };
        let first = if active && !annotation.detached { first.replacen(bang, "▸", 1) } else { first };
        lines.push(Line::styled(fit(&first, inner.width), style));
        lines.push(Line::styled(fit(&second, inner.width), style.add_modifier(Modifier::DIM)));
        rows.push(index);
    }
    frame.render_widget(Paragraph::new(lines), inner);
    draw_bar(frame.buffer_mut(), track, (items.len(), visible, offset), border);
    app.tops.notes = offset;
    settle(&mut app.scroll.notes, offset);
    // Each item has two lines. Both lines reach the item.
    for (position, index) in rows.into_iter().enumerate() {
        let y = inner.y + u16::try_from(position * 2).unwrap_or(u16::MAX);
        let height = 2.min(inner.bottom().saturating_sub(y));
        if height > 0 {
            app.hits.push(Rect::new(inner.x, y, inner.width, height), Hit::ListRow(index));
        }
    }
}

/// True when the open editor is for a note on the whole file.
fn whole_file_editor(app: &App) -> bool {
    app.editor.as_ref().is_some_and(|editor| !editor.general && editor.scope == Scope::File)
}

/// The editor box. `area` is the text area of the document. The box has the width of the text
/// and goes directly below the rows of its range. When it does not fit there, it goes directly
/// above them. When it fits in neither place, or the range is not on the screen, it stays in `area`.
/// With `centered`, `area` is the screen and the box goes in its middle, with the width of a dialog.
/// The text shows in at most `MAX_ROWS` rows. The box follows the end of the text, or shows the rows
/// from the scroll of the editor.
fn draw_editor(frame: &mut Frame, app: &mut App, area: Rect, centered: bool) {
    let Some(editor) = app.editor.clone() else { return };
    if area.width < 4 || area.height < 5 {
        return;
    }
    let box_width = if centered { modal::box_width(area).max(4) } else { area.width };
    // One column stays free, so a caret at the end of a full row fits.
    let width = usize::from(box_width - 3);
    let rows = super::editor::rows(&editor.text, width);
    let (caret_row, _) = editor.caret(width);
    let top = editor.first_row(rows.len(), caret_row);
    let dim = DIM;
    let caret = REVERSED;
    let mut lines: Vec<Line> = rows
        .iter()
        .enumerate()
        .skip(top)
        .take(MAX_ROWS)
        .map(|(index, row)| {
            let text = |range: std::ops::Range<usize>| editor.text.get(range).unwrap_or_default().to_owned();
            if index != caret_row {
                return Line::raw(text(row.clone()));
            }
            // The caret is the reversed cell of the character after it, or a space at the end of the row.
            let at = editor.cursor.clamp(row.start, row.end);
            // A tab or a zero-width character has no cell of its own, so the caret is a space before it.
            let after = editor
                .text
                .get(at..row.end)
                .and_then(|tail| tail.chars().next())
                .filter(|c| !c.is_control() && c.width().unwrap_or(0) > 0);
            let next = after.map_or(at, |c| at + c.len_utf8());
            Line::from(vec![
                Span::raw(text(row.start..at)),
                Span::styled(after.map_or_else(|| " ".to_owned(), String::from), caret),
                Span::raw(text(next..row.end)),
            ])
        })
        .collect();
    if editor.text.is_empty() {
        let hint = match (editor.general, editor.kind) {
            (true, _) => "Write your note",
            (false, Kind::Replace) => "Write the new text",
            (false, _) => "Write your comment",
        };
        lines = vec![Line::from(vec![Span::styled(" ", caret), Span::styled(hint, dim)])];
    }
    let shown = lines.len();
    let height = u16::try_from(shown + 2).unwrap_or(u16::MAX).min(area.height);
    let rect = if centered {
        centered_box(area, box_width, height)
    } else {
        let anchor = if editor.has_place() { shown_rows(app, &editor.range) } else { None };
        Rect::new(area.x, editor_top(area, height, anchor), area.width, height)
    };
    if let Some(open) = app.editor.as_mut() {
        open.rows = rows.len();
        open.width = width;
        open.top = top;
        let text_rows = u16::try_from(shown).unwrap_or(u16::MAX).min(height.saturating_sub(2));
        open.area = Rect::new(rect.x + 1, rect.y + 1, rect.width - 2, text_rows);
    }
    let prefix = if app.editing_id.is_some() { "Edit " } else { "" };
    let title = if editor.general {
        " Note ".to_owned()
    } else {
        let word = match editor.kind {
            Kind::Comment => "Comment",
            Kind::Delete => "Remove",
            Kind::LooksGood => "Looks good",
            Kind::Replace => "Replace",
        };
        match editor.scope {
            Scope::File => format!(" {prefix}{word} · whole file "),
            Scope::Range => format!(" {prefix}{word} · line {} ", app.doc.line_of(editor.range.start)),
        }
    };
    frame.render_widget(Clear, rect);
    app.hits.push(rect, Hit::Editor);
    let block = Block::new()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(focus_border(true))
        .title(Span::styled(title, BOLD));
    let inner = block.inner(rect);
    frame.render_widget(Paragraph::new(lines).block(block), rect);
    let view = usize::from(inner.height).min(shown);
    draw_bar(frame.buffer_mut(), right_border(rect, inner), (rows.len(), view, top), focus_border(true));
    draw_editor_buttons(frame, app, rect);
}

/// The first row of the editor box of `height` rows. `anchor` is the first and the last row of the
/// range on the screen, as offsets from the top of `area`.
fn editor_top(area: Rect, height: u16, anchor: Option<(usize, usize)>) -> u16 {
    let lowest = area.bottom().saturating_sub(height);
    let Some((first, last)) = anchor else { return lowest };
    let offset = |row: usize| area.y.saturating_add(u16::try_from(row).unwrap_or(u16::MAX));
    let below = offset(last + 1);
    let above = offset(first);
    if below.saturating_add(height) <= area.bottom() {
        below
    } else if above >= area.y.saturating_add(height) {
        above - height
    } else {
        below.min(lowest)
    }
}

/// The ` save ` and ` cancel ` buttons on the bottom border of the editor box, at its right end.
fn draw_editor_buttons(frame: &mut Frame, app: &mut App, rect: Rect) {
    const SAVE: &str = " save ";
    const CANCEL: &str = " cancel ";
    let width = |text: &str| u16::try_from(text.width()).unwrap_or(u16::MAX);
    let (save, cancel) = (width(SAVE), width(CANCEL));
    // The corners and one border cell before each button.
    if rect.height < 2 || rect.width < save + cancel + 4 {
        return;
    }
    let y = rect.bottom() - 1;
    let cancel_x = rect.right() - 2 - cancel;
    let save_x = cancel_x - 1 - save;
    let buffer = frame.buffer_mut();
    buffer.set_string(save_x, y, SAVE, BOLD);
    buffer.set_string(cancel_x, y, CANCEL, Style::new());
    app.hits.push(Rect::new(save_x, y, save, 1), Hit::EditorSave);
    app.hits.push(Rect::new(cancel_x, y, cancel, 1), Hit::EditorCancel);
}

/// `MM-DD HH:MM` in `zone` for an RFC 3339 time. Other text stays as it is.
fn short_time(at: Option<&str>, zone: &jiff::tz::TimeZone) -> String {
    let Some(at) = at else { return String::new() };
    match at.parse::<jiff::Timestamp>() {
        Ok(time) => time.to_zoned_datetime(zone.clone()).strftime("%m-%d %H:%M").to_string(),
        Err(_) => at.to_owned(),
    }
}

fn draw_picker(frame: &mut Frame, app: &mut App, area: Rect, candidates: &[Candidate], index: usize) {
    let now = SystemTime::now();
    let mut lines = vec![
        Line::raw(fit(
            "More than one session can belong to this agent. Choose one (newest first):",
            area.width,
        )),
        Line::raw(""),
    ];
    // The rows under the two lines of text. Scroll so that the selected row stays visible.
    let rows = picker_rows(area);
    let offset = list_top(app.scroll.boxed, index, candidates.len(), rows);
    app.tops.boxed = offset;
    settle(&mut app.scroll.boxed, offset);
    for (position, candidate) in candidates.iter().enumerate().skip(offset).take(rows) {
        let marker = if position == index { "▸" } else { " " };
        let text = format!("{marker} {} · {}", age(now, candidate.updated), candidate.last_line);
        let style = if position == index { REVERSED } else { Style::new() };
        lines.push(Line::styled(fit(&text, area.width), style));
    }
    frame.render_widget(Paragraph::new(lines), area);
    push_rows(app, area, (offset, area.y + PICKER_TEXT_ROWS), candidates.len(), Hit::ListRow);
}

/// The rows of text above the session rows of the picker.
const PICKER_TEXT_ROWS: u16 = 2;

/// The number of session rows of the picker in `area`: the rows under its two lines of text.
fn picker_rows(area: Rect) -> usize {
    usize::from(area.height.saturating_sub(PICKER_TEXT_ROWS)).max(1)
}

fn age(now: SystemTime, then: SystemTime) -> String {
    let seconds = now.duration_since(then).map_or(0, |age| age.as_secs());
    match seconds {
        0..60 => "updated just now".to_owned(),
        60..3600 => format!("updated {} min ago", seconds / 60),
        3600..86_400 => format!("updated {} h ago", seconds / 3600),
        _ => format!("updated {} d ago", seconds / 86_400),
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, reason = "tests assert by panicking")]
mod tests {

    #[allow(clippy::indexing_slicing, reason = "tests assert by panicking")]
    mod flow {
        use super::super::{HINT_GAP, Hint, flow_hints, text_width};
        use crate::keys::Action;

        /// `count` plain hints of eight columns, then `? help` and `q quit`.
        fn hints(count: usize) -> Vec<Hint> {
            let mut out: Vec<Hint> =
                (0..count).map(|n| Hint::new(None, "hint", &format!("{n:>3}"))).collect();
            out.push(Hint::new(Some(Action::Help), "?", "help"));
            out.push(Hint::new(Some(Action::Quit), "q", "quit"));
            out
        }

        fn row_width(row: &[Hint]) -> u16 {
            let gaps = u16::try_from(row.len().saturating_sub(1)).unwrap_or(0) * text_width(HINT_GAP);
            row.iter().map(|hint| text_width(&hint.text)).sum::<u16>() + gaps
        }

        fn texts(row: &[Hint]) -> Vec<&str> {
            row.iter().map(|hint| hint.text.as_str()).collect()
        }

        #[test]
        fn hints_that_fit_give_one_row() {
            let rows = flow_hints(80, 10, hints(3), 3);
            assert_eq!(rows.len(), 1);
            assert_eq!(texts(&rows[0]), ["hint   0", "hint   1", "hint   2", "? help", "q quit"]);
        }

        #[test]
        fn hints_for_twice_the_width_give_two_rows() {
            // Each hint takes eight columns and a gap of three: five of them and the two kept hints
            // need about twice 40 columns.
            let rows = flow_hints(40, 0, hints(5), 3);
            assert_eq!(rows.len(), 2, "{rows:?}");
            let bottom = rows.last().expect("bottom row");
            assert_eq!(bottom.last().map(|hint| hint.text.as_str()), Some("q quit"));
            assert_eq!(texts(bottom), ["hint   0", "hint   1", "? help", "q quit"]);
            assert_eq!(texts(&rows[0]), ["hint   2", "hint   3", "hint   4"]);
            assert!(rows.iter().all(|row| row_width(row) <= 40));
        }

        #[test]
        fn hints_for_five_times_the_width_give_three_rows_and_leave_out_the_rest() {
            let rows = flow_hints(40, 0, hints(20), 3);
            assert_eq!(rows.len(), 3, "{rows:?}");
            assert!(rows.iter().all(|row| row_width(row) <= 40));
            // The bottom row first, then the rows above it: the hints stay in order.
            let shown: Vec<&str> = rows.iter().rev().flat_map(|row| texts(row)).collect();
            assert_eq!(
                shown,
                [
                    "hint   0", "hint   1", "? help", "q quit", "hint   2", "hint   3", "hint   4",
                    "hint   5", "hint   6", "hint   7"
                ]
            );
        }

        #[test]
        fn one_row_at_most_leaves_out_the_hints_as_before() {
            let rows = flow_hints(40, 0, hints(20), 1);
            assert_eq!(rows.len(), 1);
            assert_eq!(texts(&rows[0]), ["hint   0", "hint   1", "? help", "q quit"]);
        }

        #[test]
        fn the_left_text_takes_room_from_the_bottom_row_only() {
            let rows = flow_hints(40, 9, hints(3), 3);
            assert_eq!(rows.len(), 2, "{rows:?}");
            assert_eq!(texts(&rows[1]), ["hint   0", "? help", "q quit"]);
            assert_eq!(texts(&rows[0]), ["hint   1", "hint   2"]);
        }

        #[test]
        fn no_hints_give_one_empty_row() {
            assert_eq!(flow_hints(40, 30, Vec::new(), 3), vec![Vec::<Hint>::new()]);
        }
    }

    #[test]
    #[allow(clippy::single_range_in_vec_init)]
    fn selection_wins_over_a_find_match() {
        use super::{Marks, range_style, row_spans, style_of};
        use crate::doc::{DocSpan, SpanStyle};
        use crate::review::Kind;
        use crate::wrap::VisualLine;
        use ratatui::style::{Color, Modifier, Style};
        let row = VisualLine {
            doc_line: 0,
            spans: vec![DocSpan { text: "abcdef".to_owned(), style: SpanStyle::default(), source: None }],
            first: true,
        };
        let marks = Marks {
            kinds: vec![Some(Kind::Comment); 6],
            selected: vec![false, true, false, false, false, false],
        };
        let spans = row_spans(&row, &[0..4], None, &marks);
        let style_of_char = |wanted: usize| {
            let mut at = 0;
            for span in &spans {
                let len = span.content.chars().count();
                if wanted < at + len {
                    return span.style;
                }
                at += len;
            }
            unreachable!()
        };
        let noted = style_of(SpanStyle::default()).patch(range_style(Kind::Comment));
        let highlight = Style::new().fg(Color::Black).bg(Color::Yellow);
        assert_eq!(style_of_char(1), noted.add_modifier(Modifier::REVERSED));
        assert_eq!(style_of_char(0), highlight);
        assert_eq!(style_of_char(2), highlight);
        assert_eq!(style_of_char(4), noted);
    }
    use jiff::tz::{TimeZone, offset};

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::super::hits::Hit;
    use super::super::{AgentState, App, Screen};
    use super::{draw, short_time};
    use crate::config::Config;
    use crate::replies::Reply;
    use crate::review::Kind;
    use crate::safety::Safety;

    #[test]
    fn a_search_finds_a_phrase_over_the_wrap_of_a_hanging_row() {
        let doc = crate::doc::Doc::parse("- alpha beta gamma delta\n");
        let rows = crate::wrap::wrap_doc(&doc, 14);
        let plain: Vec<String> = rows.iter().map(crate::wrap::VisualLine::plain).collect();
        assert_eq!(plain, ["- alpha beta ", "  gamma delta"]);
        let (start, per_row) = super::group_matches(&rows, 1, "beta gamma");
        assert_eq!(start, 0);
        let spans = |rows: &[Vec<std::ops::Range<usize>>]| -> Vec<Vec<(usize, usize)>> {
            rows.iter().map(|row| row.iter().map(|range| (range.start, range.end)).collect()).collect()
        };
        assert_eq!(spans(&per_row), [vec![(8, 13)], vec![(2, 7)]]);
        let (_, per_row) = super::group_matches(&rows, 0, "beta ");
        assert_eq!(
            spans(&per_row),
            [vec![(8, 13)], vec![]],
            "a match at the end of a row does not reach the indent"
        );
    }

    #[test]
    fn a_search_on_a_long_line_scans_the_line_once_for_each_frame() {
        let reply = Reply { id: "r".to_owned(), text: "abc ".repeat(25_000), at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, vec![reply], &Config::default());
        app.query = Some("abc".to_owned());
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        super::MATCH_RUNS.with(|runs| runs.set(0));
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let runs = super::MATCH_RUNS.with(std::cell::Cell::get);
        assert_eq!(runs, 1, "the line was joined and searched {runs} times in one frame");
    }

    #[test]
    fn a_dense_search_visits_each_match_about_once_for_each_frame() {
        let reply = Reply { id: "r".to_owned(), text: "ab ".repeat(30_000), at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, vec![reply], &Config::default());
        app.query = Some("a".to_owned());
        let mut terminal = Terminal::new(TestBackend::new(120, 40)).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        super::MATCH_VISITS.with(|visits| visits.set(0));
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let visits = super::MATCH_VISITS.with(std::cell::Cell::get);
        let rows = app.cache.get(&app.doc, 120).len();
        assert!(visits <= 30_000 + rows, "{visits} match visits for 30000 matches and {rows} rows");
    }

    #[test]
    fn the_footer_shows_the_question_only_when_the_box_cannot_show() {
        let reply = Reply { id: "r".to_owned(), text: "alpha\n".to_owned(), at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, vec![reply], &Config::default());
        app.confirm = Some(super::Confirm::Paste);
        let question = "Paste without Enter? Annorex closes after · y paste · n cancel";
        let small = super::footer_left(&app, false, super::Rect::new(0, 0, 29, 10)).expect("left");
        assert_eq!(small.0, question);
        let large = super::footer_left(&app, false, super::Rect::new(0, 0, 80, 24)).expect("left");
        assert_ne!(large.0, question);
    }

    #[test]
    fn doc_cells_exist_past_visual_row_65535() {
        let text = (0..70_000).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n\n");
        let reply = Reply { id: "r".to_owned(), text, at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, vec![reply], &Config::default());
        app.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        assert!(matches!(app.hits.at(2, 1), Some(Hit::DocCell { .. })));
    }

    #[test]
    fn each_visible_block_is_in_the_hit_map() {
        let reply = Reply { id: "r".to_owned(), text: "# T\n\none\ntwo\n\nthree\n".to_owned(), at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, vec![reply], &Config::default());
        // The view starts without a focus: `j` focuses the first block.
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let screen = terminal.backend().buffer().clone();
        let row_of = |text: &str| {
            (0..24u16)
                .find(|&y| {
                    (0..80u16)
                        .map(|x| screen.cell((x, y)).map_or(" ", |c| c.symbol()))
                        .collect::<String>()
                        .contains(text)
                })
                .expect("row")
        };
        let blocks = app.doc.blocks.len();
        assert_eq!(blocks, 3);
        for (text, index) in [("T", 0), ("one", 1), ("three", 2)] {
            let y = row_of(text);
            assert_eq!(app.hits.at(0, y), Some(&Hit::Block(index)), "margin of {text}");
            assert!(matches!(app.hits.at(2, y), Some(Hit::DocCell { .. })), "text of {text}");
        }
        // The second row of the block with two lines.
        assert_eq!(app.hits.at(0, row_of("two")), Some(&Hit::Block(1)));
        // The blank rows between blocks are in no block. A focus alone opens no action strip.
        assert_eq!(app.hits.at(0, row_of("three") - 1), None);
        assert_eq!(app.hits.at(0, row_of("one") - 1), None);
    }

    /// The column and the row of the first cell where `text` starts on the screen. A wide character
    /// fills two cells, and the second cell has an empty symbol, so each byte maps back to its cell.
    fn find(screen: &ratatui::buffer::Buffer, text: &str) -> (u16, u16) {
        let area = screen.area;
        for y in 0..area.height {
            let mut line = String::new();
            let mut cells = Vec::new();
            for x in 0..area.width {
                let symbol = screen.cell((x, y)).map_or(" ", |c| c.symbol());
                cells.extend(std::iter::repeat_n(x, symbol.len()));
                line.push_str(symbol);
            }
            if let Some(&x) = line.find(text).and_then(|at| cells.get(at)) {
                return (x, y);
            }
        }
        panic!("no {text:?} on the screen");
    }

    fn drawn(text: &str, keys: &str) -> (App, ratatui::buffer::Buffer) {
        let reply = Reply { id: "r".to_owned(), text: text.to_owned(), at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, vec![reply], &Config::default());
        // The view starts without a focus: `j` focuses the first block, then come the `keys`.
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        for c in keys.chars() {
            let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let screen = terminal.backend().buffer().clone();
        (app, screen)
    }

    #[test]
    fn the_strip_items_are_in_the_hit_map() {
        let (app, screen) = drawn("# T\n\none\n\ntwo\n", "j\n");
        for (key, word, kind) in [
            ("f ", "looks good", Kind::LooksGood),
            ("c ", "comment", Kind::Comment),
            ("d ", "remove", Kind::Delete),
            ("s ", "replace", Kind::Replace),
        ] {
            let (end, y) = find(&screen, word);
            let last = end + u16::try_from(word.len()).expect("len") - 1;
            assert_eq!(app.hits.at(last, y), Some(&Hit::Action(kind)), "{word}");
            // The key starts the item: the icon is between the key and the word.
            let (x, _) = find(&screen, &format!("{key}{}", super::super::cards::icon(kind)));
            assert_eq!(app.hits.at(x, y), Some(&Hit::Action(kind)), "{word}");
            assert_ne!(app.hits.at(x - 1, y), Some(&Hit::Action(kind)), "{word}");
        }
    }

    #[test]
    fn a_focus_alone_puts_no_action_in_the_hit_map() {
        let (app, screen) = drawn("# T\n\none\n\ntwo\n", "j");
        let area = screen.area;
        for y in 0..area.height {
            for x in 0..area.width {
                let hit = app.hits.at(x, y);
                assert!(!matches!(hit, Some(Hit::Action(_) | Hit::Bar)), "{x},{y}: {hit:?}");
            }
        }
    }

    #[test]
    fn the_editor_has_save_and_cancel_in_the_hit_map() {
        let (app, screen) = drawn("# T\n\none\n\ntwo\n", "jc");
        let (x, y) = find(&screen, " save ");
        assert_eq!(app.hits.at(x, y), Some(&Hit::EditorSave));
        assert_eq!(app.hits.at(x + 5, y), Some(&Hit::EditorSave));
        let (x, y) = find(&screen, " cancel ");
        assert_eq!(app.hits.at(x, y), Some(&Hit::EditorCancel));
        assert_eq!(app.hits.at(x + 7, y), Some(&Hit::EditorCancel));
        assert_ne!(app.hits.at(x + 8, y), Some(&Hit::EditorCancel));
    }

    #[test]
    fn the_editor_box_clamps_into_the_area_when_it_fits_neither_below_nor_above() {
        let area = ratatui::layout::Rect::new(0, 0, 40, 10);
        assert_eq!(super::editor_top(area, 6, Some((3, 5))), 4, "below is 6 + 6 > 10, above is 3 < 6");
        assert_eq!(super::editor_top(area, 3, Some((1, 2))), 3, "below fits");
        assert_eq!(super::editor_top(area, 3, Some((6, 8))), 3, "above fits");
        assert_eq!(super::editor_top(area, 3, None), 7, "no range: the bottom of the area");
    }

    /// A document of 40 short blocks, scrolled to the bottom, with `keys` typed on the last block.
    fn last_block_with(keys: &str) -> (App, ratatui::buffer::Buffer) {
        let text = (0..40).map(|i| format!("p{i}")).collect::<Vec<_>>().join("\n\n");
        let (mut app, _) = drawn(&text, "");
        app.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
        for c in keys.chars() {
            let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
        let mut terminal = Terminal::new(TestBackend::new(120, 24)).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let screen = terminal.backend().buffer().clone();
        (app, screen)
    }

    #[test]
    fn the_card_of_the_last_block_shows_at_the_bottom() {
        let (app, screen) = last_block_with("f");
        let (x, y) = find(&screen, "looks good");
        assert!(matches!(app.hits.at(x, y + 1), Some(Hit::Card(_))), "the moved card is clickable");
    }

    #[test]
    fn a_tall_card_of_the_last_block_shows_at_the_bottom() {
        let comment = "a long comment that wraps over several rows of the card in the margin of the screen";
        let (app, screen) = last_block_with(&format!("c{comment}\n"));
        let (x, y) = find(&screen, "comment");
        let body = (y + 1..24).find(|&row| app.hits.at(x, row) == Some(&Hit::Card(1)));
        assert!(body.is_some(), "the card is in the hit map");
        let (_, last) = find(&screen, "screen");
        assert!(last > y + 1, "the body takes more than one row");
    }

    #[test]
    fn each_card_shows_its_own_note_when_an_early_card_is_left_out() {
        // Ten notes, from the last block upward. The note `n{i}x` has the id `i + 1`.
        let keys = (0..10).fold(String::new(), |keys, i| keys + &format!("cn{i}x\nk"));
        let (app, screen) = last_block_with(&keys);
        let rows: Vec<String> = (0..24)
            .map(|y| (0..120).map(|x| screen.cell((x, y)).map_or(" ", |c| c.symbol())).collect())
            .collect();
        let mut shown = 0;
        for i in 0..10_u64 {
            let text = format!("n{i}x");
            let found = rows.iter().enumerate().find_map(|(y, row)| row.find(&text).map(|x| (x, y)));
            let Some((x, y)) = found else { continue };
            shown += 1;
            let (x, y) = (u16::try_from(x).expect("x"), u16::try_from(y).expect("y"));
            assert_eq!(app.hits.at(x, y), Some(&Hit::Card(i + 1)), "the card with {text}");
        }
        assert!(shown >= 5, "cards show: {shown}");
        assert!(shown < 10, "a card is left out: {shown}");
    }

    #[test]
    fn the_strip_goes_above_the_last_block_at_the_bottom() {
        let text = (0..40).map(|i| format!("p{i}")).collect::<Vec<_>>().join("\n\n");
        let (mut app, _) = drawn(&text, "");
        app.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let screen = terminal.backend().buffer().clone();
        let (_, bar) = find(&screen, "comment");
        let (_, last) = find(&screen, "p39");
        assert_eq!(bar + 1, last, "the strip is on the row above the block");
    }

    #[test]
    fn the_strip_hides_when_another_part_has_the_focus_or_the_find_input_is_open() {
        for keys in ["\na", "\n/", "\np", "\n?"] {
            let (_, screen) = drawn("# T\n\none\n", keys);
            let text: String = (0..24u16)
                .map(|y| {
                    (0..80u16).map(|x| screen.cell((x, y)).map_or(" ", |c| c.symbol())).collect::<String>()
                })
                .collect();
            assert!(!text.contains("c comment"), "after {keys:?}");
        }
        let (_, screen) = drawn("# T\n\none\n", "\n");
        assert_eq!(find(&screen, "comment").1, 2, "the strip shows after enter on the block");
    }

    #[test]
    fn the_strip_alone_belongs_to_the_bar() {
        let reply = Reply { id: "r".to_owned(), text: "one\ntwo\nthree\n".to_owned(), at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, vec![reply], &Config::default())
            .with_root(std::path::PathBuf::from("/work"));
        app.open_file(crate::files::LoadedFile {
            relative: std::path::PathBuf::from("a.txt"),
            text: "one\ntwo\nthree\n".to_owned(),
            stamp: crate::files::Stamp { size: 14, modified: None },
            size: 14,
            notice: None,
        });
        app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let screen = terminal.backend().buffer().clone();
        let (x, y) = find(&screen, "\u{2590}");
        let (end, _) = find(&screen, "\u{258c}");
        assert_eq!(y, find(&screen, "three").1 + 1, "below the block: it starts on the first row");
        assert_eq!(x, find(&screen, "one").0, "at the text column");
        assert_eq!(app.hits.at(x, y), Some(&Hit::Bar), "the left cap");
        assert_eq!(app.hits.at(end, y), Some(&Hit::Bar), "the right cap");
        assert_ne!(app.hits.at(0, y), Some(&Hit::Bar), "the margin of the row");
        assert_ne!(app.hits.at(end + 1, y), Some(&Hit::Bar), "the row after the strip");
    }

    /// A file viewer at 80 x 24 (one column) with a scanned tree, `a.txt` open with one note, and
    /// `keys` pressed after the first frame.
    fn one_column_with(keys: &str) -> (App, ratatui::buffer::Buffer) {
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, Vec::new(), &Config::default())
            .with_root(std::path::PathBuf::from("/work"));
        app.set_scan(crate::files::Scan {
            entries: vec![crate::files::Entry { path: "a.txt".into(), is_dir: false }],
            truncated: false,
        });
        app.open_file(crate::files::LoadedFile {
            relative: std::path::PathBuf::from("a.txt"),
            text: "one\ntwo\nthree\nfour\n".to_owned(),
            stamp: crate::files::Stamp { size: 19, modified: None },
            size: 19,
            notice: None,
        });
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
        for c in "jcnote\n".chars() {
            let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        for c in keys.chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
        let screen = terminal.backend().buffer().clone();
        (app, screen)
    }

    /// True when no cell of the body (rows 1 to 22) reaches the document below an overlay.
    fn no_doc_hit_in_the_body(app: &App) -> bool {
        (1..23u16).all(|y| {
            (0..80u16).all(|x| !matches!(app.hits.at(x, y), Some(Hit::Block(_) | Hit::DocCell { .. })))
        })
    }

    #[test]
    fn the_tree_over_the_document_covers_the_document_hits() {
        let (app, screen) = one_column_with("T");
        let (_, title) = find(&screen, "┌ Tree");
        assert_eq!(title, 1, "the tree covers the body");
        assert!(no_doc_hit_in_the_body(&app), "border, rows, and the empty rows below the last row");
        let (x, y) = find(&screen, "a.txt");
        assert_eq!(app.hits.at(x, y), Some(&Hit::TreeRow(0)));
        assert_eq!(app.hits.at(x, y + 3), Some(&Hit::BoxInside), "an empty row under the last tree row");
    }

    #[test]
    fn the_annotation_list_over_the_document_covers_the_document_hits() {
        let (app, screen) = one_column_with("a");
        let (_, title) = find(&screen, "┌ Annotations");
        assert_eq!(title, 1);
        assert!(no_doc_hit_in_the_body(&app));
        let (x, y) = find(&screen, "l.1  comment");
        assert_eq!(app.hits.at(x, y), Some(&Hit::ListRow(0)));
        assert_eq!(app.hits.at(x, y + 1), Some(&Hit::ListRow(0)), "the second line of the item");
    }

    #[test]
    fn reply_time_is_local() {
        let zone = TimeZone::fixed(offset(7));
        assert_eq!(short_time(Some("2026-11-09T10:48:00Z"), &zone), "11-09 17:48");
        assert_eq!(short_time(Some("2026-11-09T10:30:30.000Z"), &TimeZone::UTC), "11-09 10:30");
        let west = TimeZone::fixed(offset(-5));
        assert_eq!(short_time(Some("2026-11-09T02:10:00+00:00"), &west), "11-08 21:10", "the date moves too");
    }

    #[test]
    fn other_time_text_stays_as_it_is() {
        let zone = TimeZone::fixed(offset(7));
        assert_eq!(short_time(Some("yesterday"), &zone), "yesterday");
        assert_eq!(short_time(None, &zone), "");
    }

    mod header {
        use std::path::PathBuf;

        use super::super::{file_header, size_text};
        use crate::doc::DocKind;
        use crate::files::{FileNotice, Stamp};
        use crate::ui::app::OpenFile;

        fn open_file(path: &str, lines: usize, size: u64) -> OpenFile {
            OpenFile {
                relative: PathBuf::from(path),
                kind: DocKind::Plain,
                stamp: Stamp { size, modified: None },
                size,
                lines,
                language: None,
                no_colors: None,
                styles: None,
                colors_rx: None,
                notice: None,
            }
        }

        fn text(file: &OpenFile, language: Option<&str>, changed: bool, width: u16) -> String {
            file_header(file, language, changed, width)
                .spans
                .iter()
                .map(|span| span.content.as_ref())
                .collect()
        }

        #[test]
        fn file_header_shows_path_language_lines_size() {
            let file = open_file("src/lib.rs", 42, 1234);
            assert_eq!(
                text(&file, Some("Rust"), true, 80),
                "src/lib.rs · Rust · 42 lines · 1.2 KiB · changed"
            );
            assert_eq!(text(&file, None, false, 80), "src/lib.rs · 42 lines · 1.2 KiB");
            let narrow = text(&file, Some("Rust"), true, 40);
            assert!(narrow.starts_with("…/lib.rs · Rust · "), "{narrow}");
            assert!(narrow.chars().count() <= 40, "{narrow}");
            let long = open_file(&format!("{}.rs", "n".repeat(60)), 1, 7);
            let cut = text(&long, None, false, 40);
            assert!(
                cut.starts_with("nnnn") && cut.ends_with('…'),
                "a name with no folder is cut at the end: {cut}"
            );
            assert_eq!(cut.chars().count(), 40, "{cut}");
            let deep = open_file("crates/annorex/src/ui/draw.rs", 1, 7);
            assert_eq!(text(&deep, None, false, 40), "…/annorex/src/ui/draw.rs · 1 line · 7 B");
        }

        #[test]
        fn file_header_of_a_cut_file_says_that_the_lines_are_the_first_lines() {
            let mut file = open_file("big.log", 10_485, 3 * 1024 * 1024);
            file.notice = Some(FileNotice::Head { shown_lines: 10_485 });
            assert_eq!(text(&file, None, false, 80), "big.log · first 10,485 lines · 3.0 MiB");
        }

        #[test]
        fn sizes_use_binary_units() {
            assert_eq!(size_text(0), "0 B");
            assert_eq!(size_text(7), "7 B");
            assert_eq!(size_text(1023), "1023 B");
            assert_eq!(size_text(1234), "1.2 KiB");
            assert_eq!(size_text(1024), "1.0 KiB");
            assert_eq!(size_text(1_048_524), "1023.9 KiB");
            assert_eq!(size_text(1_048_525), "1.0 MiB", "1023.95 KiB rounds up to the next unit");
            assert_eq!(size_text(1024 * 1024 + 10), "1.0 MiB");
            assert_eq!(size_text(1024 * 1024 * 1024 - 1), "1.0 GiB");
            assert_eq!(size_text(5 * 1024 * 1024 * 1024), "5.0 GiB");
            assert_eq!(size_text(5000 * 1024 * 1024 * 1024), "5000.0 GiB");
        }
    }
}
