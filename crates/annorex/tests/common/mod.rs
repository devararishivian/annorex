//! Helpers of the live tests: the Rex session, the agents, and the cleanup.
//!
//! The model of each agent comes from an environment variable (see `live_model`). Without it, the
//! agent uses its own default model. The cleanup removes the Rex session, the
//! temporary directories, and the sessions that the agents stored for those directories, also
//! when a test fails.
//!
//! The live tests start the agents in subfolders of `LIVE_ROOT`. Claude Code trusts that folder
//! once, and the trust covers new subfolders. The harness accepts the trust dialog of the root
//! itself on the first run. No human step is needed.

#![allow(
    dead_code,
    clippy::expect_used,
    clippy::print_stderr,
    clippy::indexing_slicing,
    reason = "each live test uses a part of the helpers; a live test reports by printing and asserts by panicking"
)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use annorex::agent::Agent;
use annorex::replies::{Source, candidates, load_replies, process_table};
use annorex::rex::{Rex, SystemRunner};
use annorex_hosts::antigravity;
use annorex_hosts::claude;
use annorex_hosts::codex;
use annorex_hosts::pi;
use annorex_hosts::roots::Roots;
use annorex_hosts::{Role, opencode};

/// The environment variables that give the model of each agent in the live tests.
pub(crate) const CLAUDE_MODEL_VAR: &str = "ANNOREX_LIVE_CLAUDE_MODEL";
pub(crate) const PI_MODEL_VAR: &str = "ANNOREX_LIVE_PI_MODEL";
pub(crate) const OPENCODE_MODEL_VAR: &str = "ANNOREX_LIVE_OPENCODE_MODEL";
pub(crate) const ANTIGRAVITY_MODEL_VAR: &str = "ANNOREX_LIVE_ANTIGRAVITY_MODEL";
pub(crate) const CODEX_MODEL_VAR: &str = "ANNOREX_LIVE_CODEX_MODEL";
/// The environment variables that give the effort of an agent. The model names of the other agents can hold the
/// effort: `OpenCode` reads `PROVIDER/MODEL#VARIANT`, and Pi reads `PROVIDER/MODEL:LEVEL`.
const CLAUDE_EFFORT_VAR: &str = "ANNOREX_LIVE_CLAUDE_EFFORT";
const CODEX_EFFORT_VAR: &str = "ANNOREX_LIVE_CODEX_EFFORT";

/// The model of an agent from the environment variable `var`. `None` when the variable is not set
/// or empty: then the agent uses its own default model.
pub(crate) fn live_model(var: &str) -> Option<String> {
    std::env::var(var).ok().filter(|model| !model.trim().is_empty())
}

/// The arguments that choose the model of an agent: `--model MODEL`, or nothing.
fn model_args(var: &str) -> Vec<String> {
    live_model(var).map(|model| vec!["--model".to_owned(), model]).unwrap_or_default()
}

/// The command that starts Claude Code with the model and the effort from the environment.
fn claude_command() -> Vec<String> {
    let effort = live_model(CLAUDE_EFFORT_VAR).map(|effort| vec!["--effort".to_owned(), effort]);
    [vec!["claude".to_owned()], model_args(CLAUDE_MODEL_VAR), effort.unwrap_or_default()].concat()
}

/// The command that starts Codex CLI. The trust of `cwd` holds for this run only, and Codex CLI writes no trust.
fn codex_command(cwd: &Path) -> Vec<String> {
    let folder = serde_json::Value::from(cwd.to_string_lossy());
    let mut settings = vec![
        format!("projects={{{folder}={{trust_level=\"trusted\"}}}}"),
        // Else the start can stop at a question about a newer version.
        "check_for_update_on_startup=false".to_owned(),
    ];
    settings.extend(live_model(CODEX_EFFORT_VAR).map(|effort| format!("model_reasoning_effort={effort}")));
    let settings = settings.into_iter().flat_map(|setting| ["-c".to_owned(), setting]);
    ["codex".to_owned()].into_iter().chain(model_args(CODEX_MODEL_VAR)).chain(settings).collect()
}

/// The text of `opencode.json` for a live test: the model from the environment, if set.
fn opencode_config() -> String {
    let schema = r#""$schema":"https://opencode.ai/config.json""#;
    match live_model(OPENCODE_MODEL_VAR) {
        Some(model) => format!("{{{schema},\"model\":{}}}", serde_json::Value::String(model)),
        None => format!("{{{schema}}}"),
    }
}
/// The folder that holds every agent folder of the live tests. It uses the real path, because
/// `/tmp` is a link and Claude Code keys the trust on the real path.
pub(crate) const LIVE_ROOT: &str = "/private/tmp/annorex-live";
pub(crate) const ARRIVAL_TIMEOUT: Duration = Duration::from_secs(120);

/// True when `ANNOREX_LIVE=1`. Else the test prints that it is skipped.
pub(crate) fn live_enabled() -> bool {
    let enabled = std::env::var_os("ANNOREX_LIVE").is_some_and(|value| value == "1");
    if !enabled {
        eprintln!("ANNOREX_LIVE is not 1: skipped");
    }
    enabled
}

pub(crate) struct LiveAgent {
    pub agent: Agent,
    pub block: String,
    pub cwd: PathBuf,
}

/// Removes everything the test made, also when the test fails.
pub(crate) struct Cleanup {
    pub session: Option<String>,
    pub agents: Vec<(Agent, PathBuf)>,
    pub roots: Roots,
    pub dirs: Vec<tempfile::TempDir>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(session) = &self.session {
            let _ = Command::new("rex")
                .args(["kill", session])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        for (agent, cwd) in &self.agents {
            match agent {
                Agent::ClaudeCode => {
                    let dir = self.roots.claude_config().join("projects").join(claude::project_slug(cwd));
                    let _ = std::fs::remove_dir_all(dir);
                }
                Agent::Pi => {
                    let _ = std::fs::remove_dir_all(self.roots.pi_sessions().join(pi::encoded_dir(cwd)));
                }
                Agent::Antigravity => {
                    let ids = antigravity_conversations_in(&self.roots.antigravity_app_data(), cwd);
                    if !ids.is_empty() {
                        let _ = Command::new("agy")
                            .args(["conversations", "clean", "--yes"])
                            .args(&ids)
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                        // `clean` removes the conversation but leaves its `brain` folder [live].
                        // The ids are safe path parts of this test folder only.
                        for id in &ids {
                            let _ = std::fs::remove_dir_all(
                                self.roots.antigravity_app_data().join("brain").join(id),
                            );
                        }
                    }
                }
                Agent::Codex => {
                    for id in codex_sessions_in(&self.roots.codex_sessions(), cwd) {
                        let _ = Command::new("codex")
                            .args(["delete", "--force", &id])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                }
                // The live harness does not start OhMyPi: no session to remove.
                Agent::OhMyPi => {}
                Agent::OpenCode => {
                    for id in opencode_sessions_in(&self.roots, cwd) {
                        let _ = Command::new("opencode")
                            .args(["session", "delete", &id])
                            .current_dir(cwd)
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                }
            }
        }
    }
}

/// The ids of the `OpenCode` sessions whose directory is exactly `cwd`. An exact match only:
/// the cleanup must never delete a session of the user.
pub(crate) fn opencode_sessions_in(roots: &Roots, cwd: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    let dir = cwd.to_string_lossy().into_owned();
    for db in roots.opencode_databases() {
        let Ok(connection) =
            rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        else {
            continue;
        };
        for table in ["session", "session_v2"] {
            let sql = format!("SELECT id FROM {table} WHERE directory = ?1");
            let Ok(mut statement) = connection.prepare(&sql) else { continue };
            if let Ok(rows) = statement.query_map([&dir], |row| row.get::<_, String>(0)) {
                ids.extend(rows.filter_map(Result::ok));
            }
        }
    }
    ids
}

/// The ids of the Codex CLI sessions whose folder is exactly `cwd`, from the first line of each rollout of the last
/// day. An exact match only: the cleanup must never delete a session of the user.
pub(crate) fn codex_sessions_in(sessions: &Path, cwd: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    let mut dirs = vec![sessions.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).into_iter().flatten().filter_map(Result::ok) {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                dirs.push(entry.path());
                continue;
            }
            let is_new = entry
                .metadata()
                .and_then(|data| data.modified())
                .is_ok_and(|time| time.elapsed().is_ok_and(|age| age < Duration::from_hours(24)));
            let is_rollout = entry.path().extension().is_some_and(|extension| extension == "jsonl");
            if !kind.is_file() || !is_new || !is_rollout {
                continue;
            }
            let mut line = String::new();
            let read = std::fs::File::open(entry.path())
                .and_then(|file| std::io::BufRead::read_line(&mut std::io::BufReader::new(file), &mut line));
            let Ok(meta) = serde_json::from_str::<serde_json::Value>(&line) else { continue };
            if read.is_ok() && meta["payload"]["cwd"].as_str().map(Path::new) == Some(cwd) {
                ids.extend(meta["payload"]["id"].as_str().map(str::to_owned));
            }
        }
    }
    ids
}

/// The ids of the Antigravity CLI conversations whose folder is exactly `cwd`, from the summaries
/// database and the prompt history (both read-only). An exact match only, never a parent folder:
/// the cleanup must never remove a conversation of the user.
pub(crate) fn antigravity_conversations_in(app_data: &Path, cwd: &Path) -> Vec<String> {
    let mut wanted = vec![cwd.to_string_lossy().trim_end_matches('/').to_owned()];
    if let Ok(real) = std::fs::canonicalize(cwd) {
        wanted.push(real.to_string_lossy().trim_end_matches('/').to_owned());
    }
    let is_wanted = |path: &str| wanted.iter().any(|w| w == path.trim_end_matches('/'));
    let mut ids: Vec<String> = Vec::new();
    if let Ok(connection) = rusqlite::Connection::open_with_flags(
        app_data.join(antigravity::SUMMARIES_DB),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    ) && let Ok(mut statement) =
        connection.prepare("SELECT conversation_id, workspace_uris FROM conversation_summaries")
        && let Ok(rows) = statement
            .query_map([], |row| Ok((row.get::<_, Option<String>>(0)?, row.get::<_, Option<String>>(1)?)))
    {
        for (id, uris) in rows.filter_map(Result::ok) {
            let (Some(id), Some(uris)) = (id, uris) else { continue };
            let Ok(serde_json::Value::Array(uris)) = serde_json::from_str::<serde_json::Value>(&uris) else {
                continue;
            };
            if uris
                .iter()
                .filter_map(|u| u.as_str())
                .filter_map(antigravity::path_of_file_uri)
                .any(|p| is_wanted(&p))
            {
                ids.push(id);
            }
        }
    }
    if let Ok(text) = std::fs::read_to_string(app_data.join(antigravity::HISTORY_FILE)) {
        for line in text.lines() {
            let Ok(entry) = serde_json::from_str::<serde_json::Value>(line.trim()) else { continue };
            let (Some(id), Some(workspace)) = (
                entry.get("conversationId").and_then(serde_json::Value::as_str),
                entry.get("workspace").and_then(serde_json::Value::as_str),
            ) else {
                continue;
            };
            if is_wanted(workspace) {
                ids.push(id.to_owned());
            }
        }
    }
    ids.retain(|id| !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
    ids.sort();
    ids.dedup();
    ids
}

/// The prompt that the user typed, from an Antigravity CLI `USER_INPUT` step: the text between
/// `<USER_REQUEST>` and `</USER_REQUEST>`, else the whole text.
pub(crate) fn unwrap_antigravity_prompt(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("<USER_REQUEST>") else { return trimmed };
    rest.split_once("</USER_REQUEST>").map_or(rest, |(inner, _)| inner).trim()
}

pub(crate) fn log(start: Instant, text: &str) {
    eprintln!("[{:>6.1}s] {}", start.elapsed().as_secs_f64(), text.replace('\n', " / "));
}

pub(crate) fn rex_json(args: &[&str]) -> serde_json::Value {
    let output = Command::new("rex").args(args).output().expect("rex runs");
    assert!(output.status.success(), "rex {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    serde_json::from_slice(&output.stdout).expect("rex JSON")
}

pub(crate) fn capture(session: &str, block: &str) -> String {
    let output = Command::new("rex")
        .args(["capture", "-s", session, "-b", block, "--trim"])
        .output()
        .expect("capture");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// `annorex deliver`: the exit code.
pub(crate) fn deliver(session: &str, block: &str, payload: &str) -> Option<i32> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_annorex"))
        .args(["deliver", "--session", session, "--target", block])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("annorex starts");
    std::io::Write::write_all(&mut child.stdin.take().expect("stdin"), payload.as_bytes()).expect("payload");
    let output = child.wait_with_output().expect("annorex ends");
    if !output.status.success() {
        eprintln!("    annorex stderr: {}", String::from_utf8_lossy(&output.stderr).trim());
    }
    output.status.code()
}

pub(crate) fn state(rex: &Rex<SystemRunner>, block: &str) -> Option<String> {
    rex.program_status(block).ok()?.root().map(|root| root.state.clone())
}

pub(crate) fn wait_until<T>(timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    let end = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return Some(value);
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

pub(crate) fn wait_for_state(
    rex: &Rex<SystemRunner>,
    block: &str,
    wanted: &[&str],
    timeout: Duration,
) -> Option<String> {
    wait_until(timeout, || state(rex, block).filter(|s| wanted.contains(&s.as_str())))
}

/// Wait until a new agent is ready for the first prompt: it is idle, its input is ready, and its screen stays the same
/// for one second. False when this does not happen. An agent whose screen never rests is ready after 15 seconds.
pub(crate) fn wait_ready(rex: &Rex<SystemRunner>, block: &str) -> bool {
    if wait_for_state(rex, block, &["idle", "done"], Duration::from_secs(60)).is_none() {
        return false;
    }
    let mut last = (String::new(), Instant::now());
    let _ = wait_until(Duration::from_secs(15), || {
        let screen = capture(rex.session(), block);
        if screen != last.0 || !takes_input(&screen) {
            last = (screen, Instant::now());
        }
        (last.1.elapsed() >= Duration::from_secs(1)).then_some(())
    });
    takes_input(&last.0)
}

/// False for an empty screen, and for `OpenCode` before it loaded its models. It is idle then and takes a paste, but it
/// drops the Enter key [src, `submitInner` of `OpenCode` 2.6.7]. Its prompt box shows `AGENT · MODEL` when the models are
/// there. Before that, the box shows no such line or `No provider selected`.
pub(crate) fn takes_input(screen: &str) -> bool {
    if screen.trim().is_empty() || screen.contains("No provider selected") {
        return false;
    }
    let is_open_code_start = screen.contains("Ask anything…");
    !is_open_code_start
        || screen.lines().any(|line| line.trim_start().starts_with('┃') && line.contains(" · "))
}

/// The newest reply in the transcript of the agent, found the same way as the viewer finds it.
pub(crate) fn newest_reply(rex: &Rex<SystemRunner>, roots: &Roots, live: &LiveAgent) -> Option<String> {
    let process = rex.process(&live.block).ok()?;
    let source = Source::from_process(live.agent, &process)?;
    let table = process_table().ok()?;
    let found = candidates(&source, roots, &table).ok()?;
    let replies = load_replies(&found.first()?.session).ok()?;
    replies.into_iter().next().map(|reply| reply.text)
}

/// Wait until the newest reply contains `wanted` and the agent is idle. The state alone is not enough: directly after
/// a prompt, it can still be the idle state from before the prompt.
pub(crate) fn wait_for_reply(rex: &Rex<SystemRunner>, roots: &Roots, live: &LiveAgent, wanted: &str) -> bool {
    let replied = wait_until(ARRIVAL_TIMEOUT, || {
        newest_reply(rex, roots, live).filter(|text| text.contains(wanted)).map(drop)
    });
    replied.is_some() && wait_for_state(rex, &live.block, &["idle", "done"], ARRIVAL_TIMEOUT).is_some()
}

/// Makes a folder for an agent under `LIVE_ROOT`. The root is made when it is missing.
pub(crate) fn live_tempdir(prefix: &str) -> tempfile::TempDir {
    std::fs::create_dir_all(LIVE_ROOT).expect("live root");
    tempfile::Builder::new().prefix(prefix).tempdir_in(LIVE_ROOT).expect("temp dir")
}

/// True when Claude Code records the trust of `LIVE_ROOT` in `~/.claude.json`. Read-only.
fn live_root_trusted() -> bool {
    let Some(home) = std::env::var_os("HOME") else { return false };
    let Ok(text) = std::fs::read_to_string(Path::new(&home).join(".claude.json")) else { return false };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else { return false };
    json["projects"][LIVE_ROOT]["hasTrustDialogAccepted"].as_bool() == Some(true)
}

/// Makes Claude Code trust `LIVE_ROOT`. It does nothing when the trust exists. Else it starts
/// Claude Code in a pane of the session, accepts the dialog, waits until Claude Code writes the
/// flag, and closes the pane. The tests never write `~/.claude.json`.
pub(crate) fn trust_live_root(rex: &Rex<SystemRunner>, session: &str, anchor_block: &str) {
    std::fs::create_dir_all(LIVE_ROOT).expect("live root");
    if live_root_trusted() {
        return;
    }
    let mut args: Vec<String> = [
        "split",
        "-s",
        session,
        "-b",
        anchor_block,
        "-c",
        LIVE_ROOT,
        "--focus=false",
        "--json",
        "--",
        "claude",
    ]
    .map(String::from)
    .to_vec();
    args.extend(claude_command().into_iter().skip(1));
    let split = rex_json(&args.iter().map(String::as_str).collect::<Vec<_>>());
    let block = split["block_ids"][0].as_str().expect("block id").to_owned();
    let shown = wait_until(Duration::from_secs(30), || {
        if state(rex, &block).is_some() {
            return Some(false);
        }
        capture(session, &block).contains("trust this folder").then_some(true)
    });
    if shown == Some(true) {
        rex.write(&block, "\x1b[B").expect("down");
        std::thread::sleep(Duration::from_millis(300));
        rex.write(&block, "\r").expect("enter");
    }
    // Claude Code starts without a dialog when a parent folder is trusted: nothing to write then.
    let trusted = if shown == Some(false) {
        Some(())
    } else {
        wait_until(Duration::from_secs(30), || live_root_trusted().then_some(()))
    };
    let pane = capture(session, &block);
    // Closing: leave Claude Code. The pane ends with its command. Wait until the pane is gone.
    let _ = rex.write(&block, "\x1b");
    let _ = rex.write(&block, "/exit\r");
    let _ = wait_until(Duration::from_secs(10), || state(rex, &block).is_none().then_some(()));
    assert!(
        trusted.is_some(),
        "Claude Code did not trust {LIVE_ROOT} within 30 s. Check the trust dialog text in the pane capture.\n{pane}"
    );
}

/// The agents of the live tests. Antigravity CLI and Codex CLI need their model variable.
pub(crate) fn live_agents() -> Vec<Agent> {
    let mut kinds = vec![Agent::ClaudeCode, Agent::Pi, Agent::OpenCode];
    for (agent, var) in [(Agent::Antigravity, ANTIGRAVITY_MODEL_VAR), (Agent::Codex, CODEX_MODEL_VAR)] {
        if live_model(var).is_some() {
            kinds.push(agent);
        } else {
            eprintln!("{var} is not set: the cases of {} are skipped", agent.host().display_name());
        }
    }
    kinds
}

/// Run `test` for each live agent at the same time. Each run makes its own Rex session, folders, and cleanup, so
/// no agent waits for another one. `test` gives its failures. A panic of one run is a failure of that agent only.
pub(crate) fn for_each_agent(title: &str, test: impl Fn(&[Agent]) -> Vec<String> + Sync) {
    let test = &test;
    let failures: Vec<String> = std::thread::scope(|scope| {
        let runs: Vec<_> =
            live_agents().into_iter().map(|agent| (agent, scope.spawn(move || test(&[agent])))).collect();
        runs.into_iter()
            .flat_map(|(agent, run)| {
                run.join().unwrap_or_else(|_| vec![format!("{}: the test panicked", agent.status_app())])
            })
            .collect()
    });
    assert!(failures.is_empty(), "{title} failures:\n{}", failures.join("\n"));
}

/// Start `kinds` in the panes of one new Rex session.
pub(crate) fn start_agents(
    start: Instant,
    cleanup: &mut Cleanup,
    kinds: &[Agent],
) -> (String, Vec<LiveAgent>) {
    let mut dirs = Vec::new();
    for &agent in kinds {
        let dir = live_tempdir("annorex-live-");
        let cwd = dir.path().canonicalize().expect("canonical dir");
        cleanup.agents.push((agent, cwd.clone()));
        dirs.push((agent, cwd));
        cleanup.dirs.push(dir);
    }
    let command = |agent: Agent, cwd: &Path| -> Vec<String> {
        match agent {
            Agent::ClaudeCode => claude_command(),
            Agent::Pi => [vec!["pi".into()], model_args(PI_MODEL_VAR)].concat(),
            Agent::Codex => codex_command(cwd),
            Agent::Antigravity => {
                let settings = serde_json::json!({ "trustedWorkspaces": [cwd.to_string_lossy()] });
                [
                    vec!["agy".into(), "--settings".into(), settings.to_string()],
                    model_args(ANTIGRAVITY_MODEL_VAR),
                ]
                .concat()
            }
            Agent::OhMyPi => vec!["omp".into()],
            Agent::OpenCode => {
                std::fs::write(cwd.join("opencode.json"), opencode_config()).expect("opencode.json");
                vec!["opencode".into()]
            }
        }
    };
    let (first_agent, first_cwd) = dirs[0].clone();
    let cwd_text = first_cwd.to_string_lossy().into_owned();
    let mut args: Vec<String> =
        ["new", "annorex-live", "--json", "-c", &cwd_text, "--"].map(String::from).to_vec();
    args.extend(command(first_agent, &first_cwd));
    let created = rex_json(&args.iter().map(String::as_str).collect::<Vec<_>>());
    let session = created["session_id"].as_str().expect("session id").to_owned();
    cleanup.session = Some(session.clone());
    let anchor = created["initial_windows"][0]["block_ids"][0].as_str().expect("block id").to_owned();
    let rex = Rex::discover_with(|key| std::env::var_os(key), Some(session.clone())).expect("rex");
    if kinds.contains(&Agent::ClaudeCode) {
        trust_live_root(&rex, &session, &anchor);
    }
    let mut agents = vec![LiveAgent { agent: first_agent, block: anchor.clone(), cwd: first_cwd }];
    for (agent, cwd) in dirs.into_iter().skip(1) {
        let cwd_text = cwd.to_string_lossy().into_owned();
        let mut args: Vec<String> =
            ["split", "-s", &session, "-b", &anchor, "-c", &cwd_text, "--focus=false", "--json", "--"]
                .map(String::from)
                .to_vec();
        args.extend(command(agent, &cwd));
        let split = rex_json(&args.iter().map(String::as_str).collect::<Vec<_>>());
        let block = split["block_ids"][0].as_str().expect("block id").to_owned();
        agents.push(LiveAgent { agent, block, cwd });
    }
    log(start, &format!("started session {session}"));
    (session, agents)
}

/// Claude Code asks whether to trust a new folder. The dialog has no status record, so
/// accept it here: Down selects "Yes, I trust this folder".
pub(crate) fn accept_claude_trust(rex: &Rex<SystemRunner>, session: &str, live: &LiveAgent) {
    let shown = wait_until(Duration::from_secs(30), || {
        if state(rex, &live.block).is_some() {
            return Some(false);
        }
        capture(session, &live.block).contains("trust this folder").then_some(true)
    });
    if shown == Some(true) {
        rex.write(&live.block, "\x1b[B").expect("down");
        std::thread::sleep(Duration::from_millis(300));
        rex.write(&live.block, "\r").expect("enter");
    }
}

/// The human messages of the agent's transcript, oldest last.
pub(crate) fn human_messages(rex: &Rex<SystemRunner>, roots: &Roots, live: &LiveAgent) -> Vec<String> {
    let messages = match live.agent {
        Agent::ClaudeCode => {
            let Some(pid) = rex.process(&live.block).ok().and_then(|p| p.foreground).map(|fg| fg.pid) else {
                return Vec::new();
            };
            let ps = Command::new("ps").args(["-eo", "pid=,ppid="]).output().expect("ps");
            let table = claude::parse_ps(&String::from_utf8_lossy(&ps.stdout));
            let config = roots.claude_config();
            let found = claude::find_transcript(
                &config.join("sessions"),
                &config.join("projects"),
                &live.cwd,
                &table,
                pid,
            );
            found
                .and_then(|(path, _)| std::fs::read_to_string(path).ok())
                .map(|text| claude::parse_messages(&text, 1000))
                .unwrap_or_default()
        }
        Agent::Pi => pi::find_transcript(&roots.pi_sessions(), &live.cwd)
            .and_then(|path| std::fs::read_to_string(path).ok())
            .map(|text| pi::parse_messages(&text, 1000))
            .unwrap_or_default(),
        Agent::Codex => codex::sessions_for_cwd(&roots.codex_sessions(), &live.cwd, 1)
            .into_iter()
            .next()
            .and_then(|(path, _)| std::fs::read_to_string(path).ok())
            .map(|text| codex::parse_messages(&text, 1000))
            .unwrap_or_default(),
        Agent::Antigravity => antigravity::sessions_for_cwd(&roots.antigravity_app_data(), &live.cwd, 1)
            .into_iter()
            .next()
            .and_then(|(path, _)| std::fs::read_to_string(path).ok())
            .map(|text| antigravity::parse_messages(&text, 1000))
            .unwrap_or_default()
            .into_iter()
            .map(|message| annorex_hosts::Message {
                text: unwrap_antigravity_prompt(&message.text).to_owned(),
                ..message
            })
            .collect(),
        Agent::OhMyPi => Vec::new(),
        Agent::OpenCode => roots
            .opencode_databases()
            .iter()
            .find_map(|db| {
                // Only the exact folder: `find_session` can also give a session of a parent folder.
                let found = opencode::sessions_for_cwd(db, &live.cwd, 1).ok()?.into_iter().next()?;
                opencode::messages_for_session(db, &found.id, found.schema, 1000).ok()
            })
            .unwrap_or_default(),
    };
    messages.into_iter().filter(|message| message.role == Role::Human).map(|message| message.text).collect()
}

/// Claude Code 2.1.319 stores a bracketed paste as `<pasted_content id="ID">TEXT</pasted_content id="ID">`
/// [live, 2026-11-09]. Compare the text inside the wrapper.
pub(crate) fn unwrap_paste(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("<pasted_content id=\"") else { return trimmed };
    let Some(open_end) = rest.find("\">") else { return trimmed };
    let inner = &rest[open_end + 2..];
    let Some(close) = inner.rfind("</pasted_content") else { return trimmed };
    inner[..close].trim()
}

const BIN: &str = env!("CARGO_BIN_EXE_annorex");

/// A shell script that runs the built binary with private state and config directories. With
/// `path`, the viewer sees only that directory in `PATH` (the clipboard experiment).
pub(crate) fn write_wrapper(
    dir: &Path,
    name: &str,
    state: &Path,
    config: &Path,
    path: Option<&Path>,
) -> PathBuf {
    let path_line = path.map_or_else(String::new, |path| format!("export PATH='{}'\n", path.display()));
    let script = format!(
        "#!/bin/sh\nexport XDG_STATE_HOME='{}' XDG_CONFIG_HOME='{}'\n{path_line}exec '{BIN}' \"$@\"\n",
        state.display(),
        config.display()
    );
    let file = dir.join(name);
    std::fs::write(&file, script).expect("wrapper");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    file
}

pub(crate) fn has_block(rex: &Rex<SystemRunner>, block: &str) -> bool {
    rex.view().is_ok_and(|view| view.blocks().any(|info| info.block_id == block))
}

/// The longest wait of [`keys`]. A key that changes nothing on the screen waits this long.
const KEYS_WAIT: Duration = Duration::from_millis(500);

/// Write keys to the viewer and wait for it to read them: until the screen changed and then stays the same for two
/// looks, or for `KEYS_WAIT`. A lone Escape always waits the full time, because a key that comes directly after it
/// reads as alt and that key.
pub(crate) fn keys(rex: &Rex<SystemRunner>, block: &str, text: &str) {
    let before = capture(rex.session(), block);
    let end = Instant::now() + KEYS_WAIT;
    rex.write(block, text).expect("write keys");
    if text != "\x1b" {
        let mut last = before.clone();
        while Instant::now() < end {
            let now = capture(rex.session(), block);
            if now != before && now == last {
                return;
            }
            last = now;
        }
    }
    std::thread::sleep(end.saturating_duration_since(Instant::now()));
}

/// Press `S`, wait for the send question, and answer `y`. The question shows as a box (`Send notes`)
/// or in the footer (`y send`). Without the question, `y` still goes to the viewer after the wait.
pub(crate) fn send_with_answer(rex: &Rex<SystemRunner>, session: &str, block: &str) {
    keys(rex, block, "S");
    let _ = wait_until(Duration::from_secs(5), || {
        let screen = capture(session, block);
        (screen.contains("Send notes") || screen.contains("y send")).then_some(())
    });
    keys(rex, block, "y");
}

/// The draft files of one agent in the private state directory.
pub(crate) fn drafts(state: &Path, agent: Agent) -> Vec<serde_json::Value> {
    let dir = state.join("annorex").join("drafts");
    let prefix = format!("{}-", agent.status_app());
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .filter_map(|entry| std::fs::read_to_string(entry.path()).ok())
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect()
}
