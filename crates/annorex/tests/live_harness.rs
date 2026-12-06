//! Tests of the live harness helpers. They make no model call and need no Rex.

#![allow(clippy::expect_used, reason = "a test panics to fail")]

mod common;

use common::{antigravity_conversations_in, unwrap_antigravity_prompt};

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
