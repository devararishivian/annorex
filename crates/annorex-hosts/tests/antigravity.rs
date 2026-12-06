//! Antigravity CLI conversations: the folder lookup and the transcript steps.
//! The step shapes come from a live `agy` 1.5.25 run (`transcript_full.jsonl`).

#![allow(clippy::expect_used, clippy::indexing_slicing, reason = "tests assert by panicking")]

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use annorex_hosts::antigravity::{
    HISTORY_FILE, SUMMARIES_DB, parse_messages, path_of_file_uri, sessions_for_cwd, transcript_path,
};
use annorex_hosts::{Host, Role};

const REPLY: &str = r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-06T10:08:00Z","content":"Done. I wrote the file."}"#;
const PROMPT: &str = r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-06T10:07:00Z","content":"<USER_REQUEST>\nWrite notes\n</USER_REQUEST>"}"#;

fn temp(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new().prefix(&format!("annorex-agy-{name}-")).tempdir().expect("temp dir")
}

fn canonical(dir: &tempfile::TempDir) -> PathBuf {
    std::fs::canonicalize(dir.path()).expect("canonical")
}

fn put_transcript(app: &Path, id: &str, text: &str, seconds: u64) -> PathBuf {
    let path = transcript_path(app, id);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
    std::fs::write(&path, text).expect("transcript");
    let time = UNIX_EPOCH + Duration::from_secs(seconds);
    std::fs::File::options().write(true).open(&path).expect("open").set_modified(time).expect("mtime");
    path
}

/// A summaries database with `(id, workspace_uri, parent)` rows. Without the parent column, `parent` is unused.
fn put_db(app: &Path, with_parent_column: bool, rows: &[(&str, &str, &str)]) {
    let db = rusqlite::Connection::open(app.join(SUMMARIES_DB)).expect("db");
    let columns = if with_parent_column { ", parent_conversation_id TEXT" } else { "" };
    db.execute_batch(&format!(
        "CREATE TABLE conversation_summaries (conversation_id TEXT, workspace_uris TEXT, status TEXT{columns});"
    ))
    .expect("table");
    for (id, uri, parent) in rows {
        let uris = serde_json::json!([uri]).to_string();
        if with_parent_column {
            db.execute(
                "INSERT INTO conversation_summaries VALUES (?1, ?2, 'done', ?3)",
                rusqlite::params![id, uris, parent],
            )
        } else {
            db.execute(
                "INSERT INTO conversation_summaries VALUES (?1, ?2, 'done')",
                rusqlite::params![id, uris],
            )
        }
        .expect("row");
    }
}

fn put_history(app: &Path, lines: &[(&str, &Path)]) {
    let mut text = String::new();
    for (id, workspace) in lines {
        text.push_str(
            &serde_json::json!({"workspace": workspace, "conversationId": id, "text": "hi"}).to_string(),
        );
        text.push('\n');
    }
    std::fs::write(app.join(HISTORY_FILE), text).expect("history");
}

fn uri(path: &Path) -> String {
    format!("file://{}", path.display())
}

fn ids(found: &[(PathBuf, SystemTime)]) -> Vec<String> {
    found
        .iter()
        .map(|(path, _)| {
            path.ancestors()
                .nth(3)
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .expect("id")
                .to_owned()
        })
        .collect()
}

fn both() -> String {
    format!("{PROMPT}\n{REPLY}\n")
}

#[test]
fn the_label_and_the_name_are_antigravity() {
    assert_eq!(Host::Antigravity.label(), "antigravity");
    assert_eq!(Host::Antigravity.display_name(), "Antigravity CLI");
}

#[test]
fn an_exact_folder_comes_before_a_parent_folder() {
    let app = temp("exact");
    let work = temp("exact-work");
    let cwd = canonical(&work).join("sub");
    std::fs::create_dir_all(&cwd).expect("cwd");
    put_transcript(app.path(), "parent", &both(), 900);
    put_transcript(app.path(), "exact", &both(), 100);
    put_db(app.path(), true, &[("parent", &uri(&canonical(&work)), ""), ("exact", &uri(&cwd), "")]);
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 5)), ["exact"]);
}

#[test]
fn a_parent_folder_is_the_fallback() {
    let app = temp("parent");
    let work = temp("parent-work");
    let root = canonical(&work);
    let cwd = root.join("deep").join("er");
    std::fs::create_dir_all(&cwd).expect("cwd");
    put_transcript(app.path(), "p", &both(), 10);
    put_db(app.path(), true, &[("p", &uri(&root), "")]);
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 5)), ["p"]);
    // A sibling with a shared name prefix is not a child.
    let sibling = PathBuf::from(format!("{}-other", root.display()));
    assert_eq!(sessions_for_cwd(app.path(), &sibling, 5), []);
}

#[test]
fn a_subagent_conversation_is_left_out() {
    let app = temp("sub");
    let work = temp("sub-work");
    let cwd = canonical(&work);
    put_transcript(app.path(), "main", &both(), 10);
    put_transcript(app.path(), "child", &both(), 20);
    put_db(app.path(), true, &[("main", &uri(&cwd), ""), ("child", &uri(&cwd), "main")]);
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 5)), ["main"]);
}

#[test]
fn a_database_without_the_parent_column_still_works() {
    let app = temp("noparent");
    let work = temp("noparent-work");
    let cwd = canonical(&work);
    put_transcript(app.path(), "a", &both(), 10);
    put_db(app.path(), false, &[("a", &uri(&cwd), "")]);
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 5)), ["a"]);
}

#[test]
fn a_missing_database_leaves_the_history_to_decide() {
    let app = temp("history");
    let work = temp("history-work");
    let cwd = canonical(&work);
    put_transcript(app.path(), "h", &both(), 10);
    put_transcript(app.path(), "other", &both(), 20);
    put_history(app.path(), &[("h", &cwd), ("other", Path::new("/somewhere/else"))]);
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 5)), ["h"]);
}

#[test]
fn an_unreadable_database_never_widens_the_choice() {
    let app = temp("broken");
    let work = temp("broken-work");
    let cwd = canonical(&work);
    std::fs::write(app.path().join(SUMMARIES_DB), "this is not a database").expect("junk");
    put_transcript(app.path(), "x", &both(), 10);
    assert_eq!(sessions_for_cwd(app.path(), &cwd, 5), []);
    put_history(app.path(), &[("x", &cwd)]);
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 5)), ["x"]);
}

#[test]
fn an_unsafe_id_is_skipped() {
    let app = temp("unsafe");
    let work = temp("unsafe-work");
    let cwd = canonical(&work);
    put_transcript(app.path(), "safe", &both(), 10);
    put_db(
        app.path(),
        true,
        &[("../safe", &uri(&cwd), ""), ("a/b", &uri(&cwd), ""), ("safe", &uri(&cwd), "")],
    );
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 5)), ["safe"]);
}

#[test]
fn the_newest_come_first_up_to_the_limit() {
    let app = temp("limit");
    let work = temp("limit-work");
    let cwd = canonical(&work);
    for (id, seconds) in [("old", 10), ("mid", 20), ("new", 30)] {
        put_transcript(app.path(), id, &both(), seconds);
    }
    put_db(app.path(), true, &[("old", &uri(&cwd), ""), ("mid", &uri(&cwd), ""), ("new", &uri(&cwd), "")]);
    put_history(app.path(), &[("new", &cwd)]);
    let found = sessions_for_cwd(app.path(), &cwd, 5);
    assert_eq!(ids(&found), ["new", "mid", "old"]);
    assert!(found[0].1 > found[1].1);
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 2)), ["new", "mid"]);
    assert_eq!(sessions_for_cwd(app.path(), &cwd, 0), []);
}

#[test]
fn a_conversation_without_a_reply_is_skipped() {
    let app = temp("noreply");
    let work = temp("noreply-work");
    let cwd = canonical(&work);
    put_transcript(app.path(), "empty", &format!("{PROMPT}\n"), 50);
    put_transcript(app.path(), "full", &both(), 10);
    put_db(
        app.path(),
        true,
        &[("empty", &uri(&cwd), ""), ("full", &uri(&cwd), ""), ("missing", &uri(&cwd), "")],
    );
    assert_eq!(ids(&sessions_for_cwd(app.path(), &cwd, 5)), ["full"]);
}

#[test]
fn parse_messages_reads_replies_and_prompts_newest_first() {
    let messages = parse_messages(&both(), 5);
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].role, Role::Assistant);
    assert_eq!(messages[0].text, "Done. I wrote the file.");
    assert_eq!(messages[0].id, "3");
    assert_eq!(messages[0].at.as_deref(), Some("2026-12-06T10:08:00Z"));
    assert_eq!(messages[1].role, Role::Human);
    assert!(messages[1].text.contains("Write notes"));
}

#[test]
fn a_step_with_only_tool_calls_is_not_a_reply() {
    let tools = r#"{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"write_file","args":{"Path":"/abs/notes.md","Content":"x","Overwrite":true}}]}"#;
    let result = r#"{"step_index":2,"type":"GENERIC","status":"DONE","content":"Created file."}"#;
    let jsonl = format!("{PROMPT}\n{tools}\n{result}\n{REPLY}\n");
    let messages = parse_messages(&jsonl, 5);
    let replies: Vec<_> = messages.iter().filter(|m| m.role == Role::Assistant).collect();
    assert_eq!(replies.len(), 1);
    assert_eq!(replies[0].text, "Done. I wrote the file.");
    assert!(messages.iter().all(|m| m.text != "Created file."));
    let only_tools = parse_messages(&format!("{PROMPT}\n{tools}\n"), 5);
    assert!(only_tools.iter().all(|m| m.role == Role::Human));
}

#[test]
fn a_step_with_text_and_tool_calls_is_a_reply() {
    let both_in_one = r#"{"step_index":1,"type":"PLANNER_RESPONSE","status":"DONE","content":"I will write it.","tool_calls":[{"name":"write_file","args":{"Path":"/abs/notes.md"}}]}"#;
    let messages = parse_messages(&format!("{PROMPT}\n{both_in_one}\n"), 5);
    assert!(messages.iter().any(|m| m.role == Role::Assistant && m.text == "I will write it."));
}

#[test]
fn a_cut_last_line_is_skipped_and_n_counts_replies() {
    let older = r#"{"step_index":1,"type":"PLANNER_RESPONSE","content":"first reply"}"#;
    let jsonl = format!("{older}\n{PROMPT}\n{REPLY}\n{{\"step_index\":4,\"type\":\"PLANNER_RESP");
    let messages = parse_messages(&jsonl, 1);
    assert_eq!(messages.first().map(|m| m.text.as_str()), Some("Done. I wrote the file."));
    assert!(messages.iter().all(|m| m.text != "first reply"));
    assert!(parse_messages(&jsonl, 2).iter().any(|m| m.text == "first reply"));
}

#[test]
fn a_file_uri_is_decoded_to_a_local_path() {
    assert_eq!(path_of_file_uri("file:///w/a%20b").as_deref(), Some("/w/a b"));
    assert_eq!(path_of_file_uri("file://localhost/w").as_deref(), Some("/w"));
    assert_eq!(path_of_file_uri("file:///C:/w").as_deref(), Some("C:/w"));
    assert_eq!(path_of_file_uri("file:///c%3A/w").as_deref(), Some("c:/w"));
    assert_eq!(path_of_file_uri("file://host/w"), None);
    assert_eq!(path_of_file_uri("https://x/w"), None);
}
