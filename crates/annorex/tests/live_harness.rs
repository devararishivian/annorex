//! Tests of the live harness helpers. They make no model call and need no Rex.

#![allow(clippy::expect_used, reason = "a test panics to fail")]

mod common;

use common::{antigravity_conversations_in, codex_sessions_in, takes_input, unwrap_antigravity_prompt};

#[test]
fn unwraps_the_user_request() {
    let step =
        "<USER_REQUEST>\nhello there\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nx\n</ADDITIONAL_METADATA>";
    assert_eq!(unwrap_antigravity_prompt(step), "hello there");
    assert_eq!(unwrap_antigravity_prompt("  plain "), "plain");
}

#[test]
fn finds_only_conversations_of_the_exact_folder() {
    let data = tempfile::tempdir().expect("data");
    let db = rusqlite::Connection::open(data.path().join("conversation_summaries.db")).expect("db");
    db.execute("CREATE TABLE conversation_summaries (conversation_id TEXT, workspace_uris TEXT)", [])
        .expect("table");
    for (id, uri) in [
        ("mine-1", r#"["file:///work/live/a"]"#),
        ("parent-1", r#"["file:///work/live"]"#),
        ("child-1", r#"["file:///work/live/a/b"]"#),
        ("../evil", r#"["file:///work/live/a"]"#),
    ] {
        db.execute("INSERT INTO conversation_summaries VALUES (?1, ?2)", [id, uri]).expect("row");
    }
    std::fs::write(
        data.path().join("history.jsonl"),
        "{\"workspace\":\"/work/live/a\",\"conversationId\":\"mine-2\"}\n\
         {\"workspace\":\"/work/live\",\"conversationId\":\"parent-2\"}\n\
         {\"workspace\":\"/work/live/a\"}\n",
    )
    .expect("history");
    let ids = antigravity_conversations_in(data.path(), std::path::Path::new("/work/live/a"));
    assert_eq!(ids, vec!["mine-1".to_owned(), "mine-2".to_owned()]);
}

#[test]
fn an_unreadable_app_data_gives_no_ids() {
    let data = tempfile::tempdir().expect("data");
    let ids = antigravity_conversations_in(data.path(), std::path::Path::new("/work/live/a"));
    assert_eq!(ids.len(), 0);
}

#[test]
fn finds_only_codex_sessions_of_the_exact_folder() {
    let data = tempfile::tempdir().expect("data");
    let day = data.path().join("2026/12/25");
    std::fs::create_dir_all(&day).expect("day");
    for (id, cwd) in [("mine", "/work/live/a"), ("parent", "/work/live"), ("child", "/work/live/a/b")] {
        let line =
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"{cwd}\"}}}}\n");
        std::fs::write(day.join(format!("rollout-{id}.jsonl")), line).expect("rollout");
    }
    std::fs::write(day.join("rollout-broken.jsonl"), "no json\n").expect("broken");
    let ids = codex_sessions_in(data.path(), std::path::Path::new("/work/live/a"));
    assert_eq!(ids, vec!["mine".to_owned()]);
}

#[test]
fn an_open_code_start_takes_input_only_with_its_model() {
    let start = |line: &str| format!("┃  Ask anything… \"Fix broken tests\"\n┃\n┃{line}\n╹▀▀▀\n");
    assert!(!takes_input("\n \n"));
    assert!(!takes_input(&start("")));
    assert!(!takes_input(&start("  Build · No provider selected Connect a provider")));
    assert!(takes_input(&start("  Build · Some Model · low")));
    assert!(takes_input("another agent\n> \n"));
}
