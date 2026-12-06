//! The files that Antigravity CLI changed: the `Path` of its `write_file` and `edit_file` calls.
//!
//! This is the Codex rule. A file that a shell command (`run_command`) changes has no path in
//! the transcript, so it is not listed. Antigravity CLI has no file-delete tool [live]: the
//! tool list holds only the names that a real transcript showed.
//!
//! A `PLANNER_RESPONSE` step holds the calls. The result of each call is the next `GENERIC`
//! step, in the order of the calls. A failed call is a `GENERIC` step with status `ERROR`, and
//! it does not count. A call with no result does not count.

use std::collections::VecDeque;

use serde_json::Value;

use crate::changes::{Changed, Event, collect};

/// The tools that change a file. Each has the file in `args.Path`.
const FILE_TOOLS: [&str; 2] = ["write_file", "edit_file"];

/// The files changed in the last `turns` turns of the human, newest first.
pub fn parse_changed(jsonl: &str, turns: usize) -> Vec<Changed> {
    let mut events = Vec::new();
    // The ids of the calls that wait for a result, in order. `None` is a call that does not count.
    let mut pending: VecDeque<Option<String>> = VecDeque::new();
    for (n, line) in jsonl.lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).enumerate() {
        match line.get("type").and_then(Value::as_str) {
            Some("USER_INPUT") => {
                // A new prompt cannot get the results of an older turn. Drop calls that never got one.
                pending.clear();
                events.push(Event::Prompt);
            }
            Some("PLANNER_RESPONSE") => {
                let calls = line.get("tool_calls").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
                for (i, call) in calls.iter().enumerate() {
                    let id = file_path(call).map(|path| {
                        let id = format!("{n}:{i}");
                        events.push(Event::Call { id: id.clone(), path });
                        id
                    });
                    pending.push_back(id);
                }
            }
            Some("GENERIC") => {
                if let Some(id) = pending.pop_front().flatten() {
                    let ok = line.get("status").and_then(Value::as_str) == Some("DONE");
                    events.push(Event::Result { id, ok });
                }
            }
            _ => {}
        }
    }
    collect(events, turns)
}

/// The `Path` of a call to a file tool.
fn file_path(call: &Value) -> Option<String> {
    let name = call.get("name").and_then(Value::as_str)?;
    if !FILE_TOOLS.contains(&name) {
        return None;
    }
    call.get("args")?.get("Path").and_then(Value::as_str).map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIVE: &str = include_str!("../tests/fixtures/antigravity/changes.jsonl");

    fn prompt() -> String {
        r#"{"type":"USER_INPUT","status":"DONE","content":"p"}"#.to_owned()
    }
    fn calls(list: &[(&str, &str)]) -> String {
        let calls: Vec<String> =
            list.iter().map(|(n, p)| format!(r#"{{"name":"{n}","args":{{"Path":"{p}"}}}}"#)).collect();
        format!(r#"{{"type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{}]}}"#, calls.join(","))
    }
    fn result(status: &str) -> String {
        format!(r#"{{"type":"GENERIC","status":"{status}","content":"r"}}"#)
    }
    fn run(lines: &[String], turns: usize) -> Vec<String> {
        parse_changed(&lines.join("\n"), turns).into_iter().map(|c| c.path).collect()
    }

    #[test]
    fn live_transcript_lists_each_file_once_newest_first() {
        // The failed edit and the shell command add nothing. The write and the edits give one file.
        let got: Vec<String> = parse_changed(LIVE, 2).into_iter().map(|c| c.path).collect();
        assert_eq!(got, ["/w/tmp.txt", "/w/notes.md"]);
    }

    #[test]
    fn failed_call_is_not_listed() {
        let lines = [prompt(), calls(&[("edit_file", "/w/a.md")]), result("ERROR")];
        assert_eq!(run(&lines, 1), Vec::<String>::new());
    }

    #[test]
    fn a_call_with_no_result_is_not_listed() {
        let lines = [prompt(), calls(&[("write_file", "/w/a.md")])];
        assert_eq!(run(&lines, 1), Vec::<String>::new());
    }

    #[test]
    fn a_call_with_no_result_does_not_shift_a_later_turn() {
        let lines = [
            prompt(),
            calls(&[("write_file", "/w/a.md")]),
            prompt(),
            calls(&[("run_command", "/w/x")]),
            result("DONE"),
            calls(&[("edit_file", "/w/b.md")]),
            result("ERROR"),
        ];
        assert_eq!(run(&lines, 2), Vec::<String>::new());
    }

    #[test]
    fn a_reply_with_text_and_calls_counts_its_paths() {
        let line = r#"{"type":"PLANNER_RESPONSE","status":"DONE","content":"done","tool_calls":[{"name":"write_file","args":{"Path":"/w/a.md"}}]}"#;
        let lines = [prompt(), line.to_owned(), result("DONE")];
        assert_eq!(run(&lines, 1), ["/w/a.md"]);
    }

    #[test]
    fn shell_commands_are_not_listed() {
        let lines = [prompt(), calls(&[("run_command", "/w/a.md")]), result("DONE")];
        assert_eq!(run(&lines, 1), Vec::<String>::new());
    }

    #[test]
    fn results_match_calls_in_order() {
        let lines = [
            prompt(),
            calls(&[("run_command", "/w/x"), ("write_file", "/w/ok.md"), ("edit_file", "/w/bad.md")]),
            result("DONE"),
            result("DONE"),
            result("ERROR"),
        ];
        assert_eq!(run(&lines, 1), ["/w/ok.md"]);
    }

    #[test]
    fn limits_to_the_last_turns() {
        let lines = [
            prompt(),
            calls(&[("write_file", "/w/old.md")]),
            result("DONE"),
            prompt(),
            calls(&[("write_file", "/w/new.md")]),
            result("DONE"),
        ];
        assert_eq!(run(&lines, 1), ["/w/new.md"]);
        assert_eq!(run(&lines, 2), ["/w/new.md", "/w/old.md"]);
    }

    #[test]
    fn skips_an_invalid_line() {
        let lines = ["{".to_owned(), prompt(), calls(&[("write_file", "/w/a.md")]), result("DONE")];
        assert_eq!(run(&lines, 1), ["/w/a.md"]);
    }
}
