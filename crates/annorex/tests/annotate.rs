//! Annotating: selections, the editor, the annotation list, and drafts.

#![allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, reason = "tests assert by panicking")]

use annorex::agent::Agent;
use annorex::config::Config;
use annorex::replies::Reply;
use annorex::review::Kind;
use annorex::safety::Safety;
use annorex::send::SendResult;
use annorex::ui::{AgentState, App, Effect, Screen, draw};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::UnicodeWidthStr;

fn state() -> AgentState {
    AgentState { agent: Some(Agent::ClaudeCode), safety: Safety::Clear { state: Some("idle".to_owned()) } }
}

fn reply(id: &str, text: &str) -> Reply {
    Reply { id: id.to_owned(), text: text.to_owned(), at: Some("2026-11-09T10:30:30.000Z".to_owned()) }
}

fn app_with(text: &str, config: &Config) -> App {
    let mut app = App::new(state(), Screen::Viewer, vec![reply("r1", text)], config);
    app.set_time_zone(jiff::tz::TimeZone::UTC);
    // The view starts without a focus: `j` focuses the first block.
    app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    app
}

fn app(text: &str) -> App {
    app_with(text, &Config::default())
}

fn three_replies() -> App {
    let replies = vec![
        reply("r1", "alpha beta gamma\n"),
        reply("r2", "second reply text\n"),
        reply("r3", "third reply text\n"),
    ];
    let mut app = App::new(state(), Screen::Viewer, replies, &Config::default());
    app.set_time_zone(jiff::tz::TimeZone::UTC);
    // The view starts without a focus: `j` focuses the first block.
    app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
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

const LIST: &str = "- one\n- two\n- three\n";

#[test]
fn v_selection_makes_a_comment() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllc");
    assert!(app.editor().is_some());
    press(&mut app, "Which page?\n");
    assert!(app.editor().is_none());
    let review = app.review().expect("review");
    assert_eq!(review.annotations.len(), 1);
    let a = &review.annotations[0];
    assert_eq!((a.kind, a.quote.as_str(), a.note.as_str()), (Kind::Comment, "alpha", "Which page?"));
    assert_eq!(a.range, 0..5);
}

#[test]
fn o_adds_looks_good_without_an_editor() {
    let mut app = app("alpha beta gamma\n");
    let effect = press_key(&mut app, KeyCode::Char('v'), KeyModifiers::NONE);
    assert!(matches!(effect, Effect::None | Effect::SaveDraft));
    press(&mut app, "llll");
    let effect = press_key(&mut app, KeyCode::Char('f'), KeyModifiers::NONE);
    assert!(matches!(effect, Effect::SaveDraft));
    assert!(app.editor().is_none());
    let review = app.review().expect("review");
    assert_eq!(review.annotations.len(), 1);
    assert_eq!(
        (review.annotations[0].kind, review.annotations[0].quote.as_str()),
        (Kind::LooksGood, "alpha")
    );
}

#[test]
fn a_second_looks_good_on_the_same_range_is_refused() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllf0");
    press(&mut app, "vllllf");
    assert_eq!(app.review().expect("review").annotations.len(), 1);
    assert_eq!(app.status(), Some("Already saved."));
}

#[test]
fn a_selection_ends_with_the_whole_last_character() {
    let mut app = app("a\u{e9}\u{301}z\n");
    press(&mut app, "vlc");
    press(&mut app, "x\n");
    assert_eq!(app.review().expect("review").annotations[0].quote, "a\u{e9}\u{301}");
}

#[test]
fn line_selection_makes_a_delete() {
    let mut app = app(LIST);
    press(&mut app, "Vjd");
    let a = &app.review().expect("review").annotations[0];
    assert_eq!(a.kind, Kind::Delete);
    assert_eq!(a.quote, "- one\n- two");
}

#[test]
fn no_selection_uses_the_cursor_line() {
    let mut app = app(LIST);
    // Text mode: without a selection a note covers the line of the cursor.
    press(&mut app, "0jd");
    assert_eq!(app.review().expect("review").annotations[0].quote, "- two");
}

#[test]
fn a_selection_in_the_wrong_order_still_works() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "$vhhhc");
    press(&mut app, "x\n");
    assert_eq!(app.review().expect("review").annotations[0].quote, "amma");
}

#[test]
fn esc_clears_the_selection() {
    let mut app = app("alpha beta\n");
    press(&mut app, "vll");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "d");
    assert_eq!(app.review().expect("review").annotations[0].quote, "alpha beta");
}

#[test]
fn empty_comment_is_refused() {
    let mut app = app("alpha beta\n");
    press(&mut app, "c\n");
    assert!(app.editor().is_some(), "the editor stays open");
    assert!(app.status().is_some_and(|text| text.contains("comment")), "{:?}", app.status());
    assert!(app.review().is_none_or(annorex::review::Review::is_empty));
}

#[test]
fn replace_needs_the_new_text() {
    let mut app = app("alpha beta\n");
    press(&mut app, "vlls\n");
    assert!(app.editor().is_some());
    press(&mut app, "new\n");
    let a = &app.review().expect("review").annotations[0];
    assert_eq!((a.kind, a.quote.as_str(), a.replacement.as_deref()), (Kind::Replace, "alp", Some("new")));
}

#[test]
fn esc_cancels_the_editor() {
    let mut app = app("alpha beta\n");
    press(&mut app, "cabc");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(app.editor().is_none());
    assert!(app.review().is_none_or(annorex::review::Review::is_empty));
}

#[test]
fn box_has_no_label_line() {
    let mut app = app("alpha beta\n");
    press(&mut app, "cx");
    let screen = render(&mut app, 80, 24);
    assert!(!screen.contains("label:"), "{screen}");
    assert!(!screen.contains("Comment on"), "{screen}");
    assert!(!screen.contains("tab label"), "{screen}");
}

#[test]
fn tab_does_not_set_a_label() {
    let mut app = app("alpha beta\n");
    press(&mut app, "cx");
    press_key(&mut app, KeyCode::Tab, KeyModifiers::NONE);
    let editor = app.editor().expect("editor");
    assert_eq!((editor.label.clone(), editor.text.as_str()), (None, "x"));
    press(&mut app, "\n");
    assert_eq!(app.review().expect("review").annotations[0].label, None);
}

#[test]
fn box_title_names_kind_and_line() {
    let mut app = app("alpha beta\n\nsecond block\n");
    press(&mut app, "jc");
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("Comment · line 3"), "{screen}");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "vlls");
    assert!(render(&mut app, 80, 24).contains("Replace · line 3"));
}

#[test]
fn empty_box_shows_hint() {
    let mut app = app("alpha beta\n");
    press(&mut app, "c");
    assert!(render(&mut app, 80, 24).contains("Write your comment"));
    press(&mut app, "x");
    assert!(!render(&mut app, 80, 24).contains("Write your comment"));
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "vlls");
    assert!(render(&mut app, 80, 24).contains("Write the new text"));
}

fn thirty_rows() -> String {
    (1..=30).map(|n| format!("row {n}")).collect::<Vec<_>>().join("\n")
}

/// The row of the top border and the row of the bottom border of the note box.
fn box_rows(screen: &str) -> (usize, usize) {
    let top = screen
        .lines()
        .position(|line| line.contains('╭') && line.contains("Comment"))
        .unwrap_or_else(|| panic!("no box in\n{screen}"));
    (top, row_of(screen, " save "))
}

#[test]
fn long_paste_shows_its_end() {
    let mut app = app("alpha beta\n");
    press(&mut app, "c");
    app.handle_paste(&thirty_rows());
    let screen = render(&mut app, 80, 24);
    let (top, bottom) = box_rows(&screen);
    assert_eq!(bottom - top - 1, 8, "8 text rows:\n{screen}");
    assert!(screen.lines().nth(bottom - 1).is_some_and(|line| line.contains("row 30")), "{screen}");
    assert!(screen.lines().nth(top + 1).is_some_and(|line| line.contains("row 23")), "{screen}");
    assert!(!screen.contains("row 22"), "{screen}");
}

#[test]
fn pgup_scrolls_box() {
    let mut app = app("alpha beta\n");
    press(&mut app, "c");
    app.handle_paste(&thirty_rows());
    render(&mut app, 80, 24);
    press_key(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("row 22") && screen.contains("row 15"), "{screen}");
    assert!(!screen.contains("row 30"), "{screen}");
    press_key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
    assert!(render(&mut app, 80, 24).contains("row 30"));
    press_key(&mut app, KeyCode::PageUp, KeyModifiers::NONE);
    press(&mut app, "z");
    assert!(render(&mut app, 80, 24).contains("row 30"), "typing follows the end again");
}

#[test]
fn wheel_over_box_scrolls() {
    use ratatui::crossterm::event::{MouseEvent, MouseEventKind};
    let mut app = app("alpha beta\n");
    press(&mut app, "c");
    app.handle_paste(&thirty_rows());
    let screen = render(&mut app, 80, 24);
    let row = row_of(&screen, "row 30");
    let wheel = |kind| MouseEvent {
        kind,
        column: 10,
        row: u16::try_from(row).expect("row"),
        modifiers: KeyModifiers::NONE,
    };
    app.handle_mouse(wheel(MouseEventKind::ScrollUp));
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("row 20") && !screen.contains("row 30"), "{screen}");
    app.handle_mouse(wheel(MouseEventKind::ScrollDown));
    assert!(render(&mut app, 80, 24).contains("row 30"));
    assert!(app.editor().is_some(), "the wheel keeps the box open");
}

#[test]
fn hint_says_shift_enter_when_supported() {
    let mut app = app("alpha beta\n");
    app.shift_enter = true;
    press(&mut app, "c");
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("shift+enter new line") && !screen.contains("ctrl+j"), "{screen}");
}

#[test]
fn hint_says_ctrl_j_when_not() {
    let mut app = app("alpha beta\n");
    press(&mut app, "c");
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains("ctrl+j new line") && !screen.contains("shift+enter"), "{screen}");
}

#[test]
fn ctrl_j_and_alt_enter_add_a_new_line() {
    let mut app = app("alpha beta\n");
    press(&mut app, "ca");
    press_key(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);
    press(&mut app, "b");
    press_key(&mut app, KeyCode::Enter, KeyModifiers::ALT);
    press(&mut app, "c");
    assert_eq!(app.editor().expect("editor").text, "a\nb\nc");
    press(&mut app, "\n");
    assert_eq!(app.review().expect("review").annotations[0].note, "a\nb\nc");
}

#[test]
fn backspace_removes_the_last_character() {
    let mut app = app("alpha beta\n");
    press(&mut app, "cabc");
    press_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    assert_eq!(app.editor().expect("editor").text, "ab");
}

#[test]
fn each_change_asks_for_a_draft_save() {
    let mut app = app("alpha beta\n");
    assert_eq!(press_key(&mut app, KeyCode::Char('c'), KeyModifiers::NONE), Effect::SaveDraft);
    assert_eq!(press_key(&mut app, KeyCode::Char('a'), KeyModifiers::NONE), Effect::SaveDraft);
    assert_eq!(press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE), Effect::SaveDraft);
    assert_eq!(press_key(&mut app, KeyCode::Char('j'), KeyModifiers::NONE), Effect::None);
}

#[test]
fn annotation_list_goes_edits_and_deletes() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllc");
    press(&mut app, "first\n");
    press(&mut app, "$vhc");
    press(&mut app, "second\n");
    // At 110 columns the window has no card rail, so the list opens beside the document.
    let _ = render(&mut app, 110, 24);
    press(&mut app, "a");
    let screen = render(&mut app, 110, 24);
    assert!(screen.contains("1  l.1  comment") && screen.contains("2  l.1  comment"), "{screen}");
    press(&mut app, "j");
    press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.cursor(), 14, "enter moves the cursor to the start of the range");
    // The list starts at the note at the cursor: the second one. `k` goes to the first.
    press(&mut app, "ake");
    assert_eq!(app.editor().expect("editor").text, "first");
    press(&mut app, "!\n");
    assert_eq!(app.review().expect("review").in_order()[0].note, "first!");
    press(&mut app, "ajx");
    let screen = render(&mut app, 120, 24);
    assert!(screen.contains("Remove this comment? \"second\""), "{screen}");
    press(&mut app, "n");
    assert_eq!(app.review().expect("review").annotations.len(), 2);
    press(&mut app, "x");
    press(&mut app, "y");
    let review = app.review().expect("review");
    assert_eq!(review.annotations.len(), 1);
    assert_eq!(review.annotations[0].note, "first!");
}

#[test]
fn l_edits_the_annotation_at_the_cursor_or_makes_a_comment() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "L");
    assert_eq!(app.editor().expect("editor").kind, Kind::Comment);
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "vllc");
    press(&mut app, "note\n");
    press(&mut app, "L");
    assert_eq!(app.editor().expect("editor").text, "note");
}

#[test]
fn each_reply_keeps_its_own_review() {
    let mut app = three_replies();
    press(&mut app, "cmine\n");
    press(&mut app, "pj");
    press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.review().is_none_or(annorex::review::Review::is_empty), "reply 2 has no annotation");
    press(&mut app, "pk");
    press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    assert_eq!(app.review().expect("review").annotations.len(), 1);
}

#[test]
fn editor_text_survives_restart() {
    let mut first = app("alpha beta gamma\n");
    press(&mut first, "vllc");
    press(&mut first, "half a comm");
    let draft = first.draft(Agent::ClaudeCode, "s1").expect("draft");
    assert_eq!(draft.key.document, "r1");
    assert_eq!(draft.editing.as_ref().map(|e| e.text.as_str()), Some("half a comm"));

    let mut second = app("alpha beta gamma\n");
    second.restore("r1", draft);
    let editor = second.editor().expect("editor");
    assert_eq!(
        (editor.kind, editor.text.as_str(), editor.range.clone()),
        (Kind::Comment, "half a comm", 0..3)
    );
    press(&mut second, "\n");
    assert_eq!(second.review().expect("review").annotations[0].note, "half a comm");
}

#[test]
fn restore_checks_the_quotes_against_the_reply() {
    let mut first = app("alpha beta gamma\n");
    press(&mut first, "wvlllc");
    press(&mut first, "x\n");
    let draft = first.draft(Agent::ClaudeCode, "s1").expect("draft");
    let mut second = app("new line\nalpha beta gamma\n");
    second.restore("r1", draft);
    let a = &second.review().expect("review").annotations[0];
    assert_eq!((a.quote.as_str(), a.range.clone(), a.detached), ("beta", 15..19, false));
}

#[test]
fn a_new_change_makes_a_sent_draft_unsent() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "cx\n");
    app.mark_sent("2026-11-09T10:00:00Z");
    assert_eq!(
        app.draft(Agent::ClaudeCode, "s").expect("draft").sent_at.as_deref(),
        Some("2026-11-09T10:00:00Z")
    );
    assert!(!render(&mut app, 80, 12).contains("unsent"));
    press(&mut app, "jcy\n");
    assert!(app.draft(Agent::ClaudeCode, "s").expect("draft").sent_at.is_none());
    assert!(render(&mut app, 100, 12).contains("unsent in reply 1"));
}

#[test]
fn header_lists_unsent_replies() {
    let mut app = three_replies();
    press(&mut app, "cone\n");
    press(&mut app, "pjj");
    press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    // The reply that opens has no focus yet: `j` focuses its block.
    press(&mut app, "jcthree\np");
    let screen = render(&mut app, 120, 24);
    let header = screen.lines().next().expect("header");
    assert!(header.contains("unsent in reply 1,3"), "{header}");
    assert!(screen.lines().any(|line| line.contains(" 1  ●  ")), "{screen}");
}

#[test]
fn annotated_ranges_are_underlined_and_the_selection_is_reversed() {
    use ratatui::style::Modifier;
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllc");
    press(&mut app, "x\n");
    press(&mut app, "wvl");
    let mut terminal = Terminal::new(TestBackend::new(40, 12)).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
    let buffer = terminal.backend().buffer();
    let has = |x: u16, modifier| buffer.cell((x, 1)).expect("cell").style().add_modifier.contains(modifier);
    assert!(has(1, Modifier::UNDERLINED) && has(3, Modifier::UNDERLINED), "alp is annotated");
    assert!(!has(4, Modifier::UNDERLINED), "the space is not");
    assert!(has(7, Modifier::REVERSED) && has(8, Modifier::REVERSED), "the selection is reversed");
    assert!(!has(9, Modifier::REVERSED));
}

fn two_notes() -> App {
    let mut app = app("alpha beta gamma\n\n- one\n- two\n");
    press(&mut app, "vllc");
    press(&mut app, "Which page?\n");
    press(&mut app, "jjVjd");
    app
}

#[test]
fn snapshot_annotations_side_120x40() {
    let mut app = two_notes();
    press(&mut app, "a");
    insta::assert_snapshot!(render(&mut app, 120, 40));
}

#[test]
fn snapshot_editor_80x24() {
    let mut app = app("We change the login page.\n\n- one\n- two\n");
    press(&mut app, "wwvllllc");
    press(&mut app, "Which page?");
    insta::assert_snapshot!(render(&mut app, 80, 24));
}

fn state_of(agent: Agent, safety: Safety) -> AgentState {
    AgentState { agent: Some(agent), safety }
}

fn annotated(agent: Agent, safety: Safety) -> App {
    let mut app = App::new(
        state_of(agent, safety),
        Screen::Viewer,
        vec![reply("r1", "alpha beta\n")],
        &Config::default(),
    );
    app.set_time_zone(jiff::tz::TimeZone::UTC);
    press(&mut app, "jcnote\n");
    app
}

fn header(app: &mut App) -> String {
    render(app, 120, 12).lines().next().expect("header").to_owned()
}

#[test]
fn send_keys_ask_the_caller() {
    use annorex::deliver::DeliveryMode;
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    assert_eq!(press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT), Effect::None);
    assert_eq!(press_key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE), Effect::Send(DeliveryMode::Send));
    // `P` asks first. The question is tested below.
    assert_eq!(press_key(&mut app, KeyCode::Char('P'), KeyModifiers::SHIFT), Effect::None);
    press_key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE);
    assert_eq!(press_key(&mut app, KeyCode::Char('Y'), KeyModifiers::SHIFT), Effect::Copy);
}

const PASTE_QUESTION: &str = "Paste without Enter? Annorex closes after · y paste · n cancel";

#[test]
fn the_box_follows_the_caret() {
    let mut app = app("alpha beta\n");
    press(&mut app, "c");
    for line in 0..20 {
        if line > 0 {
            press_key(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);
        }
        press(&mut app, &format!("l{line}"));
    }
    // The first frame gives the editor its width, so Up can move by display row.
    render(&mut app, 80, 30);
    for _ in 0..15 {
        press_key(&mut app, KeyCode::Up, KeyModifiers::NONE);
    }
    press(&mut app, "z");
    let screen = render(&mut app, 80, 30);
    assert!(screen.contains("l4z"), "the row of the caret shows: {screen}");
    // `PgUp` scrolls away. The next key brings the caret back.
    press_key(&mut app, KeyCode::PageDown, KeyModifiers::NONE);
    render(&mut app, 80, 30);
    press(&mut app, "y");
    assert!(render(&mut app, 80, 30).contains("l4zy"));
}

#[test]
fn ctrl_a_moves_the_caret_while_typing() {
    let mut app = app("alpha beta\n");
    press(&mut app, "cab");
    press_key(&mut app, KeyCode::Char('a'), KeyModifiers::CONTROL);
    press(&mut app, "x");
    assert_eq!(app.editor().expect("editor").text, "xab");
}

#[test]
fn paste_asks_first() {
    use annorex::deliver::DeliveryMode;
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    assert_eq!(press_key(&mut app, KeyCode::Char('P'), KeyModifiers::SHIFT), Effect::None);
    assert!(question(&mut app, 120, 12).contains(PASTE_QUESTION));
    assert_eq!(
        press_key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE),
        Effect::Send(DeliveryMode::PasteOnly)
    );
}

#[test]
fn the_paste_question_fits_80_columns() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    press_key(&mut app, KeyCode::Char('P'), KeyModifiers::SHIFT);
    assert!(question(&mut app, 80, 12).contains(PASTE_QUESTION));
}

#[test]
fn paste_question_no_keeps_the_notes() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    let before = app.export();
    press_key(&mut app, KeyCode::Char('P'), KeyModifiers::SHIFT);
    assert_eq!(press_key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE), Effect::None);
    assert_eq!(app.export(), before);
    assert!(!question(&mut app, 120, 12).contains(PASTE_QUESTION));
}

#[test]
fn paste_with_nothing_to_send_does_not_ask() {
    let mut app = app("alpha beta\n");
    assert_eq!(press_key(&mut app, KeyCode::Char('P'), KeyModifiers::SHIFT), Effect::None);
    assert!(app.status().is_some_and(|text| text.contains("Nothing to send")), "{:?}", app.status());
    assert!(!question(&mut app, 120, 12).contains(PASTE_QUESTION));
}

#[test]
fn send_keys_type_letters_in_the_note_box() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    press(&mut app, "c");
    for c in ['P', 'Y', 'S'] {
        assert_eq!(press_key(&mut app, KeyCode::Char(c), KeyModifiers::SHIFT), Effect::SaveDraft);
    }
    assert_eq!(app.editor().expect("editor").text, "PYS");
}

#[test]
fn send_keys_work_in_the_card_rail() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    render(&mut app, 160, 30);
    press(&mut app, "a");
    let screen = render(&mut app, 160, 30);
    assert!(screen.contains("esc back"), "the rail has the focus: {screen}");
    assert_eq!(press_key(&mut app, KeyCode::Char('Y'), KeyModifiers::SHIFT), Effect::Copy);
    assert_eq!(press_key(&mut app, KeyCode::Char('P'), KeyModifiers::SHIFT), Effect::None);
    assert!(question(&mut app, 160, 30).contains(PASTE_QUESTION));
}

#[test]
fn send_keys_do_nothing_in_the_list_of_documents() {
    let mut app = three_replies();
    press(&mut app, "cnote\n");
    press(&mut app, "p");
    assert!(render(&mut app, 120, 20).contains("Replies"), "the list of documents is open");
    for c in ['S', 'P', 'Y'] {
        assert_eq!(press_key(&mut app, KeyCode::Char(c), KeyModifiers::SHIFT), Effect::None, "{c}");
    }
    assert!(!question(&mut app, 120, 20).contains(PASTE_QUESTION));
}

/// The footer: the last row of the screen.
fn footer(app: &mut App, width: u16) -> String {
    render(app, width, 30).lines().last().expect("footer").to_owned()
}

#[test]
fn the_footer_shows_the_send_keys() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    let has_all = |line: &str| ["S send", "P paste", "Y copy"].iter().all(|hint| line.contains(hint));
    // Block mode: the note above left the first block focused.
    let line = footer(&mut app, 200);
    assert!(has_all(&line), "block: {line}");
    // Text mode.
    press(&mut app, "v");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    let line = footer(&mut app, 200);
    assert!(has_all(&line), "text: {line}");
    // The rail.
    press(&mut app, "a");
    let line = footer(&mut app, 200);
    assert!(line.contains("esc back") && has_all(&line), "rail: {line}");
}

#[test]
fn a_narrow_footer_keeps_the_essential_hints() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    let line = footer(&mut app, 80);
    for hint in ["note", "S send", "P paste", "Y copy", "? help", "q quit"] {
        assert!(line.contains(hint), "block mode at 80 columns needs `{hint}`: {line}");
    }
    press(&mut app, "v");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    let line = footer(&mut app, 80);
    for hint in ["note", "S send", "P paste", "Y copy", "? help", "q quit"] {
        assert!(line.contains(hint), "text mode at 80 columns needs `{hint}`: {line}");
    }
}

#[test]
fn a_narrow_footer_keeps_quit_and_help() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    let line = footer(&mut app, 60);
    assert!(line.contains("q quit") && line.contains("? help"), "{line}");
}

#[test]
fn nothing_to_send_says_so() {
    let mut app = app("alpha beta\n");
    assert_eq!(press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT), Effect::None);
    assert!(app.status().is_some_and(|text| text.contains("Nothing to send")), "{:?}", app.status());
}

#[test]
fn send_with_note_puts_the_note_first() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    press(&mut app, "M");
    assert!(app.editor().is_some_and(|editor| editor.general));
    press(&mut app, "Please fix all.");
    // The note is stored and the draft is saved first. Then the question opens.
    assert_eq!(press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE), Effect::SaveDraft);
    assert_eq!(
        press_key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE),
        Effect::Send(annorex::deliver::DeliveryMode::Send)
    );
    let export = app.export();
    assert!(export.starts_with("# Note\n\n> Please fix all.\n\n# Annotations on last reply\n"), "{export}");
    assert!(export.contains("## Annotation 1 (line 1)"), "{export}");
}

#[test]
fn send_marks_the_draft_sent_and_a_change_makes_it_unsent_again() {
    use annorex::send::apply_result;
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    assert!(header(&mut app).contains("[ Send 1 → Claude Code ▸ ]"), "{}", header(&mut app));
    assert!(apply_result(&mut app, SendResult::Sent, "2026-11-09T14:30:00Z"));
    let draft = app.draft(Agent::ClaudeCode, "s").expect("draft");
    assert_eq!(draft.sent_at.as_deref(), Some("2026-11-09T14:30:00Z"));
    assert_eq!(draft.review.annotations.len(), 1, "the annotations stay");
    assert!(app.status().is_some_and(|text| text.contains("If the agent prompt had text")));
    let top = header(&mut app);
    assert!(top.contains("[ Sent 14:30 ]") && !top.contains("unsent"), "{top}");
    press(&mut app, "cmore\n");
    assert!(app.draft(Agent::ClaudeCode, "s").expect("draft").sent_at.is_none());
    assert!(header(&mut app).contains("[ Send 1 → Claude Code ▸ ]"));
}

#[test]
fn a_refused_send_keeps_the_draft_unsent() {
    use annorex::send::apply_result;
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    let before = app.draft(Agent::ClaudeCode, "s").expect("draft").review;
    assert!(!apply_result(&mut app, SendResult::Refused("Not sent: x".to_owned()), "2026-11-09T14:30:00Z"));
    let draft = app.draft(Agent::ClaudeCode, "s").expect("draft");
    assert_eq!((draft.sent_at, draft.review), (None, before));
    assert_eq!(app.status(), Some("Not sent: x"));
}

#[test]
fn sending_clears_the_general_note() {
    use annorex::send::apply_result;
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    press(&mut app, "Mhello\n");
    apply_result(&mut app, SendResult::Sent, "2026-11-09T14:30:00Z");
    assert!(!app.export().contains("hello"));
}

#[test]
fn working_state_shows_queued_or_steers() {
    let working = || Safety::Clear { state: Some("working".to_owned()) };
    let mut claude = annotated(Agent::ClaudeCode, working());
    assert!(header(&mut claude).contains("[ Send 1 · queued → Claude Code ▸ ]"), "{}", header(&mut claude));
    for agent in [Agent::Pi, Agent::OpenCode, Agent::Codex] {
        let mut app = annotated(agent, working());
        assert!(header(&mut app).contains("[ Send 1 · steers → "), "{}", header(&mut app));
    }
}

#[test]
fn blocked_state_dims_the_button() {
    use ratatui::style::Modifier;
    let blocked = Safety::Blocked { kind: Some("permission".to_owned()), msg: None };
    let mut app = annotated(Agent::ClaudeCode, blocked);
    let mut terminal = Terminal::new(TestBackend::new(120, 12)).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
    let buffer = terminal.backend().buffer();
    let x = (0..120)
        .rev()
        .find(|&x| buffer.cell((x, 0)).is_some_and(|cell| cell.symbol() == "["))
        .expect("button");
    assert!(buffer.cell((x + 1, 0)).expect("cell").style().add_modifier.contains(Modifier::DIM));
    let mut idle = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    let mut terminal = Terminal::new(TestBackend::new(120, 12)).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut idle)).expect("draw");
    let buffer = terminal.backend().buffer();
    assert!(!buffer.cell((x + 1, 0)).expect("cell").style().add_modifier.contains(Modifier::DIM));
}

#[test]
fn quit_with_unsent_notes_asks_once() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    assert_eq!(press_key(&mut app, KeyCode::Char('q'), KeyModifiers::NONE), Effect::None);
    let screen = render(&mut app, 120, 12);
    assert!(screen.contains("Unsent notes") && screen.contains("[k] Keep the draft"), "{screen}");
    let footer = question(&mut app, 120, 12);
    assert!(footer.contains("Unsent notes · s send · k keep the draft · d discard · esc back"), "{footer}");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!render(&mut app, 120, 12).contains("Unsent notes"));
    assert_eq!(press_key(&mut app, KeyCode::Char('q'), KeyModifiers::NONE), Effect::None);
    assert_eq!(press_key(&mut app, KeyCode::Char('k'), KeyModifiers::NONE), Effect::Quit);
}

#[test]
fn quit_prompt_send_and_discard() {
    use annorex::deliver::DeliveryMode;
    use annorex::send::apply_result;
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    press(&mut app, "q");
    assert_eq!(press_key(&mut app, KeyCode::Char('s'), KeyModifiers::NONE), Effect::Send(DeliveryMode::Send));
    assert!(!app.should_exit());
    apply_result(&mut app, SendResult::Refused("Not sent".to_owned()), "t");
    assert!(!app.should_exit(), "a refused send does not quit");
    press(&mut app, "q");
    press(&mut app, "s");
    apply_result(&mut app, SendResult::Sent, "2026-11-09T14:30:00Z");
    assert!(app.should_exit(), "a sent review quits");

    let mut other = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    press(&mut other, "q");
    assert_eq!(press_key(&mut other, KeyCode::Char('d'), KeyModifiers::NONE), Effect::Discard);
    assert!(!other.should_exit(), "the caller removes the draft file first");
    other.quit_if_pending();
    assert!(other.should_exit());
    assert!(other.review().is_none());
}

#[test]
fn quit_after_send_does_not_ask() {
    use annorex::send::apply_result;
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    apply_result(&mut app, SendResult::Sent, "2026-11-09T14:30:00Z");
    assert_eq!(press_key(&mut app, KeyCode::Char('q'), KeyModifiers::NONE), Effect::Quit);
}

#[test]
fn quit_without_notes_does_not_ask() {
    let mut app = app("alpha beta\n");
    assert_eq!(press_key(&mut app, KeyCode::Char('q'), KeyModifiers::NONE), Effect::Quit);
}

#[test]
fn discard_removes_the_review_after_y() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    assert_eq!(press_key(&mut app, KeyCode::Char('X'), KeyModifiers::SHIFT), Effect::None);
    assert!(question(&mut app, 120, 12).contains("Discard the notes of this reply? · y discard · n keep"));
    assert_eq!(press_key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE), Effect::None);
    assert!(app.review().is_some_and(|review| !review.is_empty()));
    press_key(&mut app, KeyCode::Char('X'), KeyModifiers::SHIFT);
    assert_eq!(press_key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE), Effect::Discard);
    assert!(app.review().is_none());
    assert!(!header(&mut app).contains("unsent"));
}

#[test]
fn copy_gives_the_export_to_the_clipboard() {
    use annorex::clipboard::{Clipboard, CopyError, copy_review};
    struct Fake(Vec<String>, Result<(), CopyError>);
    impl Clipboard for Fake {
        fn copy(&mut self, text: &str) -> Result<(), CopyError> {
            self.0.push(text.to_owned());
            self.1.clone()
        }
    }
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    let mut fake = Fake(Vec::new(), Ok(()));
    copy_review(&mut app, &mut fake);
    assert_eq!(fake.0, [app.export()]);
    assert_eq!(app.status(), Some("Copied 1 annotation."));
    let mut failing = Fake(Vec::new(), Err(CopyError::failed("no pbcopy")));
    copy_review(&mut app, &mut failing);
    assert_eq!(app.status(), Some("Copy failed: no pbcopy"));
    let mut partial = Fake(Vec::new(), Err(CopyError::terminal_only("no pbcopy")));
    copy_review(&mut app, &mut partial);
    let status = app.status().expect("status");
    assert!(status.contains("terminal only") && status.contains("no pbcopy"), "{status}");
    let mut empty = self::app("alpha\n");
    let mut none = Fake(Vec::new(), Ok(()));
    copy_review(&mut empty, &mut none);
    assert_eq!(none.0, Vec::<String>::new());
    assert!(empty.status().is_some_and(|text| text.contains("Nothing to copy")));
}

#[test]
fn the_general_note_editor_survives_a_restart() {
    let mut first = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    press(&mut first, "Mhalf a no");
    let draft = first.draft(Agent::ClaudeCode, "s").expect("draft");
    let mut second = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    second.restore("r1", draft);
    let editor = second.editor().expect("editor");
    assert!(editor.general);
    assert_eq!(editor.text, "half a no");
}

#[test]
fn editing_an_annotation_survives_a_restart_without_a_duplicate() {
    let mut first = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    press(&mut first, "ae more");
    let draft = first.draft(Agent::ClaudeCode, "s").expect("draft");
    let mut second = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    second.restore("r1", draft);
    assert!(second.editor().is_some());
    press_key(&mut second, KeyCode::Enter, KeyModifiers::NONE);
    let review = second.review().expect("review");
    assert_eq!(review.annotations.len(), 1, "{:?}", review.annotations);
    assert!(review.annotations[0].note.ends_with(" more"), "{:?}", review.annotations[0].note);
}

#[test]
fn a_paste_goes_into_the_editor_as_text() {
    let mut app = app("alpha beta\n");
    press(&mut app, "c");
    let effect = app.handle_paste("foo()\r\nSee docs\n\x1b[31mXy\u{7}");
    assert_eq!(effect, Effect::SaveDraft);
    assert_eq!(app.editor().expect("editor").text, "foo()\nSee docs\n[31mXy");
    assert!(app.review().is_none_or(annorex::review::Review::is_empty), "a paste never saves");
}

#[test]
fn a_paste_outside_the_editor_does_nothing() {
    let mut app = annotated(Agent::ClaudeCode, Safety::Clear { state: Some("idle".to_owned()) });
    assert_eq!(app.handle_paste("S\nX\ny"), Effect::None);
    assert_eq!(app.review().expect("review").annotations.len(), 1);
}

fn idle() -> Safety {
    Safety::Clear { state: Some("idle".to_owned()) }
}

#[test]
fn export_skips_sent_annotations_and_a_change_makes_one_unsent() {
    let mut app = annotated(Agent::ClaudeCode, idle());
    app.finish_send("2026-11-09T11:00:00Z");
    assert!(app.export().is_empty(), "everything was sent");
    press(&mut app, "cother\n");
    let export = app.export();
    assert!(export.contains("> other") && !export.contains("> note"), "{export}");
    let all = app.export_all();
    assert!(all.contains("> other") && all.contains("> note"), "{all}");
    press(&mut app, "ae more\n");
    let export = app.export();
    assert!(export.contains("> note more"), "an edit makes the annotation unsent again:\n{export}");
}

#[test]
fn send_with_all_sent_says_nothing_new() {
    let mut app = annotated(Agent::ClaudeCode, idle());
    app.finish_send("2026-11-09T11:00:00Z");
    let effect = press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT);
    assert_eq!(effect, Effect::None);
    assert_eq!(app.status(), Some("Nothing new to send. Press Y to copy all notes."));
}

#[test]
fn older_reply_has_its_own_name_in_the_export() {
    let mut app = three_replies();
    press(&mut app, "cmine\n");
    assert!(app.export().starts_with("# Annotations on last reply"), "{}", app.export());
    press(&mut app, "pj");
    press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    press(&mut app, "cold\n");
    assert!(app.export().contains("# Annotations on earlier reply (10:30)"), "{}", app.export());
}

#[test]
fn unreadable_draft_is_named_in_the_quit_question() {
    let mut app = annotated(Agent::ClaudeCode, idle());
    app.set_save_error(Some("the draft x.json cannot be read".to_owned()));
    press(&mut app, "q");
    let screen = render(&mut app, 120, 12);
    assert!(screen.contains("The draft cannot be saved: the draft x.json cannot be read"), "{screen}");
    assert!(!screen.contains("k keep the draft"), "{screen}");
    assert_eq!(press_key(&mut app, KeyCode::Char('k'), KeyModifiers::NONE), Effect::None, "k does nothing");
    assert_eq!(press_key(&mut app, KeyCode::Char('d'), KeyModifiers::NONE), Effect::Discard);
}

#[test]
fn x_removes_an_unreadable_draft_of_an_empty_review() {
    let mut app = app("alpha beta\n");
    app.set_save_error(Some("the draft x.json cannot be read".to_owned()));
    press(&mut app, "X");
    assert!(
        question(&mut app, 120, 12)
            .contains("Remove the draft file that Annorex cannot read? · y remove · n keep")
    );
    assert_eq!(press_key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE), Effect::Discard);
}

#[test]
fn held_enter_in_the_quit_flow_stays_open() {
    use annorex::deliver::DeliveryMode;
    use annorex::send::apply_result;
    let mut app = annotated(Agent::ClaudeCode, idle());
    press(&mut app, "q");
    assert_eq!(press_key(&mut app, KeyCode::Char('s'), KeyModifiers::NONE), Effect::Send(DeliveryMode::Send));
    apply_result(
        &mut app,
        SendResult::Held("Pasted, but Enter was held: press Enter in the agent pane.".to_owned()),
        "t",
    );
    assert!(!app.should_exit(), "the viewer stays so the message shows");
    assert!(app.status().is_some_and(|text| text.contains("Enter was held")));
}

#[test]
fn ctrl_c_asks_once() {
    let mut app = annotated(Agent::ClaudeCode, idle());
    let ctrl_c = |app: &mut App| press_key(app, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(ctrl_c(&mut app), Effect::None);
    assert!(render(&mut app, 120, 12).contains("Unsent notes"));
    assert_eq!(ctrl_c(&mut app), Effect::Quit);
    let mut editing = annotated(Agent::ClaudeCode, idle());
    press(&mut editing, "cabc");
    assert_eq!(press_key(&mut editing, KeyCode::Char('c'), KeyModifiers::CONTROL), Effect::SaveDraft);
    assert!(editing.editor().is_none(), "ctrl+c closes the editor first");
    let mut clean = app_with("alpha\n", &Config::default());
    assert_eq!(press_key(&mut clean, KeyCode::Char('c'), KeyModifiers::CONTROL), Effect::Quit);
}

#[test]
fn cursor_is_visible_on_a_trailing_space() {
    use ratatui::style::Modifier;
    // 40 columns: the margin, 36 columns of text, the scroll bar column, and the marker margin of 2
    // columns.
    let text = format!("{} {}\n", "a".repeat(35), "b".repeat(10));
    let mut app = app(&text);
    press(&mut app, "0");
    for _ in 0..35 {
        press(&mut app, "l");
    }
    assert_eq!(app.cursor(), 35, "the cursor is on the space");
    let mut terminal = Terminal::new(TestBackend::new(40, 12)).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
    let buffer = terminal.backend().buffer();
    let reversed = (1..40u16)
        .flat_map(|x| (1..4u16).map(move |y| (x, y)))
        .filter(|&(x, y)| {
            buffer.cell((x, y)).expect("cell").style().add_modifier.contains(Modifier::REVERSED)
        })
        .collect::<Vec<_>>();
    assert_eq!(reversed, [(36, 1)], "the cursor shows on the trailing space");
}

#[test]
fn reply_text_change_moves_annotations_and_the_editor_range() {
    let mut app = app("alpha beta\n");
    press(&mut app, "wvlllc");
    press(&mut app, "x\n");
    press(&mut app, "g0vllllcn");
    assert!(app.editor().is_some());
    let new = "intro line\n\nalpha beta\n";
    app.set_replies(vec![reply("r1", new)]);
    let beta = new.find("beta").expect("beta");
    let first = &app.review().expect("review").annotations[0];
    assert_eq!((first.range.clone(), first.detached), (beta..beta + 4, false), "the saved note moved");
    press(&mut app, "\n");
    let alpha = new.find("alpha").expect("alpha");
    let second = &app.review().expect("review").annotations[1];
    assert_eq!(second.range, alpha..alpha + 5, "the note under edit moved");
    assert_eq!(second.quote, "alpha");
}

#[test]
fn an_editor_on_lost_text_closes_with_a_message() {
    let mut app = app("alpha beta\n");
    press(&mut app, "vllllcn");
    app.set_replies(vec![reply("r1", "totally different\n")]);
    assert!(app.editor().is_none(), "the editor closed");
    assert!(app.status().is_some_and(|text| text.contains("is gone")), "{:?}", app.status());
}

#[test]
fn hints_follow_rebound_keys() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[keys]\ncomment = \"y\"\nquit = \"Z\"\nreload = \"R\"\n").expect("config");
    let config = Config::load(&file).expect("config");
    let mut app = app_with("alpha beta\n", &config);
    let screen = render(&mut app, 120, 12);
    let footer = screen.lines().last().expect("footer").to_owned();
    assert!(footer.contains("f y d s note"), "{footer}");
    assert!(!footer.contains("c d s"), "{footer}");
    let mut error =
        App::new(state_of(Agent::ClaudeCode, idle()), Screen::Error("x".to_owned()), Vec::new(), &config);
    let footer = render(&mut error, 120, 12).lines().last().expect("footer").to_owned();
    assert!(footer.contains("R try again") && footer.contains("Z quit"), "{footer}");
}

#[test]
fn selection_gives_the_range_of_the_annotation() {
    let text = "**bold** text\nsecond line\n";
    let mut app = app(text);
    press(&mut app, "0vllllcn\n");
    let first = &app.review().expect("review").annotations[0];
    assert_eq!(first.quote, "bold** ", "a selection over markup quotes the source, markup included");
    assert_eq!(first.range, 2..9);
    let mut lines = self::app(text);
    press(&mut lines, "Vjd");
    let delete = &lines.review().expect("review").annotations[0];
    assert_eq!(delete.range.end, text.len() - 1, "both lines, without the final line feed");
    assert!(delete.quote.ends_with("\nsecond line"), "{:?}", delete.quote);
}

#[test]
fn a_second_identical_note_is_not_added() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllcWhich page?\n");
    press(&mut app, "hhhhvllllcWhich page?\n");
    assert_eq!(app.review().expect("review").annotations.len(), 1);
    assert!(render(&mut app, 60, 12).contains("Already saved."));
}

#[test]
fn a_note_with_other_text_on_the_same_range_is_added() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllcWhich page?\n");
    press(&mut app, "hhhhvllllcWhich book?\n");
    assert_eq!(app.review().expect("review").annotations.len(), 2);
    assert!(!render(&mut app, 60, 12).contains("Already saved."));
}

#[test]
fn an_edit_into_a_copy_of_another_note_is_refused() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllcWhich page?\n");
    press(&mut app, "hhhhvllllcWhich book?\n");
    press(&mut app, "hhhh");
    press(&mut app, "L");
    assert_eq!(app.editor().expect("editor").text, "Which page?");
    for _ in 0.."Which page?".len() {
        press_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
    }
    press(&mut app, "Which book?\n");
    let notes: Vec<&str> =
        app.review().expect("review").annotations.iter().map(|a| a.note.as_str()).collect();
    assert_eq!(notes, ["Which page?", "Which book?"], "the edited note keeps its old text");
    assert_eq!(app.editor().expect("the editor stays open").text, "Which book?", "the typed text stays");
    assert!(render(&mut app, 60, 12).contains("Another note has this text."));
}

#[test]
fn an_edit_that_keeps_its_own_text_is_saved() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllcWhich page?\n");
    press(&mut app, "hhhhL\n");
    assert_eq!(app.review().expect("review").annotations.len(), 1);
    assert!(!render(&mut app, 60, 12).contains("Already saved."));
}

#[test]
fn a_change_to_error_closes_the_help_so_the_next_key_acts() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "?");
    assert!(app.help_open);
    app.set_error("the transcript is gone".to_owned());
    assert!(!app.help_open);
    assert_eq!(press_key(&mut app, KeyCode::Char('r'), KeyModifiers::NONE), Effect::Reload);
}

#[test]
fn a_sent_note_can_be_added_again() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllcWhich page?\n");
    app.finish_send("2026-11-12T10:00:00+07:00");
    press(&mut app, "hhhhvllllcWhich page?\n");
    assert_eq!(app.review().expect("review").annotations.len(), 2);
    assert_eq!(app.unsent_count(), 1);
}

/// The index of the first screen row that holds `needle`.
fn row_of(screen: &str, needle: &str) -> usize {
    screen
        .lines()
        .position(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no {needle:?} in\n{screen}"))
}

const BAR: &str =
    "\u{2590} f \u{2713} looks good  c \u{1f4ac} comment  d \u{2715} remove  s \u{21c4} replace \u{258c}";

#[test]
fn the_strip_shows_above_the_block_after_enter_with_live_keys() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[keys]\nlooks_good = \"y\"\n").expect("config");
    let config = Config::load(&file).expect("config");
    let mut app = app_with("# Title\n\nfirst para\n\nsecond para\n", &config);
    press(&mut app, "j\n");
    let screen = render(&mut app, 120, 40);
    let bar = row_of(
        &screen,
        "\u{2590} y \u{2713} looks good  c \u{1f4ac} comment  d \u{2715} remove  s \u{21c4} replace \u{258c}",
    );
    assert_eq!(bar + 1, row_of(&screen, "first para"), "{screen}");
    assert!(!screen.contains("f \u{2713} looks good"), "{screen}");
    let line = screen.lines().nth(bar).expect("bar row");
    assert!(line.starts_with(" \u{2590} y"), "the strip starts at the text column: {line:?}");
}

#[test]
fn the_strip_shows_beside_a_finished_selection_in_text_mode() {
    let mut app = app(LIST);
    // Text mode at the first item, then select the first two lines. The second `V` ends the selection.
    press(&mut app, "\nVj");
    assert!(!render(&mut app, 80, 24).contains(BAR), "no strip while the selection grows");
    press(&mut app, "V");
    let screen = render(&mut app, 80, 24);
    // The selection starts on the first row: the strip goes below it.
    assert_eq!(row_of(&screen, BAR), row_of(&screen, "two") + 1, "{screen}");
    assert!(!screen.contains("three"), "the strip lies over the next row: {screen}");
    let mut chars = self::app("first line\n\nalpha beta gamma\n");
    press(&mut chars, "jwvllv");
    let screen = render(&mut chars, 80, 24);
    assert_eq!(row_of(&screen, BAR) + 1, row_of(&screen, "alpha"), "{screen}");
    let line = screen.lines().find(|line| line.contains("alpha")).expect("alpha");
    let strip = screen.lines().nth(row_of(&screen, BAR)).expect("strip");
    assert_eq!(strip.find('\u{2590}'), line.find("beta"), "the strip starts at the selection:\n{screen}");
}

#[test]
fn no_bar_while_the_editor_is_open() {
    let mut app = app("alpha beta\n\nsecond\n");
    press(&mut app, "\n");
    assert!(render(&mut app, 80, 24).contains(BAR));
    press(&mut app, "c");
    assert!(!render(&mut app, 80, 24).contains("comment  d"), "no strip with the editor");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!render(&mut app, 80, 24).contains(BAR), "the editor closed the strip");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "\n?");
    assert!(!render(&mut app, 80, 24).contains(BAR), "no strip under the help screen");
    let mut empty = self::app("");
    press(&mut empty, "\n");
    assert!(!render(&mut empty, 80, 24).contains(BAR), "no strip for an empty document");
}

/// Thirty paragraphs: more than one screen of 80x24.
fn many_paragraphs() -> String {
    (1..=30).map(|n| format!("paragraph {n}\n\n")).collect::<Vec<_>>().concat()
}

/// The rows of the top and the bottom border of the editor box.
fn editor_rows(screen: &str) -> (usize, usize) {
    let top = screen
        .lines()
        .position(|line| line.contains('╭') && line.contains("Comment"))
        .unwrap_or_else(|| panic!("no editor in\n{screen}"));
    let bottom = row_of(screen, " save ");
    (top, bottom)
}

#[test]
fn the_editor_opens_below_the_block_or_above_at_the_bottom() {
    let mut app = app(&many_paragraphs());
    press(&mut app, "jc");
    let screen = render(&mut app, 80, 24);
    let (top, bottom) = editor_rows(&screen);
    assert_eq!(top, row_of(&screen, "paragraph 2") + 1, "below the block:\n{screen}");
    assert!(screen.lines().nth(bottom).is_some_and(|line| line.contains(" cancel ")), "{screen}");
    let box_line = screen.lines().nth(top).expect("top");
    assert!(box_line.starts_with(" ╭"), "the box starts at the text column: {box_line:?}");
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press(&mut app, "Gc");
    let screen = render(&mut app, 80, 24);
    let (_, bottom) = editor_rows(&screen);
    assert_eq!(
        bottom + 1,
        row_of(&screen, "\u{258d}paragraph 30"),
        "above the block at the bottom:\n{screen}"
    );
}

#[test]
fn a_resize_keeps_the_focused_block_and_the_editor_text() {
    let mut app = app(&many_paragraphs());
    render(&mut app, 120, 40);
    press(&mut app, "jjc");
    press(&mut app, "half a note");
    render(&mut app, 120, 40);
    let screen = render(&mut app, 60, 20);
    assert_eq!(app.focused_block(), Some(2));
    assert_eq!(app.editor().expect("editor").text, "half a note");
    assert!(screen.contains("half a note"), "{screen}");
    let (top, _) = editor_rows(&screen);
    assert_eq!(top, row_of(&screen, "paragraph 3") + 1, "{screen}");
}

fn bar_text() -> &'static str {
    "# Plan\n\nWe change the login page.\nThe old page stays for a week.\n\n- one\n- two\n\nThe end.\n"
}

#[test]
fn snapshot_action_bar_120x40() {
    let mut app = app(bar_text());
    press(&mut app, "j\n");
    insta::assert_snapshot!(render(&mut app, 120, 40));
}

#[test]
fn snapshot_editor_floating_80x24() {
    let mut app = app(bar_text());
    press(&mut app, "jc");
    press(&mut app, "Which page?");
    insta::assert_snapshot!(render(&mut app, 80, 24));
}

/// Four paragraphs and a last one, so the focus can leave the notes.
const FIVE: &str = "good part\n\nasked part\n\ngone part\n\nold part\n\nthe end\n";

/// One note of each kind: looks good, comment, remove, replace. The focus ends on the last block.
fn four_kinds() -> App {
    let mut app = app(FIVE);
    press(&mut app, "f");
    press(&mut app, "jcWhy?\n");
    press(&mut app, "jd");
    press(&mut app, "jsnew part\n");
    press(&mut app, "j");
    assert_eq!(app.review().expect("review").annotations.len(), 4);
    app
}

#[test]
fn range_styles_follow_the_kind() {
    use ratatui::style::{Color, Modifier};
    let mut app = four_kinds();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let screen = render(&mut app, 80, 24);
    let cell = |text: &str| {
        let y = u16::try_from(row_of(&screen, text)).expect("row");
        buffer.cell((2, y)).expect("cell").style()
    };
    let good = cell("good part");
    assert!(matches!(good.bg, None | Some(Color::Reset)), "looks good: no fill");
    assert!(good.add_modifier.contains(Modifier::UNDERLINED), "looks good: underlined");
    assert_eq!(good.underline_color, Some(Color::Green), "looks good: green underline");
    let asked = cell("asked part");
    assert!(matches!(asked.fg, None | Some(Color::Reset)), "comment: normal text color");
    assert!(matches!(asked.bg, None | Some(Color::Reset)), "comment: no fill");
    assert!(asked.add_modifier.contains(Modifier::UNDERLINED), "comment: underlined");
    assert_eq!(asked.underline_color, Some(Color::Yellow), "comment: yellow underline");
    let gone = cell("gone part");
    assert_eq!(gone.fg, Some(Color::Red), "remove: red");
    assert!(gone.add_modifier.contains(Modifier::CROSSED_OUT), "remove: crossed out");
    let old = cell("old part");
    assert_eq!(old.fg, Some(Color::Magenta), "replace: magenta");
    assert!(old.add_modifier.contains(Modifier::CROSSED_OUT), "replace: crossed out");
    let end = cell("the end");
    assert!(!end.add_modifier.contains(Modifier::UNDERLINED | Modifier::CROSSED_OUT), "no note: no style");
}

#[test]
fn a_row_under_a_note_has_a_bar_in_the_note_color_in_the_margin() {
    use ratatui::style::Color;
    let mut app = four_kinds();
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let screen = render(&mut app, 80, 24);
    let margin = |text: &str| {
        let y = u16::try_from(row_of(&screen, text)).expect("row");
        let cell = buffer.cell((0, y)).expect("cell");
        (cell.symbol().to_owned(), cell.fg)
    };
    assert_eq!(margin("good part"), ("\u{258d}".to_owned(), Color::Green));
    assert_eq!(margin("asked part"), ("\u{258d}".to_owned(), Color::Yellow));
    assert_eq!(margin("gone part"), ("\u{258d}".to_owned(), Color::Red));
    assert_eq!(margin("old part"), ("\u{258d}".to_owned(), Color::Magenta));
    assert_eq!(margin("the end").0, "\u{258d}", "the focused block has the bar");
    assert_eq!(margin("the end").1, Color::Cyan, "the cyan focus bar shows where the block has no note");
}

#[test]
fn the_cyan_focus_bar_wins_on_the_focused_block_with_a_note() {
    use ratatui::style::Color;
    let mut app = four_kinds();
    press(&mut app, "kkkk");
    let mut terminal = Terminal::new(TestBackend::new(80, 24)).expect("terminal");
    terminal.draw(|frame| draw(frame, &mut app)).expect("draw");
    let buffer = terminal.backend().buffer().clone();
    let screen = render(&mut app, 80, 24);
    let focused = u16::try_from(row_of(&screen, "good part")).expect("row");
    let other = u16::try_from(row_of(&screen, "asked part")).expect("row");
    assert_eq!(buffer.cell((0, focused)).expect("cell").fg, Color::Cyan, "{screen}");
    assert_eq!(buffer.cell((0, other)).expect("cell").fg, Color::Yellow, "{screen}");
}

/// The cells of the screen as a grid of symbols and styles.
fn drawn(app: &mut App, width: u16, height: u16) -> ratatui::buffer::Buffer {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|frame| draw(frame, app)).expect("draw");
    terminal.backend().buffer().clone()
}

/// The cells that show `symbol`, as (column, row, style).
fn cells_with(buffer: &ratatui::buffer::Buffer, symbol: &str) -> Vec<(u16, u16, ratatui::style::Style)> {
    let area = buffer.area;
    let mut out = Vec::new();
    for y in 0..area.height {
        for x in 0..area.width {
            let cell = buffer.cell((x, y)).expect("cell");
            if cell.symbol() == symbol {
                out.push((x, y, cell.style()));
            }
        }
    }
    out
}

#[test]
fn cards_show_at_120_columns_and_markers_below() {
    use ratatui::style::Color;
    let mut app = app("# Plan\n\nWe change the login page.\n\nThe end.\n");
    press(&mut app, "jcWhich page?\n");
    let wide = render(&mut app, 120, 40);
    let title = row_of(&wide, "💬 comment");
    assert_eq!(title, row_of(&wide, "We change the login page."), "the card is at its block:\n{wide}");
    assert!(wide.contains("Which page?"), "{wide}");
    let line = wide.lines().nth(title).expect("title row");
    let card_x = line.find('┏').expect("card border");
    assert!(card_x > 80, "the card is in the rail on the right: {line:?}");
    let buffer = drawn(&mut app, 120, 40);
    let corners = cells_with(&buffer, "┏");
    assert!(corners.iter().any(|(_, _, style)| style.fg == Some(Color::Yellow)), "the border is yellow");
    assert!(cells_with(&buffer, "●").is_empty(), "no marker with the rail");

    let narrow = render(&mut app, 110, 40);
    assert!(!narrow.contains("💬 comment"), "no card below 120 columns:\n{narrow}");
    let buffer = drawn(&mut app, 110, 40);
    let markers = cells_with(&buffer, "◆");
    let row = u16::try_from(row_of(&narrow, "We change the login page.")).expect("row");
    assert_eq!(markers.len(), 1, "{narrow}");
    let (x, y, style) = markers[0];
    assert_eq!((y, style.fg), (row, Some(Color::Yellow)), "a yellow marker at the row of the note");
    assert!(x > 100, "the marker is in the right margin: {x}");
}

#[test]
fn e_edits_the_note_of_the_focused_block() {
    let mut app = app("# Plan\n\nWe change the login page.\n\nThe end.\n");
    press(&mut app, "jcfirst\n");
    press(&mut app, "k");
    press(&mut app, "e");
    assert!(app.editor().is_none(), "the title has no note");
    assert!(render(&mut app, 80, 24).contains("no note here"));
    press(&mut app, "je");
    assert_eq!(app.editor().expect("editor").text, "first");
    press(&mut app, "!\n");
    let review = app.review().expect("review");
    assert_eq!((review.annotations.len(), review.annotations[0].note.as_str()), (1, "first!"));
}

#[test]
fn e_follows_a_rebound_key() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[keys]\nedit = \"E\"\n").expect("config");
    let config = Config::load(&file).expect("config");
    let mut app = app_with("We change the login page.\n", &config);
    press(&mut app, "cfirst\n");
    press(&mut app, "E");
    assert_eq!(app.editor().expect("editor").text, "first");
}

#[test]
fn x_asks_then_removes_it() {
    let mut app = app("# Plan\n\nWe change the login page.\n\nThe end.\n");
    press(&mut app, "jcfirst\n");
    press(&mut app, "x");
    assert!(question(&mut app, 80, 24).contains("Remove this comment? \"first\" · y remove · n keep"));
    press(&mut app, "n");
    assert_eq!(app.review().expect("review").annotations.len(), 1, "n keeps it");
    assert_eq!(app.status(), Some("kept"));
    press(&mut app, "xy");
    assert!(app.review().expect("review").is_empty(), "y removes it");
}

#[test]
fn ctrl_d_does_not_discard_at_the_quit_question() {
    let mut app = app(TEXT);
    press(&mut app, "cx\n");
    press(&mut app, "q");
    assert_eq!(press_key(&mut app, KeyCode::Char('d'), KeyModifiers::CONTROL), Effect::None);
    assert_eq!(app.review().expect("review").annotations.len(), 1, "ctrl+d keeps the notes");
    assert_eq!(press_key(&mut app, KeyCode::Char('d'), KeyModifiers::NONE), Effect::Discard, "d discards");
}

#[test]
fn ctrl_y_keeps_the_note_at_the_delete_question() {
    let mut app = app("# Plan\n\nWe change the login page.\n\nThe end.\n");
    press(&mut app, "jcfirst\n");
    press(&mut app, "x");
    assert!(render(&mut app, 80, 24).contains("Remove this comment?"));
    press_key(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL);
    assert_eq!(app.review().expect("review").annotations.len(), 1, "ctrl+y keeps the note");
    press(&mut app, "xy");
    assert!(app.review().expect("review").is_empty(), "y removes it");
}

#[test]
fn ctrl_y_does_not_answer_the_paste_question() {
    let mut app = app(TEXT);
    press(&mut app, "cx\n");
    press(&mut app, "P");
    assert_eq!(press_key(&mut app, KeyCode::Char('y'), KeyModifiers::CONTROL), Effect::None);
    press(&mut app, "P");
    assert!(matches!(press_key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE), Effect::Send(_)));
}

#[test]
fn a_third_v_removes_the_selection() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllv");
    assert!(render(&mut app, 80, 24).contains(BAR), "the second v opens the strip");
    press(&mut app, "v");
    assert!(!render(&mut app, 80, 24).contains(BAR), "the third v removes the strip");
    // Without a selection, the first esc leaves text mode and the second removes the focus.
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::None);
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::None);
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::Quit, "no selection is left");
}

#[test]
fn snapshot_cards_120x40() {
    let mut app = app(bar_text());
    press(&mut app, "f");
    press(&mut app, "jcWhich page? The old one or the new one, after the move of the login form.\n");
    press(&mut app, "jd");
    press(&mut app, "jsThe last line.\n");
    press(&mut app, "k");
    insta::assert_snapshot!(render(&mut app, 120, 40));
}

#[test]
fn a_card_starts_on_the_first_row_of_its_block_at_240_columns() {
    let mut app = app(bar_text());
    // The blocks are the heading, the paragraph, "- one", "- two", and "The end.": block 3 is "- two".
    press(&mut app, "jjjcNote on two\n");
    let screen = render(&mut app, 240, 40);
    let block = row_of(&screen, "- two");
    let title = row_of(&screen, "💬 comment");
    assert_eq!(title, block, "the card top is the first row of its block:\n{screen}");
    // The card sits in the rail at the right edge of the window.
    let line = screen.lines().nth(title).expect("row");
    let card_x = line.find('┏').expect("card border");
    assert!((200..210).contains(&card_x), "the card is in the rail at the right edge: {card_x}");
}

#[test]
fn snapshot_wide_200x40() {
    let mut app = app(bar_text());
    press(&mut app, "jcWhich page? The old one or the new one.\n");
    insta::assert_snapshot!(render(&mut app, 200, 40));
}

#[test]
fn the_open_list_keeps_the_text_width_at_119_columns() {
    let mut app = app(bar_text());
    press(&mut app, "a");
    let screen = render(&mut app, 119, 40);
    // No rail and no cards: the list takes 34 columns at the right edge, the document keeps 85.
    let line = screen.lines().nth(2).expect("row");
    let border = line.chars().take_while(|&c| c != '│').count();
    assert_eq!(border, 85, "{screen}");
}

#[test]
fn d_saves_remove_at_once() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllll");
    let effect = press_key(&mut app, KeyCode::Char('d'), KeyModifiers::NONE);
    assert!(matches!(effect, Effect::SaveDraft));
    assert!(app.editor().is_none(), "no box opens");
    let review = app.review().expect("review");
    assert_eq!(review.annotations.len(), 1);
    assert_eq!((review.annotations[0].kind, review.annotations[0].quote.as_str()), (Kind::Delete, "alpha"));
    press(&mut app, "0vlllld");
    assert_eq!(app.review().expect("review").annotations.len(), 1);
    assert_eq!(app.status(), Some("Already saved."));
}

#[test]
fn every_card_has_edit_and_remove() {
    for keys in ["f", "d", "cWhy?\n"] {
        let mut app = app("alpha beta gamma\n");
        press(&mut app, "vllll");
        press(&mut app, keys);
        let screen = render(&mut app, 140, 24);
        assert!(screen.contains("e edit") && screen.contains("x remove"), "{keys}:\n{screen}");
    }
}

#[test]
fn e_on_looks_good_or_remove_opens_the_box_for_a_comment() {
    for (key, kind, title, first) in [
        ("f", Kind::LooksGood, " Edit Looks good · line 1 ", "Looks good: \"alpha\""),
        ("d", Kind::Delete, " Edit Remove · line 1 ", "Remove this: \"alpha\""),
    ] {
        let mut app = app("alpha beta gamma\n");
        press(&mut app, "vllll");
        press(&mut app, key);
        press(&mut app, "e");
        assert_eq!(app.editor().expect("the box opens").text, "", "{key}");
        assert_eq!(app.status(), None, "{key}: no warning");
        assert!(render(&mut app, 80, 24).contains(title), "{key}");
        press(&mut app, "only this part\n");
        assert!(app.editor().is_none(), "{key}: enter saves");
        let note = &app.review().expect("review").annotations[0];
        assert_eq!((note.kind, note.note.as_str()), (kind, "only this part"), "{key}");
        assert!(app.export().contains(&format!("{first}\n> only this part\n")), "{}", app.export());
        // The comment can change, and an empty box takes it away again.
        press(&mut app, "e");
        assert_eq!(app.editor().expect("the box opens").text, "only this part");
        for _ in 0.."only this part".len() {
            press_key(&mut app, KeyCode::Backspace, KeyModifiers::NONE);
        }
        press(&mut app, "\n");
        assert_eq!(app.review().expect("review").annotations[0].note, "", "{key}");
    }
}

#[test]
fn a_second_looks_good_or_remove_is_refused_also_when_the_note_has_a_comment() {
    for key in ["f", "d"] {
        let mut app = app("alpha beta gamma\n");
        press(&mut app, key);
        press(&mut app, "eonly this part\n");
        press(&mut app, key);
        assert_eq!(app.status(), Some("Already saved."), "{key}");
        let notes = &app.review().expect("review").annotations;
        assert_eq!(notes.len(), 1, "{key}");
        assert_eq!(notes[0].note, "only this part", "{key}: the comment stays");
    }
}

#[test]
fn e_prefers_the_note_that_needs_text_over_a_looks_good_note() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "f");
    press(&mut app, "cWhy?\n");
    press(&mut app, "e");
    assert_eq!(app.editor().expect("editor").text, "Why?");
}

#[test]
fn e_with_two_notes_without_text_asks_which_one() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "fd");
    render(&mut app, 120, 40);
    press(&mut app, "e");
    assert!(app.editor().is_none(), "two notes: no editor yet");
    assert!(render(&mut app, 120, 40).contains("2 notes here"));
}

#[test]
fn an_old_looks_good_note_with_text_still_exports_its_text() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vlllld");
    let mut draft = app.draft(Agent::ClaudeCode, "s").expect("draft");
    draft.review.annotations[0].note = "old text".to_owned();
    let mut fresh = self::app("alpha beta gamma\n");
    fresh.restore("r1", draft);
    let export = fresh.export();
    assert!(export.contains("> old text"), "{export}");
}

#[test]
fn an_old_o_looks_good_note_with_text_still_exports_its_text() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllf");
    let mut draft = app.draft(Agent::ClaudeCode, "s").expect("draft");
    assert_eq!(draft.review.annotations[0].kind, Kind::LooksGood);
    draft.review.annotations[0].note = "old good text".to_owned();
    let mut fresh = self::app("alpha beta gamma\n");
    fresh.restore("r1", draft);
    let export = fresh.export();
    assert!(export.contains("> old good text"), "{export}");
}

#[test]
fn esc_with_nothing_selected_quits() {
    let mut app = app("alpha beta gamma\n");
    // The first esc removes the block focus. The second one quits.
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::None);
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::Quit);
}

#[test]
fn esc_with_focus_clears_it() {
    let mut app = app("alpha beta gamma\n");
    assert_ne!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::Quit);
    assert!(!render(&mut app, 120, 12).contains("esc unselect"));
    // A text selection: the first esc clears it, the second leaves text mode, the third removes the focus.
    let mut text = self::app("alpha beta gamma\n");
    press(&mut text, "vll");
    for _ in 0..3 {
        assert_eq!(press_key(&mut text, KeyCode::Esc, KeyModifiers::NONE), Effect::None);
    }
    assert_eq!(press_key(&mut text, KeyCode::Esc, KeyModifiers::NONE), Effect::Quit);
}

#[test]
fn esc_with_unsent_notes_asks_first() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllf");
    // The first esc clears the selection. The second one leaves text mode. The third one asks.
    for press_number in 1..=2 {
        assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::None, "esc {press_number}");
        assert!(!render(&mut app, 120, 12).contains("Unsent notes"), "esc {press_number} does not ask yet");
    }
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::None, "no quit at once");
    assert!(render(&mut app, 120, 12).contains("Unsent notes"), "the third esc asks");
    assert!(!app.should_exit());
}

#[test]
fn footer_always_ends_with_q_quit() {
    let mut app = app("alpha beta gamma\n");
    for width in [80, 120] {
        let screen = render(&mut app, width, 12);
        let footer = screen.lines().last().expect("footer");
        assert!(footer.ends_with("q quit"), "{width}: {footer}");
        assert!(footer.contains("? help"), "{width}: {footer}");
    }
    press(&mut app, "vl");
    let footer_of = |app: &mut App| render(app, 80, 12).lines().last().expect("footer").to_owned();
    assert!(footer_of(&mut app).ends_with("q quit"), "{}", footer_of(&mut app));
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(footer_of(&mut app).ends_with("q quit"), "{}", footer_of(&mut app));
}

#[test]
fn footer_shows_esc_unselect_only_with_focus() {
    let mut app = app("alpha beta gamma\n");
    assert!(render(&mut app, 120, 12).contains("esc unselect"));
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    assert!(!render(&mut app, 120, 12).contains("esc unselect"));
    press(&mut app, "vl");
    assert!(render(&mut app, 120, 12).contains("esc unselect"));
}

#[test]
fn successful_send_quits() {
    use annorex::send::apply_result;
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllf");
    assert!(!app.should_exit());
    assert!(apply_result(&mut app, SendResult::Sent, "2026-11-09T14:30:00Z"));
    assert!(app.draft(Agent::ClaudeCode, "s").expect("draft").sent_at.is_some(), "marked sent first");
    assert!(app.should_exit());
}

#[test]
fn failed_send_stays_open() {
    use annorex::send::apply_result;
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllllf");
    apply_result(&mut app, SendResult::Refused("Not sent: the agent shows a dialog.".to_owned()), "t");
    assert!(!app.should_exit());
    assert!(render(&mut app, 120, 12).contains("Not sent: the agent shows a dialog."));
}

#[test]
fn l_on_a_looks_good_note_adds_a_comment() {
    let mut app = app("alpha beta\n");
    press(&mut app, "f");
    press(&mut app, "L");
    assert_eq!(app.editor().map(|editor| editor.kind), Some(Kind::Comment));
}

// Drafts: work in progress stays, what a send took goes.

const TEXT: &str = "alpha beta gamma\n";

fn key_of(id: &str) -> annorex::draft::DraftKey {
    annorex::draft::DraftKey { agent: Agent::ClaudeCode, session: "s".to_owned(), document: id.to_owned() }
}

fn drafts_store() -> (tempfile::TempDir, annorex::draft::DraftStore) {
    let dir = tempfile::tempdir().expect("dir");
    let store = annorex::draft::DraftStore { dir: dir.path().join("drafts") };
    (dir, store)
}

/// What the viewer does after a change: save the draft of the shown reply.
fn save_shown(app: &App, store: &annorex::draft::DraftStore) {
    store.save(&app.draft(Agent::ClaudeCode, "s").expect("draft")).expect("save");
}

/// What the viewer does after a send that `apply_result` accepted: save the drafts of all documents.
fn save_all(app: &App, store: &annorex::draft::DraftStore, result: &SendResult) {
    let drafts = app.drafts(Agent::ClaudeCode, |_| Some("s".to_owned()));
    assert!(annorex::send::save_after_send(store, &drafts, result).is_none());
}

/// Close and open again: a new app reads the draft of `id`.
fn reopen(store: &annorex::draft::DraftStore, id: &str) -> App {
    let mut app = App::new(state(), Screen::Viewer, vec![reply(id, TEXT)], &Config::default());
    app.set_time_zone(jiff::tz::TimeZone::UTC);
    app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
    if let Some(draft) = store.load(&key_of(id)).expect("load") {
        app.restore(id, draft);
    }
    app
}

fn draft_files(store: &annorex::draft::DraftStore) -> usize {
    std::fs::read_dir(&store.dir).map_or(0, Iterator::count)
}

#[test]
fn closing_with_unsent_notes_keeps_them_on_reopen() {
    let (_dir, store) = drafts_store();
    let mut first = app(TEXT);
    press(&mut first, "cx\n");
    save_shown(&first, &store);
    let second = reopen(&store, "r1");
    let notes = &second.review().expect("review").annotations;
    assert_eq!(notes.len(), 1);
    assert!(notes[0].sent_at.is_none() && notes[0].note == "x");
}

#[test]
fn an_open_note_box_survives_close_and_reopen() {
    let (_dir, store) = drafts_store();
    let mut first = app(TEXT);
    press(&mut first, "chalf");
    save_shown(&first, &store);
    let second = reopen(&store, "r1");
    assert_eq!(second.editor().map(|editor| editor.text.clone()), Some("half".to_owned()));
}

#[test]
fn after_a_successful_send_the_reply_reopens_clean() {
    use annorex::send::apply_result;
    let (_dir, store) = drafts_store();
    let mut first = app(TEXT);
    press(&mut first, "cx\n");
    save_shown(&first, &store);
    assert_eq!(draft_files(&store), 1);
    assert!(apply_result(&mut first, SendResult::Sent, "2026-11-09T14:30:00Z"));
    save_all(&first, &store, &SendResult::Sent);
    assert_eq!(draft_files(&store), 0, "the draft file is gone");
    let mut second = reopen(&store, "r1");
    assert!(second.review().is_none_or(|review| review.annotations.is_empty()));
    assert!(!render(&mut second, 100, 12).contains("Sent"));
}

#[test]
fn a_failed_send_keeps_the_draft() {
    use annorex::send::apply_result;
    let (_dir, store) = drafts_store();
    let mut first = app(TEXT);
    press(&mut first, "cx\n");
    save_shown(&first, &store);
    for result in
        [SendResult::Refused("Not sent: x".to_owned()), SendResult::Failed("Not sent: y".to_owned())]
    {
        if apply_result(&mut first, result, "2026-11-09T14:30:00Z") {
            save_all(&first, &store, &SendResult::Failed(String::new()));
        }
    }
    assert_eq!(draft_files(&store), 1);
    let second = reopen(&store, "r1");
    let notes = &second.review().expect("review").annotations;
    assert!(notes.len() == 1 && notes[0].sent_at.is_none());
}

#[test]
fn a_send_that_took_some_documents_keeps_the_others() {
    use annorex::draft::{Draft, Editing};
    let (_dir, store) = drafts_store();
    let mut app = three_replies();
    press(&mut app, "cx\n");
    save_shown(&app, &store);
    // Another reply has a note box that is open and no note yet.
    let mut parked = Draft::new(key_of("r2"), "earlier reply");
    parked.editing = Some(Editing {
        kind: Kind::Comment,
        range: 0..6,
        text: "half".to_owned(),
        label: None,
        general: false,
        annotation: None,
        quote: Some("second".to_owned()),
        scope: annorex::review::Scope::Range,
    });
    store.save(&parked).expect("save");
    app.restore("r2", store.load(&key_of("r2")).expect("load").expect("draft"));
    app.finish_send("2026-11-09T14:30:00Z");
    save_all(&app, &store, &SendResult::Sent);
    assert!(store.load(&key_of("r1")).expect("load").is_none(), "the sent reply is clean");
    let kept = store.load(&key_of("r2")).expect("load").expect("the open note box stays");
    assert_eq!(kept.editing.map(|editing| editing.text), Some("half".to_owned()));
    assert!(kept.sent_at.is_none());
}

/// A send that the agent did not finish keeps the notes on disk, with their sent marks.
fn assert_notes_kept_after(result: &SendResult) {
    use annorex::send::apply_result;
    let (_dir, store) = drafts_store();
    let mut first = app(TEXT);
    press(&mut first, "cx\n");
    save_shown(&first, &store);
    assert!(apply_result(&mut first, result.clone(), "2026-11-09T14:30:00Z"));
    save_all(&first, &store, result);
    assert_eq!(draft_files(&store), 1, "the draft file stays");
    let kept = store.load(&key_of("r1")).expect("load").expect("draft");
    assert_eq!(kept.review.annotations.len(), 1);
    assert!(kept.review.annotations[0].sent_at.is_some(), "the note keeps its sent mark");
}

#[test]
fn a_held_send_keeps_the_notes_on_disk() {
    assert_notes_kept_after(&SendResult::Held("Pasted, but Enter was held.".to_owned()));
}

#[test]
fn a_paste_keeps_the_notes_on_disk() {
    assert_notes_kept_after(&SendResult::Pasted);
}

/// Three notes on the second paragraph block, then the focus on it. `bar_text` has the heading, the paragraph, and so on.
fn three_notes_on_one_block() -> App {
    let mut app = app(bar_text());
    press(&mut app, "jcfirst\n");
    press(&mut app, "cmiddle\n");
    press(&mut app, "cthird\n");
    app
}

fn cell_rows(app: &mut App, width: u16, height: u16, text: &str) -> Vec<(u16, u16)> {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|frame| draw(frame, app)).expect("draw");
    let buffer = terminal.backend().buffer();
    let mut found = Vec::new();
    for y in 0..height {
        for x in 0..width {
            if buffer.cell((x, y)).is_some_and(|cell| cell.symbol() == text) {
                found.push((x, y));
            }
        }
    }
    found
}

fn style_at(app: &mut App, width: u16, height: u16, at: (u16, u16)) -> ratatui::style::Style {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("terminal");
    terminal.draw(|frame| draw(frame, app)).expect("draw");
    terminal.backend().buffer().cell(at).expect("cell").style()
}

#[test]
fn only_the_first_note_at_the_focus_has_the_thick_active_card() {
    let mut app = three_notes_on_one_block();
    assert_eq!(cell_rows(&mut app, 120, 40, "┏").len(), 1, "one thick card");
    let screen = render(&mut app, 120, 40);
    let marked = screen.lines().filter(|line| line.contains("┏▸")).count();
    assert_eq!(marked, 1, "{screen}");
}

#[test]
fn the_buttons_show_only_on_the_active_card() {
    let mut app = three_notes_on_one_block();
    let screen = render(&mut app, 120, 40);
    let bottoms: Vec<&str> = screen.lines().filter(|line| line.contains('┛') || line.contains('┘')).collect();
    assert_eq!(bottoms.len(), 3, "{screen}");
    assert_eq!(bottoms.iter().filter(|line| line.contains(" remove ")).count(), 1, "{screen}");
    assert_eq!(bottoms.iter().filter(|line| line.contains(" edit ")).count(), 1, "{screen}");
    assert!(bottoms.first().is_some_and(|line| line.contains('┛')), "the first card has the buttons");
}

#[test]
fn the_active_title_is_in_reverse_video_in_the_note_color() {
    use ratatui::style::{Color, Modifier};
    let mut app = three_notes_on_one_block();
    let (x, y) = *cell_rows(&mut app, 120, 40, "┏").first().expect("corner");
    let (x, y) = (x + 1, y);
    let style = style_at(&mut app, 120, 40, (x, y));
    assert!(style.add_modifier.contains(Modifier::REVERSED), "{style:?}");
    assert_eq!(style.fg, Some(Color::Yellow));
}

#[test]
fn a_card_not_at_the_focus_is_dim_and_the_cards_at_the_focus_are_not() {
    use ratatui::style::Modifier;
    let mut app = three_notes_on_one_block();
    press(&mut app, "jjcelsewhere\n");
    press(&mut app, "kk");
    let corners = cell_rows(&mut app, 120, 40, "┌");
    assert_eq!(corners.len(), 3, "two normal cards at the focus and one away from it");
    let dim: Vec<bool> = corners
        .iter()
        .map(|&at| style_at(&mut app, 120, 40, at).add_modifier.contains(Modifier::DIM))
        .collect();
    assert_eq!(dim.iter().filter(|&&d| d).count(), 1, "{corners:?} {dim:?}");
    assert_eq!(dim.last(), Some(&true), "the card of the last note is the dim one");
}

#[test]
fn with_no_note_at_the_focus_no_card_is_active_or_dim() {
    use ratatui::style::Modifier;
    let mut app = app(bar_text());
    press(&mut app, "jcone\n");
    press(&mut app, "jj");
    assert_eq!(cell_rows(&mut app, 120, 40, "┏"), vec![]);
    let (x, y) = *cell_rows(&mut app, 120, 40, "┌").first().expect("card");
    assert!(!style_at(&mut app, 120, 40, (x, y)).add_modifier.contains(Modifier::DIM));
}

#[test]
fn with_the_rail_focus_the_card_under_the_rail_cursor_is_active() {
    let mut app = three_notes_on_one_block();
    press(&mut app, "a");
    press(&mut app, "j");
    assert_eq!(cell_rows(&mut app, 120, 40, "┏").len(), 1);
    let screen = render(&mut app, 120, 40);
    let rows: Vec<&str> = screen.lines().collect();
    let title = rows.iter().position(|line| line.contains("┏▸")).expect("active title");
    assert!(rows[title + 1].contains("middle"), "{screen}");
}

#[test]
fn the_annotation_list_marks_the_active_row_with_the_document_focus() {
    let mut app = three_notes_on_one_block();
    // At 110 columns the list stands beside the document and stays open after `esc`.
    press(&mut app, "a");
    render(&mut app, 110, 30);
    press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE);
    let screen = render(&mut app, 110, 30);
    assert!(screen.lines().any(|line| line.contains("▸ 1  l.")), "{screen}");
    assert_eq!(screen.matches("│▸").count(), 1, "{screen}");
}

#[test]
fn the_marker_margin_shows_a_diamond_for_the_active_note_and_a_dot_for_the_others() {
    let mut app = three_notes_on_one_block();
    press(&mut app, "jjcelsewhere\n");
    press(&mut app, "kk");
    assert_eq!(cell_rows(&mut app, 80, 30, "◆").len(), 1);
    assert_eq!(cell_rows(&mut app, 80, 30, "●").len(), 1);
}

/// The note text on the row below the title of the active card.
fn active_card_text(app: &mut App) -> String {
    let screen = render(app, 120, 40);
    let rows: Vec<&str> = screen.lines().collect();
    let title = rows.iter().position(|line| line.contains("┏▸")).expect("active title");
    rows[title + 1].to_owned()
}

/// Render the screen, then give the open question as a footer of `width` columns shows it. The text is
/// empty when no question is open.
fn question(app: &mut App, width: u16, height: u16) -> String {
    render(app, width, height);
    app.question_footer(width).unwrap_or_default()
}

fn last_row(app: &mut App, width: u16, height: u16) -> String {
    render(app, width, height).lines().last().unwrap_or_default().to_owned()
}

#[test]
fn the_remove_key_with_one_note_asks_at_once() {
    let mut app = app(bar_text());
    press(&mut app, "jcfirst\n");
    render(&mut app, 120, 40);
    press(&mut app, "x");
    let footer = question(&mut app, 120, 40);
    assert!(footer.contains("Remove this comment? \"first\" · y remove · n keep"), "{footer}");
}

#[test]
fn the_remove_key_with_three_notes_moves_the_focus_to_the_rail() {
    let mut app = three_notes_on_one_block();
    render(&mut app, 120, 40);
    press(&mut app, "x");
    let footer = last_row(&mut app, 120, 40);
    assert!(footer.contains("3 notes here · ↑↓ choose · x remove · esc back"), "{footer}");
    assert!(!footer.contains("Remove this"), "no question yet: {footer}");
    assert!(active_card_text(&mut app).contains("first"), "the rail cursor is on the first note");
    // `↓` keeps the hint. Another key clears it and acts as usual.
    press(&mut app, "j");
    assert!(last_row(&mut app, 120, 40).contains("3 notes here"));
    press(&mut app, "l");
    let footer = last_row(&mut app, 120, 40);
    assert!(!footer.contains("notes here") && footer.contains("esc back"), "{footer}");
}

#[test]
fn the_hint_follows_a_rebound_remove_key() {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, "[keys]\nremove = \"D\"\n").expect("config");
    let config = Config::load(&file).expect("config");
    let mut app = app_with(bar_text(), &config);
    press(&mut app, "jcone\n");
    press(&mut app, "ctwo\n");
    render(&mut app, 120, 40);
    press(&mut app, "D");
    let footer = last_row(&mut app, 120, 40);
    assert!(footer.contains("2 notes here · ↑↓ choose · D remove · esc back"), "{footer}");
}

#[test]
fn a_removal_in_the_rail_keeps_the_rail_on_the_next_note_at_that_place() {
    let mut app = three_notes_on_one_block();
    render(&mut app, 120, 40);
    press(&mut app, "xj");
    assert!(active_card_text(&mut app).contains("middle"));
    press(&mut app, "x");
    let footer = question(&mut app, 120, 40);
    assert!(footer.contains("Remove this comment? \"middle\" · y remove · n keep"), "{footer}");
    press(&mut app, "y");
    let notes: Vec<String> =
        app.review().expect("review").in_order().iter().map(|a| a.note.clone()).collect();
    assert_eq!(notes, ["first", "third"]);
    assert!(active_card_text(&mut app).contains("third"), "the rail cursor is on the next note");
    assert!(last_row(&mut app, 120, 40).contains("enter go"), "the rail keeps the focus");
}

#[test]
fn the_last_removal_at_the_place_gives_the_focus_back_to_the_document() {
    let mut app = three_notes_on_one_block();
    press(&mut app, "jjcelsewhere\n");
    press(&mut app, "kk");
    render(&mut app, 120, 40);
    press(&mut app, "x");
    for left in [2, 1] {
        press(&mut app, "xy");
        assert_eq!(app.annotation_count(), left + 1);
        assert!(last_row(&mut app, 120, 40).contains("enter go"), "the rail keeps the focus");
    }
    press(&mut app, "xy");
    let notes: Vec<String> =
        app.review().expect("review").in_order().iter().map(|a| a.note.clone()).collect();
    assert_eq!(notes, ["elsewhere"]);
    let footer = last_row(&mut app, 120, 40);
    assert!(footer.contains("block 2/"), "the document has the focus: {footer}");
}

#[test]
fn n_esc_and_another_key_keep_the_note_and_say_kept() {
    let mut app = app(bar_text());
    press(&mut app, "jcfirst\n");
    for key in [KeyCode::Char('n'), KeyCode::Esc, KeyCode::Char('l')] {
        press(&mut app, "x");
        press_key(&mut app, key, KeyModifiers::NONE);
        assert_eq!(app.annotation_count(), 1, "{key:?} keeps the note");
        assert_eq!(app.status(), Some("kept"), "{key:?}");
        let screen = render(&mut app, 80, 24);
        assert!(screen.contains("\u{256d} i ") && screen.contains("kept"), "the toast says it: {screen}");
        assert!(!last_row(&mut app, 80, 24).contains("kept"), "{screen}");
    }
}

#[test]
fn the_question_cuts_a_long_note_to_fit_the_footer() {
    let mut app = app(bar_text());
    let long = "word ".repeat(40);
    press(&mut app, &format!("jc{long}"));
    press_key(&mut app, KeyCode::Char('j'), KeyModifiers::CONTROL);
    press(&mut app, "second line\n");
    press(&mut app, "x");
    let footer = question(&mut app, 80, 24);
    assert!(footer.contains("…\" · y remove · n keep"), "{footer}");
    assert!(!footer.contains("second line"));
}

#[test]
fn the_question_shows_the_quote_of_a_note_without_text() {
    let mut app = app(bar_text());
    press(&mut app, "jf");
    press(&mut app, "x");
    let footer = question(&mut app, 80, 24);
    assert!(footer.contains("Remove this looks good? \"We change the login page.\""), "{footer}");
}

#[test]
fn the_edit_key_with_two_notes_that_take_text_moves_the_focus_to_the_rail() {
    let mut app = app(bar_text());
    // The looks good note comes first and takes no text, so the flow starts at `one`.
    press(&mut app, "jf");
    press(&mut app, "cone\n");
    press(&mut app, "ctwo\n");
    render(&mut app, 120, 40);
    press(&mut app, "e");
    assert!(app.editor().is_none(), "two notes: no editor yet");
    let footer = last_row(&mut app, 120, 40);
    assert!(footer.contains("2 notes here · ↑↓ choose · e edit · esc back"), "{footer}");
    assert!(active_card_text(&mut app).contains("one"));
    press(&mut app, "je");
    assert_eq!(app.editor().expect("editor").text, "two");
}

#[test]
fn without_a_card_rail_the_flow_opens_the_annotation_list_beside_the_document() {
    let mut app = three_notes_on_one_block();
    render(&mut app, 110, 30);
    press(&mut app, "x");
    let screen = render(&mut app, 110, 30);
    assert!(screen.contains("Annotations"), "the list is open: {screen}");
    assert!(screen.lines().last().unwrap_or_default().contains("3 notes here"), "{screen}");
    press(&mut app, "jxy");
    let notes: Vec<String> =
        app.review().expect("review").in_order().iter().map(|a| a.note.clone()).collect();
    assert_eq!(notes, ["first", "third"]);
}

#[test]
fn another_key_in_the_rail_flow_clears_the_hint_and_then_acts() {
    let mut app = three_notes_on_one_block();
    render(&mut app, 80, 24);
    press(&mut app, "e");
    assert!(last_row(&mut app, 80, 24).contains("3 notes here"));
    // The annotation key gives the focus back to the document.
    press(&mut app, "a");
    let footer = last_row(&mut app, 80, 24);
    assert!(!footer.contains("notes here") && footer.contains("block 2/"), "{footer}");
}

/// Three paragraphs. Note L starts in block 1 and runs into block 2, M is in block 1, N is in block 2.
fn notes_across_two_blocks() -> App {
    let mut app = app("alpha\n\nbeta\n\ngamma\n");
    press(&mut app, "vjcL\n");
    press(&mut app, "kcM\n");
    press(&mut app, "jcN\n");
    render(&mut app, 120, 40);
    app
}

#[test]
fn the_rail_flow_stays_on_the_notes_of_the_place() {
    let mut app = notes_across_two_blocks();
    let notes: Vec<String> =
        app.review().expect("review").in_order().iter().map(|a| a.note.clone()).collect();
    assert_eq!(notes, ["L", "M", "N"]);
    press(&mut app, "x");
    assert!(last_row(&mut app, 120, 40).contains("2 notes here"));
    assert!(active_card_text(&mut app).contains('L'));
    press(&mut app, "j");
    assert!(active_card_text(&mut app).contains('N'), "down skips M");
    press(&mut app, "j");
    assert!(active_card_text(&mut app).contains('N'), "down stops at the last note of the place");
    press(&mut app, "k");
    press(&mut app, "k");
    assert!(active_card_text(&mut app).contains('L'), "up stops at the first note of the place");
}

#[test]
fn a_removal_in_the_rail_picks_the_next_note_of_the_place() {
    let mut app = notes_across_two_blocks();
    press(&mut app, "xjxy");
    let notes: Vec<String> =
        app.review().expect("review").in_order().iter().map(|a| a.note.clone()).collect();
    assert_eq!(notes, ["L", "M"], "the note N is removed");
    assert!(active_card_text(&mut app).contains('L'), "the rail goes to a note of the place, not to M");
    press(&mut app, "xy");
    assert_eq!(app.annotation_count(), 1, "the last note of the place goes");
    assert!(!last_row(&mut app, 120, 40).contains("enter go"), "the focus is back in the document");
}

#[test]
fn the_edit_flow_never_lands_on_a_note_without_text() {
    let mut app = app("alpha\n\nbeta\n");
    press(&mut app, "cfirst\n");
    press(&mut app, "f");
    press(&mut app, "csecond\n");
    render(&mut app, 120, 40);
    press(&mut app, "e");
    assert!(last_row(&mut app, 120, 40).contains("2 notes here"));
    press(&mut app, "j");
    assert!(active_card_text(&mut app).contains("second"), "down skips the looks good note");
    press(&mut app, "e");
    assert_eq!(app.editor().expect("editor").text, "second");
}

#[test]
fn snapshot_remove_question_80x24() {
    let mut app = app("We change the login page.\n\n- one\n- two\n");
    press(&mut app, "wwvllllc");
    press(&mut app, "Which page?\n");
    press(&mut app, "ax");
    insta::assert_snapshot!(render(&mut app, 80, 24));
}

/// A press and a release of the left button on the first cell of `text` on the screen.
fn click_on(app: &mut App, width: u16, height: u16, text: &str) {
    use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    let screen = render(app, width, height);
    let (row, column) = screen
        .lines()
        .enumerate()
        .find_map(|(row, line)| line.find(text).map(|at| (row, line[..at].width())))
        .unwrap_or_else(|| panic!("{text:?} is not on the screen:\n{screen}"));
    let (row, column) = (u16::try_from(row).expect("row"), u16::try_from(column).expect("column"));
    for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
        app.handle_mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
    }
}

#[test]
fn a_click_on_a_question_button_gives_the_same_footer_as_its_key() {
    let mut footers = Vec::new();
    for by_click in [false, true] {
        let mut app = three_notes_on_one_block();
        render(&mut app, 120, 40);
        press(&mut app, "x");
        assert!(last_row(&mut app, 120, 40).contains("3 notes here"));
        click_on(&mut app, 120, 40, "x remove");
        assert!(app.confirm_open(), "the card button asks");
        if by_click {
            click_on(&mut app, 120, 40, "[y] Remove");
        } else {
            press(&mut app, "y");
        }
        assert!(!app.confirm_open());
        assert_eq!(app.annotation_count(), 2);
        footers.push(last_row(&mut app, 120, 40));
    }
    assert!(!footers[1].contains("notes here"), "{}", footers[1]);
    assert_eq!(footers[0], footers[1], "a click and a key give the same footer");
}

const SEND_QUESTION: &str = "Send 1 note to Claude Code? · y send · n cancel";

#[test]
fn s_asks_first_and_y_sends() {
    use annorex::deliver::DeliveryMode;
    let mut app = annotated(Agent::ClaudeCode, idle());
    assert_eq!(press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT), Effect::None);
    assert!(question(&mut app, 120, 12).contains(SEND_QUESTION), "{}", question(&mut app, 120, 12));
    assert_eq!(press_key(&mut app, KeyCode::Char('y'), KeyModifiers::NONE), Effect::Send(DeliveryMode::Send));
}

#[test]
fn each_other_key_cancels_the_send_question() {
    for (code, modifiers) in [
        (KeyCode::Char('n'), KeyModifiers::NONE),
        (KeyCode::Char('S'), KeyModifiers::SHIFT),
        (KeyCode::Esc, KeyModifiers::NONE),
        (KeyCode::Char('y'), KeyModifiers::CONTROL),
    ] {
        let mut app = annotated(Agent::ClaudeCode, idle());
        press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT);
        assert_eq!(press_key(&mut app, code, modifiers), Effect::None);
        assert!(app.question_footer(120).is_none(), "{code:?} closes the question");
        assert_eq!(app.status(), Some("not sent"), "{code:?}");
        assert_eq!(app.unsent_count(), 1, "the notes stay");
    }
}

#[test]
fn s_with_no_notes_warns_and_asks_nothing() {
    let mut app = app("alpha beta\n");
    assert_eq!(press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT), Effect::None);
    assert!(app.question_footer(120).is_none());
    assert!(app.status().is_some_and(|text| text.contains("Nothing to send")), "{:?}", app.status());
}

#[test]
fn a_cancelled_note_send_keeps_the_general_note_unsent() {
    let mut app = annotated(Agent::ClaudeCode, idle());
    press(&mut app, "MPlease fix all.");
    assert_eq!(press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE), Effect::SaveDraft);
    assert!(app.question_footer(120).is_some_and(|text| text.starts_with("Send 2 notes to")));
    assert_eq!(press_key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE), Effect::None);
    assert!(app.export().contains("> Please fix all."), "{}", app.export());
    press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT);
    assert!(app.question_footer(120).is_some_and(|text| text.starts_with("Send 2 notes to")));
}

#[test]
fn the_send_button_counts_a_general_note_alone() {
    let mut app = App::new(
        state_of(Agent::ClaudeCode, idle()),
        Screen::Viewer,
        vec![reply("r1", "alpha beta\n")],
        &Config::default(),
    );
    press(&mut app, "MPlease fix all.");
    assert_eq!(press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE), Effect::SaveDraft);
    assert!(app.question_footer(120).is_some_and(|text| text.starts_with("Send 1 note to")));
    press_key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(header(&mut app).contains("[ Send 1 → Claude Code ▸ ]"), "{}", header(&mut app));
}

#[test]
fn the_send_button_and_the_question_count_the_same_notes() {
    let mut app = annotated(Agent::ClaudeCode, idle());
    press(&mut app, "MPlease fix all.");
    assert_eq!(press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE), Effect::SaveDraft);
    press_key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE);
    assert!(header(&mut app).contains("[ Send 2 → Claude Code ▸ ]"), "{}", header(&mut app));
    press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT);
    assert!(app.question_footer(120).is_some_and(|text| text.starts_with("Send 2 notes to")));
}

#[test]
fn a_new_general_note_after_a_send_shows_the_send_button() {
    use annorex::send::apply_result;
    let mut app = three_replies();
    app.set_state(state_of(Agent::ClaudeCode, idle()));
    press(&mut app, "cnote\n");
    assert!(apply_result(&mut app, SendResult::Sent, "2026-11-09T14:30:00Z"));
    assert!(header(&mut app).contains("[ Sent 14:30 ]"), "{}", header(&mut app));
    // Reply 2 had no send. Its general note is the only new note.
    press(&mut app, "pj");
    press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
    press(&mut app, "MPlease fix all.");
    assert_eq!(press_key(&mut app, KeyCode::Enter, KeyModifiers::NONE), Effect::SaveDraft);
    assert!(app.question_footer(120).is_some_and(|text| text.starts_with("Send 1 note to")));
    press_key(&mut app, KeyCode::Char('n'), KeyModifiers::NONE);
    let top = header(&mut app);
    assert!(top.contains("[ Send 1 → Claude Code ▸ ]") && !top.contains("Sent"), "{top}");
}

#[test]
fn the_quit_question_still_sends_at_once() {
    use annorex::deliver::DeliveryMode;
    let mut app = annotated(Agent::ClaudeCode, idle());
    press(&mut app, "q");
    assert_eq!(press_key(&mut app, KeyCode::Char('s'), KeyModifiers::NONE), Effect::Send(DeliveryMode::Send));
}

#[test]
fn the_send_question_names_the_documents_and_the_agent() {
    let mut app = annotated(Agent::ClaudeCode, idle());
    app.set_state(AgentState { agent: None, safety: idle() });
    press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT);
    assert_eq!(question(&mut app, 120, 12), "Send 1 note to the agent? · y send · n cancel");
}

#[test]
fn the_send_question_is_a_box_in_a_large_window() {
    let mut app = annotated(Agent::ClaudeCode, idle());
    press_key(&mut app, KeyCode::Char('S'), KeyModifiers::SHIFT);
    insta::assert_snapshot!(render(&mut app, 100, 24));
}

#[test]
fn snapshot_scroll_bar_note_box_80x24() {
    let mut app = app("alpha beta\n");
    press(&mut app, "c");
    app.handle_paste(&thirty_rows());
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains('┃'), "{screen}");
    insta::assert_snapshot!(screen);
}

#[test]
fn a_short_note_box_has_no_scroll_bar() {
    let mut app = app("alpha beta\n");
    press(&mut app, "cone line");
    let screen = render(&mut app, 80, 24);
    assert!(!screen.contains('┃'), "{screen}");
}

/// A reply with 25 items and a comment on each item.
fn many_notes() -> App {
    let text = (1..=25).map(|n| format!("- item {n}")).collect::<Vec<_>>().join("\n") + "\n";
    let mut app = app(&text);
    for n in 1..=25 {
        press(&mut app, &format!("cnote {n}\nj"));
    }
    assert_eq!(app.review().expect("review").annotations.len(), 25);
    app
}

#[test]
fn snapshot_scroll_bar_annotations_side_110x30() {
    let mut app = many_notes();
    press(&mut app, "a");
    let screen = render(&mut app, 110, 30);
    assert!(screen.contains('┃'), "{screen}");
    insta::assert_snapshot!(screen);
}

#[test]
fn snapshot_scroll_bar_annotations_overlay_80x24() {
    let mut app = many_notes();
    press(&mut app, "a");
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains('┃'), "{screen}");
    insta::assert_snapshot!(screen);
}

/// The type and the quote of each note of the shown reply.
fn kinds(app: &App) -> Vec<(Kind, String)> {
    let notes = app.review().map(|review| review.annotations.as_slice()).unwrap_or_default();
    notes.iter().map(|a| (a.kind, a.quote.clone())).collect()
}

/// The rows of the open note menu, without the borders.
fn menu_rows(app: &mut App) -> Vec<String> {
    let screen = render(app, 80, 24);
    let rows = screen.lines().filter(|line| line.contains('│'));
    rows.map(|line| line.trim().trim_matches('│').trim_end().to_owned()).collect()
}

/// A config with this text in its file.
fn config_of(text: &str) -> Config {
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("config.toml");
    std::fs::write(&file, text).expect("config");
    Config::load(&file).expect("config")
}

#[test]
fn space_opens_the_note_menu_with_the_notes_of_the_action_bar() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, " ");
    assert_eq!(app.note_menu, Some(0));
    assert_eq!(
        menu_rows(&mut app),
        [" 1  f  ✓ Looks good", " 2  c  💬 Comment", " 3  d  ✕ Remove", " 4  s  ⇄ Replace"]
    );
    let screen = render(&mut app, 80, 24);
    assert!(screen.contains(" Note ") && screen.contains(" enter choose · esc close "), "{screen}");
    assert_eq!(kinds(&app), [], "the menu saves nothing by itself");
}

#[test]
fn the_note_menu_saves_looks_good_and_remove_at_once() {
    for (keys, kind) in [
        (" \n", Kind::LooksGood),
        (" 1", Kind::LooksGood),
        (" f", Kind::LooksGood),
        (" 3", Kind::Delete),
        (" d", Kind::Delete),
        (" jj\n", Kind::Delete),
        (" jjjjjk\n", Kind::Delete),
    ] {
        let mut app = app("alpha beta gamma\n");
        press(&mut app, keys);
        assert_eq!(app.note_menu, None, "{keys:?}: the menu closes");
        assert!(app.editor().is_none(), "{keys:?}");
        assert_eq!(kinds(&app), [(kind, "alpha beta gamma".to_owned())], "{keys:?}");
    }
}

#[test]
fn the_note_menu_opens_the_note_box_for_comment_and_replace() {
    for (keys, kind) in [
        (" 2", Kind::Comment),
        (" c", Kind::Comment),
        (" j\n", Kind::Comment),
        (" 4", Kind::Replace),
        (" s", Kind::Replace),
        (" jjj\n", Kind::Replace),
    ] {
        let mut app = app("alpha beta gamma\n");
        press(&mut app, keys);
        assert_eq!(app.note_menu, None, "{keys:?}: the menu closes");
        assert_eq!(app.editor().map(|editor| editor.kind), Some(kind), "{keys:?}");
        press(&mut app, "new text\n");
        assert_eq!(kinds(&app), [(kind, "alpha beta gamma".to_owned())], "{keys:?}");
    }
}

#[test]
fn the_arrows_move_the_focus_of_the_note_menu() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, " ");
    press_key(&mut app, KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(app.note_menu, Some(0), "the focus stops at the first row");
    for _ in 0..5 {
        press_key(&mut app, KeyCode::Down, KeyModifiers::NONE);
    }
    assert_eq!(app.note_menu, Some(3), "the focus stops at the last row");
    press_key(&mut app, KeyCode::Up, KeyModifiers::NONE);
    assert_eq!(app.note_menu, Some(2));
}

#[test]
fn esc_closes_the_note_menu_and_other_keys_do_nothing_in_it() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, " ");
    for c in ['q', 'v', 'a', '?', 'S', 'x', '5', '0'] {
        assert_eq!(press_key(&mut app, KeyCode::Char(c), KeyModifiers::NONE), Effect::None, "{c}");
        assert_eq!(app.note_menu, Some(0), "{c}");
    }
    let screen = render(&mut app, 80, 24);
    assert!(!screen.contains(" Keys ") && !app.confirm_open(), "{screen}");
    assert_eq!(press_key(&mut app, KeyCode::Esc, KeyModifiers::NONE), Effect::None);
    assert_eq!(app.note_menu, None);
    assert_eq!(kinds(&app), []);
    // `esc` only closed the menu: the block still has the focus.
    press(&mut app, "f");
    assert_eq!(kinds(&app), [(Kind::LooksGood, "alpha beta gamma".to_owned())]);
    press(&mut app, "  ");
    assert_eq!(app.note_menu, None, "the menu key closes the menu again");
}

#[test]
fn ctrl_c_closes_the_note_menu() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, " ");
    press_key(&mut app, KeyCode::Char('c'), KeyModifiers::CONTROL);
    assert_eq!(app.note_menu, None);
    assert!(app.editor().is_none(), "ctrl+c is not the comment key");
}

#[test]
fn the_note_menu_acts_on_the_selection() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "vllll 1");
    assert_eq!(kinds(&app), [(Kind::LooksGood, "alpha".to_owned())]);
}

#[test]
fn a_note_of_the_menu_without_a_focused_block_asks_for_a_block() {
    let mut app = App::new(state(), Screen::Viewer, vec![reply("r1", "alpha\n")], &Config::default());
    press(&mut app, " 1");
    assert_eq!(kinds(&app), []);
    assert_eq!(app.status(), Some("choose a block first (j/k or a click)"), "the same message as `f`");
}

#[test]
fn the_note_menu_key_can_be_bound_again_and_an_old_space_binding_wins() {
    let mut app = app_with("alpha beta gamma\n", &config_of("[keys]\nnote_menu = \"m\"\n"));
    press(&mut app, " ");
    assert_eq!(app.note_menu, None);
    press(&mut app, "m");
    assert_eq!(app.note_menu, Some(0));
    let mut app = app_with("alpha beta gamma\n", &config_of("[keys]\ncomment = \"space\"\n"));
    press(&mut app, " ");
    assert_eq!(app.note_menu, None);
    assert!(app.editor().is_some(), "space is the comment key of this config");
}

#[test]
fn the_note_menu_shows_the_bound_keys() {
    let mut app = app_with("alpha beta gamma\n", &config_of("[keys]\ncomment = \"f\"\ndelete = \"o\"\n"));
    press(&mut app, " ");
    assert_eq!(
        menu_rows(&mut app),
        [" 1     ✓ Looks good", " 2  f  💬 Comment", " 3  o  ✕ Remove", " 4  s  ⇄ Replace"],
        "looks good has no key in this config"
    );
    press(&mut app, "o");
    assert_eq!(kinds(&app), [(Kind::Delete, "alpha beta gamma".to_owned())]);
    press(&mut app, " c");
    assert_eq!(app.note_menu, Some(0), "c is no key of a note in this config");
}

#[test]
fn a_digit_that_is_the_key_of_a_note_is_not_the_digit_of_a_row() {
    let mut app = app_with("alpha beta gamma\n", &config_of("[keys]\ndelete = \"1\"\n"));
    press(&mut app, " ");
    assert_eq!(
        menu_rows(&mut app),
        ["    f  ✓ Looks good", " 2  c  💬 Comment", " 3  1  ✕ Remove", " 4  s  ⇄ Replace"]
    );
    press(&mut app, "1");
    assert_eq!(kinds(&app), [(Kind::Delete, "alpha beta gamma".to_owned())]);
}

#[test]
fn a_click_on_a_row_of_the_note_menu_chooses_it_and_a_click_outside_closes_the_menu() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, " ");
    click_on(&mut app, 80, 24, "Remove");
    assert_eq!(app.note_menu, None);
    assert_eq!(kinds(&app), [(Kind::Delete, "alpha beta gamma".to_owned())]);
    press(&mut app, " ");
    click_on(&mut app, 80, 24, " Note ");
    assert_eq!(app.note_menu, Some(0), "a click on the border of the menu does nothing");
    click_on(&mut app, 80, 24, "alpha");
    assert_eq!(app.note_menu, None);
    assert_eq!(kinds(&app).len(), 1);
    press(&mut app, " ");
    click_on(&mut app, 80, 24, "Comment");
    assert_eq!(app.editor().map(|editor| editor.kind), Some(Kind::Comment));
}

#[test]
fn the_help_names_the_note_menu_key() {
    let mut app = app("alpha beta gamma\n");
    press(&mut app, "?");
    let screen = render(&mut app, 100, 40);
    assert!(screen.contains("  space  note menu"), "{screen}");
}

#[test]
fn snapshot_note_menu_80x24() {
    let mut app = app(bar_text());
    press(&mut app, "j j");
    insta::assert_snapshot!(render(&mut app, 80, 24));
}
