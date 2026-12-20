//! Reviewing many files: the open files, the combined export, and the quit question.

#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, reason = "tests assert by panicking")]

use std::path::PathBuf;

use annorex::agent::Agent;
use annorex::config::Config;
use annorex::files::{LoadedFile, Stamp};
use annorex::replies::Reply;
use annorex::safety::Safety;
use annorex::ui::{AgentState, App, Effect, Level, Screen, StartView, draw};
use annorex::watch::{Change, ChangeKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use unicode_width::UnicodeWidthStr;

fn state() -> AgentState {
    AgentState { agent: Some(Agent::ClaudeCode), safety: Safety::Clear { state: Some("idle".to_owned()) } }
}

fn loaded(relative: &str, text: &str) -> LoadedFile {
    LoadedFile {
        relative: PathBuf::from(relative),
        text: text.to_owned(),
        stamp: Stamp { size: text.len() as u64, modified: None },
        size: text.len() as u64,
        notice: None,
    }
}

fn files_app() -> App {
    let mut app =
        App::new(state(), Screen::Viewer, Vec::new(), &Config::default()).with_root(PathBuf::from("/work"));
    app.set_time_zone(jiff::tz::TimeZone::UTC);
    app
}

/// An app with `b.txt` and then `a.md` open. `a.md` is on the screen.
fn two_files() -> App {
    let mut app = files_app();
    app.open_file(loaded("b.txt", "beta line\nsecond line\n"));
    app.open_file(loaded("a.md", "# Title\n\nalpha text\n"));
    app
}

fn press_key(app: &mut App, code: KeyCode, modifiers: KeyModifiers) -> Effect {
    app.handle_key(KeyEvent::new(code, modifiers))
}

fn press(app: &mut App, keys: &str) {
    for c in keys.chars() {
        let code = if c == '\n' { KeyCode::Enter } else { KeyCode::Char(c) };
        press_key(app, code, KeyModifiers::NONE);
    }
}

/// The tree part (the first 28 columns) of the first row of the screen that contains `needle`.
fn row_of<'a>(screen: &'a str, needle: &str) -> &'a str {
    let tree = |line: &'a str| line.char_indices().nth(28).map_or(line, |(end, _)| &line[..end]);
    screen
        .lines()
        .map(tree)
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no row with {needle}:\n{screen}"))
}

fn render(app: &mut App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|frame| draw(frame, app)).expect("draw");
    let buffer = terminal.backend().buffer();
    let mut lines = Vec::new();
    for y in 0..height {
        let mut line = String::new();
        let mut x = 0;
        while x < width {
            let symbol = buffer.cell((x, y)).map_or(" ", |cell| cell.symbol());
            line.push_str(symbol);
            x += u16::try_from(symbol.width().max(1)).unwrap_or(1);
        }
        lines.push(line.trim_end().to_owned());
    }
    lines.join("\n")
}

#[test]
fn the_send_question_counts_the_notes_and_the_documents() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n");
    press(&mut app, "[");
    press(&mut app, "jcnote b\n");
    assert_eq!(press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT), Effect::None);
    render(&mut app, 120, 20);
    assert_eq!(
        app.question_footer(120).as_deref(),
        Some("Send 2 notes in 2 documents to Claude Code? · y send · n cancel")
    );
}

#[test]
fn export_joins_files_in_open_order() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n"); // a.md is on the screen: annotate it first
    press(&mut app, "[");
    press(&mut app, "jcnote b\n");
    let export = app.export();
    let b = export.find("# Annotations on b.txt").expect("b.txt section");
    let a = export.find("# Annotations on a.md").expect("a.md section");
    assert!(b < a, "the sections follow the order of opening:\n{export}");
    assert!(export.contains("> note a") && export.contains("> note b"), "{export}");
    assert!(export.contains("## Annotation 1 (line 1)"), "line numbers come from each file:\n{export}");
    let mut with_note = two_files();
    press(&mut with_note, "jcnote a\n");
    press(&mut with_note, "M");
    press(&mut with_note, "Please fix all.");
    assert_eq!(press_key(&mut with_note, KeyCode::Enter, KeyModifiers::NONE), Effect::SaveDraft);
    assert_eq!(
        press_key(&mut with_note, KeyCode::Char('y'), KeyModifiers::NONE),
        Effect::Send(annorex::deliver::DeliveryMode::Send)
    );
    assert!(
        with_note.export().starts_with("# Note\n\n> Please fix all.\n\n# Annotations on a.md"),
        "{}",
        with_note.export()
    );
}

#[test]
fn each_file_keeps_its_own_review() {
    let mut app = two_files();
    press(&mut app, "[");
    press(&mut app, "jcnote b\n");
    assert_eq!(app.review().expect("review").annotations.len(), 1);
    press(&mut app, "]");
    assert!(app.review().is_none_or(annorex::review::Review::is_empty), "a.md has no note");
    press(&mut app, "[");
    assert_eq!(app.review().expect("review").annotations[0].note, "note b");
}

#[test]
fn brackets_select_the_previous_and_next_file() {
    let mut app = two_files();
    assert_eq!(app.shown_reply_id(), Some("file:a.md"));
    press(&mut app, "[");
    assert_eq!(app.shown_reply_id(), Some("file:b.txt"));
    press(&mut app, "[");
    assert_eq!(app.shown_reply_id(), Some("file:b.txt"), "no file before the first");
    press(&mut app, "]]");
    assert_eq!(app.shown_reply_id(), Some("file:a.md"), "no file after the last");
    app.open_file(loaded("b.txt", "beta line\nsecond line\n"));
    assert_eq!(app.shown_reply_id(), Some("file:b.txt"), "opening an open file selects it");
    assert_eq!(app.reply_ids().len(), 2, "no second copy");
}

#[test]
fn list_marks_unsent_files() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n");
    let screen = render(&mut app, 120, 20);
    assert!(screen.lines().next().expect("header").contains("unsent in 1 file"), "{screen}");
    press(&mut app, "p");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Files") && screen.contains("b.txt") && screen.contains("a.md"), "{screen}");
    // The list is a box over the document: its rows end with the note counts.
    let row = |name: &str| screen.lines().find(|line| line.contains(&format!("  {name}"))).expect("row");
    assert!(row("a.md").contains("●") && row("a.md").contains("1 note"), "{screen}");
    assert!(!row("b.txt").contains('●') && !row("b.txt").contains("note"), "{screen}");
}

#[test]
fn the_close_question_cuts_the_name_and_keeps_the_keys() {
    let mut app = files_app();
    app.open_file(loaded("b.txt", "beta line\nsecond line\n"));
    let name = format!("{}/a.md", "long".repeat(15));
    app.open_file(loaded(&name, "# Title\n\nalpha text\n"));
    press(&mut app, "jcnote a\n");
    press(&mut app, "W");
    let footer = app.question_footer(80).expect("question");
    assert!(footer.contains("? It has unsent notes · y close · n keep open"), "{footer}");
}

#[test]
fn closing_a_file_with_unsent_notes_asks() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n");
    press(&mut app, "W");
    assert!(render(&mut app, 120, 12).contains("Close a.md? It has unsent notes"));
    let footer = app.question_footer(120).expect("question");
    assert!(footer.contains("Close a.md? It has unsent notes · y close · n keep open"), "{footer}");
    press(&mut app, "n");
    assert_eq!(app.reply_ids().len(), 2);
    press(&mut app, "Wy");
    assert_eq!(app.reply_ids(), ["file:b.txt"]);
    assert_eq!(app.shown_reply_id(), Some("file:b.txt"));
    assert!(!app.has_review("file:a.md"), "the notes of a closed file come back from the draft on disk");
    press(&mut app, "W");
    assert!(app.reply_ids().is_empty(), "a file without notes closes at once");
    assert_eq!(app.shown_reply_id(), None);
    assert_eq!(app.export(), "");
}

#[test]
fn plain_file_selection_gives_exact_ranges() {
    let mut app = files_app();
    let text = "fn main() {\n\tprintln!(\"héllo\");\n}\n";
    app.open_file(loaded("main.rs", text));
    // Text mode: the free cursor moves by line and by character.
    press(&mut app, "0jl");
    press(&mut app, "vllllllcx\n");
    press(&mut app, "g");
    press(&mut app, "jl");
    press(&mut app, &"l".repeat(10));
    press(&mut app, "vllllcy\n");
    let annotations = &app.review().expect("review").annotations;
    assert_eq!(annotations[0].quote, "println");
    assert_eq!(annotations[1].quote, "héllo");
    let start = text.find("héllo").expect("héllo");
    assert_eq!(annotations[1].range, start..start + "héllo".len());
}

#[test]
fn send_marks_all_files_sent() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n");
    press(&mut app, "[");
    press(&mut app, "jcnote b\n");
    assert_ne!(app.export(), "");
    app.finish_send("2026-11-09T12:00:00Z");
    assert!(app.export().is_empty(), "both files were sent");
    assert_eq!(app.unsent_replies(), Vec::<usize>::new());
    assert!(!app.export_all().is_empty(), "copy still has all notes");
    assert!(render(&mut app, 120, 12).contains("[ Sent"));
}

#[test]
fn quit_question_counts_files() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n");
    press(&mut app, "[");
    press(&mut app, "jcnote b\n");
    press(&mut app, "q");
    let screen = render(&mut app, 120, 12);
    assert!(
        screen.contains("Unsent notes in 2 documents") && screen.contains("[k] Keep the drafts"),
        "{screen}"
    );
    let footer = app.question_footer(120).expect("question");
    assert!(
        footer.contains("Unsent notes in 2 documents · s send · k keep the drafts · d discard · esc back"),
        "{footer}"
    );
    assert_eq!(press_key(&mut app, KeyCode::Char('d'), KeyModifiers::NONE), Effect::Discard);
    assert!(app.export().is_empty() && app.export_all().is_empty(), "d discards the notes of all files");
}

#[test]
fn snapshot_files_side_120x40() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n[jcnote b\n");
    press(&mut app, "p");
    insta::assert_snapshot!(render(&mut app, 120, 40));
}

#[test]
fn snapshot_files_bottom_80x24() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n");
    press(&mut app, "p");
    insta::assert_snapshot!(render(&mut app, 80, 24));
}

/// A work directory with `README.md`, `src/main.rs`, and `src/lib.rs`, and an app that scanned it.
fn tree_app(config: &Config) -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir(dir.path().join("src")).expect("src");
    std::fs::write(dir.path().join("README.md"), "# Readme\n").expect("readme");
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").expect("main");
    std::fs::write(dir.path().join("src/lib.rs"), "pub fn lib() {}\n").expect("lib");
    let mut app = App::new(state(), Screen::Viewer, Vec::new(), config).with_root(dir.path().to_path_buf());
    app.set_time_zone(jiff::tz::TimeZone::UTC);
    app.set_scan(annorex::files::scan(dir.path(), false));
    (dir, app)
}

/// The last-reply view: a reply on the screen, and the files of the work directory behind `T`.
fn last_app() -> (tempfile::TempDir, App) {
    let (dir, app) = tree_app(&Config::default());
    let mut app = app.with_start_view(StartView::Last);
    app.set_replies(vec![Reply {
        id: "r1".to_owned(),
        text: "# Reply\n\nThe reply text.\n".to_owned(),
        at: None,
    }]);
    (dir, app)
}

/// The last row of a render: the footer.
fn footer(screen: &str) -> &str {
    screen.lines().last().unwrap_or_default()
}

/// True when `text` is in the toast: a row of a box above the footer, and not in the footer.
fn in_toast(screen: &str, text: &str) -> bool {
    let rows: Vec<&str> = screen.lines().collect();
    let body = &rows[..rows.len().saturating_sub(3)];
    !in_footer(screen, text)
        && body.iter().any(|row| row.find(text).is_some_and(|at| row[..at].contains('\u{2502}')))
}

/// True when `text` is in one of the three rows that the footer can have.
fn in_footer(screen: &str, text: &str) -> bool {
    screen.lines().rev().take(3).any(|row| row.contains(text))
}

#[test]
fn send_keys_work_in_the_file_tree() {
    use annorex::deliver::DeliveryMode;
    let (_dir, mut app) = last_app();
    press(&mut app, "jcnote\n");
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(footer(&screen).contains("close/open"), "the tree has the focus: {}", footer(&screen));
    assert!(footer(&screen).contains("S send"), "{}", footer(&screen));
    assert_eq!(press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT), Effect::None);
    assert_eq!(press_key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE), Effect::Send(DeliveryMode::Send));
}

#[test]
fn the_last_reply_view_starts_without_the_tree_and_shows_the_reply_keys() {
    let (_dir, mut app) = last_app();
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("The reply text.") && !screen.contains("Tree"), "no tree at the start: {screen}");
    let footer = footer(&screen);
    assert!(
        footer.contains("S send · P paste · Y copy · a notes · p documents · T tree · ? help"),
        "{footer}"
    );
    assert!(!footer.contains("find"), "the find key is a file key: {footer}");
}

/// The last-reply view with `count` replies (newest first), as `open last` starts it.
fn last_app_with(count: usize) -> (tempfile::TempDir, App) {
    let (dir, app) = tree_app(&Config::default());
    let mut app = app.with_start_view(StartView::Last);
    let replies = (0..count)
        .map(|n| Reply {
            id: format!("r{n}"),
            text: format!("# Reply {n}\n\nText of reply {n}.\n"),
            at: None,
        })
        .collect();
    app.set_replies(replies);
    app.open_start_list();
    (dir, app)
}

#[test]
fn the_last_reply_view_starts_with_the_reply_list_and_the_newest_selected() {
    let (_dir, mut app) = last_app_with(3);
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Documents"), "the box is open at the start: {screen}");
    assert!(footer(&screen).contains("j/k move · enter open · esc quit"), "{screen}");
    press(&mut app, "\n");
    assert_eq!(app.reply_position(), (0, 3), "enter opens the newest reply");
    let screen = render(&mut app, 120, 20);
    assert!(!screen.contains("Documents") && screen.contains("Text of reply 0."), "{screen}");
}

#[test]
fn enter_on_the_second_row_opens_that_reply() {
    let (_dir, mut app) = last_app_with(3);
    press(&mut app, "j\n");
    assert_eq!(app.reply_position(), (1, 3));
    assert!(render(&mut app, 120, 20).contains("Text of reply 1."));
}

#[test]
fn esc_in_the_start_box_quits_and_a_later_box_closes_on_esc() {
    let (_dir, mut app) = last_app_with(2);
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::Quit);
    let (_dir, mut app) = last_app_with(2);
    assert_eq!(press_key(&mut app, KeyCode::Char('q'), KeyModifiers::NONE), Effect::Quit, "the quit key too");
    let (_dir, mut app) = last_app_with(2);
    press(&mut app, "\n");
    press(&mut app, "p");
    assert!(render(&mut app, 120, 20).contains("Documents"));
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::None);
    assert!(!render(&mut app, 120, 20).contains("Documents"), "esc closes a later box");
}

#[test]
fn one_reply_or_none_gives_no_start_box() {
    for count in [0, 1] {
        let (_dir, mut app) = last_app_with(count);
        assert!(!render(&mut app, 120, 20).contains("Documents"), "{count} replies");
    }
}

#[test]
fn a_click_outside_the_start_box_does_nothing_and_a_click_on_a_row_opens_it() {
    let (_dir, mut app) = last_app_with(3);
    let click = |app: &mut App, column, row| {
        let kind = MouseEventKind::Down(MouseButton::Left);
        app.handle_mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE })
    };
    render(&mut app, 120, 20);
    assert_eq!(click(&mut app, 0, 0), Effect::None);
    assert_eq!(click(&mut app, 119, 19), Effect::None);
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Documents"), "a stray click keeps the start box: {screen}");
    let row = screen.lines().position(|line| line.contains("Reply 1")).expect("second row");
    let column = screen.lines().nth(row).and_then(|line| line.find("Reply 1")).expect("column");
    click(&mut app, u16::try_from(column).expect("column"), u16::try_from(row).expect("row"));
    assert_eq!(app.reply_position(), (1, 3));
    assert!(!render(&mut app, 120, 20).contains("Documents"));
}

#[test]
fn a_click_after_a_wheel_scroll_of_the_list_picks_the_row_under_the_mouse() {
    let (_dir, mut app) = last_app_with(12);
    let first = render(&mut app, 120, 14);
    assert!(!first.contains("Reply 11"), "the list is longer than the box: {first}");
    let wheel = |kind| MouseEvent { kind, column: 60, row: 7, modifiers: KeyModifiers::NONE };
    for _ in 0..6 {
        app.handle_mouse(wheel(MouseEventKind::ScrollDown));
    }
    let screen = render(&mut app, 120, 14);
    assert_ne!(screen, first, "the wheel moved the list");
    let (row, line) = screen
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains("Reply 11"))
        .expect("the oldest reply shows after the scroll");
    let column = line.find("Reply 11").expect("column");
    click(&mut app, u16::try_from(column).expect("column"), u16::try_from(row).expect("row"));
    assert_eq!(app.reply_position(), (11, 12), "the click picked Reply 11");
}

#[test]
fn a_footer_hint_click_with_the_start_list_open_keeps_the_list() {
    let (_dir, mut app) = last_app_with(3);
    let screen = render(&mut app, 120, 20);
    let row = screen.lines().position(|line| line.contains("j/k move")).expect("hint row");
    let line = screen.lines().nth(row).expect("row");
    let column = line[..line.find("j/k move").expect("hint")].chars().count();
    let kind = MouseEventKind::Down(MouseButton::Left);
    let at = (u16::try_from(column).expect("column"), u16::try_from(row).expect("row"));
    let effect =
        app.handle_mouse(MouseEvent { kind, column: at.0, row: at.1, modifiers: KeyModifiers::NONE });
    assert_eq!(effect, Effect::None);
    assert!(render(&mut app, 120, 20).contains("Documents"), "the list stays open");
}

#[test]
fn new_reply_while_the_start_box_is_open_keeps_the_selection_valid() {
    let (_dir, mut app) = last_app_with(2);
    press(&mut app, "j");
    let replies =
        (0..4).map(|n| Reply { id: format!("n{n}"), text: format!("# New {n}\n"), at: None }).collect();
    app.set_replies(replies);
    assert!(render(&mut app, 120, 20).contains("Documents"));
    press(&mut app, "jjjjj\n");
    assert_eq!(app.reply_position(), (3, 4));
}

#[test]
fn the_footer_follows_the_document_on_the_screen() {
    let (_dir, mut app) = last_app();
    assert!(
        footer(&render(&mut app, 120, 20))
            .contains("S send · P paste · Y copy · a notes · p documents · T tree · ? help")
    );
    app.open_file(loaded("a.md", "# Title\n\nalpha text\n"));
    let screen = render(&mut app, 160, 20);
    let footer_row = footer(&screen);
    assert!(
        footer_row.contains("F whole file · S send · P paste · Y copy · a notes · T tree"),
        "{footer_row}"
    );
    assert!(in_footer(&screen, "ctrl+p find · p documents"), "{screen}");
    // The files view with a reply on the screen shows the reply keys.
    let (_dir, app) = tree_app(&Config::default());
    let mut app = app.with_start_view(StartView::Files);
    app.set_replies(vec![Reply { id: "r1".to_owned(), text: "# Reply\n".to_owned(), at: None }]);
    let screen = render(&mut app, 120, 20);
    assert!(
        footer(&screen).contains("S send · P paste · Y copy · a notes · p documents · T tree · ? help"),
        "{screen}"
    );
}

#[test]
fn the_files_view_starts_on_the_tree_and_shows_the_file_keys() {
    // `files` with no path: the tree is on the left and has the focus.
    let (_dir, mut app) = tree_app(&Config::default());
    app.open_tree();
    let screen = render(&mut app, 120, 20);
    // `T hide` is in the footer of the tree.
    assert!(screen.contains("Tree") && in_footer(&screen, "T hide"), "{screen}");
    // `files` with a path: the file has the focus, and the tree stays on the left.
    let (_dir, mut app) = tree_app(&Config::default());
    app.open_file(loaded("a.md", "# Title\n\nalpha text\n"));
    let screen = render(&mut app, 160, 20);
    assert!(screen.contains("Tree") && screen.contains("alpha text"), "{screen}");
    let footer = footer(&screen);
    assert!(footer.contains("F whole file · S send · P paste · Y copy · a notes · T tree"), "{footer}");
    assert!(in_footer(&screen, "ctrl+p find · p documents"), "{screen}");
}

#[test]
fn the_tree_key_shows_and_hides_the_tree_in_the_last_reply_view() {
    let (_dir, mut app) = last_app();
    assert!(!render(&mut app, 120, 20).contains("Tree"));
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Tree") && screen.contains("README.md"), "T docks the tree: {screen}");
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(!screen.contains("Tree") && screen.contains("The reply text."), "T hides it again: {screen}");
    // Below 100 columns the tree opens over the document, and T closes it.
    press(&mut app, "T");
    assert!(render(&mut app, 80, 20).contains("README.md"), "the tree over the document");
    press(&mut app, "T");
    assert!(!render(&mut app, 80, 20).contains("README.md"));
    assert!(!render(&mut app, 120, 20).contains("Tree"), "a closed tree stays closed at 120 columns");
}

#[test]
fn the_banner_in_the_last_reply_view_sends_the_user_to_the_tree() {
    let (_dir, mut app) = last_app();
    render(&mut app, 120, 20);
    app.changed_list(vec!["src/main.rs".into()]);
    app.changed_list(vec!["src/lib.rs".into(), "README.md".into(), "src/main.rs".into()]);
    let screen = render(&mut app, 120, 20);
    assert!(
        screen.contains("The agent changed 2 more files. They are at the top of the tree (T)."),
        "{screen}"
    );
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Tree") && !screen.contains("The agent changed"), "{screen}");
    assert!(in_footer(&screen, "T hide"), "the tree has the focus: {screen}");
}

#[test]
fn snapshot_last_reply_view_120x40() {
    let (_dir, mut app) = last_app();
    insta::assert_snapshot!(render(&mut app, 120, 40));
}

fn ctrl(app: &mut App, c: char) {
    press_key(app, KeyCode::Char(c), KeyModifiers::CONTROL);
}

#[test]
fn tree_lists_expands_and_opens() {
    let (_dir, mut app) = tree_app(&Config::default());
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Tree") && screen.contains("src") && screen.contains("README.md"), "{screen}");
    assert!(!screen.contains("main.rs"), "a directory starts closed: {screen}");
    press(&mut app, "\n"); // src is first: directories come before files
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("main.rs") && screen.contains("lib.rs"), "{screen}");
    press(&mut app, "h");
    assert!(!render(&mut app, 120, 20).contains("main.rs"), "h closes the directory");
    press(&mut app, "l");
    press(&mut app, "jj\n"); // lib.rs, main.rs
    assert_eq!(app.shown_file().and_then(|path| path.to_str()), Some("src/main.rs"));
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("fn main() {}"), "{screen}");
}

#[test]
fn tree_shows_truncated_notice() {
    let (dir, mut app) = tree_app(&Config::default());
    app.set_scan(annorex::files::scan_with(dir.path(), 2, false));
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    let footer = screen.lines().last().expect("footer");
    assert!(footer.contains("The tree shows the first 20,000 entries."), "{footer}");
}

#[test]
fn tree_shows_scanning_before_the_scan_ends() {
    let mut app = files_app();
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Scanning…"), "{screen}");
}

#[test]
fn tree_filter_ranks_full_paths() {
    let (_dir, mut app) = tree_app(&Config::default());
    press(&mut app, "T/lib");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("src/lib.rs") && !screen.contains("README.md"), "{screen}");
    press(&mut app, "\n");
    assert_eq!(app.shown_file().and_then(|path| path.to_str()), Some("src/lib.rs"));
}

#[test]
fn finder_filters_while_typing_and_opens_the_best_match() {
    let (_dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    let screen = render(&mut app, 80, 20);
    assert!(screen.contains("README.md") && screen.contains("src/main.rs"), "{screen}");
    press(&mut app, "main");
    let screen = render(&mut app, 80, 20);
    assert!(screen.contains("src/main.rs") && !screen.contains("README.md"), "{screen}");
    assert!(screen.contains("> main"), "the query shows: {screen}");
    press(&mut app, "\n");
    assert_eq!(app.shown_file().and_then(|path| path.to_str()), Some("src/main.rs"));
    // Arrows and ctrl+n / ctrl+p move; esc closes.
    ctrl(&mut app, 'p');
    press(&mut app, "s");
    ctrl(&mut app, 'n');
    press_key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    press_key(&mut app, KeyCode::Up, KeyModifiers::NONE);
    press_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!render(&mut app, 80, 20).contains("Find file"), "esc closes the finder");
}

#[test]
fn finder_with_no_match_shows_none() {
    let (_dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    press(&mut app, "zzzq");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("no match"), "{screen}");
    press(&mut app, "\n");
    assert_eq!(app.shown_file(), None);
}

#[test]
fn marks_show_files_with_unsent_drafts() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_draft_marks(&["file:README.md".to_owned()]);
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(row_of(&screen, "README.md").contains('●'), "{screen}");
    assert!(!row_of(&screen, "src/").contains('●'), "{screen}");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    ctrl(&mut app, 'p');
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("● README.md") && !screen.contains("● src/main.rs"), "{screen}");
}

#[test]
fn open_files_with_unsent_notes_are_marked_too() {
    let (_dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    press(&mut app, "main\n");
    press(&mut app, "jcnote\n");
    press(&mut app, "T");
    press(&mut app, "\n"); // expand src
    let screen = render(&mut app, 120, 20);
    assert!(row_of(&screen, "main.rs").contains('●') && !row_of(&screen, "lib.rs").contains('●'), "{screen}");
}

#[test]
fn rebound_keys_open_the_tree_and_the_finder() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[keys]\ntree = \"t\"\nfind_file = \"ctrl+o\"\n").expect("config");
    let config = Config::load(&file).expect("config");
    let (_work, mut app) = tree_app(&config);
    press(&mut app, "t");
    assert!(render(&mut app, 120, 20).contains("Tree"));
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    ctrl(&mut app, 'o');
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Find file") && screen.contains("README.md"), "{screen}");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "T");
    assert!(render(&mut app, 120, 20).contains("Tree"), "the old key does nothing: the tree stays");
    press(&mut app, "t");
    assert!(!render(&mut app, 120, 20).contains("Tree"), "the new key hides the tree");
    let footer = render(&mut app, 120, 20).lines().last().expect("footer").to_owned();
    assert!(footer.contains("t tree") && footer.contains("ctrl+o find"), "{footer}");
}

#[test]
fn snapshot_tree_side_120x40() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_draft_marks(&["file:README.md".to_owned()]);
    press(&mut app, "T\n");
    insta::assert_snapshot!(render(&mut app, 120, 40));
}

#[test]
fn snapshot_finder_80x24() {
    let (_dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    press(&mut app, "rs");
    insta::assert_snapshot!(render(&mut app, 80, 24));
}

#[test]
fn snapshot_tree_overlay_50x20() {
    let (_dir, mut app) = tree_app(&Config::default());
    press(&mut app, "T\n");
    insta::assert_snapshot!(render(&mut app, 50, 20));
}

/// An app on a real work directory with `name` written and opened.
fn real_app(name: &str, text: &str) -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join(name), text).expect("write");
    let mut app =
        App::new(state(), Screen::Viewer, Vec::new(), &Config::default()).with_root(dir.path().to_path_buf());
    app.set_time_zone(jiff::tz::TimeZone::UTC);
    app.open_file(annorex::files::load(dir.path(), std::path::Path::new(name)).expect("load"));
    (dir, app)
}

fn change(path: &str, kind: ChangeKind) -> Change {
    Change { path: PathBuf::from(path), kind }
}

#[test]
fn changed_file_shows_the_banner_and_r_clears_it() {
    let (dir, mut app) = real_app("a.txt", "alpha beta\n");
    assert!(!render(&mut app, 80, 12).contains("changed on disk"));
    std::fs::write(dir.path().join("a.txt"), "new text\nalpha beta\n").expect("change");
    app.file_changed(&change("a.txt", ChangeKind::Modified));
    let screen = render(&mut app, 80, 12);
    assert!(screen.contains("a.txt changed on disk. Press r to read it again."), "{screen}");
    assert!(screen.contains("alpha beta") && !screen.contains("new text"), "the old text stays: {screen}");
    press(&mut app, "p");
    let list = render(&mut app, 80, 12);
    assert!(list.contains("≠  a.txt"), "the list marks the file: {list}");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "r");
    let screen = render(&mut app, 80, 12);
    assert!(!screen.contains("changed on disk") && screen.contains("new text"), "{screen}");
}

#[test]
fn changed_file_reanchors_and_detaches() {
    let (dir, mut app) = real_app("a.txt", "alpha beta gamma\n");
    press(&mut app, "0vllllcfirst\n");
    press(&mut app, "wwvllllcsecond\n"); // "gamma"
    std::fs::write(dir.path().join("a.txt"), "intro line\nalpha beta\n").expect("change");
    app.file_changed(&change("a.txt", ChangeKind::Modified));
    press(&mut app, "r");
    let notes = &app.review().expect("review").annotations;
    assert_eq!(notes.len(), 2, "nothing is deleted");
    assert_eq!(notes[0].range, 11..16, "the note follows its text");
    assert!(!notes[0].detached);
    assert!(notes[1].detached, "the text of the second note is gone");
    let export = app.export();
    assert!(export.contains("text not found"), "{export}");
    assert!(export.contains("first") && export.contains("second"), "{export}");
}

#[test]
fn deleted_file_keeps_notes_and_exports() {
    let (dir, mut app) = real_app("a.txt", "alpha beta\n");
    press(&mut app, "0vllllcnote\n");
    std::fs::remove_file(dir.path().join("a.txt")).expect("remove");
    app.file_changed(&change("a.txt", ChangeKind::Deleted));
    let screen = render(&mut app, 80, 12);
    assert!(screen.contains("a.txt was deleted. Your notes are kept."), "{screen}");
    press(&mut app, "r");
    assert_eq!(app.status(), Some("The file is gone. Your notes are kept."));
    assert!(app.export().contains("note"), "{}", app.export());
    assert!(render(&mut app, 80, 12).contains("alpha beta"), "the text stays");
}

#[test]
fn editor_open_during_a_change_survives_the_reload() {
    let (dir, mut app) = real_app("a.txt", "alpha beta\n");
    press(&mut app, "0vllllcwip");
    std::fs::write(dir.path().join("a.txt"), "x\nalpha beta\n").expect("change");
    app.file_changed(&change("a.txt", ChangeKind::Modified));
    let screen = render(&mut app, 80, 12);
    assert!(screen.contains("wip") && screen.contains("changed on disk"), "{screen}");
    let loaded = annorex::files::load(dir.path(), std::path::Path::new("a.txt")).expect("load");
    app.reload_file(&annorex::ui::file_id(std::path::Path::new("a.txt")), loaded);
    press(&mut app, "\n");
    let note = &app.review().expect("review").annotations[0];
    assert_eq!(note.range, 2..7, "the editor range moved with its text");
    assert_eq!(note.note, "wip");
}

#[test]
fn reload_moves_the_selection_with_its_text() {
    let (dir, mut app) = real_app("a.txt", "a\nb\nTARGET\n");
    press(&mut app, "0jjvlllll");
    std::fs::write(dir.path().join("a.txt"), "x\nx\na\nb\nTARGET\n").expect("change");
    app.file_changed(&change("a.txt", ChangeKind::Modified));
    let loaded = annorex::files::load(dir.path(), std::path::Path::new("a.txt")).expect("load");
    app.reload_file(&annorex::ui::file_id(std::path::Path::new("a.txt")), loaded);
    press(&mut app, "cx\n");
    assert_eq!(app.review().expect("review").annotations[0].quote, "TARGET");
}

#[test]
fn reload_drops_a_selection_whose_text_is_gone() {
    let (dir, mut app) = real_app("a.txt", "a\nb\nTARGET\n");
    press(&mut app, "0jjvlllll");
    std::fs::write(dir.path().join("a.txt"), "other\n").expect("change");
    app.file_changed(&change("a.txt", ChangeKind::Modified));
    let loaded = annorex::files::load(dir.path(), std::path::Path::new("a.txt")).expect("load");
    app.reload_file(&annorex::ui::file_id(std::path::Path::new("a.txt")), loaded);
    press(&mut app, "cx\n");
    let note = &app.review().expect("review").annotations[0];
    assert_eq!(note.quote, "other", "no note quotes the wrong text: the selection is gone");
}

#[test]
fn banner_snapshot_80x24() {
    let (dir, mut app) = real_app("a.txt", "alpha beta\nsecond line\n");
    press(&mut app, "0vllllcnote\n");
    std::fs::write(dir.path().join("a.txt"), "changed\n").expect("change");
    app.file_changed(&change("a.txt", ChangeKind::Modified));
    insta::assert_snapshot!(render(&mut app, 80, 24));
}

#[test]
fn restored_m2_draft_with_sent_at_has_no_unsent_notes() {
    use annorex::draft::{Draft, DraftKey};
    use annorex::review::Kind;
    let mut app = two_files();
    let mut draft = Draft::new(
        DraftKey { agent: Agent::ClaudeCode, session: "s".to_owned(), document: "file:a.md".to_owned() },
        "a.md",
    );
    draft.review.add("# Title\n\nalpha text\n", Kind::Comment, 0..7);
    draft.sent_at = Some("2026-11-09T10:00:00Z".to_owned());
    app.restore("file:a.md", draft);
    assert_eq!(app.unsent_replies(), Vec::<usize>::new());
    assert_eq!(app.export(), "", "nothing goes to the agent twice");
}

#[test]
fn closing_a_file_is_refused_when_the_draft_cannot_be_saved() {
    let mut app = two_files();
    press(&mut app, "jcnote\n");
    app.set_save_error(Some("disk full".to_owned()));
    press(&mut app, "W");
    press(&mut app, "y");
    assert_eq!(app.shown_file().and_then(|p| p.to_str()), Some("a.md"), "the file stays open");
    assert!(app.review().is_some_and(|r| !r.annotations.is_empty()), "the notes stay");
}

#[test]
fn stale_watch_message_does_not_bring_the_banner_back_after_r() {
    let (dir, mut app) = real_app("a.txt", "alpha beta\n");
    std::fs::write(dir.path().join("a.txt"), "new text\nalpha beta\n").expect("change");
    app.file_changed(&change("a.txt", ChangeKind::Modified));
    press(&mut app, "r");
    // The thread sent this message before the user read the file again.
    app.file_changed(&change("a.txt", ChangeKind::Modified));
    let screen = render(&mut app, 80, 12);
    assert!(!screen.contains("changed on disk"), "{screen}");
}

#[test]
fn finder_opened_before_the_scan_fills_when_the_scan_ends() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::write(dir.path().join("README.md"), "# Readme\n").expect("readme");
    let mut app =
        App::new(state(), Screen::Viewer, Vec::new(), &Config::default()).with_root(dir.path().to_path_buf());
    ctrl(&mut app, 'p');
    assert!(render(&mut app, 80, 12).contains("Scanning…"), "the finder says that the scan is running");
    app.set_scan(annorex::files::scan(dir.path(), false));
    let screen = render(&mut app, 80, 12);
    assert!(screen.contains("README.md") && !screen.contains("Scanning…"), "{screen}");
}

#[test]
fn header_and_nothing_to_send_look_at_all_open_files() {
    let mut app = two_files(); // a.md on the screen
    press(&mut app, "jcnote\n");
    app.mark_sent("2026-11-09T10:00:00Z");
    assert!(render(&mut app, 100, 12).contains("[ Sent 10:00 ]"));
    // Show b.txt, which has no notes: the notes of a.md were sent, so the header still says so.
    press(&mut app, "[");
    assert!(render(&mut app, 100, 12).contains("[ Sent 10:00 ]"), "sent state is for all files");
    press(&mut app, "S");
    assert_eq!(app.status(), Some("Nothing new to send. Press Y to copy all notes."));
    // A new note in b.txt makes the header a send button again.
    press(&mut app, "jcmore\n");
    let screen = render(&mut app, 100, 12);
    assert!(screen.contains("[ Send 1") && !screen.contains("[ Sent"), "{screen}");
}

#[test]
fn a_directory_on_the_command_line_opens_the_tree_there() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir(dir.path().join("src")).expect("src");
    std::fs::write(dir.path().join("README.md"), "# Readme\n").expect("readme");
    std::fs::write(dir.path().join("src/main.rs"), "fn main() {}\n").expect("main");
    let mut app =
        App::new(state(), Screen::Viewer, Vec::new(), &Config::default()).with_root(dir.path().to_path_buf());
    app.reveal_dir(std::path::Path::new("src"));
    app.set_scan(annorex::files::scan(dir.path(), false));
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Tree") && screen.contains("main.rs"), "the directory is open: {screen}");
    press(&mut app, "\n"); // the cursor is on the directory: Enter closes it
    assert!(!render(&mut app, 120, 20).contains("main.rs"));
}

#[test]
fn changed_files_are_the_first_rows_with_a_mark() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_changed(vec!["src/main.rs".into(), "README.md".into()]);
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(
        screen.contains("\nchanged by the agent: 2") || screen.contains(" changed by the agent: 2"),
        "{screen}"
    );
    let lines: Vec<&str> = screen.lines().collect();
    let first = lines.iter().position(|l| l.contains("src/main.rs")).expect("main.rs row");
    let second = lines.iter().position(|l| l.contains("README.md")).expect("readme row");
    let dir_row = lines.iter().position(|l| l.contains("▸ src/")).expect("src row");
    assert!(first < second && second < dir_row, "changed rows come first, newest first: {screen}");
    assert!(
        lines[first].trim_end_matches(['│', ' ']).ends_with('M') && lines[first].contains("src/main.rs"),
        "{screen}"
    );
    // The first row is selectable: enter opens the newest changed file.
    press(&mut app, "\n");
    assert_eq!(app.shown_file().and_then(|path| path.to_str()), Some("src/main.rs"));
}

#[test]
fn no_header_when_nothing_changed() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_changed(Vec::new());
    press(&mut app, "T");
    assert!(!render(&mut app, 120, 20).contains("changed by the agent:"));
}

#[test]
fn a_changed_path_the_scan_lacks_is_not_shown() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_changed(vec!["ignored.log".into()]);
    press(&mut app, "T");
    assert!(!render(&mut app, 120, 20).contains("changed by the agent:"));
}

#[test]
fn the_finder_lists_changed_files_first() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_changed(vec!["README.md".into()]);
    ctrl(&mut app, 'p');
    let screen = render(&mut app, 120, 20);
    let lib = screen.lines().position(|l| l.contains("src/lib.rs")).expect("lib");
    let readme = screen.lines().position(|l| l.contains("README.md")).expect("readme");
    assert!(readme < lib, "a changed file ranks before files that sort earlier: {screen}");
}

#[test]
fn snapshot_tree_with_changed_files_40x12() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_changed(vec!["src/main.rs".into(), "README.md".into()]);
    press(&mut app, "T");
    insta::assert_snapshot!(render(&mut app, 40, 12));
}

#[test]
fn snapshot_tree_with_changed_files_80x24() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_changed(vec!["src/main.rs".into(), "README.md".into()]);
    press(&mut app, "T");
    insta::assert_snapshot!(render(&mut app, 80, 24));
}

#[test]
fn the_first_list_of_changed_files_raises_no_banner() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.changed_list(vec!["src/main.rs".into()]);
    assert!(!render(&mut app, 120, 20).contains("The agent changed"));
}

#[test]
fn banner_names_the_count_of_new_files_and_clears_when_the_tree_opens() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.changed_list(vec!["src/main.rs".into()]);
    app.changed_list(vec!["src/lib.rs".into(), "README.md".into(), "src/main.rs".into()]);
    let screen = render(&mut app, 80, 20);
    assert!(screen.contains("The agent changed 2 more files."), "{screen}");
    press(&mut app, "T");
    assert!(!render(&mut app, 80, 20).contains("The agent changed"));
}

#[test]
fn a_docked_tree_shows_the_changed_files_so_the_banner_does_not_stay() {
    let (_dir, mut app) = tree_app(&Config::default());
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Tree"), "the tree is docked at 120 columns: {screen}");
    app.changed_list(vec!["src/main.rs".into()]);
    app.changed_list(vec!["src/lib.rs".into(), "README.md".into(), "src/main.rs".into()]);
    assert!(!render(&mut app, 120, 20).contains("The agent changed"), "the tree shows the files");
    // The tree key hides the tree. The banner does not come back.
    press(&mut app, "T");
    assert!(!render(&mut app, 120, 20).contains("The agent changed"));
}

#[test]
fn the_same_list_again_raises_no_banner() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.changed_list(vec!["src/main.rs".into()]);
    app.changed_list(vec!["src/main.rs".into()]);
    assert!(!render(&mut app, 120, 20).contains("The agent changed"));
}

#[test]
fn a_file_the_agent_creates_after_the_scan_reaches_the_tree() {
    let (dir, mut app) = tree_app(&Config::default());
    app.changed_list(vec!["src/main.rs".into()]);
    std::fs::write(dir.path().join("new.rs"), "fn new() {}\n").expect("new file");
    app.changed_list(vec!["new.rs".into(), "src/main.rs".into()]);
    press(&mut app, "T");
    let mut screen = String::new();
    for _ in 0..40 {
        app.poll_background();
        screen = render(&mut app, 120, 20);
        if screen.contains("new.rs") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(
        screen.contains("changed by the agent: 2")
            && row_of(&screen, "new.rs").trim_end_matches([' ', '│']).ends_with('M'),
        "{screen}"
    );
}

#[test]
fn new_files_raise_no_banner_while_the_tree_is_open() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.changed_list(vec!["src/main.rs".into()]);
    press(&mut app, "T");
    app.changed_list(vec!["README.md".into(), "src/main.rs".into()]);
    press(&mut app, "T");
    assert!(!render(&mut app, 120, 20).contains("The agent changed"));
}

#[test]
fn the_agent_banner_shows_beside_the_banner_of_the_open_file() {
    let mut app = two_files();
    app.changed_list(vec!["a.md".into()]);
    app.changed_list(vec!["b.txt".into(), "a.md".into()]);
    app.file_changed(&Change { path: "a.md".into(), kind: ChangeKind::Modified });
    // Below 100 columns the tree is not docked, so the banner about its files stays.
    let screen = render(&mut app, 99, 20);
    assert!(
        screen.contains("a.md was deleted") && screen.contains("The agent changed 1 more file."),
        "{screen}"
    );
}

fn tab(app: &mut App) {
    press_key(app, KeyCode::Tab, KeyModifiers::NONE);
}

/// The first `columns` characters of each screen row.
fn left_part(screen: &str, columns: usize) -> String {
    screen.lines().map(|line| line.chars().take(columns).collect::<String>()).collect::<Vec<_>>().join("\n")
}

/// The tree app with `README.md` open.
fn tree_with_file() -> (tempfile::TempDir, App) {
    let (dir, mut app) = tree_app(&Config::default());
    app.open_file(annorex::files::load(dir.path(), std::path::Path::new("README.md")).expect("load"));
    (dir, app)
}

#[test]
fn tree_is_on_the_left_when_there_are_files() {
    for width in [100, 120] {
        let (_dir, mut app) = tree_with_file();
        let screen = render(&mut app, width, 20);
        let left = left_part(&screen, 28);
        assert!(left.contains("Tree") && left.contains("src/") && left.contains("README.md"), "{screen}");
        let row = screen.lines().find(|line| line.contains("Readme")).expect("document row");
        let column = row.get(..row.find("Readme").expect("Readme")).expect("head").chars().count();
        assert!(column >= 28, "the document is right of the tree at {width}: {screen}");
    }
    let mut no_files = App::new(state(), Screen::Viewer, Vec::new(), &Config::default());
    assert!(!render(&mut no_files, 120, 20).contains("Tree"), "no tree without files");
}

#[test]
fn t_hides_and_shows_the_tree() {
    let (_dir, mut app) = tree_with_file();
    assert!(left_part(&render(&mut app, 120, 20), 28).contains("Tree"));
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(!screen.contains("Tree"), "{screen}");
    let row = screen.lines().find(|line| line.contains("Readme")).expect("document row");
    assert!(row.find("Readme").expect("Readme") < 5, "the document takes the space: {screen}");
    press(&mut app, "T");
    let screen = render(&mut app, 120, 20);
    assert!(left_part(&screen, 28).contains("Tree"), "{screen}");
    assert!(
        screen.lines().last().unwrap_or_default().contains("enter open"),
        "the tree has the focus: {screen}"
    );
}

#[test]
fn tab_cycles_tree_doc_rail() {
    let (_dir, mut app) = tree_with_file();
    press(&mut app, "jcnote\n");
    let footer = |app: &mut App| render(app, 120, 20).lines().last().unwrap_or_default().to_owned();
    assert!(footer(&mut app).contains("j/k block"));
    tab(&mut app);
    assert!(footer(&mut app).contains("enter go"), "the rail");
    tab(&mut app);
    assert!(footer(&mut app).contains("/ filter"), "the tree");
    tab(&mut app);
    assert!(footer(&mut app).contains("j/k block"), "the document again");
    // Without the tree and the rail, tab stays on the document.
    let mut narrow = files_app();
    narrow.open_file(loaded("a.md", "# Title\n"));
    // A new document starts without a focus: `j` focuses its block, so the footer names the blocks.
    press(&mut narrow, "j");
    let _ = render(&mut narrow, 80, 20);
    tab(&mut narrow);
    // The block footer: at 80 columns the note keys come first.
    assert!(render(&mut narrow, 80, 20).lines().last().unwrap_or_default().contains("f c d s note"));
}

#[test]
fn a_focuses_the_rail_at_120_columns() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n");
    let _ = render(&mut app, 120, 30);
    press(&mut app, "a");
    let screen = render(&mut app, 120, 30);
    assert!(!screen.contains("Annotations"), "no list beside the rail: {screen}");
    assert!(screen.lines().last().unwrap_or_default().contains("enter go"), "{screen}");
    assert!(screen.contains(" e edit ━ x remove ━"), "the focused card: {screen}");
    press(&mut app, "a");
    assert!(render(&mut app, 120, 30).lines().last().unwrap_or_default().contains("j/k block"));
}

#[test]
fn a_opens_the_list_at_110_columns() {
    let mut app = two_files();
    press(&mut app, "jcnote a\n");
    let _ = render(&mut app, 110, 30);
    press(&mut app, "a");
    let screen = render(&mut app, 110, 30);
    let right: Vec<String> = screen.lines().map(|line| line.chars().skip(70).collect()).collect();
    assert!(right.iter().any(|line| line.contains("Annotations")), "{screen}");
    assert!(right.iter().any(|line| line.contains("note a")), "{screen}");
    assert!(!screen.contains(" e edit ─"), "no card rail at 110: {screen}");
}

/// The box whose top border starts with `╭` and `title`: column, row, width, height.
fn box_of(screen: &str, title: &str) -> (usize, usize, usize, usize) {
    let lines: Vec<Vec<char>> = screen.lines().map(|line| line.chars().collect()).collect();
    let needle: Vec<char> = format!("╭{title}").chars().collect();
    for (y, line) in lines.iter().enumerate() {
        if let Some(x) = line.windows(needle.len()).position(|w| w == needle.as_slice()) {
            let right = line.iter().skip(x).position(|&c| c == '╮').expect("right corner") + x;
            let bottom =
                (y..lines.len()).find(|&row| lines[row].get(x) == Some(&'╰')).expect("bottom corner");
            return (x, y, right - x + 1, bottom - y + 1);
        }
    }
    panic!("no box {title:?}:\n{screen}");
}

/// True when the box is in the middle of the body (the rows between the header and the footer), to
/// one cell.
fn centered(screen: &str, title: &str, width: usize, height: usize) -> bool {
    let (x, y, w, h) = box_of(screen, title);
    let (left, right) = (x, width - x - w);
    let (above, below) = (y - 1, height - 1 - (y + h));
    left.abs_diff(right) <= 1 && above.abs_diff(below) <= 1
}

#[test]
fn reply_list_finder_and_picker_open_centered() {
    for (width, height) in [(80, 24), (120, 40), (50, 20)] {
        let (_dir, mut app) = tree_with_file();
        press(&mut app, "p");
        let screen = render(&mut app, width, height);
        assert!(centered(&screen, " Documents ", usize::from(width), usize::from(height)), "{screen}");
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        ctrl(&mut app, 'p');
        let screen = render(&mut app, width, height);
        assert!(centered(&screen, " Find file ", usize::from(width), usize::from(height)), "{screen}");
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        app.set_reply_source(annorex::ui::ReplySource::Pick(vec![annorex::replies::Candidate {
            session: annorex::replies::SessionRef::Pi(PathBuf::from("/s.jsonl")),
            updated: std::time::SystemTime::now(),
            last_line: "the session".to_owned(),
        }]));
        press(&mut app, "p");
        let screen = render(&mut app, width, height);
        assert!(screen.contains("the session"), "{screen}");
        assert!(centered(&screen, " Documents ", usize::from(width), usize::from(height)), "{screen}");
    }
}

#[test]
fn folder_rows_show_note_counts() {
    let dir = tempfile::tempdir().expect("dir");
    std::fs::create_dir(dir.path().join("docs")).expect("docs");
    std::fs::write(dir.path().join("docs/a.md"), "one\n\ntwo\n").expect("a");
    std::fs::write(dir.path().join("docs/b.md"), "three\n").expect("b");
    std::fs::write(dir.path().join("top.md"), "top\n").expect("top");
    let mut app =
        App::new(state(), Screen::Viewer, Vec::new(), &Config::default()).with_root(dir.path().to_path_buf());
    app.set_scan(annorex::files::scan(dir.path(), false));
    for (name, keys) in [("docs/a.md", "jcx\njcy\n"), ("docs/b.md", "jcz\n"), ("top.md", "jcw\n")] {
        app.open_file(annorex::files::load(dir.path(), std::path::Path::new(name)).expect("load"));
        press(&mut app, keys);
    }
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("▸ docs/ 3"), "{screen}");
}

#[test]
fn one_column_below_100() {
    let (_dir, mut app) = tree_with_file();
    press(&mut app, "jcnote\n");
    let screen = render(&mut app, 80, 20);
    assert!(!screen.contains("Tree") && !screen.contains("Annotations"), "{screen}");
    press(&mut app, "T");
    let screen = render(&mut app, 80, 20);
    assert!(screen.lines().nth(1).unwrap_or_default().starts_with("┌ Tree"), "over the document: {screen}");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!render(&mut app, 80, 20).contains("Tree"), "esc gives the document back");
    press(&mut app, "a");
    let screen = render(&mut app, 80, 20);
    assert!(screen.lines().nth(1).unwrap_or_default().starts_with("┌ Annotations"), "{screen}");
    assert!(screen.contains("note"), "{screen}");
}

/// The files view with two replies and no file open.
fn files_view_with_replies() -> (tempfile::TempDir, App) {
    let (dir, app) = tree_app(&Config::default());
    let mut app = app.with_start_view(StartView::Files);
    app.set_replies(vec![
        Reply { id: "r1".to_owned(), text: "# One\n\nfirst reply text\n".to_owned(), at: None },
        Reply { id: "r2".to_owned(), text: "# Two\n\nsecond reply text\n".to_owned(), at: None },
    ]);
    app.show_no_document();
    app.open_tree();
    (dir, app)
}

#[test]
fn the_files_view_with_no_path_shows_no_document() {
    let (_dir, mut app) = files_view_with_replies();
    let screen = render(&mut app, 120, 20);
    let header = screen.lines().next().expect("header");
    assert!(header.contains("files · Claude Code (idle)") && !header.contains("reply"), "{header}");
    assert!(!screen.contains("first reply text"), "{screen}");
    assert!(screen.contains("Open a file from the tree (enter), or find one (ctrl+p)."), "{screen}");
    // A reply stays reachable from the list.
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "p\n");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("first reply text") && !screen.contains("Open a file from"), "{screen}");
}

#[test]
fn the_header_names_the_unsent_files() {
    let mut app = two_files();
    press(&mut app, "jcx\n");
    let header = render(&mut app, 120, 20).lines().next().expect("header").to_owned();
    assert!(header.contains("unsent in 1 file") && !header.contains("unsent in 1 files"), "{header}");
}

#[test]
fn the_block_status_shows_only_when_the_document_has_the_focus() {
    let mut app = two_files();
    assert!(footer(&render(&mut app, 120, 20)).contains("block"));
    app.open_tree();
    let screen = render(&mut app, 120, 20);
    assert!(!footer(&screen).contains("block"), "{screen}");
}

#[test]
fn the_compact_unsent_header_fits_at_80_columns() {
    let mut app = two_files();
    press(&mut app, "jcx\n");
    let header = render(&mut app, 80, 20).lines().next().expect("header").to_owned();
    assert!(header.contains("unsent 1 file"), "{header}");
}

#[test]
fn unsent_reply_numbers_match_the_reply_list_with_files_open() {
    let mut app = files_app();
    app.open_file(loaded("a.md", "# Title\n\nalpha\n"));
    app.set_replies(vec![
        Reply { id: "r1".to_owned(), text: "# One\n\nfirst\n".to_owned(), at: None },
        Reply { id: "r2".to_owned(), text: "# Two\n\nsecond\n".to_owned(), at: None },
    ]);
    press(&mut app, "p");
    press(&mut app, "k\n");
    press(&mut app, "jcx\n");
    assert_eq!(app.reply_position(), (1, 3));
    assert_eq!(app.unsent_replies(), vec![2]);
}

#[test]
fn esc_on_the_rail_closes_the_list_for_a_later_resize() {
    for first in [(120, 40), (80, 24)] {
        let (_dir, mut app) = last_app();
        render(&mut app, first.0, first.1);
        press(&mut app, "a");
        render(&mut app, first.0, first.1);
        press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
        let screen = render(&mut app, 110, 40);
        assert!(!screen.contains("Annotations"), "{first:?}: {screen}");
    }
}

#[test]
fn a_new_reply_keeps_the_highlight_of_the_open_start_list() {
    let (_dir, mut app) = last_app_with(3);
    render(&mut app, 120, 20);
    press(&mut app, "j");
    let mut replies = vec![Reply { id: "new".to_owned(), text: "# New\n".to_owned(), at: None }];
    replies.extend((0..3).map(|n| Reply {
        id: format!("r{n}"),
        text: format!("# Reply {n}\n\nText of reply {n}.\n"),
        at: None,
    }));
    app.set_replies(replies);
    press(&mut app, "\n");
    assert!(render(&mut app, 120, 20).contains("Text of reply 1."));
}

#[test]
fn restored_editor_follows_moved_text() {
    use annorex::draft::{Draft, DraftKey, Editing};
    use annorex::review::Kind;
    let mut app = files_app();
    app.open_file(loaded("a.txt", "x\nx\na\nb\nTARGET\n"));
    let mut draft = Draft::new(
        DraftKey { agent: Agent::ClaudeCode, session: "s".to_owned(), document: "file:a.txt".to_owned() },
        "a.txt",
    );
    // The draft was saved when the file was "a\nb\nTARGET\n": TARGET stood at 4..10 with its newline.
    draft.editing = Some(Editing {
        kind: Kind::Comment,
        range: 4..10,
        text: "note".to_owned(),
        label: None,
        general: false,
        annotation: None,
        quote: Some("TARGET".to_owned()),
        scope: annorex::review::Scope::Range,
    });
    app.restore("file:a.txt", draft);
    press(&mut app, "\n");
    let note = &app.review().expect("review").annotations[0];
    assert_eq!(note.quote, "TARGET");
}

#[test]
fn restored_editor_drops_when_its_text_is_gone() {
    use annorex::draft::{Draft, DraftKey, Editing};
    use annorex::review::Kind;
    let mut app = files_app();
    app.open_file(loaded("a.txt", "x\nx\n"));
    let mut draft = Draft::new(
        DraftKey { agent: Agent::ClaudeCode, session: "s".to_owned(), document: "file:a.txt".to_owned() },
        "a.txt",
    );
    let editing = |quote: Option<&str>| Editing {
        kind: Kind::Comment,
        range: 0..1,
        text: "note".to_owned(),
        label: None,
        general: false,
        annotation: None,
        quote: quote.map(str::to_owned),
        scope: annorex::review::Scope::Range,
    };
    draft.editing = Some(editing(Some("GONE")));
    app.restore("file:a.txt", draft.clone());
    assert!(app.editor().is_none(), "the editor closes when the quote is gone");
    let screen = render(&mut app, 100, 12);
    assert!(in_toast(&screen, "The text under your note is gone"), "quote gone: {screen}");
    press(&mut app, "j");
    draft.editing = Some(editing(None));
    app.restore("file:a.txt", draft);
    assert!(app.editor().is_none(), "the editor closes when the draft has no quote");
    let screen = render(&mut app, 100, 12);
    assert!(in_toast(&screen, "The text under your note is gone"), "{screen}");
}

/// Wait for the scan that a key started.
fn wait_for_scan(app: &mut App) {
    for _ in 0..500 {
        if app.poll_scan() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("the scan did not end");
}

#[test]
fn the_dot_key_shows_and_hides_the_hidden_files_in_the_tree() {
    let (dir, mut app) = tree_app(&Config::default());
    std::fs::create_dir(dir.path().join(".pi")).expect(".pi");
    std::fs::write(dir.path().join(".pi/notes.md"), "# Notes\n").expect("notes");
    app.open_tree();
    assert!(!render(&mut app, 120, 20).contains(".pi/"));
    press(&mut app, ".");
    assert_eq!(app.status(), Some("hidden files shown"));
    wait_for_scan(&mut app);
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains(".pi/"), "{screen}");
    press(&mut app, ".");
    assert_eq!(app.status(), Some("hidden files hidden"));
    wait_for_scan(&mut app);
    assert!(!render(&mut app, 120, 20).contains(".pi/"));
}

#[test]
fn the_tree_footer_names_the_dot_key_and_a_rebound_key_flips_the_setting() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.open_tree();
    let screen = render(&mut app, 120, 20);
    assert!(footer(&screen).contains("esc back · . hidden"), "{}", footer(&screen));
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[keys]\nhidden = \"H\"\n").expect("config");
    let config = Config::load(&file).expect("config");
    let (_work, mut app) = tree_app(&config);
    app.open_tree();
    press(&mut app, ".");
    assert_eq!(app.status(), None, "the old key does nothing");
    press(&mut app, "H");
    assert_eq!(app.status(), Some("hidden files shown"));
}

#[test]
fn shift_f_then_f_makes_a_whole_file_looks_good() {
    let mut app = two_files();
    press(&mut app, "Ff");
    let text = app.export();
    assert!(
        text.contains("# Annotations on a.md\n\n## Annotation 1 (whole file)\nLooks good: the whole file\n"),
        "{text}"
    );
}

#[test]
fn shift_f_then_c_opens_the_editor_for_the_whole_file() {
    let mut app = two_files();
    press(&mut app, "Fcall good");
    let screen = render(&mut app, 120, 40);
    assert!(screen.contains("Comment · whole file"), "the editor names the whole file: {screen}");
    press(&mut app, "\n");
    assert!(app.export().contains("Comment on: the whole file\n> all good\n"), "{}", app.export());
}

#[test]
fn the_file_footer_shows_the_whole_file_hint() {
    let mut app = two_files();
    assert!(in_footer(&render(&mut app, 160, 40), "F whole file"), "{}", render(&mut app, 160, 40));
    let (_dir, mut app) = last_app_with(1);
    press(&mut app, "\n"); // choose the reply in the start list
    let screen = render(&mut app, 160, 40);
    assert!(!in_footer(&screen, "whole file"), "no hint in the last reply view: {screen}");
}

/// The row of the dialog title on a render, when the dialog shows.
fn dialog_row(screen: &str) -> Option<usize> {
    screen.lines().position(|line| line.contains("Note on the whole file"))
}

#[test]
fn shift_f_opens_a_centered_dialog() {
    let mut app = two_files();
    press(&mut app, "F");
    let screen = render(&mut app, 120, 40);
    for text in
        ["Note on the whole file", "a.md", "[f] Looks good", "[c] Comment", "[d] Remove", "[esc] Cancel"]
    {
        assert!(screen.contains(text), "{text:?} is missing: {screen}");
    }
    let title = dialog_row(&screen).expect("the dialog");
    assert!((15..20).contains(&title), "the dialog is in the middle: {screen}");
    assert!(screen.lines().nth(title + 1).is_some_and(|line| line.contains("a.md")), "the path: {screen}");
    // Only the dialog names the whole file: the strip on the top row is gone.
    let named = screen.lines().filter(|line| line.contains("whole file")).count();
    assert_eq!(named, 1, "{screen}");
    assert!(!in_footer(&screen, "help") && !in_footer(&screen, "quit"), "no hints: {screen}");
}

#[test]
fn esc_closes_the_dialog_without_a_note() {
    let mut app = two_files();
    press(&mut app, "F");
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::None, "esc does not quit");
    let screen = render(&mut app, 120, 40);
    assert_eq!(dialog_row(&screen), None, "{screen}");
    assert!(!app.confirm_open(), "no quit question");
    press(&mut app, "f");
    assert_eq!(app.export(), "", "the next key makes no whole-file note");
}

#[test]
fn another_key_closes_the_dialog_without_a_note() {
    let mut app = two_files();
    press(&mut app, "F");
    press(&mut app, "j");
    let screen = render(&mut app, 120, 40);
    assert_eq!(dialog_row(&screen), None, "{screen}");
    assert!(in_footer(&screen, "choose a block"), "the move did nothing: {screen}");
    press(&mut app, "F?");
    let screen = render(&mut app, 120, 40);
    assert_eq!(dialog_row(&screen), None, "{screen}");
    assert!(!screen.contains("Keys"), "the help key only closes the dialog: {screen}");
    assert_eq!(app.export(), "");
}

#[test]
fn a_click_on_a_dialog_button_makes_the_note() {
    let mut app = two_files();
    press(&mut app, "F");
    let (row, column) = position_of(&render(&mut app, 120, 40), "[f] Looks good");
    click(&mut app, column + 1, row);
    assert!(
        app.export().contains("## Annotation 1 (whole file)\nLooks good: the whole file\n"),
        "{}",
        app.export()
    );
    assert_eq!(dialog_row(&render(&mut app, 120, 40)), None);
}

#[test]
fn a_click_on_cancel_closes_the_dialog() {
    let mut app = two_files();
    press(&mut app, "F");
    let screen = render(&mut app, 120, 40);
    // A click outside the dialog does nothing: the dialog stays.
    let (row, column) = position_of(&screen, "Title");
    click(&mut app, column, row);
    let screen = render(&mut app, 120, 40);
    assert!(dialog_row(&screen).is_some(), "{screen}");
    let (row, column) = position_of(&screen, "[esc] Cancel");
    click(&mut app, column + 2, row);
    let screen = render(&mut app, 120, 40);
    assert_eq!(dialog_row(&screen), None, "{screen}");
    assert!(!app.confirm_open(), "cancel does not quit");
    assert_eq!(app.export(), "");
}

#[test]
fn a_click_on_the_whole_file_hint_opens_the_dialog() {
    let mut app = two_files();
    let (row, column) = position_of(&render(&mut app, 160, 40), "F whole file");
    click(&mut app, column, row);
    let screen = render(&mut app, 160, 40);
    assert!(dialog_row(&screen).is_some(), "{screen}");
}

#[test]
fn snapshot_whole_file_dialog_120x40() {
    let mut app = two_files();
    press(&mut app, "F");
    insta::assert_snapshot!(render(&mut app, 120, 40));
}

#[test]
fn the_whole_file_editor_opens_in_the_middle() {
    let mut app = two_files();
    press(&mut app, "Fc");
    let screen = render(&mut app, 120, 40);
    let lines: Vec<&str> = screen.lines().collect();
    let top = lines.iter().position(|line| line.contains(" Comment · whole file ")).expect(&screen);
    let bottom = (top + 1..lines.len()).find(|&row| lines[row].contains('\u{256f}')).expect(&screen);
    // The box has the width of the dialog (64 columns) and its middle is the middle of the screen.
    let row = lines[top];
    let left = row.chars().position(|c| c == '\u{256d}').expect(row);
    let right = row.chars().position(|c| c == '\u{256e}').expect(row);
    assert_eq!(right - left + 1, 64, "{screen}");
    assert_eq!(left, (120 - 64) / 2, "{screen}");
    let middle = usize::midpoint(top, bottom);
    assert!(middle.abs_diff(20) <= 1, "the box is in the middle rows: {top}..{bottom}\n{screen}");
}

#[test]
fn snapshot_whole_file_editor_120x40() {
    let mut app = two_files();
    press(&mut app, "Fc");
    press(&mut app, "needs a summary");
    insta::assert_snapshot!(render(&mut app, 120, 40));
}

#[test]
fn a_long_path_in_the_dialog_keeps_its_file_name() {
    let mut app = files_app();
    let path = "crates/annorex/tests/snapshots/very/deep/folder/files_review__snapshot_whole_file_dialog_120x40.snap";
    app.open_file(loaded(path, "text\n"));
    press(&mut app, "F");
    let screen = render(&mut app, 120, 40);
    assert!(
        screen.contains("\u{2026}")
            && screen.contains("/files_review__snapshot_whole_file_dialog_120x40.snap \u{2502}"),
        "{screen}"
    );
    assert!(!screen.contains("crates/annorex"), "the start is cut: {screen}");
}

#[test]
fn replace_after_shift_f_makes_no_note_and_a_move_closes_the_dialog() {
    let mut app = two_files();
    press(&mut app, "Fs");
    assert_eq!(app.export(), "");
    press(&mut app, "F");
    press(&mut app, "j");
    press(&mut app, "\nf"); // block strip, then looks good on the block
    let text = app.export();
    assert!(!text.contains("whole file") && text.contains("Looks good:"), "{text}");
}

#[test]
fn shift_f_in_the_last_reply_view_only_shows_a_message() {
    let (_dir, mut app) = last_app_with(1);
    press(&mut app, "\nF"); // choose the reply in the start list, then F
    assert_eq!(app.export(), "");
    let screen = render(&mut app, 120, 40);
    assert!(in_toast(&screen, "whole-file notes are for files"), "{screen}");
}

#[test]
fn a_second_whole_file_looks_good_is_already_saved() {
    let mut app = two_files();
    press(&mut app, "FfFf");
    assert_eq!(app.export().matches("(whole file)").count(), 1);
    let screen = render(&mut app, 120, 40);
    assert!(in_toast(&screen, "Already saved."), "{screen}");
}

#[test]
fn a_whole_file_note_stays_after_the_file_changes() {
    let mut app = two_files();
    press(&mut app, "Ff");
    let id = annorex::ui::file_id(std::path::Path::new("a.md"));
    app.reload_file(&id, loaded("a.md", "# New title\n\nother text\n"));
    let text = app.export();
    assert!(text.contains("## Annotation 1 (whole file)\nLooks good: the whole file\n"), "{text}");
    assert!(!text.contains("text not found"), "{text}");
}

#[test]
fn an_open_whole_file_editor_survives_a_reload() {
    let mut app = two_files();
    press(&mut app, "Fcwip");
    let id = annorex::ui::file_id(std::path::Path::new("a.md"));
    app.reload_file(&id, loaded("a.md", "# New title\n\nother text\n"));
    assert!(app.editor().is_some(), "the editor stays open: {:?}", app.status());
    press(&mut app, "\n");
    assert!(app.export().contains("Comment on: the whole file\n> wip\n"), "{}", app.export());
}

#[test]
fn the_tree_marks_a_file_with_only_a_whole_file_note() {
    let (_dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    press(&mut app, "README\n");
    press(&mut app, "Ff");
    let screen = render(&mut app, 160, 40);
    assert!(row_of(&screen, "README.md").contains('●'), "{screen}");
}

#[test]
fn a_whole_file_card_comes_first_with_the_file_sign() {
    let mut app = two_files();
    press(&mut app, "jjcline\n"); // a range note on a later line
    press(&mut app, "Ff");
    let screen = render(&mut app, 200, 40);
    let rows: Vec<&str> = screen.lines().collect();
    let file_card = rows.iter().position(|line| line.contains("▣ file")).expect("file card");
    let line_card =
        rows.iter().position(|line| line.contains("comment") && !line.contains("▣ file")).expect("line card");
    assert!(file_card < line_card, "{screen}");
}

#[test]
fn the_margin_shows_no_mark_for_a_whole_file_note() {
    let mut app = two_files();
    press(&mut app, "Ff");
    press(&mut app, "jjcline\n"); // a range note: it has a mark
    let screen = render(&mut app, 80, 30);
    let marks = screen.lines().filter(|line| line.contains('●') || line.contains('◆')).collect::<Vec<_>>();
    assert_eq!(marks.len(), 1, "{screen}");
    assert!(marks[0].contains("alpha text"), "{screen}");
}

/// The row and the column of the first cell of `text` on the screen.
fn position_of(screen: &str, text: &str) -> (u16, u16) {
    for (row, line) in screen.lines().enumerate() {
        if let Some(at) = line.find(text) {
            let column = line[..at].width();
            return (u16::try_from(row).expect("row"), u16::try_from(column).expect("column"));
        }
    }
    panic!("{text:?} is not on the screen:\n{screen}");
}

/// A press and a release of the left button at one cell.
fn click(app: &mut App, column: u16, row: u16) {
    for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
        app.handle_mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
    }
}

#[test]
fn the_close_question_is_a_box_with_buttons() {
    let mut app = two_files();
    press(&mut app, "jcnote\nW");
    let screen = render(&mut app, 120, 40);
    assert!(
        screen.contains("Close file") && screen.contains("[y] Close") && screen.contains("[n] Keep open"),
        "{screen}"
    );
    assert!(!in_footer(&screen, "y close"), "{screen}");
}

#[test]
fn a_click_on_a_button_answers_and_a_click_outside_does_nothing() {
    let mut app = two_files();
    press(&mut app, "jcnote\nW");
    let screen = render(&mut app, 120, 40);
    let (row, column) = position_of(&screen, "[n] Keep open");
    click(&mut app, 0, 0);
    assert!(app.confirm_open());
    click(&mut app, column + 1, row);
    assert!(!app.confirm_open());
    assert!(app.shown_file().is_some());
}

#[test]
fn the_quit_question_with_a_save_error_has_no_keep_button() {
    let mut app = two_files();
    press(&mut app, "jcnote\n");
    app.set_save_error(Some("disk full".to_owned()));
    press(&mut app, "q");
    let screen = render(&mut app, 40, 10);
    assert!(screen.contains("[s]") && screen.contains("[d]") && screen.contains("[esc]"), "{screen}");
    assert!(!screen.contains("[k]"), "{screen}");
    assert_eq!(press_key(&mut app, KeyCode::Char('k'), KeyModifiers::NONE), Effect::None);
}

/// The buffer of a render, to read the style of each cell.
fn paint(app: &mut App, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|frame| draw(frame, app)).expect("draw");
    terminal.backend().buffer().clone()
}

/// The first cell on `row` of the render whose text starts with `text`.
fn find_cell(screen: &str, text: &str) -> (u16, u16) {
    for (y, row) in screen.lines().enumerate() {
        if let Some(byte) = row.find(text) {
            let x = u16::try_from(row[..byte].width()).expect("x");
            return (x, u16::try_from(y).expect("y"));
        }
    }
    panic!("{text:?} not on the screen:\n{screen}");
}

fn corner(app: &mut App, width: u16, height: u16, title: &str) -> String {
    let screen = render(app, width, height);
    let (x, y) = find_cell(&screen, title);
    paint(app, width, height).cell((x - 2, y)).expect("cell").symbol().to_owned()
}

#[test]
fn floating_boxes_have_rounded_corners() {
    let (_dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    assert_eq!(corner(&mut app, 80, 24, "Find file"), "╭", "the finder");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "?");
    assert_eq!(corner(&mut app, 100, 40, "Keys"), "╭", "the help screen");
    press(&mut app, "x");
    let (_dir, mut app) = last_app();
    app.set_replies(
        (0..2).map(|n| Reply { id: format!("r{n}"), text: "text\n".to_owned(), at: None }).collect(),
    );
    press(&mut app, "p");
    assert_eq!(corner(&mut app, 80, 24, "Documents"), "╭", "the reply list");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "jc");
    assert_eq!(corner(&mut app, 80, 24, "Comment"), "╭", "the note editor");
}

#[test]
fn docked_parts_keep_plain_borders() {
    let (_dir, mut app) = tree_app(&Config::default());
    press(&mut app, "T");
    let screen = render(&mut app, 120, 40);
    let (x, y) = find_cell(&screen, "Tree");
    let buffer = paint(&mut app, 120, 40);
    let mut border = 0;
    for column in x..120 {
        if buffer.cell((column, y + 2)).expect("cell").symbol() == "│" {
            border += 1;
        }
    }
    assert!(border > 0, "the tree border is a plain line:\n{screen}");
    assert!(!screen.lines().any(|row| row.contains('╭') && row.contains("Tree")), "{screen}");
}

#[test]
fn the_part_with_the_focus_has_a_focus_border() {
    let (_dir, mut app) = tree_app(&Config::default());
    press(&mut app, "T");
    let screen = render(&mut app, 120, 40);
    let (_, y) = find_cell(&screen, "Tree");
    let border_x = |buffer: &ratatui::buffer::Buffer| {
        (0..120u16)
            .find(|x| buffer.cell((*x, y + 8)).is_some_and(|cell| cell.symbol() == "│"))
            .expect("border")
    };
    let focused = paint(&mut app, 120, 40);
    let x = border_x(&focused);
    assert_eq!(focused.cell((x, y + 8)).expect("cell").fg, ratatui::style::Color::Cyan, "tree focused");
    press_key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    let away = paint(&mut app, 120, 40);
    assert_eq!(app.shown_file(), None);
    assert_ne!(away.cell((x, y + 8)).expect("cell").fg, ratatui::style::Color::Cyan, "tree not focused");
}

#[test]
fn panel_titles_are_bold() {
    use ratatui::style::Modifier;
    let (_dir, mut app) = tree_app(&Config::default());
    press(&mut app, "T");
    let screen = render(&mut app, 120, 40);
    let (x, y) = find_cell(&screen, "Tree");
    assert!(paint(&mut app, 120, 40).cell((x, y)).expect("cell").modifier.contains(Modifier::BOLD));
    ctrl(&mut app, 'p');
    let screen = render(&mut app, 120, 40);
    let (x, y) = find_cell(&screen, "Find file");
    assert!(paint(&mut app, 120, 40).cell((x, y)).expect("cell").modifier.contains(Modifier::BOLD));
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "?");
    let screen = render(&mut app, 120, 40);
    let (x, y) = find_cell(&screen, "Keys");
    assert!(paint(&mut app, 120, 40).cell((x, y)).expect("cell").modifier.contains(Modifier::BOLD));
}

#[test]
fn footer_hint_keys_are_bold_and_words_are_not() {
    use ratatui::style::Modifier;
    let (_dir, mut app) = last_app();
    let screen = render(&mut app, 120, 20);
    let footer_row = u16::try_from(screen.lines().count() - 1).expect("row");
    let row = footer(&screen).to_owned();
    let byte = row.find("? help").expect("hint");
    let x = u16::try_from(row[..byte].width()).expect("x");
    let buffer = paint(&mut app, 120, 20);
    assert!(buffer.cell((x, footer_row)).expect("cell").modifier.contains(Modifier::BOLD), "the key");
    assert!(!buffer.cell((x + 2, footer_row)).expect("cell").modifier.contains(Modifier::BOLD), "the word");
    let (_dir, mut finder) = tree_app(&Config::default());
    ctrl(&mut finder, 'p');
    assert!(!footer_bold(&mut finder, 120, 20, "type to filter", 0), "a hint with no key has no bold");
}

/// True when the cell `offset` columns after the start of `text` in the footer is bold.
fn footer_bold(app: &mut App, width: u16, height: u16, text: &str, offset: u16) -> bool {
    let screen = render(app, width, height);
    let rows: Vec<&str> = screen.lines().collect();
    let (y, at) = (0..rows.len())
        .rev()
        .take(3)
        .find_map(|y| rows[y].find(text).map(|at| (y, at)))
        .unwrap_or_else(|| panic!("{text:?} is not in the footer:\n{screen}"));
    let x = u16::try_from(rows[y][..at].width()).expect("x") + offset;
    let buffer = paint(app, width, height);
    let cell = buffer.cell((x, u16::try_from(y).expect("y"))).expect("cell");
    cell.modifier.contains(ratatui::style::Modifier::BOLD)
}

#[test]
fn a_footer_hint_without_a_key_has_no_bold() {
    let (_dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    assert!(!footer_bold(&mut app, 120, 40, "type to filter", 0), "`type` is not a key");
    assert!(footer_bold(&mut app, 120, 40, "enter open", 0), "the key");
    assert!(!footer_bold(&mut app, 120, 40, "enter open", 6), "the word");
}

#[test]
fn a_rebound_key_of_many_characters_in_a_hint_is_bold() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[keys]\ncomment = \"ctrl+k\"\n").expect("config");
    let config = Config::load(&file).expect("config");
    let mut app = App::new(state(), Screen::Viewer, Vec::new(), &config).with_root(PathBuf::from("/work"));
    app.open_file(loaded("a.md", "# Title\n\nalpha text\n"));
    press(&mut app, "j");
    let hint = "f ctrl+k d s note";
    assert!(footer_bold(&mut app, 120, 40, hint, 2), "`ctrl+k` is bold");
    assert!(footer_bold(&mut app, 120, 40, hint, 7), "the end of `ctrl+k` is bold");
    assert!(footer_bold(&mut app, 120, 40, hint, 11), "`s` is bold");
    assert!(!footer_bold(&mut app, 120, 40, hint, 13), "`note` is not bold");
}

#[test]
fn x_on_a_whole_file_note_in_the_rail_names_the_whole_file() {
    let mut app = two_files();
    press(&mut app, "Ff");
    let _ = render(&mut app, 120, 30);
    press(&mut app, "a");
    let _ = render(&mut app, 120, 30);
    press(&mut app, "x");
    let screen = render(&mut app, 120, 30);
    assert!(screen.contains("Remove this looks good? the whole file"), "{screen}");
    assert!(!screen.contains("\"\""), "no empty quote: {screen}");
    let footer = app.question_footer(120).expect("question");
    assert!(footer.starts_with("Remove this looks good? the whole file · y remove"), "{footer}");
    press(&mut app, "y");
    assert_eq!(app.export(), "");
}

#[test]
fn x_on_a_whole_file_note_in_the_list_names_the_whole_file() {
    let mut app = two_files();
    press(&mut app, "Fd");
    let _ = render(&mut app, 110, 30);
    press(&mut app, "a");
    let _ = render(&mut app, 110, 30);
    press(&mut app, "x");
    let screen = render(&mut app, 110, 30);
    assert!(screen.contains("Remove this remove? the whole file"), "{screen}");
    press(&mut app, "y");
    assert_eq!(app.export(), "");
}

#[test]
fn e_on_a_whole_file_comment_in_the_rail_edits_it() {
    let mut app = two_files();
    press(&mut app, "Fcall good\n");
    let _ = render(&mut app, 120, 30);
    press(&mut app, "a");
    let _ = render(&mut app, 120, 30);
    press(&mut app, "e");
    let screen = render(&mut app, 120, 30);
    assert!(screen.contains("Comment · whole file"), "{screen}");
    press(&mut app, " now\n");
    let text = app.export();
    assert!(
        text.contains("## Annotation 1 (whole file)\nComment on: the whole file\n> all good now\n"),
        "{text}"
    );
    assert_eq!(text.matches("## Annotation").count(), 1, "{text}");
}

#[test]
fn a_restored_whole_file_replace_editor_is_dropped() {
    use annorex::draft::{Draft, DraftKey, Editing};
    use annorex::review::{Kind, Scope};
    let draft = |kind| {
        let mut draft = Draft::new(
            DraftKey { agent: Agent::ClaudeCode, session: "s".to_owned(), document: "file:a.txt".to_owned() },
            "a.txt",
        );
        draft.editing = Some(Editing {
            kind,
            range: 0..0,
            text: "new text".to_owned(),
            label: None,
            general: false,
            annotation: None,
            quote: None,
            scope: Scope::File,
        });
        draft
    };
    let mut app = files_app();
    app.open_file(loaded("a.txt", "x\nx\n"));
    app.restore("file:a.txt", draft(Kind::Replace));
    assert!(app.editor().is_none(), "a whole file has no replace");
    press(&mut app, "\n");
    assert_eq!(app.export(), "");
    app.restore("file:a.txt", draft(Kind::Comment));
    assert!(app.editor().is_some(), "a whole-file comment comes back");
    press(&mut app, "\n");
    assert!(app.export().contains("Comment on: the whole file\n> new text\n"), "{}", app.export());
}

#[test]
fn shift_f_in_the_last_reply_view_shows_a_warning_toast_at_the_top_right() {
    let (_dir, mut app) = last_app_with(1);
    press(&mut app, "\nF");
    let toast = app.toast().expect("a toast");
    assert_eq!((toast.level, toast.text.as_str()), (Level::Warning, "whole-file notes are for files"));
    let screen = render(&mut app, 120, 40);
    let rows: Vec<&str> = screen.lines().collect();
    // The top border is on the first row below the header, and it has the sign of a warning.
    assert!(rows[1].contains("\u{256d} ! "), "{screen}");
    let (row, column) = position_of(&screen, "whole-file notes are for files");
    assert_eq!(row, 2, "{screen}");
    // The text plus the border, at the right of the document area.
    assert!(column > 40, "the toast is at the right: {screen}");
    assert!(rows[2].ends_with("\u{2502}"), "{screen}");
    assert!(!in_footer(&screen, "whole-file notes"), "the footer does not show it: {screen}");
}

#[test]
fn a_key_closes_the_toast_and_still_acts() {
    let mut app = two_files();
    press(&mut app, "FfFf");
    assert!(app.toast().is_some());
    press(&mut app, "j");
    assert!(app.toast().is_none(), "the key closes the toast");
    let screen = render(&mut app, 120, 40);
    assert!(!screen.contains("Already saved."), "{screen}");
    assert!(footer(&screen).contains("block 1/"), "`j` still moves: {screen}");
}

#[test]
fn a_click_on_the_toast_closes_it() {
    let mut app = two_files();
    press(&mut app, "FfFf");
    let screen = render(&mut app, 120, 40);
    let before = footer(&screen).to_owned();
    let (row, column) = position_of(&screen, "Already saved.");
    click(&mut app, column, row);
    assert!(app.toast().is_none(), "the click closes the toast");
    let screen = render(&mut app, 120, 40);
    assert!(!screen.contains("Already saved."), "{screen}");
    assert_eq!(footer(&screen), before, "the click does nothing else");
}

#[test]
fn a_new_message_replaces_the_toast() {
    let mut app = two_files();
    app.notify(Level::Info, "first message");
    app.notify(Level::Error, "second message");
    let toast = app.toast().expect("a toast");
    assert_eq!((toast.level, toast.text.as_str()), (Level::Error, "second message"));
    let screen = render(&mut app, 120, 40);
    assert!(in_toast(&screen, "second message") && !screen.contains("first message"), "{screen}");
    assert!(screen.contains("\u{256d} \u{2715} "), "the sign of an error: {screen}");
}

#[test]
fn a_question_box_draws_over_the_toast() {
    let mut app = two_files();
    press(&mut app, "jcnote\nW");
    assert!(app.confirm_open());
    // A long error wraps to many rows, so the toast reaches the question box.
    app.notify(Level::Error, "x".repeat(800));
    let screen = render(&mut app, 120, 24);
    assert!(screen.contains("xxxx"), "the toast shows: {screen}");
    let (row, _) = position_of(&screen, "Close file");
    let title = screen.lines().nth(usize::from(row)).expect("row");
    let after = &title[title.find("Close file").expect("title")..];
    assert!(
        after.contains('\u{256e}') && !after[..after.find('\u{256e}').expect("corner")].contains('x'),
        "{screen}"
    );
    assert!(screen.contains("[y] Close") && screen.contains("[n] Keep open"), "{screen}");
}

#[test]
fn the_footer_keeps_draft_not_saved() {
    let mut app = two_files();
    app.set_save_error(Some("disk full".to_owned()));
    app.notify(Level::Info, "Copied 1 annotation.");
    let screen = render(&mut app, 120, 40);
    assert!(in_footer(&screen, "draft not saved: disk full"), "{screen}");
    assert!(in_toast(&screen, "Copied 1 annotation."), "{screen}");
}

#[test]
fn a_held_warning_stays_until_a_key_and_keeps_the_warning_look() {
    let (_dir, mut app) = last_app_with(1);
    app.notify_sticky(Level::Warning, "Pasted, but Enter was held.");
    let shown = app.toast().expect("a toast").shown_at;
    assert!(!app.expire_toast(shown + std::time::Duration::from_secs(60)), "no close by time");
    let screen = render(&mut app, 120, 40);
    assert!(screen.lines().nth(1).is_some_and(|row| row.contains("\u{256d} ! ")), "{screen}");
    press(&mut app, "j");
    assert!(app.toast().is_none(), "a key closes it");
}

#[test]
fn the_toast_has_one_cell_of_padding_inside_the_border() {
    let (_dir, mut app) = last_app_with(1);
    app.notify(Level::Info, "hello");
    let screen = render(&mut app, 120, 40);
    assert!(screen.lines().nth(2).is_some_and(|row| row.ends_with("\u{2502} hello \u{2502}")), "{screen}");
}

#[test]
fn file_header_shows_path_language_lines_size() {
    let mut app = files_app();
    app.set_changed(vec![PathBuf::from("src/lib.rs")]);
    // 41 lines of 30 bytes and one of 4 bytes: 42 lines, 1,234 bytes.
    let text = format!("{}abc\n", format!("{}\n", "x".repeat(29)).repeat(41));
    assert_eq!(text.len(), 1234);
    app.open_file(loaded("src/lib.rs", &text));
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("src/lib.rs · Rust · 42 lines · 1.2 KiB · changed"), "{screen}");
    let narrow = render(&mut app, 40, 20);
    let row = narrow.lines().find(|line| line.contains("lib.rs")).expect("header row");
    assert!(row.starts_with("…/lib.rs · Rust"), "{narrow}");
}

#[test]
fn binary_file_loads_with_notice() {
    let (_dir, mut app) = real_app("bin.dat", "abc\0def");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Binary file · 7 B. Press F for a note on the whole file."), "{screen}");
    assert!(screen.contains("bin.dat · 7 B"), "the header has no line count: {screen}");
    press(&mut app, "vcline note\n");
    assert!(app.review().is_none_or(|review| review.annotations.is_empty()), "no line note on a binary file");
}

#[test]
fn whole_file_note_on_binary_exports_path() {
    let (_dir, mut app) = real_app("bin.dat", "abc\0def");
    press(&mut app, "Fcneeds a check\n");
    let export = app.export();
    assert!(
        export.contains("# Annotations on bin.dat\n\n## Annotation 1 (whole file)\nComment on: the whole file\n> needs a check\n"),
        "{export}"
    );
    assert!(!export.contains("abc"), "no quote of the file: {export}");
}

#[test]
fn large_file_shows_head() {
    let limit = usize::try_from(annorex::files::FILE_LIMIT).expect("limit");
    let mut content = format!("{}\n", "a".repeat(99)).repeat(limit / 100 + 1);
    content.truncate(limit + 10);
    let (_dir, mut app) = real_app("big.txt", &content);
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Shows lines 1 to 10,485 of a 1.0 MiB file."), "{screen}");
    assert!(screen.contains("big.txt · first 10,485 lines · 1.0 MiB"), "{screen}");
    press(&mut app, "vcnote\n");
    assert_eq!(app.review().expect("review").annotations.len(), 1, "the shown lines take notes");
}

#[test]
fn empty_file_has_notice() {
    let (_dir, mut app) = real_app("empty.txt", "");
    let screen = render(&mut app, 120, 20);
    assert!(screen.contains("Empty file"), "{screen}");
    assert!(screen.contains("empty.txt · 0 lines · 0 B"), "{screen}");
}

#[test]
fn snapshot_binary_placeholder_80x24() {
    let (_dir, mut app) = real_app("bin.dat", "abc\0def");
    press(&mut app, "j");
    insta::assert_snapshot!(render(&mut app, 80, 24));
}

fn all_spans(app: &App) -> Vec<&annorex::doc::DocSpan> {
    app.doc().lines.iter().flat_map(|line| line.spans.iter()).collect()
}

#[test]
fn rust_file_gets_syntax() {
    let mut app = files_app();
    app.open_file(loaded("src/lib.rs", "pub fn add(a: u32) -> u32 {\n    a + 1\n}\n"));
    let spans = all_spans(&app);
    let keyword = spans.iter().find(|span| span.text == "fn").expect("a span with fn");
    assert!(keyword.style.syntax.is_some(), "{keyword:?}");
    let source = keyword.source.as_ref().expect("source");
    assert_eq!(&app.doc().source[source.range.clone()], "fn");
    let screen = render(&mut app, 80, 12);
    assert!(screen.contains("1 pub fn add"), "the line number gutter stays:\n{screen}");
    assert!(screen.contains("src/lib.rs · Rust · 3 lines"), "{screen}");
    insta::assert_snapshot!("rust_colors", render(&mut app, 60, 10));
}

#[test]
fn crlf_and_tabs_keep_syntax_columns() {
    let mut app = files_app();
    app.open_file(loaded("src/lib.rs", "// top\r\n\tfn main() {}\r\n"));
    assert!(!app.doc().source.contains('\r'));
    let spans = all_spans(&app);
    let keyword = spans.iter().find(|span| span.text == "fn").expect("a colored span with fn");
    assert!(keyword.style.syntax.is_some_and(|style| style.fg.is_some()), "{keyword:?}");
    let source = keyword.source.as_ref().expect("source");
    assert!(source.exact);
    assert_eq!(&app.doc().source[source.range.clone()], "fn");
    for span in spans {
        if let Some(source) = span.source.as_ref().filter(|source| source.exact) {
            assert_eq!(&app.doc().source[source.range.clone()], span.text, "{span:?}");
        }
    }
}

#[test]
fn minified_line_disables_colors() {
    let mut app = files_app();
    let line = format!("var a=\"{}\";", "x".repeat(4991));
    assert_eq!(line.len(), 5000);
    app.open_file(loaded("min.js", &format!("{line}\n")));
    assert!(all_spans(&app).iter().all(|span| span.style.syntax.is_none()));
    let screen = render(&mut app, 120, 10);
    assert!(screen.contains("no colors: long line"), "{screen}");
    let mut big = files_app();
    big.open_file(loaded("big.js", &"var a = 1;\n".repeat(60_000)));
    assert!(all_spans(&big).iter().all(|span| span.style.syntax.is_none()));
    assert!(render(&mut big, 120, 10).contains("no colors: large file"));
    let mut small = files_app();
    small.open_file(loaded("a.js", "var a = 1;\n"));
    assert!(!render(&mut small, 120, 10).contains("no colors"));
}

#[test]
fn wrapped_rows_get_a_mark() {
    let mut app = files_app();
    let text = "a".repeat(100);
    app.open_file(loaded("notes.txt", &format!("{text}\nshort\n")));
    let screen = render(&mut app, 40, 12);
    let rows: Vec<&str> =
        screen.lines().filter(|row| row.contains("aaaa") || row.contains("short")).collect();
    assert!(rows.len() >= 4, "{screen}");
    assert!(!rows[0].contains('↪') && rows[0].contains('1'), "{screen}");
    assert!(rows[1].contains('↪') && rows[2].contains('↪'), "{screen}");
    assert!(!rows[3].contains('↪') && rows[3].contains('2'), "{screen}");
}

#[test]
fn resize_keeps_syntax_and_notes() {
    let mut app = files_app();
    app.open_file(loaded("src/lib.rs", "fn one() {}\nfn two() {}\nfn three() -> u32 { 3 }\n"));
    let before: Vec<_> = all_spans(&app).into_iter().cloned().collect();
    press(&mut app, "jjcnote c\n");
    let range = app.review().expect("review").annotations[0].range.clone();
    for width in [120, 20, 120] {
        render(&mut app, width, 12);
    }
    assert_eq!(app.review().expect("review").annotations[0].range, range);
    let after: Vec<_> = all_spans(&app).into_iter().cloned().collect();
    assert_eq!(before, after);
    assert!(after.iter().any(|span| span.style.syntax.is_some()));
}

#[test]
fn source_file_draws_in_its_colors() {
    let mut app = files_app();
    app.open_file(loaded("src/lib.rs", "fn main() {}\n"));
    let mut terminal = Terminal::new(TestBackend::new(60, 10)).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
    let buffer = terminal.backend().buffer();
    let found = (0..10u16).any(|y| {
        (0..60u16).any(|x| {
            buffer.cell((x, y)).is_some_and(|cell| {
                cell.symbol() == "f" && matches!(cell.fg, ratatui::style::Color::Indexed(_))
            })
        })
    });
    assert!(found, "the keyword has a palette color");
}

/// The cell of the screen at the first place of `text` on its row.
fn style_of(buffer: &ratatui::buffer::Buffer, screen: &str, text: &str) -> ratatui::style::Style {
    let tree: String = screen.lines().map(|line| line.chars().take(28).collect::<String>() + "\n").collect();
    let (x, y) = find_cell(&tree, text);
    buffer.cell((x, y)).expect("cell").style()
}

#[test]
fn a_tree_row_marks_the_shown_open_and_closed_files() {
    use ratatui::style::{Color, Modifier};
    let (_dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    press(&mut app, "README\n"); // README.md is open and shown
    ctrl(&mut app, 'p');
    press(&mut app, "lib\n"); // lib.rs is open and shown, README.md is open
    press(&mut app, "T");
    press(&mut app, "\n"); // expand src
    let buffer = paint(&mut app, 120, 30);
    let screen = render(&mut app, 120, 30);
    assert!(row_of(&screen, "lib.rs").contains('▎'), "the shown file has the mark:\n{screen}");
    assert!(
        !row_of(&screen, "README.md").contains('▎') && !row_of(&screen, "main.rs").contains('▎'),
        "{screen}"
    );
    let shown = style_of(&buffer, &screen, "lib.rs");
    assert_eq!(shown.fg, Some(Color::Cyan), "{screen}");
    assert!(shown.add_modifier.contains(Modifier::BOLD));
    let open = style_of(&buffer, &screen, "README.md");
    assert!(
        open.fg == Some(Color::Reset) && !open.add_modifier.contains(Modifier::DIM),
        "{open:?}\n{screen}"
    );
    let closed = style_of(&buffer, &screen, "main.rs");
    assert!(closed.add_modifier.contains(Modifier::DIM), "a file that is not open is gray");
}

#[test]
fn tags_show_unsent_notes_and_changes_on_the_right() {
    use ratatui::style::Color;
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_changed(vec!["README.md".into()]);
    app.set_draft_marks(&["file:README.md".to_owned()]);
    press(&mut app, "T");
    let buffer = paint(&mut app, 120, 30);
    let screen = render(&mut app, 120, 30);
    let row = row_of(&screen, "README.md");
    assert!(row.contains("● M"), "{screen}");
    assert!(row.trim_end_matches([' ', '│']).ends_with('M'), "M is on the right edge: {screen}");
    assert_eq!(style_of(&buffer, &screen, "●").fg, Some(Color::Yellow));
    assert_eq!(style_of(&buffer, &screen, "M ").fg, Some(Color::LightRed));
    assert!(!row_of(&screen, "src/").contains(['●', 'M']), "{screen}");
}

#[test]
fn a_long_name_is_cut_and_keeps_the_tags() {
    let dir = tempfile::tempdir().expect("dir");
    let long = format!("{}.rs", "very-long-name-".repeat(6));
    std::fs::write(dir.path().join(&long), "x\n").expect("write");
    let mut app =
        App::new(state(), Screen::Viewer, Vec::new(), &Config::default()).with_root(dir.path().to_path_buf());
    app.set_scan(annorex::files::scan(dir.path(), false));
    app.set_changed(vec![long.clone().into()]);
    app.set_draft_marks(&[format!("file:{long}")]);
    press(&mut app, "T");
    let screen = render(&mut app, 120, 30);
    let row = row_of(&screen, "very-long");
    assert!(row.contains('…') && row.contains("● M"), "{screen}");
}

#[test]
fn the_legend_shows_at_normal_height_and_hides_when_short() {
    let (_dir, mut app) = tree_app(&Config::default());
    press(&mut app, "T");
    let screen = render(&mut app, 120, 30);
    for text in ["Legend", "▎ shown", "● unsent notes", "M changed by agent", "gray: not open"] {
        assert!(screen.contains(text), "{text}:\n{screen}");
    }
    let short = render(&mut app, 120, 11);
    assert!(!short.contains("Legend") && short.contains("README.md"), "{short}");
    let narrow = render(&mut app, 50, 30);
    assert!(narrow.contains("Legend"), "the overlay is wide enough:\n{narrow}");
}

#[test]
fn a_click_under_the_legend_opens_the_row_that_it_hits() {
    let (_dir, mut app) = tree_app(&Config::default());
    press(&mut app, "T");
    let screen = render(&mut app, 120, 30);
    let (x, y) = find_cell(&screen, "README.md");
    assert!(screen.contains("Legend"));
    click(&mut app, x, y);
    assert_eq!(app.shown_file().and_then(|path| path.to_str()), Some("README.md"));
}

#[test]
fn snapshot_tree_with_legend_marks_50x20() {
    let (_dir, mut app) = tree_app(&Config::default());
    app.set_changed(vec!["src/main.rs".into()]);
    app.set_draft_marks(&["file:src/main.rs".to_owned()]);
    ctrl(&mut app, 'p');
    press(&mut app, "main\n");
    press(&mut app, "T");
    insta::assert_snapshot!(render(&mut app, 50, 20));
}

/// The documents list with every kind of row: three replies (two with notes, the first one long), the
/// file `src/main.rs` with an unsent note that the agent changed and that changed on disk, and
/// `README.md` with no note on the screen.
fn documents_app() -> (tempfile::TempDir, App) {
    let (dir, mut app) = tree_app(&Config::default());
    let at = |minute: u32| Some(format!("2026-12-06T10:{minute:02}:00.000Z"));
    app.set_replies(vec![
        Reply {
            id: "r0".to_owned(),
            text:
                "Sorry about that. My script waited for the trust dialog, and the dialog never came, so the \
                   test stopped.\n"
                    .to_owned(),
            at: at(8),
        },
        Reply { id: "r1".to_owned(), text: "The settings flag works.\n".to_owned(), at: at(7) },
        Reply {
            id: "r2".to_owned(),
            text: "The trust of a parent folder does not apply.\n".to_owned(),
            at: at(6),
        },
    ]);
    press(&mut app, "jcone\n");
    press(&mut app, "jctwo\n");
    press(&mut app, "pjj\n");
    press(&mut app, "jcthree\n");
    app.set_changed(vec!["src/main.rs".into()]);
    ctrl(&mut app, 'p');
    press(&mut app, "main\n");
    press(&mut app, "jcfour\n");
    std::fs::write(dir.path().join("src/main.rs"), "fn main() { changed() }\n").expect("change");
    app.file_changed(&change("src/main.rs", ChangeKind::Modified));
    ctrl(&mut app, 'p');
    press(&mut app, "readme\n");
    press(&mut app, "p");
    (dir, app)
}

/// The documents list with two open files and no reply.
fn files_only_app() -> (tempfile::TempDir, App) {
    let (dir, mut app) = tree_app(&Config::default());
    ctrl(&mut app, 'p');
    press(&mut app, "main\n");
    press(&mut app, "jcfour\n");
    ctrl(&mut app, 'p');
    press(&mut app, "readme\n");
    press(&mut app, "p");
    (dir, app)
}

#[test]
fn snapshot_documents_list_100x24() {
    let (_dir, mut app) = documents_app();
    insta::assert_snapshot!(render(&mut app, 100, 24));
}

#[test]
fn snapshot_documents_list_50x24() {
    let (_dir, mut app) = documents_app();
    insta::assert_snapshot!(render(&mut app, 50, 24));
}

#[test]
fn snapshot_documents_list_files_only_100x20() {
    let (_dir, mut app) = files_only_app();
    insta::assert_snapshot!(render(&mut app, 100, 20));
}

#[test]
fn snapshot_documents_list_files_only_50x20() {
    let (_dir, mut app) = files_only_app();
    insta::assert_snapshot!(render(&mut app, 50, 20));
}

#[test]
fn the_documents_list_has_one_title_and_the_marks_of_the_tree() {
    let (_dir, mut app) = files_only_app();
    let screen = render(&mut app, 100, 20);
    assert!(screen.contains("╭ Documents ") && !screen.contains("Replies"), "{screen}");
    let (_dir, mut app) = documents_app();
    let screen = render(&mut app, 100, 24);
    let buffer = paint(&mut app, 100, 24);
    let (mark, _) = find_cell(&screen, "●  M  ≠  src/main.rs");
    let (_, row) = find_cell(&screen, "src/main.rs");
    // The tree has a legend box too. The legend of the list is one row with all marks.
    let (legend, legend_row) =
        find_cell(&screen, "▎ shown   ● unsent notes   M changed by agent   ≠ changed on disk");
    let style = |x: u16, y: u16| buffer.cell((x, y)).expect("cell").style();
    assert_eq!(style(mark + 3, row).fg, style(legend + 27, legend_row).fg, "M has the color of the legend");
    assert_eq!(style(mark, row).fg, style(legend + 10, legend_row).fg, "● has the color of the legend");
    assert_eq!(style(mark, row).fg, Some(ratatui::style::Color::Yellow), "the color of unsent notes");
}

#[test]
fn the_date_drops_before_the_legend_in_a_narrow_list() {
    let mut seen = (false, false);
    for width in 60..=90 {
        let (_dir, mut app) = documents_app();
        let screen = render(&mut app, width, 24);
        assert!(screen.contains('≠'), "the list has a file changed on disk at {width}: {screen}");
        let legend = screen.contains("≠ changed on disk");
        let date = screen.contains("12-06 10:");
        assert!(legend || !date, "the date shows without the legend at {width}: {screen}");
        seen = (seen.0 || legend, seen.1 || date);
    }
    assert_eq!(seen, (true, true), "both show in a wide enough list");
}

#[test]
fn j_and_k_in_the_documents_list_move_over_the_documents_only() {
    let (_dir, mut app) = documents_app();
    render(&mut app, 100, 24);
    press(&mut app, "kk");
    assert_eq!(app.shown_reply_id(), Some("r2"), "k goes from the files to the last reply");
    press(&mut app, "j");
    assert_eq!(app.shown_reply_id(), Some("file:src/main.rs"), "j goes over the header to the first file");
}

#[test]
fn the_documents_list_marks_a_file_changed_on_disk_and_explains_the_mark() {
    let (_dir, mut app) = files_only_app();
    let screen = render(&mut app, 100, 20);
    assert!(!screen.contains('≠'), "no file changed on disk, so no mark and no legend word: {screen}");
    let (_dir, mut app) = documents_app();
    let screen = render(&mut app, 100, 24);
    let row = screen.lines().find(|line| line.contains("src/main.rs") && line.contains("note")).expect("row");
    assert!(row.contains("●  M  ≠  src/main.rs"), "{screen}");
    let readme = screen.lines().find(|line| line.contains("README.md") && line.contains('▎')).expect("row");
    assert!(!readme.contains('≠'), "{screen}");
    assert!(screen.contains("≠ changed on disk"), "{screen}");
}

/// The files view of a work directory with 40 files: more rows than a list shows.
fn forty_files_app() -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().expect("dir");
    for n in 0..40 {
        std::fs::write(dir.path().join(format!("f{n:02}.txt")), "text\n").expect("write");
    }
    let mut app =
        App::new(state(), Screen::Viewer, Vec::new(), &Config::default()).with_root(dir.path().to_path_buf());
    app.set_time_zone(jiff::tz::TimeZone::UTC);
    app.set_scan(annorex::files::scan(dir.path(), false));
    (dir, app)
}

#[test]
fn snapshot_scroll_bar_tree_side_120x24() {
    let (_dir, mut app) = forty_files_app();
    let screen = render(&mut app, 120, 24);
    assert!(screen.contains('┃'), "{screen}");
    insta::assert_snapshot!(screen);
}

#[test]
fn snapshot_scroll_bar_tree_overlay_50x20() {
    let (_dir, mut app) = forty_files_app();
    press(&mut app, "T");
    let screen = render(&mut app, 50, 20);
    assert!(screen.contains('┃'), "{screen}");
    insta::assert_snapshot!(screen);
}

#[test]
fn snapshot_scroll_bar_finder_80x24() {
    let (_dir, mut app) = forty_files_app();
    ctrl(&mut app, 'p');
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains('┃'), "{screen}");
    insta::assert_snapshot!(screen);
}

#[test]
fn snapshot_scroll_bar_documents_list_80x24() {
    let (_dir, mut app) = last_app_with(40);
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains('┃'), "{screen}");
    insta::assert_snapshot!(screen);
}

#[test]
fn at_the_end_of_the_documents_list_the_thumb_stops_above_the_legend() {
    let (_dir, mut app) = last_app_with(40);
    press(&mut app, &"j".repeat(40));
    let screen = render(&mut app, 80, 24);
    let rows: Vec<&str> = screen.lines().collect();
    let legend = rows.iter().position(|line| line.contains("unsent notes")).expect("legend");
    // The legend and the blank row above it are not rows of the list.
    assert!(!rows[legend].ends_with('┃') && !rows[legend - 1].ends_with('┃'), "{screen}");
    assert!(rows[legend - 2].ends_with('┃'), "{screen}");
}

#[test]
fn a_short_list_has_no_scroll_bar() {
    let (_dir, mut app) = last_app_with(3);
    let screen = render(&mut app, 80, 24);
    assert!(!screen.contains('┃'), "{screen}");
}
