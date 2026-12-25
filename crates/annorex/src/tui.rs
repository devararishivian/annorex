//! The terminal loop of the viewer and the `annorex last` command.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use annorex_hosts::roots::Roots;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event};
use ratatui::crossterm::terminal::supports_keyboard_enhancement;
use signal_hook::consts::signal::{SIGHUP, SIGINT, SIGTERM};

use crate::agent::{Agent, NOT_AGENT, detect};
use crate::clipboard::{SystemClipboard, copy_review};
use crate::config::Config;
use crate::deliver::{DeliveryMode, RealSleeper};
use crate::draft::{DraftError, DraftKey, DraftStore};
use crate::files;
use crate::parallel;
use crate::replies::{
    Candidate, Reply, SessionRef, Source, choose, load_replies, matching_panes, newest_sessions, process_cwd,
    process_table,
};
use crate::rex::{ProcessInfo, Rex, RexError, Runner, SystemRunner};
use crate::safety::{Safety, check};
use crate::send::{SendResult, apply_result, save_after_send, send_review};
use crate::ui::{AgentState, App, Effect, Level, ReplySource, Screen, StartView, draw};
use crate::update;

/// The longest wait for an event before the loop draws again.
pub const WAIT: Duration = Duration::from_millis(250);
/// The longest wait while a thread computes the colors of a file, so they show soon after they are ready.
const WAIT_FOR_COLORS: Duration = Duration::from_millis(20);
/// The time between two reads of the agent state.
pub const STATUS_EVERY: Duration = Duration::from_secs(2);

/// A source of terminal events.
pub trait EventSource {
    /// The next event, or `None` when no event comes in `timeout`.
    fn next(&mut self, timeout: Duration) -> io::Result<Option<Event>>;
}

/// The events of the controlling terminal.
#[derive(Debug, Default)]
pub struct CrosstermEvents;

impl EventSource for CrosstermEvents {
    fn next(&mut self, timeout: Duration) -> io::Result<Option<Event>> {
        if event::poll(timeout)? { event::read().map(Some) } else { Ok(None) }
    }
}

/// A place to draw the viewer.
pub trait Canvas {
    fn draw(&mut self, app: &mut App) -> io::Result<()>;
}

impl Canvas for DefaultTerminal {
    fn draw(&mut self, app: &mut App) -> io::Result<()> {
        ratatui::Terminal::draw(self, |frame| draw(frame, app)).map(|_| ())
    }
}

/// True when an event can change the screen. A pointer move does nothing in the viewer.
fn needs_draw(event: &Event) -> bool {
    !matches!(event, Event::Mouse(mouse) if mouse.kind == event::MouseEventKind::Moved)
}

/// Run the viewer until `q`, a signal (`stop`), or the end of the terminal input. Each turn
/// waits for one event, applies all queued events and state updates, and then draws one time.
/// An error from `events` stops the loop with `Ok(())`. The caller restores the terminal.
pub fn run_loop(
    app: &mut App,
    events: &mut impl EventSource,
    canvas: &mut impl Canvas,
    stop: &AtomicBool,
    updates: &Receiver<AgentState>,
    effects: &mut impl FnMut(Effect, &mut App),
) -> io::Result<()> {
    loop {
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        let wait = if app.waits_for_colors() { WAIT_FOR_COLORS } else { WAIT };
        let Ok(mut pending) = events.next(wait) else { return Ok(()) };
        // A timeout draws, so the clock and the background work show. A batch of pointer moves alone does not.
        let mut redraw = pending.is_none();
        // True when an earlier event of this batch changed the state, so the hit map is old.
        let mut stale = false;
        while let Some(event) = pending {
            if stale
                && matches!(&event, Event::Mouse(mouse) if matches!(mouse.kind, event::MouseEventKind::Down(_)))
            {
                canvas.draw(app)?;
                stale = false;
            }
            redraw |= needs_draw(&event);
            stale |= needs_draw(&event);
            let effect = match event {
                Event::Key(key) => Some(app.handle_key(key)),
                Event::Paste(text) => Some(app.handle_paste(&text)),
                Event::Mouse(mouse) => Some(app.handle_mouse(mouse)),
                _ => None,
            };
            if let Some(effect) = effect {
                match effect {
                    Effect::None => {}
                    Effect::Quit => return Ok(()),
                    effect => {
                        effects(effect, app);
                        if app.should_exit() {
                            return Ok(());
                        }
                    }
                }
            }
            let Ok(next) = events.next(Duration::ZERO) else { return Ok(()) };
            pending = next;
        }
        while let Ok(state) = updates.try_recv() {
            app.set_state(state);
            redraw = true;
        }
        redraw |= app.poll_background();
        // An info or a warning toast closes by itself.
        redraw |= app.expire_toast(Instant::now());
        if stop.load(Ordering::SeqCst) {
            return Ok(());
        }
        if redraw {
            canvas.draw(app)?;
        }
    }
}

/// Start the terminal. When `init` fails, call `restore`: a half-done init can leave raw mode on.
fn start_terminal<T>(init: impl FnOnce() -> io::Result<T>, restore: impl FnOnce()) -> io::Result<T> {
    init().inspect_err(|_| restore())
}

/// After the viewer quits, focus the agent. A viewer outside a Rex layer has no `REX_BLOCK` and does nothing.
fn hand_back_focus(rex: &Rex<SystemRunner>, target: &str) {
    if let Some(own) = std::env::var_os("REX_BLOCK").and_then(|value| value.into_string().ok()) {
        crate::open::release_focus(rex, &own, target);
    }
}

/// Which document the viewer shows first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// The newest reply of the agent.
    Last,
    /// The files of the command line. With none, the file tree opens.
    Files(Vec<PathBuf>),
}

/// `annorex last` and `annorex files`: review the replies of the agent in `target` and the files of its
/// work directory in this terminal. Every problem after the Rex discovery shows in the pane, so the user
/// can read it. Unless `no_update_check` or `env` turns it off, a thread checks for a newer release.
pub fn run_viewer(
    rex: &Rex<SystemRunner>,
    target: &str,
    start: &Start,
    config: &Config,
    store: Option<DraftStore>,
    env: &impl Fn(&str) -> Option<OsString>,
    no_update_check: bool,
) -> io::Result<()> {
    // Load the grammars of the code colors now, so the first colored block does not wait for them.
    std::thread::spawn(crate::highlight::warm_up);
    let stop = Arc::new(AtomicBool::new(false));
    for signal in [SIGHUP, SIGTERM, SIGINT] {
        signal_hook::flag::register(signal, Arc::clone(&stop))?;
    }
    let mut viewer = Viewer {
        rex,
        target,
        state: AgentState { agent: None, safety: Safety::Clear { state: None } },
        session: None,
        picked: false,
        candidates: Vec::new(),
        store,
        enter_delay: config.enter_delay,
        config: config.clone(),
        work: None,
        start: start.clone(),
    };
    let mut app = viewer.start_app(start);
    app.set_state(viewer.state.clone());
    if update::should_check(no_update_check, env)
        && let Some(notices) = spawn_update_check(env)
    {
        app.start_update_check(notices);
    }
    let (sender, updates) = mpsc::channel();
    let watcher = Rex::new(rex.bin.clone(), rex.session.clone(), SystemRunner);
    let pane = target.to_owned();
    std::thread::spawn(move || watch_status(&watcher, &pane, &sender));

    let (mut terminal, enhanced) = start_terminal(init_terminal, restore_terminal)?;
    app.shift_enter = enhanced;
    let result = run_loop(
        &mut app,
        &mut CrosstermEvents,
        &mut terminal,
        &stop,
        &updates,
        &mut |effect, app: &mut App| viewer.apply(effect, app),
    );
    restore_terminal();
    hand_back_focus(rex, target);
    result
}

/// Check for a newer release on a thread, so the viewer never waits. The thread sends the notice only
/// when a newer release exists. A failure sends nothing. `None` when there is no place for the cache.
fn spawn_update_check(env: &impl Fn(&str) -> Option<OsString>) -> Option<Receiver<String>> {
    let path = update::cache_path(env)?;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else { return };
        let Some(latest) = update::cached_latest(&path, now.as_secs(), || update::fetch_latest().ok()) else {
            return;
        };
        if !update::newer(env!("CARGO_PKG_VERSION"), &latest) {
            return;
        }
        let _ = sender.send(update::notice(&latest));
    });
    Some(receiver)
}

/// True while the keyboard enhancement flags of this process are on in the terminal.
static ENHANCED: AtomicBool = AtomicBool::new(false);

/// Raw mode, the alternate screen, bracketed paste (so a paste is one event and not keys), and the
/// mouse. When the terminal supports it, also the keyboard enhancement that makes `shift+enter` a
/// key of its own [src: crossterm 0.29.0]. The bool is true when that is on. A panic turns the
/// paste mode, the mouse, and the enhancement off before the panic hook of ratatui restores the rest.
fn init_terminal() -> io::Result<(DefaultTerminal, bool)> {
    static PANIC_HOOK: std::sync::Once = std::sync::Once::new();
    let terminal = ratatui::try_init()?;
    // `try_init` adds its hook at each call. The hook of this function goes in one time only, so a
    // second viewer in one process does not stack a second copy.
    PANIC_HOOK.call_once(|| {
        let hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            stop_paste_and_mouse();
            hook(info);
        }));
    });
    ratatui::crossterm::execute!(io::stdout(), event::EnableBracketedPaste, event::EnableMouseCapture)?;
    let enhanced = supports_keyboard_enhancement().unwrap_or(false);
    if enhanced {
        // Set the flag first: a failed push still gets one pop, which a terminal ignores.
        ENHANCED.store(true, Ordering::SeqCst);
        ratatui::crossterm::execute!(
            io::stdout(),
            event::PushKeyboardEnhancementFlags(event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )?;
    }
    Ok((terminal, enhanced))
}

fn stop_paste_and_mouse() {
    let _ =
        ratatui::crossterm::execute!(io::stdout(), event::DisableMouseCapture, event::DisableBracketedPaste);
    if ENHANCED.swap(false, Ordering::SeqCst) {
        let _ = ratatui::crossterm::execute!(io::stdout(), event::PopKeyboardEnhancementFlags);
    }
}

fn restore_terminal() {
    stop_paste_and_mouse();
    ratatui::restore();
}

/// The agent and its state in a pane. A failed Rex call gives `None`.
fn read_state<R: Runner + Sync>(rex: &Rex<R>, target: &str) -> Result<AgentState, RexError> {
    read_agent(rex, target).map(|(state, _)| state)
}

/// The state of the agent and its process.
fn read_agent<R: Runner + Sync>(rex: &Rex<R>, target: &str) -> Result<(AgentState, ProcessInfo), RexError> {
    let (process, status) = parallel::both(|| rex.process(target), || rex.program_status(target));
    let (process, status) = (process?, status?);
    Ok((AgentState { agent: detect(&process, &status), safety: check(&status) }, process))
}

/// Send the state of the agent every `STATUS_EVERY`. Stop when the receiver is gone.
fn watch_status<R: Runner + Sync>(rex: &Rex<R>, target: &str, sender: &Sender<AgentState>) {
    loop {
        std::thread::sleep(STATUS_EVERY);
        let Ok(state) = read_state(rex, target) else { continue };
        if sender.send(state).is_err() {
            return;
        }
    }
}

/// The session of the viewer and the effects of its keys.
struct Viewer<'a, R: Runner> {
    rex: &'a Rex<R>,
    target: &'a str,
    /// The agent and its state at the last start. `agent` is `None` before the first start.
    state: AgentState,
    /// The session that the viewer shows. `None` before the user picks one.
    session: Option<SessionRef>,
    /// True when the user chose `session` in the session picker. Only then does the viewer keep it: otherwise
    /// the look and a reload find the session of the agent again.
    picked: bool,
    candidates: Vec<Candidate>,
    /// Where the drafts are. `None` when there is no home directory.
    store: Option<DraftStore>,
    /// The wait between the paste and the Enter key.
    enter_delay: Duration,
    config: Config,
    /// The agent process and its directory. `None` before the first start or when there is none.
    work: Option<Source>,
    /// What the viewer was asked to show first. A new start after an error uses it again.
    start: Start,
}

/// The session, the candidates, the pick, the agent state, and the work directory of a viewer, so a lookup that
/// the viewer does not take can be undone. The drafts of the notes on the screen need the old values.
struct Place {
    session: Option<SessionRef>,
    candidates: Vec<Candidate>,
    picked: bool,
    state: AgentState,
    work: Option<Source>,
}

/// The toast when the viewer keeps a session because the notes of its replies are not saved.
const NOT_SAVED: &str =
    "Not changed to the other session: the draft cannot be saved, so the notes would be lost.";

/// True when the replies come from another session than before.
fn moved(before: Option<&SessionRef>, now: Option<&SessionRef>) -> bool {
    before.map(SessionRef::id) != now.map(SessionRef::id)
}

/// The `session` part of the draft key of a file: the notes belong to the work directory, not to one
/// session of the agent.
fn files_session(source: &Source) -> String {
    format!("files:{}", source.cwd.display())
}

impl<R: Runner + Sync> Viewer<'_, R> {
    /// Find the agent, its work directory, and its replies, and build the app. Only a missing agent or
    /// work directory gives a message in place of the viewer. Other problems show in the reply list.
    fn start_app(&mut self, start: &Start) -> App {
        self.start = start.clone();
        if let Some(store) = &self.store {
            // Drafts that a send used up are gone from the disk before the first read.
            store.prune_sent();
        }
        let mut app = self.build_app(start);
        if self.store.is_none() {
            app.set_save_error(Some("no home directory, so no place for drafts".to_owned()));
        }
        app
    }

    fn build_app(&mut self, start: &Start) -> App {
        let source = match self.locate() {
            Ok(source) => source,
            Err(message) => {
                return App::new(self.state.clone(), Screen::Error(message), Vec::new(), &self.config);
            }
        };
        let root = source.cwd.clone();
        let mut app = App::new(self.state.clone(), Screen::Viewer, Vec::new(), &self.config)
            .with_root(root.clone())
            .with_start_view(start_view(start));
        app.start_scan();
        app.start_watch();
        let turns = self.config.changes_turns;
        app.start_changes(crate::changes::looker(source, Roots::from_env(), root.clone(), turns));
        let (reply_source, replies) = self.find_replies();
        show(&mut app, reply_source, replies);
        app.open_start_list();
        self.watch_replies(&mut app);
        let mut problems: Vec<String> = Vec::new();
        if let Start::Files(paths) = start {
            for input in paths {
                match files::resolve(&root, input) {
                    // A directory opens the tree there.
                    Ok(relative) if root.join(&relative).is_dir() => app.reveal_dir(&relative),
                    Ok(relative) => match files::load(&root, &relative) {
                        Ok(loaded) => {
                            app.open_file(loaded);
                        }
                        Err(error) => problems.push(error.to_string()),
                    },
                    Err(error) => problems.push(error.to_string()),
                }
            }
        }
        hide_reply_for_files(start, &mut app);
        self.restore_drafts(&mut app);
        self.refresh_marks(&mut app);
        if opens_tree(start, &app) {
            app.open_tree();
        }
        if !problems.is_empty() {
            app.set_status(Level::Error, problems.join("; "));
        }
        app
    }

    /// The session that the viewer keeps: the one that the user chose in the picker. `None` means that the
    /// session is found again, for each agent.
    fn fixed_session(&self) -> Option<SessionRef> {
        self.session.clone().filter(|_| self.picked)
    }

    /// Watch the transcript for a new reply. The look finds the session again, unless the user chose one in the
    /// picker. While the user must choose a session, nothing is watched.
    fn watch_replies(&self, app: &mut App) {
        let Some(source) = self.work.clone() else { return };
        app.set_reply_session(self.session.as_ref().map(SessionRef::id));
        if matches!(app.reply_source(), ReplySource::Pick(_)) {
            app.stop_reply_poll();
            return;
        }
        app.start_reply_poll(crate::news::reply_looker(source, Roots::from_env(), self.fixed_session()));
    }

    /// Read the agent and its state, and find its process and work directory.
    fn locate(&mut self) -> Result<Source, String> {
        // A failed look must not clear what the viewer already knows, or the drafts could not be saved.
        let (state, process) = read_agent(self.rex, self.target).map_err(|error| error.to_string())?;
        let Some(agent) = state.agent else {
            if self.work.is_none() {
                self.state = state;
            }
            return Err(NOT_AGENT.to_owned());
        };
        let source = Source::from_process(agent, &process)
            .or_else(|| Source::from_exec_child(agent, &process, &process_table().ok()?, process_cwd))
            .ok_or_else(|| "Rex does not report the directory of the agent process".to_owned())?;
        self.state = state;
        self.work = Some(source.clone());
        Ok(source)
    }

    /// Find the session of the agent and read its replies. A problem is a [`ReplySource`], not an error.
    fn find_replies(&mut self) -> (ReplySource, Vec<Reply>) {
        let missing = |message: String| (ReplySource::Missing(message), Vec::new());
        // The viewer finds the session again: an earlier choice in the picker no longer holds.
        self.picked = false;
        let (Some(source), Some(agent)) = (self.work.clone(), self.state.agent) else {
            return missing(NOT_AGENT.to_owned());
        };
        let table = match process_table() {
            Ok(table) => table,
            Err(error) => return missing(format!("cannot read the process table: {error}")),
        };
        let roots = Roots::from_env();
        let (newest, panes) = parallel::both(
            || newest_sessions(&source, &roots, &table),
            || if agent == Agent::ClaudeCode { Ok(1) } else { matching_panes(self.rex, agent, &source.cwd) },
        );
        let newest = match newest {
            Ok(newest) => newest,
            Err(error) => return missing(error.to_string()),
        };
        let panes = match panes {
            Ok(panes) => panes,
            Err(error) => return missing(error.to_string()),
        };
        let must_choose;
        (self.candidates, must_choose) =
            match choose(&source, &roots, &table, newest, panes, SystemTime::now()) {
                Ok(choice) => choice,
                Err(error) => return missing(error.to_string()),
            };
        if must_choose {
            return (ReplySource::Pick(self.candidates.clone()), Vec::new());
        }
        self.open(0)
    }

    /// Read the replies of candidate `index`.
    fn open(&mut self, index: usize) -> (ReplySource, Vec<Reply>) {
        let Some(candidate) = self.candidates.get(index) else {
            return (
                ReplySource::Missing("the session is gone; press r to look again".to_owned()),
                Vec::new(),
            );
        };
        self.session = Some(candidate.session.clone());
        read_session(&candidate.session)
    }

    /// The session part of the draft key of a document: the work directory for a file, else the
    /// session of the replies.
    fn session_of(&self, id: &str) -> Option<String> {
        if id.starts_with("file:") {
            self.work.as_ref().map(files_session)
        } else {
            self.session.as_ref().map(SessionRef::id)
        }
    }

    /// The key of the draft of a document.
    fn draft_key(&self, id: &str) -> Option<DraftKey> {
        Some(DraftKey { agent: self.state.agent?, session: self.session_of(id)?, document: id.to_owned() })
    }

    /// Load the draft of each document that the app has no review for. A draft that cannot be read
    /// stays on disk and shows in the toast.
    fn restore_drafts(&self, app: &mut App) {
        for id in app.reply_ids() {
            if !app.has_review(&id) {
                self.restore_one(app, &id);
            }
        }
    }

    /// Load the draft of one document.
    fn restore_one(&self, app: &mut App, id: &str) {
        let (Some(store), Some(key)) = (&self.store, self.draft_key(id)) else { return };
        match store.load(&key) {
            Ok(Some(draft)) => app.restore(id, draft),
            Ok(None) => {}
            Err(error @ DraftError::Unreadable { .. }) => app.set_status(Level::Error, error.to_string()),
            Err(error) => app.set_save_error(Some(error.to_string())),
        }
    }

    /// Tell the app which files have a draft with notes that no send took.
    fn refresh_marks(&self, app: &mut App) {
        if let (Some(store), Some(agent), Some(source)) = (&self.store, self.state.agent, &self.work) {
            app.set_draft_marks(&store.unsent(agent, &files_session(source)));
        }
    }

    /// Give the export of the app to the agent, and save the drafts when the notes count as sent.
    fn send(&self, app: &mut App, mode: DeliveryMode) {
        let export = app.export();
        let result = send_review(self.rex, &RealSleeper, self.target, &export, mode, self.enter_delay);
        if apply_result(app, result.clone(), &crate::draft::now()) {
            self.save_drafts(app, &result);
            self.refresh_marks(app);
        }
    }

    /// The review is gone from the app. Remove the draft file too. An error of an earlier save goes away only
    /// when the drafts of the other documents are on disk too.
    fn discard(&self, app: &mut App) {
        let failed_before = app.save_error.is_some();
        let mut error = None;
        for id in app.take_discarded() {
            if let (Some(store), Some(key)) = (&self.store, self.draft_key(&id))
                && let Err(failed) = store.discard(&key)
            {
                error = Some(failed.to_string());
            }
        }
        if error.is_none() && failed_before {
            // Without a store, no draft can be saved, so the error stays.
            error = match self.store {
                Some(_) => self.save_all(app).map(|failed| failed.to_string()),
                None => app.save_error.clone(),
            };
        }
        app.set_save_error(error);
        self.refresh_marks(app);
        app.quit_if_pending();
    }

    /// Save the drafts of all documents. Each draft is tried. The result is the first error.
    fn save_all(&self, app: &App) -> Option<DraftError> {
        let (Some(store), Some(agent)) = (&self.store, self.state.agent) else { return None };
        let drafts = app.drafts(agent, |id| self.session_of(id));
        drafts
            .iter()
            .filter_map(|draft| store.save(draft).err())
            .fold(None, |first, error| first.or(Some(error)))
    }

    /// Save the draft of the document on the screen.
    fn save_draft(&self, app: &mut App) {
        let (Some(store), Some(agent), Some(id)) =
            (&self.store, self.state.agent, app.shown_reply_id().map(str::to_owned))
        else {
            return;
        };
        let Some(session) = self.session_of(&id) else {
            if app.review().is_some_and(|review| !review.is_empty()) {
                app.set_save_error(Some(
                    "no session for this document, so the draft cannot be saved".to_owned(),
                ));
            }
            return;
        };
        let failed_before = app.save_error.is_some();
        let mut error = app.draft(agent, &session).and_then(|draft| store.save(&draft).err());
        if error.is_none() && failed_before {
            // The failed save can be of another document. Save all of them, so that the error goes away only
            // when every note is on disk. The guards of a session switch, of close, and of quit need that.
            error = self.save_all(app);
        }
        app.set_save_error(error.map(|error| error.to_string()));
    }

    /// Save the drafts of all documents after a send. A finished send clears what it took. A paste
    /// or a held Enter keeps the notes with their sent marks.
    fn save_drafts(&self, app: &mut App, result: &SendResult) {
        let (Some(store), Some(agent)) = (&self.store, self.state.agent) else { return };
        let drafts = app.drafts(agent, |id| self.session_of(id));
        let error = save_after_send(store, &drafts, result);
        app.set_save_error(error.map(|error| error.to_string()));
    }

    fn apply(&mut self, effect: Effect, app: &mut App) {
        match effect {
            Effect::None | Effect::Quit => {}
            Effect::SaveDraft => self.save_draft(app),
            Effect::Send(mode) => self.send(app, mode),
            Effect::Copy => copy_review(app, &mut SystemClipboard::new()),
            Effect::Discard => self.discard(app),
            Effect::FileOpened => {
                if let Some(id) = app.shown_reply_id().map(str::to_owned) {
                    self.restore_one(app, &id);
                }
                self.refresh_marks(app);
            }
            Effect::Reload => self.reload(app),
            Effect::PickSession(index) => self.pick_session(app, index),
        }
    }

    /// Read the replies again. The viewer finds the session again (Claude Code by pid), because a new session can
    /// replace the old one while the agent runs. It keeps only a session that the user chose in the picker.
    fn reload(&mut self, app: &mut App) {
        if matches!(app.screen, Screen::Error(_)) {
            // The start found no agent or no directory. Look again.
            let start = self.start.clone();
            let mut fresh = self.start_app(&start);
            fresh.keep_update_check(app);
            *app = fresh;
            app.set_state(self.state.clone());
            return;
        }
        let showing = *app.reply_source() == ReplySource::Ready;
        let before = self.place();
        let result = if let Some(session) = self.fixed_session() {
            read_session(&session)
        } else {
            if let Err(message) = self.locate() {
                app.set_status(Level::Error, message);
                return;
            }
            self.find_replies()
        };
        // The header shows what the lookup saw, also when the viewer keeps its old place for the drafts.
        let seen = self.state.clone();
        self.finish_reload(app, showing, before, result);
        app.set_state(seen);
    }

    /// Show the result of a reload. `showing` is true when replies were on the screen before it, and `before`
    /// is the place of the viewer before the lookup.
    fn finish_reload(
        &mut self,
        app: &mut App,
        showing: bool,
        before: Place,
        result: (ReplySource, Vec<Reply>),
    ) {
        let moved = moved(before.session.as_ref(), self.session.as_ref());
        match result {
            // Keep the reply on the screen, with the session of its notes. The toast tells why the reload failed.
            (ReplySource::Missing(message), _) if showing => {
                self.go_back(before);
                app.set_status(Level::Error, message);
            }
            _ if moved && app.has_unsaved_reply_notes() => {
                self.go_back(before);
                app.set_status(Level::Error, NOT_SAVED.to_owned());
            }
            (reply_source, replies) => {
                if moved {
                    app.drop_reply_notes();
                }
                app.cache.clear();
                show(app, reply_source, replies);
                self.watch_replies(app);
                self.restore_drafts(app);
            }
        }
    }

    /// The place of the viewer: what a lookup can change.
    fn place(&self) -> Place {
        Place {
            session: self.session.clone(),
            candidates: self.candidates.clone(),
            picked: self.picked,
            state: self.state.clone(),
            work: self.work.clone(),
        }
    }

    /// Undo a lookup that the viewer does not take.
    fn go_back(&mut self, place: Place) {
        Place {
            session: self.session,
            candidates: self.candidates,
            picked: self.picked,
            state: self.state,
            work: self.work,
        } = place;
    }

    /// Show the session that the user chose in the picker. The notes of another session leave the memory.
    fn pick_session(&mut self, app: &mut App, index: usize) {
        let before = self.place();
        let (reply_source, replies) = self.open(index);
        let moved = moved(before.session.as_ref(), self.session.as_ref());
        if moved && app.has_unsaved_reply_notes() {
            self.go_back(before);
            app.set_status(Level::Error, NOT_SAVED.to_owned());
            return;
        }
        self.picked = self.session.is_some() && index < self.candidates.len();
        if moved {
            app.drop_reply_notes();
        }
        show(app, reply_source, replies);
        self.watch_replies(app);
        self.restore_drafts(app);
    }
}

/// The view of the viewer for `start`: `last` shows a reply, and `files` shows the files.
fn start_view(start: &Start) -> StartView {
    match start {
        Start::Last => StartView::Last,
        Start::Files(_) => StartView::Files,
    }
}

/// True when the viewer starts on the file tree: with no document, or for `files` with no path. A choice of
/// sessions that `last` shows stays on the screen.
fn opens_tree(start: &Start, app: &App) -> bool {
    let no_paths = matches!(start, Start::Files(paths) if paths.is_empty());
    let picking = matches!(start, Start::Last) && matches!(app.reply_source(), ReplySource::Pick(_));
    no_paths || (app.reply_ids().is_empty() && !picking)
}

/// The files view shows no document until a file is open: a reply stays behind the list.
fn hide_reply_for_files(start: &Start, app: &mut App) {
    if matches!(start, Start::Files(_)) && app.shown_file().is_none() {
        app.show_no_document();
    }
}

/// Read the replies of a session.
fn read_session(session: &SessionRef) -> (ReplySource, Vec<Reply>) {
    match load_replies(session) {
        Ok(replies) => (ReplySource::Ready, replies),
        Err(error) => (ReplySource::Missing(error.to_string()), Vec::new()),
    }
}

/// Put the replies, or the reason for none, in the app. Replies go through `set_replies`, which
/// keeps the selected document.
fn show(app: &mut App, source: ReplySource, replies: Vec<Reply>) {
    match source {
        ReplySource::Ready => app.set_replies(replies),
        other => {
            app.set_replies(Vec::new());
            app.set_reply_source(other);
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::indexing_slicing, clippy::panic, reason = "tests assert by panicking")]
mod tests {
    use std::collections::VecDeque;
    use std::io;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::time::Duration;

    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    use super::{Canvas, EventSource, run_loop};
    use crate::agent::Agent;
    use crate::config::Config;
    use crate::replies::Reply;
    use crate::safety::Safety;
    use crate::ui::{AgentState, App, Effect, Screen, draw};

    /// Gives the scripted results in order. `Ok(None)` is a timeout. At the end, it gives `EIO`.
    struct Script(VecDeque<io::Result<Option<Event>>>);

    impl EventSource for Script {
        fn next(&mut self, _timeout: Duration) -> io::Result<Option<Event>> {
            self.0.pop_front().unwrap_or_else(|| Err(io::Error::from_raw_os_error(5)))
        }
    }

    /// Draws into a test backend and counts the draws.
    struct Counting {
        terminal: Terminal<TestBackend>,
        draws: usize,
    }

    impl Counting {
        fn new() -> Self {
            Self { terminal: Terminal::new(TestBackend::new(80, 24)).expect("terminal"), draws: 0 }
        }

        fn header(&self) -> String {
            let buffer = self.terminal.backend().buffer();
            (0..80).map(|x| buffer.cell((x, 0)).map_or(" ", |cell| cell.symbol())).collect()
        }
    }

    impl Canvas for Counting {
        fn draw(&mut self, app: &mut App) -> io::Result<()> {
            self.draws += 1;
            self.terminal.draw(|frame| draw(frame, app)).map(|_| ()).map_err(|never| match never {})
        }
    }

    fn app() -> App {
        let state = AgentState {
            agent: Some(Agent::ClaudeCode),
            safety: Safety::Clear { state: Some("idle".into()) },
        };
        let reply = Reply { id: "r1".into(), text: "# Title\n\nSome text.".into(), at: None };
        App::new(state, Screen::Viewer, vec![reply], &Config::default())
    }

    fn script(items: Vec<io::Result<Option<Event>>>) -> Script {
        Script(items.into())
    }

    #[allow(clippy::unnecessary_wraps, reason = "a script item has the type of an EventSource result")]
    fn key(c: char) -> io::Result<Option<Event>> {
        Ok(Some(Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))))
    }

    fn no_effects() -> impl FnMut(Effect, &mut App) {
        |effect, _| panic!("unexpected effect {effect:?}")
    }

    /// Waits `TOAST_LIFE` in the first call, so a toast that is open at the start has run out.
    struct Late(Script, bool);

    impl EventSource for Late {
        fn next(&mut self, timeout: Duration) -> io::Result<Option<Event>> {
            if !std::mem::replace(&mut self.1, true) {
                std::thread::sleep(crate::ui::TOAST_LIFE);
            }
            self.0.next(timeout)
        }
    }

    #[test]
    fn an_info_toast_closes_and_is_redrawn_after_its_time() {
        use crate::ui::Level;
        let mut app = app();
        app.notify(Level::Info, "toast text");
        let mut canvas = Counting::new();
        canvas.draw(&mut app).expect("draw");
        let screen = |canvas: &Counting| {
            let buffer = canvas.terminal.backend().buffer();
            (0..24)
                .flat_map(|y| (0..80).map(move |x| (x, y)))
                .map(|cell| buffer.cell(cell).map_or(" ", |c| c.symbol()).to_owned())
                .collect::<String>()
        };
        assert!(screen(&canvas).contains("toast text"), "the toast shows");
        let mut events = Late(script(vec![Ok(None)]), false);
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        run_loop(&mut app, &mut events, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        assert!(app.toast().is_none(), "the toast closed");
        assert!(!screen(&canvas).contains("toast text"), "the screen was drawn again without it");
    }

    #[test]
    fn failed_init_restores_the_terminal() {
        let restored = std::cell::Cell::new(false);
        let result: io::Result<u8> =
            super::start_terminal(|| Err(io::Error::other("no alternate screen")), || restored.set(true));
        assert!(result.is_err());
        assert!(restored.get(), "restore must run when the init fails");
        let restored = std::cell::Cell::new(false);
        let result = super::start_terminal(|| Ok(7_u8), || restored.set(true));
        assert_eq!(result.expect("init"), 7);
        assert!(!restored.get(), "restore must not run when the init works");
    }

    #[test]
    fn many_resizes_cost_one_draw() {
        let resize = || Ok(Some(Event::Resize(100, 30)));
        let mut events = script(vec![resize(), resize(), resize(), resize(), resize(), Ok(None)]);
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        run_loop(&mut app(), &mut events, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        assert_eq!(canvas.draws, 1);
    }

    #[test]
    fn pointer_moves_alone_cost_no_draw() {
        use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let mouse = |kind| {
            Ok(Some(Event::Mouse(MouseEvent { kind, column: 1, row: 1, modifiers: KeyModifiers::NONE })))
        };
        let moved = || mouse(MouseEventKind::Moved);
        let mut events = script(vec![moved(), moved(), moved(), Ok(None)]);
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        run_loop(&mut app(), &mut events, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        assert_eq!(canvas.draws, 0, "a batch of pointer moves changes nothing on the screen");
        let mut events =
            script(vec![moved(), mouse(MouseEventKind::Up(MouseButton::Left)), Ok(None), Ok(None)]);
        let mut canvas = Counting::new();
        run_loop(&mut app(), &mut events, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        assert_eq!(canvas.draws, 2, "another event and the timeout each draw");
        assert!(super::needs_draw(&Event::Resize(80, 24)));
        assert!(!super::needs_draw(&Event::Mouse(MouseEvent {
            kind: MouseEventKind::Moved,
            column: 0,
            row: 0,
            modifiers: KeyModifiers::NONE
        })));
    }

    #[test]
    fn a_click_after_a_key_in_one_batch_acts_on_the_drawn_row() {
        use crate::ui::Mode;
        use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let text = (0..200).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n\n");
        let reply = Reply { id: "r1".into(), text, at: None };
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        let mut app = App::new(state, Screen::Viewer, vec![reply], &Config::default());
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        // The first draw shows the top of the document. Block 1 is on the row of "line 1".
        let mut first = script(vec![Ok(None)]);
        run_loop(&mut app, &mut first, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        let buffer = canvas.terminal.backend().buffer().clone();
        let row = (0..24u16)
            .find(|&y| {
                (0..80u16)
                    .map(|x| buffer.cell((x, y)).map_or(" ", |c| c.symbol()))
                    .collect::<String>()
                    .contains("line 1 ")
            })
            .expect("row of block 1");
        // Blocks have a blank row between them, so the same row may be blank in the new frame.
        // Click on this row and on the next one: one of them is a block in the new frame.
        let click = |row| {
            Ok(Some(Event::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 0,
                row,
                modifiers: KeyModifiers::NONE,
            })))
        };
        let mut batch = script(vec![key('G'), click(row), click(row + 1), Ok(None)]);
        run_loop(&mut app, &mut batch, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        match app.mode {
            Mode::Block(index) => {
                assert!(index > 100, "the click hit the stale row of block 1: block {index}");
            }
            other => panic!("unexpected mode {other:?}"),
        }
    }

    #[test]
    fn stop_flag_ends_loop() {
        let mut events = script(vec![Ok(None), Ok(None), Ok(None)]);
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(true);
        run_loop(&mut app(), &mut events, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        assert_eq!(events.0.len(), 3, "the loop reads no event after the stop flag");
        assert_eq!(canvas.draws, 0);
    }

    #[test]
    fn stop_flag_set_during_wait_ends_loop() {
        /// Sets the stop flag in the wait, as a signal does.
        struct Signal<'a>(&'a AtomicBool);
        impl EventSource for Signal<'_> {
            fn next(&mut self, _timeout: Duration) -> io::Result<Option<Event>> {
                self.0.store(true, Ordering::SeqCst);
                Ok(None)
            }
        }
        let stop = AtomicBool::new(false);
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        run_loop(&mut app(), &mut Signal(&stop), &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        assert_eq!(canvas.draws, 0, "a signal stops the loop before the next draw");
    }

    #[test]
    fn read_error_ends_loop_cleanly() {
        let mut events = script(vec![Err(io::Error::from_raw_os_error(5))]);
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let result = run_loop(&mut app(), &mut events, &mut canvas, &stop, &rx, &mut no_effects());
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn a_send_from_the_quit_question_ends_the_loop() {
        use crate::send::{SendResult, apply_result};
        let enter = Ok(Some(Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))));
        let mut events =
            script(vec![key('j'), key('c'), key('x'), enter, key('q'), key('s'), key('j'), Ok(None)]);
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let mut app = app();
        let mut sent = 0;
        let mut effects = |effect: Effect, app: &mut App| {
            if matches!(effect, Effect::Send(_)) {
                sent += 1;
                apply_result(app, SendResult::Sent, "2026-11-09T14:30:00Z");
            }
        };
        run_loop(&mut app, &mut events, &mut canvas, &stop, &rx, &mut effects).expect("loop");
        assert_eq!(sent, 1);
        assert_eq!(canvas.draws, 0, "the loop ended in the same turn as the send");
    }

    #[test]
    fn quit_effect_ends_loop() {
        let mut events = script(vec![key('q'), Ok(None), Ok(None)]);
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        run_loop(&mut app(), &mut events, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        assert_eq!(events.0.len(), 2, "the loop stops at q");
    }

    #[test]
    fn other_effects_reach_the_caller() {
        let mut events = script(vec![key('r'), Ok(None), key('r'), Ok(None)]);
        let mut canvas = Counting::new();
        let (_tx, rx) = mpsc::channel();
        let stop = AtomicBool::new(false);
        let mut seen = Vec::new();
        let mut effects = |effect, _: &mut App| seen.push(effect);
        run_loop(&mut app(), &mut events, &mut canvas, &stop, &rx, &mut effects).expect("loop");
        assert_eq!(seen, [Effect::Reload, Effect::Reload]);
        assert_eq!(canvas.draws, 2);
    }

    #[test]
    fn state_update_reaches_header() {
        let mut events = script(vec![Ok(None)]);
        let mut canvas = Counting::new();
        let (tx, rx) = mpsc::channel();
        tx.send(AgentState {
            agent: Some(Agent::Pi),
            safety: Safety::Clear { state: Some("working".into()) },
        })
        .expect("send");
        let stop = AtomicBool::new(false);
        run_loop(&mut app(), &mut events, &mut canvas, &stop, &rx, &mut no_effects()).expect("loop");
        assert!(canvas.header().contains("Pi (working…)"), "{}", canvas.header());
    }
    /// A runner that is never called: the draft keys need no Rex call.
    struct NoRex;

    impl crate::rex::Runner for NoRex {
        fn run(
            &self,
            _argv: &[std::ffi::OsString],
            _stdin: Option<&[u8]>,
        ) -> io::Result<std::process::Output> {
            Err(io::Error::from_raw_os_error(5))
        }
    }

    fn viewer(
        rex: &crate::rex::Rex<NoRex>,
        work: Option<crate::replies::Source>,
    ) -> super::Viewer<'_, NoRex> {
        super::Viewer {
            rex,
            target: "block:b1",
            state: AgentState { agent: Some(Agent::ClaudeCode), safety: Safety::Clear { state: None } },
            session: Some(crate::replies::SessionRef::Pi(std::path::PathBuf::from("/sessions/one.jsonl"))),
            picked: false,
            candidates: Vec::new(),
            store: None,
            enter_delay: Duration::ZERO,
            config: Config::default(),
            work,
            start: super::Start::Last,
        }
    }

    fn source() -> crate::replies::Source {
        crate::replies::Source { agent: Agent::ClaudeCode, cwd: std::path::PathBuf::from("/work"), pid: 7 }
    }

    #[test]
    fn the_draft_key_of_a_reply_uses_its_session_and_of_a_file_the_directory() {
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let viewer = viewer(&rex, Some(source()));
        let reply = viewer.draft_key("r1").expect("reply key");
        let file = viewer.draft_key("file:a.md").expect("file key");
        assert_eq!((reply.document.as_str(), reply.session.as_str()), ("r1", "one"));
        assert_eq!((file.document.as_str(), file.session.as_str()), ("file:a.md", "files:/work"));
    }

    #[test]
    fn only_a_session_from_the_picker_is_kept() {
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let mut viewer = viewer(&rex, Some(source()));
        for agent in [Agent::ClaudeCode, Agent::Pi, Agent::OpenCode, Agent::Antigravity] {
            viewer.state.agent = Some(agent);
            viewer.picked = false;
            assert!(viewer.fixed_session().is_none(), "{agent:?}: no pick, the session is found again");
            viewer.picked = true;
            assert_eq!(viewer.fixed_session(), viewer.session, "{agent:?}: a pick stays");
        }
    }

    #[test]
    fn finding_the_session_again_drops_the_pick() {
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let mut viewer = viewer(&rex, Some(source()));
        viewer.picked = true;
        let _ = viewer.find_replies();
        assert!(!viewer.picked);
    }

    /// A Pi transcript with one reply. Its id is "1" in each session, as the step indexes of Antigravity CLI.
    fn pi_session(dir: &std::path::Path, name: &str, text: &str) -> crate::replies::SessionRef {
        let path = dir.join(format!("{name}.jsonl"));
        let lines = [
            r#"{"type":"session","version":3,"id":"s","timestamp":"2026-08-28T17:26:24.740Z","cwd":"/work"}"#
                .to_owned(),
            format!(
                concat!(
                    r#"{{"type":"message","id":"1","parentId":null,"timestamp":"2026-08-28T17:26:38.227Z","#,
                    r#""message":{{"role":"assistant","content":[{{"type":"text","text":"{text}"}}],"#,
                    r#""timestamp":1787937998227}}}}"#
                ),
                text = text
            ),
        ];
        std::fs::write(&path, lines.join("\n") + "\n").expect("write");
        crate::replies::SessionRef::Pi(path)
    }

    fn candidate(session: &crate::replies::SessionRef) -> crate::replies::Candidate {
        crate::replies::Candidate {
            session: session.clone(),
            updated: std::time::SystemTime::now(),
            last_line: "x".to_owned(),
        }
    }

    /// Two sessions `a` and `b` that share the reply id "1". The viewer shows `a` with a saved note on "1",
    /// and `b` has a saved draft of its own for "1".
    struct TwoSessions {
        dir: tempfile::TempDir,
        a: crate::replies::SessionRef,
        b: crate::replies::SessionRef,
        store: crate::draft::DraftStore,
    }

    impl TwoSessions {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("dir");
            let a = pi_session(dir.path(), "a", "text of a");
            let b = pi_session(dir.path(), "b", "text of b");
            let store = crate::draft::DraftStore { dir: dir.path().join("drafts") };
            let key = crate::draft::DraftKey {
                agent: Agent::Pi,
                session: "b".to_owned(),
                document: "1".to_owned(),
            };
            let mut draft = crate::draft::Draft::new(key, "reply 1");
            draft.review.note = "note on b".to_owned();
            store.save(&draft).expect("save b");
            Self { dir, a, b, store }
        }

        /// A viewer and an app on session `a`, with the note "note on a" on reply "1" in memory and on disk.
        fn start<'r>(&self, rex: &'r crate::rex::Rex<NoRex>) -> (super::Viewer<'r, NoRex>, App) {
            let mut viewer = viewer(rex, Some(source()));
            viewer.state.agent = Some(Agent::Pi);
            viewer.session = Some(self.a.clone());
            viewer.candidates = vec![candidate(&self.a), candidate(&self.b)];
            viewer.store = Some(self.store.clone());
            let mut app = App::new(viewer.state.clone(), Screen::Viewer, Vec::new(), &Config::default());
            let (reply_source, replies) = super::read_session(&self.a);
            super::show(&mut app, reply_source, replies);
            app.reviews.entry("1".to_owned()).or_default().note = "note on a".to_owned();
            viewer.save_draft(&mut app);
            assert!(app.save_error.is_none(), "{:?}", app.save_error);
            (viewer, app)
        }

        fn saved_note(&self, session: &str) -> String {
            let key = crate::draft::DraftKey {
                agent: Agent::Pi,
                session: session.to_owned(),
                document: "1".to_owned(),
            };
            self.store.load(&key).expect("load").expect("draft").review.note
        }
    }

    fn note_of(app: &App) -> Option<String> {
        app.review().map(|review| review.note.clone())
    }

    #[test]
    fn a_pick_of_another_session_drops_the_notes_of_the_old_one() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two.start(&rex);
        viewer.apply(Effect::PickSession(1), &mut app);
        assert!(app.doc().source.contains("text of b"), "{}", app.doc().source);
        assert_eq!(note_of(&app).as_deref(), Some("note on b"), "the draft of b, not the note of a");
        assert_eq!(app.annotation_count(), 0);
        assert_eq!(two.saved_note("a"), "note on a", "the draft of a stays on disk");
        assert_eq!(two.saved_note("b"), "note on b");
    }

    #[test]
    fn a_reload_that_finds_another_session_drops_the_notes_of_the_old_one() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two.start(&rex);
        let before = viewer.place();
        // The lookup of the reload found `b`, as `open` does.
        viewer.session = Some(two.b.clone());
        viewer.finish_reload(&mut app, true, before, super::read_session(&two.b));
        assert!(app.doc().source.contains("text of b"), "{}", app.doc().source);
        assert_eq!(note_of(&app).as_deref(), Some("note on b"));
        assert_eq!(two.saved_note("a"), "note on a");
    }

    #[test]
    fn notes_that_are_not_saved_keep_the_old_session_on_a_reload() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two.start(&rex);
        app.reviews.entry("1".to_owned()).or_default().note = "note on a, not saved".to_owned();
        app.set_save_error(Some("disk full".to_owned()));
        let before = viewer.place();
        viewer.session = Some(two.b.clone());
        viewer.candidates = vec![candidate(&two.b)];
        viewer.finish_reload(&mut app, true, before, super::read_session(&two.b));
        assert!(app.doc().source.contains("text of a"), "the old reply stays: {}", app.doc().source);
        assert_eq!(note_of(&app).as_deref(), Some("note on a, not saved"), "no note is lost");
        assert_eq!(viewer.session, Some(two.a.clone()));
        assert_eq!(viewer.candidates.len(), 2);
        assert!(app.status().is_some_and(|text| text.contains("cannot be saved")), "{:?}", app.status());
    }

    #[test]
    fn notes_that_are_not_saved_keep_the_old_session_on_a_pick() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two.start(&rex);
        app.set_save_error(Some("disk full".to_owned()));
        viewer.apply(Effect::PickSession(1), &mut app);
        assert_eq!(note_of(&app).as_deref(), Some("note on a"), "no note is lost");
        assert_eq!(viewer.session, Some(two.a.clone()));
        assert!(app.status().is_some_and(|text| text.contains("cannot be saved")), "{:?}", app.status());
    }

    /// Session `a` with two replies, "1" on the screen and "2", each with a note in memory. The draft of "2" is
    /// not on disk: its save failed before.
    fn two_replies<'r>(
        two: &TwoSessions,
        rex: &'r crate::rex::Rex<NoRex>,
    ) -> (super::Viewer<'r, NoRex>, App) {
        let (viewer, mut app) = two.start(rex);
        let reply = |id: &str| Reply { id: id.to_owned(), text: format!("text {id}"), at: None };
        super::show(&mut app, crate::ui::ReplySource::Ready, vec![reply("1"), reply("2")]);
        app.reviews.entry("2".to_owned()).or_default().note = "note on 2".to_owned();
        app.set_save_error(Some("disk full".to_owned()));
        (viewer, app)
    }

    fn key_of(document: &str) -> crate::draft::DraftKey {
        crate::draft::DraftKey { agent: Agent::Pi, session: "a".to_owned(), document: document.to_owned() }
    }

    #[test]
    fn a_good_save_after_a_failed_one_saves_the_other_documents_too() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (viewer, mut app) = two_replies(&two, &rex);
        viewer.save_draft(&mut app);
        assert!(app.save_error.is_none(), "{:?}", app.save_error);
        let saved = two.store.load(&key_of("2")).expect("load").expect("draft of 2");
        assert_eq!(saved.review.note, "note on 2");
    }

    #[test]
    fn a_good_save_keeps_the_error_while_another_document_cannot_be_saved() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two_replies(&two, &rex);
        std::fs::create_dir_all(two.store.path(&key_of("2"))).expect("block the draft of 2");
        viewer.save_draft(&mut app);
        assert!(app.save_error.is_some(), "the note on 2 is not on disk");
        let before = viewer.place();
        viewer.session = Some(two.b.clone());
        viewer.finish_reload(&mut app, true, before, super::read_session(&two.b));
        assert_eq!(viewer.session, Some(two.a.clone()), "the switch waits until the note on 2 is saved");
    }

    /// Discard the notes of the reply on the screen with `X` and `y`.
    fn discard_shown(viewer: &mut super::Viewer<'_, NoRex>, app: &mut App) {
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        let _ = app.handle_key(key('X'));
        let effect = app.handle_key(key('y'));
        assert_eq!(effect, Effect::Discard);
        viewer.apply(effect, app);
    }

    #[test]
    fn a_discard_keeps_the_error_while_another_document_cannot_be_saved() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two_replies(&two, &rex);
        std::fs::create_dir_all(two.store.path(&key_of("2"))).expect("block the draft of 2");
        discard_shown(&mut viewer, &mut app);
        assert!(app.save_error.is_some(), "the note on 2 is not on disk");
    }

    #[test]
    fn a_discard_after_a_failed_save_saves_the_other_documents() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two_replies(&two, &rex);
        discard_shown(&mut viewer, &mut app);
        assert!(app.save_error.is_none(), "{:?}", app.save_error);
        assert_eq!(two.store.load(&key_of("2")).expect("load").expect("draft of 2").review.note, "note on 2");
        assert!(two.store.load(&key_of("1")).expect("load").is_none(), "the draft of 1 is gone");
    }

    #[test]
    fn a_failed_reload_keeps_the_session_of_the_replies_on_the_screen() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two.start(&rex);
        let before = viewer.place();
        // The lookup found `b`, but its transcript is gone (`/clear`).
        viewer.session = Some(two.b.clone());
        viewer.candidates = vec![candidate(&two.b)];
        viewer.picked = false;
        let missing = (crate::ui::ReplySource::Missing("no transcript".to_owned()), Vec::new());
        viewer.finish_reload(&mut app, true, before, missing);
        assert!(app.doc().source.contains("text of a"));
        assert_eq!(viewer.session, Some(two.a.clone()), "the notes on the screen keep the key of a");
        assert_eq!(viewer.candidates.len(), 2);
        assert_eq!(viewer.draft_key("1").expect("key").session, "a");
        assert_eq!(note_of(&app).as_deref(), Some("note on a"));
    }

    #[test]
    fn a_reload_that_the_viewer_does_not_take_keeps_the_agent_and_the_directory() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two.start(&rex);
        let before = viewer.place();
        // The lookup found another agent in another directory, as `locate` does, and then no transcript.
        viewer.state.agent = Some(Agent::Codex);
        viewer.work = Some(crate::replies::Source { cwd: std::path::PathBuf::from("/other"), ..source() });
        viewer.session = Some(two.b.clone());
        let missing = (crate::ui::ReplySource::Missing("no transcript".to_owned()), Vec::new());
        viewer.finish_reload(&mut app, true, before, missing);
        assert_eq!(viewer.state.agent, Some(Agent::Pi), "the notes on the screen keep their agent");
        assert_eq!(
            viewer.work.as_ref().map(|work| work.cwd.clone()),
            Some(std::path::PathBuf::from("/work"))
        );
        let key = viewer.draft_key("1").expect("key");
        assert_eq!((key.agent, key.session.as_str()), (Agent::Pi, "a"));
    }

    #[test]
    fn a_reload_with_a_picked_session_reads_that_session_again() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two.start(&rex);
        viewer.picked = true;
        pi_session(two.dir.path(), "a", "new text of a");
        viewer.reload(&mut app);
        assert!(app.doc().source.contains("new text of a"), "{}", app.doc().source);
        assert_eq!(viewer.session, Some(two.a.clone()));
        assert!(viewer.picked, "the pick stays");
        assert_eq!(note_of(&app).as_deref(), Some("note on a"), "the same session keeps its notes");
    }

    #[test]
    fn a_reload_without_a_pick_looks_for_the_session_again() {
        let two = TwoSessions::new();
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let (mut viewer, mut app) = two.start(&rex);
        pi_session(two.dir.path(), "a", "new text of a");
        viewer.reload(&mut app);
        // The look asks Rex for the agent first. The test runner fails, so the toast shows that error. The viewer
        // did not read the old session again, so the new text of `a` does not show.
        assert!(app.status().is_some(), "the lookup ran and failed");
        assert!(!app.doc().source.contains("new text of a"), "{}", app.doc().source);
        assert_eq!(viewer.session, Some(two.a.clone()));
    }

    #[test]
    fn a_file_has_a_draft_key_without_a_reply_session() {
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let mut viewer = viewer(&rex, Some(source()));
        viewer.session = None;
        assert!(viewer.draft_key("r1").is_none(), "a reply needs its session");
        assert!(viewer.draft_key("file:a.md").is_some(), "a file needs only the directory");
    }
    #[test]
    fn a_failed_look_keeps_the_known_agent_and_directory() {
        let rex = crate::rex::Rex::new(std::path::PathBuf::from("rex"), "session:s".to_owned(), NoRex);
        let mut viewer = viewer(&rex, Some(source()));
        assert!(viewer.locate().is_err(), "the runner always fails");
        assert!(viewer.work.is_some() && viewer.state.agent.is_some(), "the drafts need them");
        assert!(viewer.draft_key("file:a.md").is_some());
    }

    #[test]
    fn last_with_a_choice_of_sessions_keeps_the_choice_and_files_open_the_tree() {
        let candidate = crate::replies::Candidate {
            session: crate::replies::SessionRef::Pi(std::path::PathBuf::from("/s.jsonl")),
            updated: std::time::SystemTime::now(),
            last_line: "x".to_owned(),
        };
        let mut app = App::new(
            AgentState { agent: Some(Agent::Pi), safety: Safety::Clear { state: None } },
            Screen::Viewer,
            Vec::new(),
            &Config::default(),
        )
        .with_root(std::path::PathBuf::from("/work"));
        app.set_reply_source(crate::ui::ReplySource::Pick(vec![candidate]));
        assert!(!super::opens_tree(&super::Start::Last, &app));
        assert!(super::opens_tree(&super::Start::Files(Vec::new()), &app));
        let empty = App::new(
            AgentState { agent: Some(Agent::Pi), safety: Safety::Clear { state: None } },
            Screen::Viewer,
            Vec::new(),
            &Config::default(),
        );
        assert!(super::opens_tree(&super::Start::Last, &empty), "no document at all: the tree");
    }

    #[test]
    fn last_starts_the_last_reply_view_and_files_the_files_view() {
        use crate::ui::StartView;
        let mut app = App::new(
            AgentState { agent: Some(Agent::Pi), safety: Safety::Clear { state: None } },
            Screen::Viewer,
            Vec::new(),
            &Config::default(),
        )
        .with_root(std::path::PathBuf::from("/work"));
        app.set_replies(vec![Reply { id: "r".into(), text: "hi\n".into(), at: None }]);
        super::hide_reply_for_files(&super::Start::Last, &mut app);
        assert!(app.shown_reply_id().is_some(), "the last view keeps its reply");
        super::hide_reply_for_files(&super::Start::Files(Vec::new()), &mut app);
        assert!(app.shown_reply_id().is_none(), "the files view with no file shows no document");
        assert_eq!(super::start_view(&super::Start::Last), StartView::Last);
        assert_eq!(super::start_view(&super::Start::Files(Vec::new())), StartView::Files);
        assert_eq!(super::start_view(&super::Start::Files(vec!["a.md".into()])), StartView::Files);
    }
}
