//! The replies of an agent: find its session, check whether the session is ambiguous, and read
//! the newest replies.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use annorex_hosts::opencode::Found;
use annorex_hosts::roots::Roots;
use annorex_hosts::{HostError, Message, Role, antigravity, claude, codex, omp, opencode, pi};

use crate::agent::Agent;
use crate::parallel;
use crate::rex::{ProcessInfo, Rex, RexError, Runner, lsof_path};

/// The reply list shows a maximum of this many replies (spec §6.3).
pub const REPLY_LIMIT: usize = 25;
/// The most sessions of one directory that the picker lists.
pub const SESSION_LIMIT: usize = 20;

/// Two sessions of one directory that changed in this time make the session ambiguous.
pub const RECENT: Duration = Duration::from_mins(10);

/// The creator of terminal blocks.
pub(crate) const TERMINAL_CREATOR: &str = "com.superlogical.terminal";

/// One reply of the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub id: String,
    pub text: String,
    /// The timestamp of the agent, as the agent wrote it.
    pub at: Option<String>,
}

impl Reply {
    /// The first line that is not blank, trimmed.
    pub fn first_line(&self) -> &str {
        first_line(&self.text)
    }
}

fn first_line(text: &str) -> &str {
    text.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or("")
}

/// Where the replies of one agent session are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionRef {
    /// The `transcript_full.jsonl` of one conversation.
    Antigravity(PathBuf),
    Claude(PathBuf),
    Pi(PathBuf),
    Codex(PathBuf),
    OhMyPi(PathBuf),
    OpenCode {
        db: PathBuf,
        found: Found,
    },
}

impl SessionRef {
    /// The id of the session: the file stem for Claude Code, Pi, Codex, and `OhMyPi`, the session id for
    /// `OpenCode`, the conversation folder for Antigravity CLI (`brain/<id>/.system_generated/logs/…`).
    pub fn id(&self) -> String {
        match self {
            Self::Antigravity(path) => path
                .ancestors()
                .nth(3)
                .and_then(Path::file_name)
                .map_or_else(String::new, |id| id.to_string_lossy().into_owned()),
            Self::Claude(path) | Self::Pi(path) | Self::Codex(path) | Self::OhMyPi(path) => {
                path.file_stem().map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
            }
            Self::OpenCode { found, .. } => found.id.clone(),
        }
    }
}

/// A session that can hold the replies of the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub session: SessionRef,
    pub updated: SystemTime,
    /// The first line of the newest reply.
    pub last_line: String,
}

/// The agent process in the target pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    pub agent: Agent,
    pub cwd: PathBuf,
    pub pid: u32,
}

impl Source {
    /// The foreground process of the pane. `None` when Rex does not know its directory.
    pub fn from_process(agent: Agent, process: &ProcessInfo) -> Option<Self> {
        let foreground = process.foreground.as_ref()?;
        Some(Self { agent, cwd: foreground.cwd.clone()?, pid: foreground.pid })
    }

    /// The agent that a login shell started with `exec`. In this case, Rex reports `login` without a
    /// directory as the foreground process, and the agent is its only child. `cwd_of` gives the
    /// directory of a pid. `None` when the foreground process does not have exactly one child.
    pub fn from_exec_child(
        agent: Agent,
        process: &ProcessInfo,
        process_table: &[(u32, u32)],
        cwd_of: impl FnOnce(u32) -> Option<PathBuf>,
    ) -> Option<Self> {
        let pid = exec_child(process.foreground.as_ref()?.pid, process_table)?;
        Some(Self { agent, cwd: cwd_of(pid)?, pid })
    }
}

/// The only child of `parent` in the process table. `None` for no child or several children.
pub fn exec_child(parent: u32, process_table: &[(u32, u32)]) -> Option<u32> {
    let mut children = process_table.iter().filter(|(_, ppid)| *ppid == parent).map(|(pid, _)| *pid);
    let child = children.next()?;
    children.next().is_none().then_some(child)
}

/// The working directory of a process, from procfs on Linux or `lsof`.
pub fn process_cwd(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Ok(path) = std::fs::read_link(format!("/proc/{pid}/cwd")) {
        return Some(path);
    }
    let output = std::process::Command::new("/usr/sbin/lsof")
        .args(["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    output.status.success().then(|| lsof_path(&String::from_utf8_lossy(&output.stdout)))?
}

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("no {} session for {} in {searched}", agent_name(*.agent), .cwd.display())]
    NoTranscript { agent: Agent, cwd: PathBuf, searched: String },
    #[error("the agent has no reply yet; press r to read the transcript again")]
    NoReply,
    #[error("cannot read the transcript: {0}")]
    Host(#[from] HostError),
    #[error("cannot read the transcript: {0}")]
    Io(#[from] std::io::Error),
}

fn agent_name(agent: Agent) -> &'static str {
    match agent {
        Agent::Antigravity => "Antigravity CLI",
        Agent::ClaudeCode => "Claude Code",
        Agent::Pi => "Pi",
        Agent::OpenCode => "OpenCode",
        Agent::Codex => "Codex CLI",
        Agent::OhMyPi => "OhMyPi",
    }
}

/// The process table (`ps -eo pid=,ppid=`) that the Claude Code reader uses to find the session
/// of a process.
pub fn process_table() -> std::io::Result<Vec<(u32, u32)>> {
    let output = std::process::Command::new("ps").args(["-eo", "pid=,ppid="]).output()?;
    Ok(claude::parse_ps(&String::from_utf8_lossy(&output.stdout)))
}

/// The sessions that can hold the replies of `source`. Claude Code gives one session (found by
/// pid). Antigravity CLI, Pi, Codex, `OhMyPi`, and `OpenCode` give all sessions of the directory, newest first.
pub fn candidates(
    source: &Source,
    roots: &Roots,
    process_table: &[(u32, u32)],
) -> Result<Vec<Candidate>, LoadError> {
    let sessions = sessions(source, roots, process_table)?;
    Ok(parallel::map(&sessions, |(session, updated)| {
        let last_line = load_replies(session)
            .ok()
            .and_then(|replies| replies.first().map(|reply| reply.first_line().to_owned()))
            .unwrap_or_default();
        Candidate { session: session.clone(), updated: *updated, last_line }
    }))
}

/// The two newest sessions of [`sessions`]. They are enough to know if more than one session is recent.
pub fn newest_sessions(
    source: &Source,
    roots: &Roots,
    process_table: &[(u32, u32)],
) -> Result<Vec<(SessionRef, SystemTime)>, LoadError> {
    sessions_up_to(source, roots, process_table, 2)
}

/// The sessions to show, and true when the user must choose one of them. `newest` comes from
/// [`newest_sessions`]. Without a choice, the first candidate is the session, and no reply was read, so
/// `last_line` is empty. With a choice, the result is the full list of [`candidates`].
pub fn choose(
    source: &Source,
    roots: &Roots,
    process_table: &[(u32, u32)],
    newest: Vec<(SessionRef, SystemTime)>,
    matching_panes: usize,
    now: SystemTime,
) -> Result<(Vec<Candidate>, bool), LoadError> {
    let newest: Vec<Candidate> = newest
        .into_iter()
        .map(|(session, updated)| Candidate { session, updated, last_line: String::new() })
        .collect();
    // A time after `now` does not count as recent, so then older sessions can decide.
    let is_clear = newest.iter().all(|candidate| candidate.updated <= now);
    if is_clear && !needs_picker(source.agent, matching_panes, &newest, now) {
        return Ok((newest, false));
    }
    let all = candidates(source, roots, process_table)?;
    let must_choose = needs_picker(source.agent, matching_panes, &all, now);
    Ok((all, must_choose))
}

/// The sessions of [`candidates`] with their times, without the read of any reply. Claude Code
/// gives one session; Antigravity CLI, Codex, `OpenCode`, Pi, and `OhMyPi` give the sessions of the directory,
/// newest first.
pub fn sessions(
    source: &Source,
    roots: &Roots,
    process_table: &[(u32, u32)],
) -> Result<Vec<(SessionRef, SystemTime)>, LoadError> {
    sessions_up_to(source, roots, process_table, SESSION_LIMIT)
}

/// Like [`sessions`], with at most `limit` sessions for all agents but Claude Code. A caller that needs
/// only the newest session passes 1 and the readers stop at the first match.
pub fn sessions_up_to(
    source: &Source,
    roots: &Roots,
    process_table: &[(u32, u32)],
    limit: usize,
) -> Result<Vec<(SessionRef, SystemTime)>, LoadError> {
    let mut found = Vec::new();
    let searched;
    match source.agent {
        Agent::Antigravity => {
            let app_data = roots.antigravity_app_data();
            searched = app_data.display().to_string();
            for (path, updated) in antigravity::sessions_for_cwd(&app_data, &source.cwd, limit) {
                found.push((SessionRef::Antigravity(path), updated));
            }
        }
        Agent::ClaudeCode => {
            let config = roots.claude_config();
            searched = config.display().to_string();
            if let Some((path, _)) = claude::find_transcript(
                &config.join("sessions"),
                &config.join("projects"),
                &source.cwd,
                process_table,
                source.pid,
            ) {
                let updated = modified(&path);
                found.push((SessionRef::Claude(path), updated));
            }
        }
        Agent::Pi => {
            let sessions = roots.pi_sessions();
            searched = sessions.display().to_string();
            for (path, updated) in pi::sessions_for_cwd(&sessions, &source.cwd, limit) {
                found.push((SessionRef::Pi(path), updated));
            }
        }
        Agent::Codex => {
            let sessions = roots.codex_sessions();
            searched = sessions.display().to_string();
            for (path, updated) in codex::sessions_for_cwd(&sessions, &source.cwd, limit) {
                found.push((SessionRef::Codex(path), updated));
            }
        }
        Agent::OhMyPi => {
            let sessions = roots.omp_sessions();
            searched = sessions.display().to_string();
            for (path, updated) in
                omp::sessions_for_cwd(&sessions, &source.cwd, roots.home(), &std::env::temp_dir(), limit)
            {
                found.push((SessionRef::OhMyPi(path), updated));
            }
        }
        Agent::OpenCode => {
            let databases = roots.opencode_databases();
            searched = databases.iter().map(|db| db.display().to_string()).collect::<Vec<_>>().join(", ");
            for db in databases {
                for session in opencode::sessions_for_cwd(&db, &source.cwd, limit)? {
                    let updated =
                        UNIX_EPOCH + Duration::from_millis(u64::try_from(session.updated).unwrap_or(0));
                    found.push((SessionRef::OpenCode { db: db.clone(), found: session }, updated));
                }
            }
            found.sort_by(|(_, a), (_, b)| b.cmp(a));
        }
    }
    if found.is_empty() {
        return Err(LoadError::NoTranscript { agent: source.agent, cwd: source.cwd.clone(), searched });
    }
    Ok(found)
}

fn modified(path: &Path) -> SystemTime {
    std::fs::metadata(path).and_then(|meta| meta.modified()).unwrap_or(UNIX_EPOCH)
}

/// True when Annorex must ask which session to show (spec §6.3). Claude Code is never ambiguous:
/// the reader finds it by pid.
pub fn needs_picker(agent: Agent, matching_panes: usize, candidates: &[Candidate], now: SystemTime) -> bool {
    if agent == Agent::ClaudeCode {
        return false;
    }
    let recent = candidates
        .iter()
        .filter(|candidate| now.duration_since(candidate.updated).is_ok_and(|age| age <= RECENT))
        .count();
    matching_panes > 1 || recent > 1
}

/// The number of terminal panes, in all sessions, that run `agent` in `cwd`. A pane that fails
/// the `process` call does not count.
pub fn matching_panes<R: Runner + Sync>(rex: &Rex<R>, agent: Agent, cwd: &Path) -> Result<usize, RexError> {
    let sessions = rex.sessions()?;
    let terminals: Vec<(&str, String)> = parallel::map(&sessions, |session| {
        let Ok(view) = rex.with_session(session).view() else { return Vec::new() };
        view.blocks()
            .filter(|block| block.creator_name.as_deref() == Some(TERMINAL_CREATOR))
            .map(|block| (session.as_str(), block.block_id.clone()))
            .collect()
    })
    .into_iter()
    .flatten()
    .collect();
    let matches = parallel::map(&terminals, |(session, block)| {
        let Ok(process) = rex.with_session(session).process(block) else { return false };
        let Some(foreground) = process.foreground else { return false };
        foreground.argv0.as_deref().and_then(Agent::from_argv0) == Some(agent)
            && foreground.cwd.as_deref().is_some_and(|dir| same_dir(dir, cwd))
    });
    Ok(matches.into_iter().filter(|matches| *matches).count())
}

fn same_dir(a: &Path, b: &Path) -> bool {
    a.components().eq(b.components())
}

/// The replies of `session`, newest first, a maximum of `REPLY_LIMIT`.
pub fn load_replies(session: &SessionRef) -> Result<Vec<Reply>, LoadError> {
    let messages: Vec<Message> = match session {
        SessionRef::Antigravity(path) => {
            antigravity::parse_messages(&std::fs::read_to_string(path)?, REPLY_LIMIT)
        }
        SessionRef::Claude(path) => match std::fs::read_to_string(path) {
            Ok(text) => claude::parse_messages(&text, REPLY_LIMIT),
            // Claude Code registers a session before it writes the first line of the transcript.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Err(LoadError::NoReply),
            Err(error) => return Err(error.into()),
        },
        SessionRef::Pi(path) => pi::parse_messages(&std::fs::read_to_string(path)?, REPLY_LIMIT),
        SessionRef::Codex(path) => codex::parse_messages(&std::fs::read_to_string(path)?, REPLY_LIMIT),
        SessionRef::OhMyPi(path) => omp::parse_messages(&std::fs::read_to_string(path)?, REPLY_LIMIT),
        SessionRef::OpenCode { db, found } => {
            opencode::messages_for_session(db, &found.id, found.schema, REPLY_LIMIT)?
        }
    };
    let replies: Vec<Reply> = messages
        .into_iter()
        .filter(|message| message.role == Role::Assistant)
        .take(REPLY_LIMIT)
        .map(|message| Reply { id: message.id, text: message.text, at: message.at })
        .collect();
    if replies.is_empty() {
        return Err(LoadError::NoReply);
    }
    Ok(replies)
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, reason = "tests assert by panicking")]
mod tests {
    use std::ffi::OsString;
    use std::fmt::Write as _;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{ExitStatus, Output};
    use std::sync::Mutex;

    use super::*;

    #[test]
    fn antigravity_session_id_is_the_conversation_folder() {
        let path = PathBuf::from("/data/brain/abc-123/.system_generated/logs/transcript_full.jsonl");
        assert_eq!(SessionRef::Antigravity(path).id(), "abc-123");
    }

    fn exec_login_process() -> ProcessInfo {
        serde_json::from_str(include_str!("../tests/fixtures/rex/process-exec-login.json")).expect("process")
    }

    /// `lsof -a -p 2924 -d cwd -Fn` for the agent of the fixture.
    const LSOF_CWD: &str = "p2924\nfcwd\nn/Users/dev/work/project\n";

    #[test]
    fn exec_child_is_the_only_child_of_the_foreground_process() {
        assert_eq!(exec_child(2921, &[(1, 0), (2921, 1320), (2924, 2921), (3000, 2924)]), Some(2924));
        assert_eq!(exec_child(2921, &[(2921, 1320)]), None);
        assert_eq!(exec_child(2921, &[(2924, 2921), (2925, 2921)]), None);
    }

    #[test]
    fn process_cwd_reads_the_directory_of_the_target_process() {
        let dir = tempfile::tempdir().expect("temp dir");
        // cat waits on its stdin, keeping the child and its distinct cwd alive during lookup.
        let mut child = std::process::Command::new("/bin/cat")
            .current_dir(dir.path())
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("spawn cat");
        let cwd = process_cwd(child.id());
        child.wait().expect("close stdin and wait for cat");
        assert_eq!(cwd.and_then(|p| p.canonicalize().ok()), Some(dir.path().canonicalize().expect("cwd")));
    }

    #[test]
    fn source_of_an_exec_child_has_the_agent_pid_and_cwd() {
        let process = exec_login_process();
        assert_eq!(Source::from_process(Agent::ClaudeCode, &process), None);
        let table = [(2921, 1320), (2924, 2921)];
        let source = Source::from_exec_child(Agent::ClaudeCode, &process, &table, |pid| {
            assert_eq!(pid, 2924);
            lsof_path(LSOF_CWD)
        });
        assert_eq!(
            source,
            Some(Source {
                agent: Agent::ClaudeCode,
                cwd: PathBuf::from("/Users/dev/work/project"),
                pid: 2924
            })
        );
    }

    #[test]
    fn no_source_without_one_child_or_its_cwd() {
        let process = exec_login_process();
        let none = |_| None;
        assert_eq!(Source::from_exec_child(Agent::ClaudeCode, &process, &[(2924, 2921)], none), None);
        let two = [(2924, 2921), (2925, 2921)];
        assert_eq!(Source::from_exec_child(Agent::ClaudeCode, &process, &two, |_| lsof_path(LSOF_CWD)), None);
    }

    #[test]
    fn session_id_is_the_file_stem_or_the_opencode_id() {
        assert_eq!(SessionRef::Claude(PathBuf::from("/p/abc-123.jsonl")).id(), "abc-123");
        assert_eq!(SessionRef::Pi(PathBuf::from("/p/2026_x.jsonl")).id(), "2026_x");
        let found = Found { id: "ses_9".to_owned(), schema: opencode::Schema::V1, updated: 1 };
        assert_eq!(SessionRef::OpenCode { db: PathBuf::from("/db"), found }.id(), "ses_9");
    }

    fn candidate(updated: SystemTime) -> Candidate {
        Candidate { session: SessionRef::Pi(PathBuf::from("/s.jsonl")), updated, last_line: String::new() }
    }

    /// A Claude Code transcript with `n` prompts and `n` replies, in one chain.
    fn claude_transcript(n: usize) -> String {
        let mut text = String::new();
        let mut parent = String::from("null");
        for i in 1..=n {
            let user = format!("u{i}");
            let assistant = format!("a{i}");
            writeln!(
                text,
                r#"{{"type":"user","uuid":"{user}","parentUuid":{parent},"message":{{"role":"user","content":"question {i}"}},"timestamp":"2026-11-09T10:{i:02}:00.000Z"}}"#
            )
            .expect("write");
            writeln!(
                text,
                r#"{{"type":"assistant","uuid":"{assistant}","parentUuid":"{user}","message":{{"id":"m{i}","role":"assistant","content":[{{"type":"text","text":"\n\nreply {i}\nmore"}}]}},"timestamp":"2026-11-09T10:{i:02}:30.000Z"}}"#
            )
            .expect("write");
            parent = format!("\"{assistant}\"");
        }
        text
    }

    #[test]
    fn claude_has_one_candidate_and_never_needs_picker() {
        let home = tempfile::tempdir().expect("home");
        let cwd = PathBuf::from("/Users/dev/app");
        let project = home.path().join(".claude/projects").join(claude::project_slug(&cwd));
        std::fs::create_dir_all(&project).expect("project");
        std::fs::write(project.join("s1.jsonl"), claude_transcript(2)).expect("transcript");
        let roots = Roots::from_lookup(home.path().to_path_buf(), |_| None);
        let source = Source { agent: Agent::ClaudeCode, cwd, pid: 4242 };
        let found = candidates(&source, &roots, &[]).expect("candidates");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].last_line, "reply 2");
        let now = SystemTime::now();
        let two = [candidate(now), candidate(now)];
        assert!(!needs_picker(Agent::ClaudeCode, 3, &two, now));
    }

    #[test]
    fn two_sessions_updated_within_10_minutes_need_picker() {
        let now = SystemTime::now();
        let cands = [candidate(now - Duration::from_secs(60)), candidate(now - Duration::from_secs(300))];
        assert!(needs_picker(Agent::Pi, 1, &cands, now));
        assert!(needs_picker(Agent::OpenCode, 1, &cands, now));
        assert!(needs_picker(Agent::Codex, 2, &cands, now));
        assert!(needs_picker(Agent::Antigravity, 2, &cands, now));
    }

    #[test]
    fn codex_session_id_is_the_file_stem_and_replies_load() {
        let path = PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../annorex-hosts/tests/fixtures/codex/sessions/2026/11/21/",
            "rollout-2026-11-21T14-50-48-01a1fd16-21c9-77d1-98ae-ab0ebe08e2bd.jsonl"
        ));
        let session = SessionRef::Codex(path);
        assert_eq!(session.id(), "rollout-2026-11-21T14-50-48-01a1fd16-21c9-77d1-98ae-ab0ebe08e2bd");
        let replies = load_replies(&session).expect("replies");
        assert_eq!(replies.len(), 2);
        assert_eq!(replies[0].first_line(), "The requested fixture changes are complete.");
        assert_eq!(replies[1].first_line(), "## Changes");
    }

    // The session file has the shape of can1357/oh-my-pi @ v19.1.1: a title line, the header, and an
    // entry with `activeLeafId` as the last line. The folder name is `session-paths.ts`.
    #[test]
    fn an_omp_session_is_found_by_its_home_relative_folder_and_loads_its_replies() {
        let agent_dir = std::env::temp_dir().join(format!("annorex-omp-replies-{}", std::process::id()));
        let bucket = agent_dir.join("sessions").join("-work");
        std::fs::create_dir_all(&bucket).expect("bucket");
        let fixture =
            concat!(env!("CARGO_MANIFEST_DIR"), "/../annorex-hosts/tests/fixtures/omp/active-leaf.jsonl");
        std::fs::copy(fixture, bucket.join("2026-11-23T10-00-00-000Z_0193a000.jsonl")).expect("copy");
        let roots = Roots::from_lookup(PathBuf::from("/nonexistent-home"), |key| {
            (key == "PI_CODING_AGENT_DIR").then(|| agent_dir.clone().into_os_string())
        });
        let source = Source { agent: Agent::OhMyPi, cwd: PathBuf::from("/nonexistent-home/work"), pid: 1 };
        let found = sessions(&source, &roots, &[]).expect("sessions");
        assert_eq!(found.len(), 1);
        assert!(matches!(found[0].0, SessionRef::OhMyPi(_)));
        assert_eq!(found[0].0.id(), "2026-11-23T10-00-00-000Z_0193a000");
        assert_eq!(load_replies(&found[0].0).expect("replies")[0].first_line(), "second reply");
        std::fs::remove_dir_all(&agent_dir).expect("cleanup");
    }

    #[test]
    fn the_newest_session_lookup_stops_at_one_codex_session() {
        let home =
            PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../annorex-hosts/tests/fixtures/codex"));
        let roots = Roots::from_lookup(PathBuf::from("/nonexistent"), |key| {
            (key == "CODEX_HOME").then(|| home.clone().into_os_string())
        });
        let source = Source { agent: Agent::Codex, cwd: PathBuf::from("/Users/dev/work/project"), pid: 1 };
        let all = sessions(&source, &roots, &[]).expect("sessions");
        assert!(all.len() > 1, "the fixture holds more than one session of the folder");
        let newest = sessions_up_to(&source, &roots, &[], 1).expect("newest");
        assert_eq!(newest.len(), 1);
        assert_eq!(newest[0].0.id(), all[0].0.id());
    }

    /// A home with one Pi session of `/work` for each age in seconds. A negative age is in the future.
    /// Session `sN` has the reply `reply N`; an age with `false` gives a session without a reply.
    fn pi_home(now: SystemTime, sessions: &[(i64, bool)]) -> (tempfile::TempDir, Roots, Source) {
        let home = tempfile::tempdir().expect("home");
        let dir = home.path().join(".pi/agent/sessions/--work--");
        std::fs::create_dir_all(&dir).expect("dir");
        for (n, (age, has_reply)) in sessions.iter().enumerate() {
            let mut text =
                String::from("{\"type\":\"session\",\"version\":3,\"id\":\"s\",\"cwd\":\"/work\"}\n");
            let role = if *has_reply { "assistant" } else { "user" };
            writeln!(
                text,
                r#"{{"type":"message","id":"m1","parentId":null,"message":{{"role":"{role}","content":[{{"type":"text","text":"reply {n}"}}]}}}}"#
            )
            .expect("write");
            let path = dir.join(format!("s{n}.jsonl"));
            std::fs::write(&path, text).expect("session");
            let offset = Duration::from_secs(age.unsigned_abs());
            let time = if *age < 0 { now + offset } else { now - offset };
            let file = std::fs::File::options().write(true).open(&path).expect("open");
            file.set_modified(time).expect("time");
        }
        let roots = Roots::from_lookup(home.path().to_path_buf(), |_| None);
        (home, roots, Source { agent: Agent::Pi, cwd: PathBuf::from("/work"), pid: 1 })
    }

    #[test]
    fn the_choice_is_the_same_as_with_the_read_of_all_sessions() {
        let now = SystemTime::now();
        let cases: [(&[(i64, bool)], usize); 9] = [
            (&[(60, true)], 1),
            (&[(60, true)], 2),
            (&[(60, true), (120, true)], 1),
            (&[(60, true), (120, true), (180, true), (9000, true)], 1),
            (&[(60, true), (3600, true)], 1),
            (&[(3600, true), (7200, true)], 1),
            (&[(60, true), (30, false), (3600, true)], 1),
            (&[(-60, true), (60, true), (120, true)], 1),
            (&[(-60, true), (60, true)], 1),
        ];
        for (sessions, panes) in cases {
            let (_home, roots, source) = pi_home(now, sessions);
            let all = candidates(&source, &roots, &[]).expect("candidates");
            let must_choose = needs_picker(source.agent, panes, &all, now);
            let newest = newest_sessions(&source, &roots, &[]).expect("newest");
            let chosen = choose(&source, &roots, &[], newest, panes, now).expect("choice");
            assert_eq!(chosen.1, must_choose, "{sessions:?}, {panes} panes");
            assert_eq!(chosen.0[0].session, all[0].session, "{sessions:?}, {panes} panes");
            if must_choose {
                assert_eq!(chosen.0, all, "{sessions:?}, {panes} panes: the picker shows all sessions");
                assert!(chosen.0.iter().all(|candidate| candidate.last_line.starts_with("reply ")));
            }
        }
    }

    #[test]
    fn one_recent_and_one_old_session_need_no_picker() {
        let now = SystemTime::now();
        let cands = [candidate(now - Duration::from_secs(60)), candidate(now - Duration::from_secs(3600))];
        assert!(!needs_picker(Agent::Pi, 1, &cands, now));
    }

    #[test]
    fn replies_are_newest_first_and_at_most_25() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.jsonl");
        std::fs::write(&path, claude_transcript(30)).expect("transcript");
        let replies = load_replies(&SessionRef::Claude(path)).expect("replies");
        assert_eq!(replies.len(), REPLY_LIMIT);
        assert_eq!(replies[0].first_line(), "reply 30");
        assert_eq!(replies[24].first_line(), "reply 6");
        assert_eq!(replies[0].at.as_deref(), Some("2026-11-09T10:30:30.000Z"));
    }

    #[test]
    fn a_transcript_that_is_not_written_yet_is_no_reply_yet() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("missing.jsonl");
        let error = load_replies(&SessionRef::Claude(path)).expect_err("no reply");
        assert!(matches!(error, LoadError::NoReply));
    }

    #[test]
    fn a_transcript_that_cannot_be_read_is_an_error_not_no_reply() {
        let dir = tempfile::tempdir().expect("dir");
        let error = load_replies(&SessionRef::Claude(dir.path().to_path_buf())).expect_err("a folder");
        assert!(!matches!(error, LoadError::NoReply), "{error}");
    }

    #[test]
    fn no_reply_yet_is_a_message_not_a_crash() {
        let dir = tempfile::tempdir().expect("dir");
        let path = dir.path().join("s.jsonl");
        let only_prompt =
            r#"{"type":"user","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"hello"}}"#;
        std::fs::write(&path, only_prompt).expect("transcript");
        let error = load_replies(&SessionRef::Claude(path)).expect_err("no reply");
        assert!(matches!(error, LoadError::NoReply));
        assert_eq!(error.to_string(), "the agent has no reply yet; press r to read the transcript again");
    }

    #[test]
    fn missing_session_names_what_was_searched() {
        let home = tempfile::tempdir().expect("home");
        let roots = Roots::from_lookup(home.path().to_path_buf(), |_| None);
        let source = Source { agent: Agent::Pi, cwd: PathBuf::from("/Users/dev/app"), pid: 1 };
        let error = candidates(&source, &roots, &[]).expect_err("nothing");
        let text = error.to_string();
        assert!(text.starts_with("no Pi session for /Users/dev/app in "), "{text}");
        assert!(text.ends_with(".pi/agent/sessions"), "{text}");
    }

    #[test]
    fn first_line_skips_blank_lines() {
        let reply = Reply { id: "r".into(), text: "\n  \n  ## Plan  \nbody".into(), at: None };
        assert_eq!(reply.first_line(), "## Plan");
    }

    /// Answers `rex` calls by the method name in argv.
    struct RexScript {
        calls: Mutex<Vec<String>>,
        /// The `argv0` of the second Pi pane.
        pi2_argv0: &'static str,
    }

    impl Runner for RexScript {
        fn run(&self, argv: &[OsString], _stdin: Option<&[u8]>) -> std::io::Result<Output> {
            let words: Vec<String> = argv.iter().map(|a| a.to_string_lossy().into_owned()).collect();
            self.calls.lock().expect("calls").push(words.join(" "));
            let session = words[6].as_str();
            let process = |argv0: &str, cwd: &str| {
                format!(r#"{{"foreground":{{"pid":1,"name":"node","argv0":"{argv0}","cwd":"{cwd}"}}}}"#)
            };
            let view = |blocks: &[&str]| {
                let blocks: Vec<String> = blocks
                    .iter()
                    .map(|b| {
                        format!(r#"{{"block_id":"{b}","label":"x","creator_name":"{TERMINAL_CREATOR}"}}"#)
                    })
                    .collect();
                format!(
                    r#"{{"windows":[{{"window_id":"w","layers":[{{"blocks":[{}]}}]}}]}}"#,
                    blocks.join(",")
                )
            };
            let stdout = match words.as_slice() {
                [_, _, _, _, _, _, _, method, _] if method == "session.list" => {
                    r#"{"sessions":[{"session_id":"session:a","label":"a"},{"session_id":"session:b","label":"b"}]}"#
                        .to_owned()
                }
                [_, _, _, _, _, _, _, method, _] if method == "session.view" => match session {
                    "session:a" => view(&["block:pi1", "block:shell"]),
                    _ => view(&["block:pi2", "block:pi-other-dir", "block:gone"]),
                },
                [_, _, _, _, _, _, _, _, block, method, _] if method == "process" => match block.as_str() {
                    "block:pi1" => process("pi", "/Users/dev/app"),
                    "block:pi2" => process(self.pi2_argv0, "/Users/dev/app"),
                    "block:pi-other-dir" => process("pi", "/Users/dev/other"),
                    "block:shell" => process("zsh", "/Users/dev/app"),
                    _ => {
                        return Ok(Output { status: ExitStatus::from_raw(1 << 8), stdout: vec![], stderr: vec![] });
                    }
                },
                _ => panic!("unexpected call: {words:?}"),
            };
            Ok(Output { status: ExitStatus::from_raw(0), stdout: stdout.into_bytes(), stderr: vec![] })
        }
    }

    #[test]
    fn two_panes_same_agent_same_dir_need_picker() {
        let rex = Rex::new(
            PathBuf::from("/rex"),
            "session:a".into(),
            RexScript { calls: Mutex::default(), pi2_argv0: "pi" },
        );
        let panes = matching_panes(&rex, Agent::Pi, Path::new("/Users/dev/app")).expect("panes");
        assert_eq!(panes, 2, "pi1 and pi2; not the shell, not the other directory, not the failed pane");
        let now = SystemTime::now();
        assert!(needs_picker(Agent::Pi, panes, &[candidate(now)], now));
        assert!(!needs_picker(Agent::Pi, 1, &[candidate(now)], now));
    }

    #[test]
    fn two_panes_with_full_paths_need_picker() {
        let script = RexScript { calls: Mutex::default(), pi2_argv0: "/opt/homebrew/bin/pi" };
        let rex = Rex::new(PathBuf::from("/rex"), "session:a".into(), script);
        let panes = matching_panes(&rex, Agent::Pi, Path::new("/Users/dev/app")).expect("panes");
        assert_eq!(panes, 2, "a pane that starts pi with a full path counts");
    }
}
