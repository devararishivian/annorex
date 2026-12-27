//! The state of the viewer and its keys.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;

use super::editor::{Editor, EditorResult};
use super::focus::Mode;
use super::hits::HitMap;
use super::mouse::{Scroll, Tops};
use super::toast::{Level, Toast};
use super::tree::{Finder, Tree};
use crate::agent::Agent;
use crate::config::Config;
use crate::deliver::DeliveryMode;
use crate::doc::{Doc, DocKind};
use crate::draft::{Draft, DraftKey, Editing};
use crate::files::{FileNotice, LoadedFile, Scan, Stamp};
use crate::highlight::{COLOR_FILE_LIMIT, COLOR_LINE_LIMIT, LineStyles, highlight, language_for_path};
use crate::keys::Action;
use crate::payload::sanitize;
use crate::replies::{Candidate, Reply};
use crate::review::{Annotation, Kind, Review, Scope, Section, reanchor_quote, reanchor_range};
use crate::safety::Safety;
use crate::watch::{self, Change, ChangeKind, Known};
use crate::wrap::WrapCache;

/// The agent in the target pane and its state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentState {
    /// `None` when the pane does not run a supported agent.
    pub agent: Option<Agent>,
    pub safety: Safety,
}

impl AgentState {
    /// For example `Claude Code (idle)`, `Pi (working…)`, `OpenCode (waiting for permission)`.
    pub fn header_text(&self) -> String {
        self.text_with(|agent| agent.host().display_name())
    }

    /// The same as `header_text` with the short label, for a header too narrow for the full name.
    pub fn header_text_short(&self) -> String {
        self.text_with(|agent| agent.host().label())
    }

    fn text_with(&self, name: impl Fn(Agent) -> &'static str) -> String {
        let Some(agent) = self.agent else { return "no agent".to_owned() };
        let name = name(agent);
        let state = match &self.safety {
            Safety::Blocked { kind: Some(kind), .. } => format!("waiting for {kind}"),
            Safety::Blocked { kind: None, .. } => "blocked".to_owned(),
            Safety::Clear { state: Some(state) } if state == "working" => "working…".to_owned(),
            Safety::Clear { state: Some(state) } => state.clone(),
            Safety::Clear { state: None } => "unknown".to_owned(),
        };
        format!("{name} ({state})")
    }
}

/// What the viewer shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    Viewer,
    /// More than one session can be the session of the agent. The user chooses one.
    Picker(Vec<Candidate>),
    /// A message, for example "no reply yet". `r` tries again.
    Error(String),
}

/// Where the replies come from. A problem here does not block the files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplySource {
    /// The replies of the agent are loaded.
    Ready,
    /// More than one session can be the session of the agent. The user chooses one.
    Pick(Vec<Candidate>),
    /// No replies, with the reason, for example "no reply yet". `r` tries again.
    Missing(String),
}

/// What the caller must do after a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    None,
    Quit,
    Reload,
    PickSession(usize),
    /// The review or the editor of the current reply changed. The caller saves the draft.
    SaveDraft,
    /// Give the notes of the reply on the screen to the agent.
    Send(DeliveryMode),
    /// Copy the notes to the clipboard.
    Copy,
    /// The review of the reply on the screen is gone. The caller removes the draft file.
    Discard,
    /// A new file is on the screen. The caller restores its saved draft.
    FileOpened,
}

/// The most files that the viewer keeps open.
pub(crate) const MAX_OPEN_FILES: usize = 50;

/// The id of the document of a file.
pub fn file_id(relative: &Path) -> String {
    format!("file:{}", relative.display())
}

/// What the viewer knows about an open file.
#[derive(Debug)]
pub(crate) struct OpenFile {
    pub(crate) relative: PathBuf,
    pub(crate) kind: DocKind,
    #[allow(dead_code, reason = "the watcher in a later task reads it")]
    pub(crate) stamp: Stamp,
    /// The size of the file on disk in bytes.
    pub(crate) size: u64,
    /// The number of lines of the text.
    pub(crate) lines: usize,
    /// The name of the grammar of the file, for example `Rust`.
    pub(crate) language: Option<String>,
    /// Why a file with a grammar has no colors: `large file` or `long line`.
    pub(crate) no_colors: Option<&'static str>,
    /// The syntax styles of each line of the text. The viewer computes them once at load, because
    /// a large file takes a long time.
    pub(crate) styles: Option<Arc<Vec<LineStyles>>>,
    /// The colors of a large file, from the thread that computes them. A reload makes a new `OpenFile`, so
    /// the colors of an old text have no receiver and never reach the new text.
    pub(crate) colors_rx: Option<std::sync::mpsc::Receiver<Vec<LineStyles>>>,
    /// Why the viewer shows the file in part or not at all.
    pub(crate) notice: Option<FileNotice>,
}

impl OpenFile {
    /// What the viewer keeps of a loaded file.
    fn of(loaded: &LoadedFile) -> Self {
        let first_line = loaded.text.lines().next().unwrap_or_default();
        let language = (loaded.notice != Some(FileNotice::Binary))
            .then(|| language_for_path(&loaded.relative, first_line))
            .flatten();
        let no_colors = language.and_then(|_| {
            if loaded.text.len() > COLOR_FILE_LIMIT {
                Some("large file")
            } else if loaded.text.split('\n').any(|line| line.len() > COLOR_LINE_LIMIT) {
                Some("long line")
            } else {
                None
            }
        });
        let kind = DocKind::of(&loaded.relative);
        // Only a plain text file shows its styles. A Markdown file colors its code blocks itself.
        let colored = language.filter(|_| kind == DocKind::Plain && no_colors.is_none());
        let (mut styles, mut colors_rx) = (None, None);
        if let Some(language) = colored {
            let text = sanitize(&loaded.text);
            if text.len() <= COLOR_NOW_LIMIT {
                styles = highlight(&language, &text).map(Arc::new);
            } else {
                let (sender, receiver) = std::sync::mpsc::channel();
                colors_rx = Some(receiver);
                std::thread::spawn(move || {
                    if let Some(styles) = highlight(&language, &text) {
                        // The user can close the file before: then nobody reads the result.
                        let _ = sender.send(styles);
                    }
                });
            }
        }
        Self {
            relative: loaded.relative.clone(),
            kind,
            stamp: loaded.stamp,
            size: loaded.size,
            lines: loaded.text.lines().count(),
            language: language.map(|language| language.name().to_owned()),
            no_colors,
            styles,
            colors_rx,
            notice: loaded.notice,
        }
    }
}

/// A source file up to this size in bytes gets its colors at the open. The colors of a larger file take a
/// time that the user notices, so a thread computes them and the text shows first.
const COLOR_NOW_LIMIT: usize = 16 * 1024;

/// A question that waits for a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Confirm {
    /// Delete this annotation? `y` or `n`.
    Annotation(u64),
    /// Discard the notes of this reply? `y` or `n`.
    Discard,
    /// Quit with unsent notes: `s`, `k`, `d`, or `esc`.
    Quit,
    /// Close the file on the screen, which has unsent notes? `y` or `n`.
    CloseFile,
    /// Paste the notes without Enter? `y` or `n`.
    Paste,
    /// Send the notes to the agent? `y`. Each other key cancels.
    Send,
}

/// Where the keys go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Focus {
    /// The file tree, on the left or over the document.
    Tree,
    Doc,
    /// The card rail, or the annotation list where the window has no rail.
    Rail,
    /// The centered box: the reply list or the finder.
    Box,
}

/// What the centered box shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BoxView {
    /// The documents, or the sessions to choose from.
    Replies,
    Finder,
}

/// The parts that the last frame showed beside the document.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools, reason = "independent facts of one frame")]
pub(crate) struct Docked {
    /// The tree on the left.
    pub(crate) tree: bool,
    /// The card rail or the annotation list on the right.
    pub(crate) rail: bool,
    /// The card rail on the right (from 120 columns).
    pub(crate) cards: bool,
}

/// The view that the viewer starts as. It decides whether the tree shows at the start and which keys the
/// footer shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StartView {
    /// `open last`: a reply. The tree shows only after the tree key.
    Last,
    /// `open files`: the files. The tree shows on the left.
    #[default]
    Files,
}

/// The text that the user marked with `v` or `V`. The anchor is where the marking started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Selection {
    Chars { anchor: usize },
    Lines { anchor: usize },
}

/// The toast message when a note key finds no text, in block mode and in text mode.
const NOTHING_TO_ANNOTATE: &str = "nothing to annotate";

/// The toast message when a note key finds no focused block in block mode.
const CHOOSE_A_BLOCK: &str = "choose a block first (j/k or a click)";

/// The toast message when the text under a note is gone after a new read.
const MOVED_TEXT: &str = "The text under your note is gone after the new read, so the editor closed.";

/// The toast message when the whole-file key finds no file on the screen.
const FILE_NOTES_ONLY: &str = "whole-file notes are for files";

/// Where the user was in a reply when the reply list opened: the cursor, the scroll, the mode, and the
/// selection. `esc` in the list puts them back after a preview.
#[derive(Debug, Clone, Copy)]
struct ViewPlace {
    cursor: usize,
    top: usize,
    mode: Mode,
    selection: Option<Selection>,
}

/// The state of the viewer.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools, reason = "independent flags of the viewer state")]
pub struct App {
    pub state: AgentState,
    pub screen: Screen,
    pub(crate) replies: Vec<Reply>,
    pub(crate) selected: usize,
    pub(crate) doc: Doc,
    pub(crate) cache: WrapCache,
    /// The `DocLine` at the top of the view. A resize keeps it.
    pub(crate) top: usize,
    /// A byte offset in the source of the document. In block mode it is the start of the focused block.
    pub(crate) cursor: usize,
    /// Block mode (the default) or text mode.
    pub(crate) mode: Mode,
    /// The width of the text in the last frame. 0 before the first frame.
    pub(crate) width: u16,
    /// The index of the first visual row on the screen in the last frame.
    pub(crate) top_row: usize,
    /// False after the user hid the tree, and at the start of the last-reply view.
    pub(crate) tree_open: bool,
    /// The view that the viewer started as.
    start_view: StartView,
    /// The annotation list is open where the window has no card rail.
    pub(crate) list_open: bool,
    /// The centered box, when one is open.
    pub(crate) boxed: Option<BoxView>,
    /// The reply list at the start of the last-reply view is open. `esc` quits there.
    pub(crate) start_box: bool,
    /// The reply that showed when the reply list opened. `esc` restores it.
    reply_at_open: Option<String>,
    /// The place in that reply.
    place_at_open: Option<ViewPlace>,
    /// What the last frame showed beside the document. The keys `tab`, `T`, and `a` use it.
    pub(crate) docked: Docked,
    /// The cursor of the reply list.
    pub(crate) panel_index: usize,
    pub(crate) picker_index: usize,
    pub(crate) reply_source: ReplySource,
    pub(crate) focus: Focus,
    /// The text of the find input while the user types it.
    pub(crate) find_input: Option<String>,
    /// The help screen is open. Any key closes it.
    pub help_open: bool,
    pub(crate) query: Option<String>,
    /// The message in the toast. One toast at a time.
    pub(crate) toast: Option<Toast>,
    /// The height of the document area in the last frame.
    pub(crate) page: usize,
    /// The clickable areas of the last frame.
    pub(crate) hits: HitMap,
    /// The time and the cell of the last click in the document text, for the double click.
    pub(crate) last_click: Option<(Instant, u16, u16)>,
    /// The anchor of a drag that started in the document text.
    pub(crate) drag: Option<usize>,
    /// The scroll of the mouse wheel. Any key ends it.
    pub(crate) scroll: Scroll,
    /// The first row of each list in the last frame.
    pub(crate) tops: Tops,
    /// The text area of the document in the last frame.
    pub(crate) text_area: Rect,
    /// The time zone of the times in the reply list. The default is the system zone.
    pub(crate) zone: jiff::tz::TimeZone,
    pub(crate) config: Config,
    /// The annotations of each reply, by reply id.
    pub(crate) reviews: HashMap<String, Review>,
    /// The time of the last send of each reply that has one. A change removes the entry.
    pub(crate) sent: HashMap<String, String>,
    pub(crate) selection: Option<Selection>,
    /// The action strip shows: a selection is finished. A drag that ends, a double click, `enter` in
    /// block mode, and the `v` or `V` that ends a selection open it. Each other key in the
    /// document, a press of the mouse, and another document close it.
    pub(crate) bar_open: bool,
    /// The dialog for a whole-file note shows: the whole-file key or its hint opened it. The next
    /// key closes it. Only the note keys and the dialog buttons act while it shows.
    pub(crate) file_dialog: bool,
    /// The note menu shows, with the focus on this row. The menu key opened it.
    pub note_menu: Option<usize>,
    pub(crate) editor: Option<Editor>,
    /// True when the terminal reports `shift+enter` as its own key. The tui sets it at start. The
    /// footer of the note box then names `shift+enter` and not `ctrl+j`.
    pub shift_enter: bool,
    /// The annotation that the editor changes. `None` for a new annotation.
    pub(crate) editing_id: Option<u64>,
    /// Editors of replies that are not on the screen.
    parked: HashMap<String, Editing>,
    pub(crate) annotation_index: usize,
    /// The annotation that waits for `y` or `n`.
    pub(crate) confirm: Option<Confirm>,
    /// The footer hint of the rail after the edit or the remove key found several notes at the focus:
    /// the number of notes and true for the remove key. The next key other than up and down clears it.
    pub(crate) rail_hint: Option<(usize, bool)>,
    /// The ids of the notes that the edit or remove flow started with. While set, the rail moves only among them.
    rail_scope: Option<Vec<u64>>,
    /// A send or a discard from the quit question. The viewer ends when it works.
    quit_after: bool,
    exit: bool,
    /// The id of the reply in `doc`.
    pub(super) shown_id: Option<String>,
    /// Why the last save of the draft failed.
    pub(crate) save_error: Option<String>,
    /// The work directory. `None` when the viewer has no files.
    pub(crate) root: Option<PathBuf>,
    /// The open files by document id . `replies` keeps their texts after the replies, in open order.
    pub(crate) files: HashMap<String, OpenFile>,
    /// The ids of the documents whose review the last discard removed. The caller removes the drafts.
    discarded: Vec<String>,
    pub(crate) tree: Tree,
    pub(crate) finder: Finder,
    marks: HashSet<String>,
    /// The open files that changed on disk since they were read, by document id.
    pub(crate) changes: HashMap<String, ChangeKind>,
    known: Option<Known>,
    watch_rx: Option<std::sync::mpsc::Receiver<Change>>,
    /// The lists of files that the agent changed, from the thread of `changes::spawn_poll`.
    changes_rx: Option<std::sync::mpsc::Receiver<Vec<PathBuf>>>,
    /// Keeps the thread of `changes_rx` alive.
    changes_token: Option<Arc<()>>,
    /// True after the first list: later lists can announce new files.
    changes_seen: bool,
    /// The files that are new in the changed list since the user looked at the tree.
    new_changed: usize,
    scan_rx: Option<std::sync::mpsc::Receiver<Scan>>,
    /// True when the tree lists the names that start with a dot.
    show_hidden: bool,
    /// The ids of the newest reply, from the thread of `news::reply_looker`.
    replies_rx: Option<std::sync::mpsc::Receiver<crate::news::ReplyLook>>,
    /// Keeps the thread of `replies_rx` alive.
    replies_token: Option<Arc<()>>,
    /// True when the agent has a reply that the viewer has not read.
    new_reply: bool,
    /// The id of the session that holds the replies on the screen, when it is known.
    reply_session: Option<String>,
    /// The notice of a newer release, from the thread of the update check.
    update_rx: Option<std::sync::mpsc::Receiver<String>>,
    /// The notice of a newer release. It shows last in the banner.
    update_notice: Option<String>,
}

impl App {
    pub fn new(state: AgentState, screen: Screen, replies: Vec<Reply>, config: &Config) -> Self {
        let mut app = Self {
            state,
            screen,
            replies: Vec::new(),
            selected: 0,
            doc: Doc::parse(""),
            cache: WrapCache::default(),
            top: 0,
            cursor: 0,
            mode: Mode::Browse,
            width: 0,
            top_row: 0,
            tree_open: true,
            start_view: StartView::default(),
            list_open: false,
            boxed: None,
            start_box: false,
            reply_at_open: None,
            place_at_open: None,
            docked: Docked::default(),
            panel_index: 0,
            picker_index: 0,
            reply_source: ReplySource::Ready,
            focus: Focus::Doc,
            find_input: None,
            help_open: false,
            query: None,
            toast: None,
            page: 20,
            hits: HitMap::default(),
            last_click: None,
            drag: None,
            scroll: Scroll::default(),
            tops: Tops::default(),
            text_area: Rect::default(),
            zone: jiff::tz::TimeZone::system(),
            config: config.clone(),
            reviews: HashMap::new(),
            sent: HashMap::new(),
            selection: None,
            bar_open: false,
            file_dialog: false,
            note_menu: None,
            editor: None,
            shift_enter: false,
            editing_id: None,
            parked: HashMap::new(),
            annotation_index: 0,
            confirm: None,
            rail_hint: None,
            rail_scope: None,
            quit_after: false,
            exit: false,
            shown_id: None,
            save_error: None,
            root: None,
            files: HashMap::new(),
            discarded: Vec::new(),
            tree: Tree::default(),
            finder: Finder::default(),
            marks: HashSet::new(),
            changes: HashMap::new(),
            known: None,
            watch_rx: None,
            changes_rx: None,
            changes_token: None,
            changes_seen: false,
            new_changed: 0,
            scan_rx: None,
            show_hidden: false,
            replies_rx: None,
            replies_token: None,
            new_reply: false,
            reply_session: None,
            update_rx: None,
            update_notice: None,
        };
        if !replies.is_empty() {
            app.replies = replies;
            app.show_reply(0);
        }
        app
    }

    /// Add the files of the work directory `root` to the viewer. Open files, the tree, and the finder need it.
    #[must_use]
    pub fn with_root(mut self, root: PathBuf) -> Self {
        self.root = Some(root);
        self
    }

    /// Start the viewer as `view`. The last-reply view starts with the tree hidden.
    #[must_use]
    pub fn with_start_view(mut self, view: StartView) -> Self {
        self.start_view = view;
        self.tree_open = view == StartView::Files;
        self
    }

    /// Open the reply list at the start of the last-reply view, with the newest reply selected. One reply
    /// or none gives no list. `esc` quits from this list.
    pub fn open_start_list(&mut self) {
        let ready = self.screen == Screen::Viewer && self.reply_source == ReplySource::Ready;
        if self.start_view == StartView::Last && ready && self.replies.len() >= 2 && self.boxed.is_none() {
            self.boxed = Some(BoxView::Replies);
            self.focus = Focus::Box;
            self.panel_index = 0;
            self.reply_at_open = self.replies.get(self.selected).map(|reply| reply.id.clone());
            self.start_box = true;
        }
    }

    /// The view that the viewer started as.
    pub(crate) fn start_view(&self) -> StartView {
        self.start_view
    }

    /// The id of the document on the screen. `None` when there is none.
    pub(crate) fn shown_id(&self) -> Option<&str> {
        self.shown_id.as_deref()
    }

    /// True when the viewer has a work directory, so it has files.
    pub fn has_root(&self) -> bool {
        self.root.is_some()
    }

    /// True when `id` is the id of an open file.
    pub fn is_file(&self, id: &str) -> bool {
        self.files.contains_key(id)
    }

    /// Add a file to the open files and show it. An open file is only selected.
    pub fn open_file(&mut self, loaded: LoadedFile) -> Effect {
        let id = file_id(&loaded.relative);
        if let Some(index) = self.replies.iter().position(|reply| reply.id == id) {
            self.show_reply(index);
            return Effect::None;
        }
        if self.files.len() >= MAX_OPEN_FILES {
            self.notify(Level::Warning, "Too many open files. Close one with W.");
            return Effect::None;
        }
        self.files.insert(id.clone(), OpenFile::of(&loaded));
        self.replies.push(Reply { id, text: loaded.text, at: None });
        self.screen = Screen::Viewer;
        // A file on the screen is the work now: the choice of a session waits in the reply list.
        if matches!(self.reply_source, ReplySource::Pick(_)) && self.boxed == Some(BoxView::Replies) {
            self.close_box();
        }
        self.show_reply(self.replies.len() - 1);
        self.sync_watch();
        Effect::None
    }

    /// The path of the file on the screen, relative to the root.
    pub fn shown_file(&self) -> Option<&Path> {
        self.files.get(self.shown_id.as_deref()?).map(|file| file.relative.as_path())
    }

    /// True when the file is open, so `[` and `]` reach it.
    pub(crate) fn is_open(&self, relative: &Path) -> bool {
        self.files.contains_key(&file_id(relative))
    }

    /// True while a thread computes the colors of an open file.
    pub(crate) fn waits_for_colors(&self) -> bool {
        self.files.values().any(|file| file.colors_rx.is_some())
    }

    /// Take the colors of the large files when they are ready. True when the document on the screen changed.
    /// The colors change only the look: the text, the notes, the cursor, and the scroll position stay.
    fn poll_colors(&mut self) -> bool {
        let mut changed = false;
        for (id, file) in &mut self.files {
            let Some(receiver) = &file.colors_rx else { continue };
            match receiver.try_recv() {
                Ok(styles) => {
                    if self.shown_id.as_deref() == Some(id.as_str()) {
                        let doc = std::mem::replace(&mut self.doc, Doc::parse(""));
                        self.doc = doc.with_styles(Some(&styles));
                        self.cache.clear();
                        changed = true;
                    }
                    file.styles = Some(Arc::new(styles));
                    file.colors_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => file.colors_rx = None,
            }
        }
        changed
    }

    /// Put the result of a scan of the work directory in the tree.
    pub fn set_scan(&mut self, scan: Scan) {
        self.tree.load(scan);
        // A finder that opened before the scan ended has no paths yet.
        self.finder.set_paths(self.tree.file_paths());
    }

    /// Set the files that the agent changed in its last turns. The tree and the finder put them first.
    pub fn set_changed(&mut self, changed: Vec<PathBuf>) {
        self.tree.set_changed(changed);
        self.finder.set_paths(self.tree.file_paths());
    }

    /// Scan the work directory on a thread. [`App::poll_scan`] takes the result.
    pub fn start_scan(&mut self) {
        let Some(root) = self.root.clone() else { return };
        let show_hidden = self.show_hidden;
        let (sender, receiver) = std::sync::mpsc::channel();
        self.scan_rx = Some(receiver);
        std::thread::spawn(move || {
            // The viewer can end before the scan: then nobody reads the result.
            let _ = sender.send(crate::files::scan(&root, show_hidden));
        });
    }

    /// Take the result of the scan when it is ready. True when the tree changed.
    pub fn poll_scan(&mut self) -> bool {
        let Some(receiver) = &self.scan_rx else { return false };
        match receiver.try_recv() {
            Ok(scan) => {
                self.scan_rx = None;
                self.set_scan(scan);
                true
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => false,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                self.scan_rx = None;
                self.set_scan(Scan { entries: Vec::new(), truncated: false });
                true
            }
        }
    }

    /// The ids of the documents with a saved draft that no send covered. Their files show `●`.
    pub fn set_draft_marks(&mut self, ids: &[String]) {
        self.marks = ids.iter().cloned().collect();
    }

    /// True when the file has notes that no send took: in the open file, or in a draft on disk.
    pub(crate) fn is_marked(&self, relative: &Path) -> bool {
        let id = file_id(relative);
        match self.reviews.get(&id) {
            Some(review) => review.has_unsent(),
            None => self.marks.contains(&id),
        }
    }

    /// Read a file of the work directory and show it. A failure goes to the toast.
    pub(super) fn open_path(&mut self, relative: &Path) -> Effect {
        let Some(root) = self.root.clone() else { return Effect::None };
        match crate::files::load(&root, relative) {
            Ok(loaded) => {
                let before = self.replies.len();
                self.open_file(loaded);
                if self.replies.len() > before { Effect::FileOpened } else { Effect::None }
            }
            Err(error) => {
                self.notify(Level::Error, error.to_string());
                Effect::None
            }
        }
    }

    /// Show the file tree. The viewer starts with it when no file is open.
    pub fn open_tree(&mut self) {
        self.tree_open = true;
        self.close_box_only();
        self.focus_tree();
    }

    /// Give the tree the focus. The user sees the changed files now, so the banner about them ends.
    fn focus_tree(&mut self) {
        self.focus = Focus::Tree;
        self.tree.stop_filter();
        self.new_changed = 0;
    }

    /// The tree is on the screen at the left of the document. The user sees the changed files, so the
    /// banner about them ends.
    pub(crate) fn tree_seen(&mut self) {
        self.new_changed = 0;
    }

    /// Show the tree with a directory open and the cursor on it.
    pub fn reveal_dir(&mut self, relative: &Path) {
        self.tree.reveal(relative);
        self.open_tree();
    }

    /// Tell the watch thread which files are open and what they looked like when read.
    fn sync_watch(&self) {
        let Some(known) = &self.known else { return };
        let list: Vec<(PathBuf, Stamp)> = self
            .replies
            .iter()
            .filter_map(|reply| self.files.get(&reply.id))
            .map(|file| (file.relative.clone(), file.stamp))
            .collect();
        if let Ok(mut guard) = known.lock() {
            *guard = list;
        }
    }

    /// Start the thread that looks at the open files every two seconds.
    pub fn start_watch(&mut self) {
        let Some(root) = self.root.clone() else { return };
        let known: Known = Known::default();
        self.watch_rx = Some(watch::spawn(root, &known));
        self.known = Some(known);
        self.sync_watch();
    }

    /// Start the thread that looks at the transcript of the agent. `look` is the look of
    /// [`crate::changes::looker`].
    pub fn start_changes(&mut self, look: impl FnMut() -> Option<Vec<PathBuf>> + Send + 'static) {
        let (receiver, token) = crate::changes::spawn_poll(crate::changes::EVERY, look);
        self.changes_rx = Some(receiver);
        self.changes_token = Some(token);
    }

    /// Watch for new replies on a thread. A new look replaces the old thread.
    pub fn start_reply_poll(
        &mut self,
        look: impl FnMut() -> Option<crate::news::ReplyLook> + Send + 'static,
    ) {
        let (receiver, token) = crate::changes::spawn_poll(crate::changes::EVERY, look);
        self.replies_rx = Some(receiver);
        self.replies_token = Some(token);
    }

    /// Take the notice of a newer release from the thread of the update check.
    pub fn start_update_check(&mut self, rx: std::sync::mpsc::Receiver<String>) {
        self.update_rx = Some(rx);
    }

    /// Keep the update check of `old` when this app replaces it.
    pub(crate) fn keep_update_check(&mut self, old: &mut App) {
        self.update_rx = old.update_rx.take();
        self.update_notice = old.update_notice.take();
    }

    /// Stop watching for new replies.
    pub fn stop_reply_poll(&mut self) {
        self.replies_rx = None;
        self.replies_token = None;
    }

    /// Set the session that holds the replies on the screen.
    pub fn set_reply_session(&mut self, session: Option<String>) {
        self.reply_session = session;
    }

    /// The newest reply of the agent has the id `newest` in `session`. The banner shows when the viewer has
    /// another reply or another session: two sessions can have the same reply id.
    pub fn reply_polled(&mut self, session: &str, newest: &str) {
        let mine =
            self.replies.iter().find(|reply| !self.files.contains_key(&reply.id)).map(|r| r.id.as_str());
        let other_session = self.reply_session.as_deref().is_some_and(|own| own != session);
        self.new_reply = mine != Some(newest) || other_session;
    }

    /// Take a new list of changed files. A later list that holds files the tree did not have
    /// raises the banner.
    pub fn changed_list(&mut self, list: Vec<PathBuf>) {
        let fresh = list.iter().filter(|path| !self.tree.is_changed(path)).count();
        if self.changes_seen && self.focus != Focus::Tree && !self.docked.tree {
            self.new_changed += fresh;
        }
        self.changes_seen = true;
        // A file that the agent created after the scan is not in the tree: scan again.
        if self.tree.is_loaded()
            && self.scan_rx.is_none()
            && list.iter().any(|path| !self.tree.has_file(path))
        {
            self.start_scan();
        }
        self.set_changed(list);
    }

    /// Take what the background threads found: the scan of the tree and the changes of files.
    /// True when something changed on the screen.
    pub fn poll_background(&mut self) -> bool {
        let mut changed = self.poll_scan();
        changed |= self.poll_colors();
        while let Some(list) = self.changes_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.changed_list(list);
            changed = true;
        }
        while let Some(look) = self.replies_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.reply_polled(&look.session, &look.id);
            changed = true;
        }
        while let Some(change) = self.watch_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.file_changed(&change);
            changed = true;
        }
        while let Some(notice) = self.update_rx.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.update_notice = Some(notice);
            changed = true;
        }
        changed
    }

    /// A file changed on disk. The text on the screen stays until the user reads the file again.
    pub fn file_changed(&mut self, change: &Change) {
        let id = file_id(&change.path);
        let Some(file) = self.files.get(&id) else { return };
        // The message can be old: the user can read the file again before it arrives. Look at the file now.
        let current = self.root.as_deref().map(|root| crate::files::stamp(root, &change.path));
        match current {
            Some(Some(now)) if now == file.stamp => {}
            Some(None) => {
                self.changes.insert(id, ChangeKind::Deleted);
            }
            Some(Some(_)) => {
                self.changes.insert(id, ChangeKind::Modified);
            }
            None => {
                self.changes.insert(id, change.kind);
            }
        }
    }

    /// The banner: the file on the screen changed on disk, the agent has news, and a newer release exists.
    pub(crate) fn banner(&self) -> Option<String> {
        let parts: Vec<String> = [self.file_banner(), self.agent_banner(), self.update_notice.clone()]
            .into_iter()
            .flatten()
            .collect();
        (!parts.is_empty()).then(|| parts.join("  |  "))
    }

    /// The banner for new files that the agent changed, until the user opens the tree.
    fn agent_banner(&self) -> Option<String> {
        let n = self.new_changed;
        let files = (n > 0).then(|| {
            let files = if n == 1 { "file" } else { "files" };
            format!("The agent changed {n} more {files}. They are at the top of the tree (T).")
        });
        let reply = self.new_reply.then(|| "The agent has a new reply. Press r to read it.".to_owned());
        match (reply, files) {
            (Some(reply), Some(files)) => Some(format!("{reply}  |  {files}")),
            (reply, files) => reply.or(files),
        }
    }

    fn file_banner(&self) -> Option<String> {
        let id = self.shown_id.as_deref()?;
        let path = self.files.get(id)?.relative.display();
        Some(match self.changes.get(id)? {
            ChangeKind::Modified => format!("{path} changed on disk. Press r to read it again."),
            ChangeKind::Deleted => format!("{path} was deleted. Your notes are kept."),
        })
    }

    /// `r` in the file viewer: read the file on the screen again.
    fn reload_shown(&mut self) {
        let (Some(root), Some(id)) = (self.root.clone(), self.shown_id.clone()) else { return };
        let Some(relative) = self.files.get(&id).map(|file| file.relative.clone()) else { return };
        match crate::files::load(&root, &relative) {
            Ok(loaded) => self.reload_file(&id, loaded),
            Err(crate::files::FileError::NotFound(_) | crate::files::FileError::NotAFile(_)) => {
                self.changes.insert(id, ChangeKind::Deleted);
                self.notify(Level::Warning, "The file is gone. Your notes are kept.");
            }
            Err(error) => self.notify(Level::Error, error.to_string()),
        }
    }

    /// Give an open file its new text. The notes and the open editors move to their quoted text. A
    /// note whose text is gone stays and is marked. The cursor stays on its line.
    pub fn reload_file(&mut self, id: &str, loaded: LoadedFile) {
        let Some(position) = self.replies.iter().position(|reply| reply.id == id) else { return };
        let Some(reply) = self.replies.get_mut(position) else { return };
        let old = sanitize(&reply.text);
        let new = sanitize(&loaded.text);
        if let Some(file) = self.files.get_mut(id) {
            *file = OpenFile::of(&loaded);
        }
        reply.text = loaded.text;
        self.changes.remove(id);
        let changed = if old == new { Vec::new() } else { vec![(id.to_owned(), old, new)] };
        let selected = self.selection_before();
        if self.shown_id.as_deref() == Some(id) {
            let (line, top, focus) = (self.cursor_line(), self.top, self.focus_range());
            self.show_reply(position);
            self.top = top.min(self.doc.lines.len().saturating_sub(1));
            let line = line.min(self.doc.lines.len().saturating_sub(1));
            self.cursor = self.line_start(line).unwrap_or(0);
            self.snap_cursor();
            self.follow_focus(focus, &changed);
        }
        self.place_again(&changed);
        self.follow_selection(selected, &changed);
        self.sync_watch();
    }

    /// `[` and `]`: show the previous or the next open file. Replies in the list are skipped.
    fn step_file(&mut self, forward: bool) {
        let is_file = |reply: &Reply| self.files.contains_key(&reply.id);
        let target = if forward {
            let after = self.selected + 1;
            self.replies
                .iter()
                .enumerate()
                .skip(after)
                .find(|(_, reply)| is_file(reply))
                .map(|(index, _)| index)
        } else {
            let before = self.replies.len().min(self.selected);
            self.replies
                .iter()
                .enumerate()
                .take(before)
                .rev()
                .find(|(_, reply)| is_file(reply))
                .map(|(index, _)| index)
        };
        if let Some(index) = target {
            self.show_reply(index);
        }
    }

    /// `W`: close the file on the screen. A file with unsent notes asks first.
    fn begin_close(&mut self) {
        if self.shown_file().is_none() {
            return;
        }
        match self.review() {
            Some(review) if review.has_unsent() && self.save_error.is_some() => {
                self.notify(
                    Level::Error,
                    "Not closed: the draft cannot be saved, so the notes would be lost.",
                );
            }
            Some(review) if review.has_unsent() => self.confirm = Some(Confirm::CloseFile),
            _ => self.close_shown(),
        }
    }

    /// Remove the file on the screen from the open files. Its notes stay in its draft on disk.
    fn close_shown(&mut self) {
        let Some(id) = self.shown_id.take() else { return };
        let index = self.selected.min(self.replies.len().saturating_sub(1));
        if index < self.replies.len() {
            self.replies.remove(index);
        }
        self.files.remove(&id);
        self.changes.remove(&id);
        self.reviews.remove(&id);
        self.sent.remove(&id);
        self.parked.remove(&id);
        self.editor = None;
        self.editing_id = None;
        self.selection = None;
        self.confirm = None;
        self.annotation_index = 0;
        if self.replies.is_empty() {
            self.doc = Doc::parse("");
            self.cache.clear();
            self.selected = 0;
            self.panel_index = 0;
            self.cursor = 0;
            self.top = 0;
            self.mode = Mode::Browse;
        } else {
            self.show_reply(index.min(self.replies.len() - 1));
        }
        self.sync_watch();
    }

    pub fn doc(&self) -> &Doc {
        &self.doc
    }

    /// The `DocLine` of the cursor.
    pub fn cursor_line(&self) -> usize {
        self.doc.locate(self.cursor).0
    }

    /// The cursor, as a byte offset in the source of the document.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// The first cursor position of a `DocLine`. A line of display text only gives the position of
    /// the next line that has a source, so the cursor goes from a label row to the text under it.
    pub(super) fn line_start(&self, index: usize) -> Option<usize> {
        let lines = self.doc.lines.get(index..)?;
        let skip = lines.iter().position(|line| !line.is_display_only()).unwrap_or(0);
        let index = index + skip;
        let line = self.doc.lines.get(index)?;
        Some(self.doc.stops(index).first().copied().unwrap_or(line.source.start))
    }

    /// Put `doc_line` at the top of the view and the cursor on it, in text mode.
    pub fn jump_to_line(&mut self, doc_line: usize) {
        if let Some(start) = self.line_start(doc_line) {
            self.top = doc_line;
            self.cursor = start;
            self.mode = Mode::Text;
        }
    }

    /// Move the cursor to the nearest stop at or before it, so it is always a stop.
    fn snap_cursor(&mut self) {
        let line = self.doc.locate(self.cursor).0;
        let stops = self.doc.stops(line);
        let cursor = self.cursor;
        let snapped = stops.iter().rev().find(|&&stop| stop <= cursor).or(stops.first()).copied();
        self.cursor = snapped.or_else(|| self.line_start(line)).unwrap_or(0);
    }

    /// New replies after a read. The selected reply stays when it is still there.
    pub fn set_replies(&mut self, replies: Vec<Reply>) {
        // Keep an older reply that the user chose. On the newest reply, go to a new newest reply, but
        // keep the position when no new reply came.
        let current = self.replies.get(self.selected).map(|reply| reply.id.clone());
        // An open reply list keeps its highlight on the same reply.
        let highlighted = (self.focus == Focus::Box && self.boxed == Some(BoxView::Replies))
            .then(|| self.replies.get(self.panel_index).map(|reply| reply.id.clone()))
            .flatten();
        let (top, cursor, focus) = (self.top, self.cursor, self.focus_range());
        let selected = self.selection_before();
        // The open files stay after the replies.
        let mut replies = replies;
        replies.extend(self.replies.iter().filter(|reply| self.files.contains_key(&reply.id)).cloned());
        let on_file = current.as_ref().is_some_and(|id| self.files.contains_key(id));
        let keep = current
            .and_then(|id| replies.iter().position(|reply| reply.id == id))
            .filter(|&index| on_file || self.selected > 0 || index == 0);
        let changed = self.changed_texts(&replies);
        self.replies = replies;
        self.screen = Screen::Viewer;
        self.reply_source = ReplySource::Ready;
        self.new_reply = false;
        match keep {
            Some(index) => {
                self.show_reply(index);
                self.top = top.min(self.doc.lines.len().saturating_sub(1));
                self.cursor = cursor.min(self.doc.source.len());
                self.snap_cursor();
                self.follow_focus(focus, &changed);
            }
            None => self.show_reply(0),
        }
        if let Some(index) = highlighted.and_then(|id| self.replies.iter().position(|reply| reply.id == id)) {
            self.panel_index = index;
        }
        self.place_again(&changed);
        self.follow_selection(selected, &changed);
    }

    /// Move the selection of the shown reply to its text in the new source. `old` is the range of the
    /// selection before the change. A selection whose text is gone ends, and the toast says so.
    fn follow_selection(
        &mut self,
        old: Option<(String, Range<usize>)>,
        changed: &[(String, String, String)],
    ) {
        let Some((id, range)) = old else { return };
        // The shown reply must be the same one, with its selection still on.
        if self.shown_id.as_deref() != Some(id.as_str()) || self.selection.is_none() {
            return;
        }
        let id = id.as_str();
        let Some((_, old_source, new_source)) = changed.iter().find(|(changed_id, ..)| changed_id == id)
        else {
            return;
        };
        let Some(moved) = reanchor_range(old_source, new_source, &range) else {
            self.selection = None;
            self.bar_open = false;
            self.notify(Level::Warning, MOVED_TEXT);
            return;
        };
        let last = self.doc.source.get(..moved.end).and_then(|head| head.char_indices().next_back());
        let end = last.map_or(moved.start, |(index, _)| index.max(moved.start));
        self.selection = match self.selection {
            Some(Selection::Chars { .. }) => {
                Some(Selection::Chars { anchor: self.stop_at_or_before(moved.start) })
            }
            Some(Selection::Lines { .. }) => Some(Selection::Lines { anchor: moved.start }),
            None => None,
        };
        self.cursor = end;
        self.snap_cursor();
    }

    /// The id of the shown reply and the range of its selection, before a change of the text.
    fn selection_before(&self) -> Option<(String, Range<usize>)> {
        Some((self.shown_id.clone()?, self.selection_range()?))
    }

    /// The nearest cursor stop at or before `offset`.
    fn stop_at_or_before(&self, offset: usize) -> usize {
        let line = self.doc.locate(offset).0;
        let stops = self.doc.stops(line);
        stops.iter().rev().find(|&&stop| stop <= offset).or(stops.first()).copied().unwrap_or(offset)
    }

    /// The replies that stay but have a new text: id, old source, new source.
    fn changed_texts(&self, replies: &[Reply]) -> Vec<(String, String, String)> {
        replies
            .iter()
            .filter_map(|new| {
                let old = self.replies.iter().find(|old| old.id == new.id)?;
                (old.text != new.text).then(|| (new.id.clone(), sanitize(&old.text), sanitize(&new.text)))
            })
            .collect()
    }

    /// Put the annotations, the open editor, and the parked editors of changed replies on their
    /// quoted text again. An editor whose text is gone closes, and the toast says so.
    fn place_again(&mut self, changed: &[(String, String, String)]) {
        if !changed.is_empty() {
            self.rail_hint = None;
            self.rail_scope = None;
        }
        for (id, old, new) in changed {
            if let Some(review) = self.reviews.get_mut(id) {
                review.reanchor(new);
            }
            // A general note and a note on the whole file have no text to follow.
            let lost = self.parked.get_mut(id).filter(|editing| editing.has_place()).is_some_and(|editing| {
                match reanchor_range(old, new, &editing.range) {
                    Some(range) => {
                        editing.range = range;
                        false
                    }
                    None => true,
                }
            });
            if lost {
                self.parked.remove(id);
                self.notify(Level::Warning, MOVED_TEXT);
            }
            if self.shown_id.as_deref() == Some(id.as_str()) {
                let moved = self
                    .editor
                    .as_ref()
                    .filter(|editor| editor.has_place())
                    .map(|editor| reanchor_range(old, new, &editor.range));
                match moved {
                    Some(Some(range)) => {
                        if let Some(editor) = self.editor.as_mut() {
                            editor.range = range;
                        }
                    }
                    Some(None) => {
                        self.editor = None;
                        self.editing_id = None;
                        self.notify(Level::Warning, MOVED_TEXT);
                    }
                    None => {}
                }
            }
        }
    }

    pub fn set_state(&mut self, state: AgentState) {
        self.state = state;
    }

    /// Set the time zone of the times in the reply list.
    pub fn set_time_zone(&mut self, zone: jiff::tz::TimeZone) {
        self.zone = zone;
    }

    /// Show the session picker, with the first session selected.
    pub fn set_picker(&mut self, candidates: Vec<Candidate>) {
        if self.root.is_some() {
            self.set_reply_source(ReplySource::Pick(candidates));
            return;
        }
        self.help_open = false;
        self.screen = Screen::Picker(candidates);
        self.picker_index = 0;
    }

    /// A message instead of the viewer. With files, the problem is about the replies only: the reply list
    /// shows it and the files stay usable.
    pub fn set_error(&mut self, message: String) {
        if self.root.is_some() {
            self.set_reply_source(ReplySource::Missing(message));
            return;
        }
        // The help belongs to the viewer. The next key must act on the message.
        self.help_open = false;
        self.screen = Screen::Error(message);
    }

    /// Tell where the replies come from. A choice of sessions opens the reply list when no document is
    /// on the screen.
    pub fn set_reply_source(&mut self, source: ReplySource) {
        self.picker_index = 0;
        if matches!(source, ReplySource::Pick(_)) && self.shown_id.is_none() {
            self.boxed = Some(BoxView::Replies);
            self.focus = Focus::Box;
        }
        self.reply_source = source;
        self.screen = Screen::Viewer;
    }

    pub fn reply_source(&self) -> &ReplySource {
        &self.reply_source
    }

    /// Show a message in the toast. Other modules give the level from the result that they know.
    pub fn set_status(&mut self, level: Level, message: String) {
        self.notify(level, message);
    }

    /// Show a message in the toast. It replaces the toast on the screen.
    pub fn notify(&mut self, level: Level, text: impl Into<String>) {
        self.toast = Some(Toast { level, text: text.into(), shown_at: Instant::now(), sticky: false });
    }

    /// Show a message that stays until a key or a click, like an error, with the look of `level`.
    pub fn notify_sticky(&mut self, level: Level, text: impl Into<String>) {
        self.toast = Some(Toast { level, text: text.into(), shown_at: Instant::now(), sticky: true });
    }

    /// Close the toast when its time is over at `now`. True when it closed a toast, so the screen
    /// must be drawn again.
    pub fn expire_toast(&mut self, now: Instant) -> bool {
        let expired = self.toast.as_ref().is_some_and(|toast| toast.expired(now));
        if expired {
            self.toast = None;
        }
        expired
    }

    /// The toast on the screen.
    #[doc(hidden)]
    pub fn toast(&self) -> Option<&Toast> {
        self.toast.as_ref()
    }

    /// The selected reply (0 is the newest) and the number of replies.
    pub fn reply_position(&self) -> (usize, usize) {
        (self.selected, self.replies.len())
    }

    fn show_reply(&mut self, index: usize) {
        let Some(reply) = self.replies.get(index) else { return };
        let id = reply.id.clone();
        self.selected = index;
        self.panel_index = index;
        let outgoing = self.editor.as_ref().map(|editor| self.editing_of(editor));
        // The rail hint stays while the same text is on the screen.
        if self.shown_id.as_deref() != Some(id.as_str()) || self.doc.source != reply.text {
            self.rail_hint = None;
            self.rail_scope = None;
        }
        self.doc = match self.files.get(&id) {
            Some(file) if file.kind == DocKind::Plain => {
                Doc::plain(&reply.text).with_styles(file.styles.as_deref().map(Vec::as_slice))
            }
            Some(file) => Doc::for_kind(file.kind, &reply.text),
            None => Doc::parse(&reply.text),
        };
        self.cache.clear();
        self.top = 0;
        // The wheel scrolled the old text: the view of the new text follows its focus again.
        self.scroll.doc = false;
        // A drag or a double click of the old text must not carry over to the new text.
        self.drag = None;
        self.last_click = None;
        let first = self.doc.lines.iter().position(|line| !line.is_blank());
        self.cursor = first.and_then(|index| self.line_start(index)).unwrap_or(0);
        if self.shown_id.as_deref() != Some(id.as_str()) {
            // Another reply: its editor was parked, and a selection or a question do not carry over.
            if let (Some(editing), Some(old)) = (outgoing, self.shown_id.take()) {
                self.editor = None;
                self.parked.insert(old, editing);
            }
            self.editing_id = None;
            self.selection = None;
            self.bar_open = false;
            self.file_dialog = false;
            self.note_menu = None;
            self.mode = Mode::Browse;
            self.cursor = self.block_start(0).unwrap_or(self.cursor);
            self.confirm = None;
            self.annotation_index = 0;
            self.shown_id = Some(id.clone());
            // During a preview in the reply list, a parked editor stays closed.
            if self.boxed != Some(BoxView::Replies) {
                self.restore_parked();
            }
        }
    }

    /// Open the parked editor of the shown reply again.
    fn restore_parked(&mut self) {
        let Some(editing) = self.shown_id.as_ref().and_then(|id| self.parked.remove(id)) else { return };
        self.editing_id = editing.annotation;
        self.editor = Some(Editor::from_editing(editing));
    }

    /// The review of the reply on the screen.
    pub fn review(&self) -> Option<&Review> {
        self.reviews.get(self.shown_id.as_deref()?)
    }

    /// The open editor.
    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref()
    }

    /// The text of the toast.
    pub fn status(&self) -> Option<&str> {
        self.toast.as_ref().map(|toast| toast.text.as_str())
    }

    /// True when the app already has a review for the reply `id`.
    pub fn has_review(&self, id: &str) -> bool {
        self.reviews.contains_key(id)
    }

    /// True when the replies have notes or an editor in memory and the last save of a draft failed. Then
    /// the viewer must not leave their session, or the notes would be lost.
    pub fn has_unsaved_reply_notes(&self) -> bool {
        let on_reply = |id: &String| !self.files.contains_key(id);
        let notes = self
            .reviews
            .iter()
            .any(|(id, review)| on_reply(id) && !(review.is_empty() && review.note.is_empty()))
            || self.parked.keys().any(on_reply)
            || (self.editor.is_some() && self.shown_id.as_ref().is_some_and(on_reply));
        notes && self.save_error.is_some()
    }

    /// Forget the notes, the sent times, and the editors of the replies. The viewer calls it before it shows
    /// the replies of another session: two sessions can use the same reply ids. The drafts stay on disk, and
    /// the notes of the open files stay. A shown reply is shown again from its start.
    pub fn drop_reply_notes(&mut self) {
        let files = &self.files;
        self.reviews.retain(|id, _| files.contains_key(id));
        self.sent.retain(|id, _| files.contains_key(id));
        self.parked.retain(|id, _| files.contains_key(id));
        if self.shown_id.as_ref().is_some_and(|id| !files.contains_key(id)) {
            self.shown_id = None;
            self.editor = None;
            self.editing_id = None;
            self.selection = None;
            self.selected = 0;
        }
    }

    /// The ids of all replies, newest first.
    pub fn reply_ids(&self) -> Vec<String> {
        self.replies.iter().map(|reply| reply.id.clone()).collect()
    }

    /// Show the result of the last save of the draft in the footer. `None` clears it.
    pub fn set_save_error(&mut self, error: Option<String>) {
        self.save_error = error;
    }

    /// True while a question waits for its answer.
    #[doc(hidden)]
    pub fn confirm_open(&self) -> bool {
        self.confirm.is_some()
    }

    /// The draft of the reply on the screen: the review, the open editor, and the send time.
    pub fn draft(&self, agent: Agent, session: &str) -> Option<Draft> {
        self.draft_of(self.shown_id.as_deref()?, agent, session)
    }

    /// The drafts of all documents with notes, a general note, an editor, or a send time. `session_of` gives
    /// the session part of the key of a document id. A document without a session has no draft.
    pub fn drafts(&self, agent: Agent, session_of: impl Fn(&str) -> Option<String>) -> Vec<Draft> {
        self.replies
            .iter()
            .filter_map(|reply| self.draft_of(&reply.id, agent, &session_of(&reply.id)?))
            .filter(|draft| {
                !draft.review.is_empty()
                    || !draft.review.note.trim().is_empty()
                    || draft.editing.is_some()
                    || draft.sent_at.is_some()
            })
            .collect()
    }

    fn draft_of(&self, id: &str, agent: Agent, session: &str) -> Option<Draft> {
        self.replies.iter().find(|reply| reply.id == id)?;
        let key = DraftKey { agent, session: session.to_owned(), document: id.to_owned() };
        let name = self.name_of(id);
        let mut draft = Draft::new(key, &name);
        draft.review = self.reviews.get(id).cloned().unwrap_or_default();
        draft.editing = if self.shown_id.as_deref() == Some(id) {
            self.editor.as_ref().map(|editor| self.editing_of(editor))
        } else {
            self.parked.get(id).cloned()
        };
        draft.sent_at = self.sent.get(id).cloned();
        Some(draft)
    }

    /// The state of an editor for a draft, with the text under its range in the shown document.
    fn editing_of(&self, editor: &Editor) -> Editing {
        let quote = editor.has_place().then(|| self.doc.source.get(editor.range.clone()).map(str::to_owned));
        Editing { annotation: self.editing_id, quote: quote.flatten(), ..editor.to_editing() }
    }

    /// Put a saved draft back: the review (checked against the reply), the send time, and the
    /// editor that was open.
    pub fn restore(&mut self, reply_id: &str, draft: Draft) {
        let Draft { mut review, mut editing, sent_at, .. } = draft;
        // A whole file has no replace: only a changed draft file can hold one, and the editor goes.
        editing.take_if(|open| open.scope == Scope::File && open.kind == Kind::Replace);
        if let Some(reply) = self.replies.iter().find(|reply| reply.id == reply_id) {
            let source = sanitize(&reply.text);
            review.reanchor(&source);
            // The document can have changed since the save: follow the text under the editor.
            if let Some(open) = editing.as_mut().filter(|open| open.has_place()) {
                let moved =
                    open.quote.as_deref().and_then(|quote| reanchor_quote(quote, &source, &open.range));
                if let Some(range) = moved {
                    open.range = range;
                } else {
                    editing = None;
                    self.notify(Level::Warning, MOVED_TEXT);
                }
            }
        }
        // A draft of M2 keeps the send time only on the draft: all its notes were sent then.
        if let Some(at) = &sent_at {
            review.mark_sent(at);
        }
        self.reviews.insert(reply_id.to_owned(), review);
        match sent_at {
            Some(at) => self.sent.insert(reply_id.to_owned(), at),
            None => self.sent.remove(reply_id),
        };
        if let Some(editing) = editing {
            if self.shown_id.as_deref() == Some(reply_id) {
                self.editing_id = editing.annotation;
                self.editor = Some(Editor::from_editing(editing));
            } else {
                self.parked.insert(reply_id.to_owned(), editing);
            }
        }
    }

    /// Record a send or a paste of the reply on the screen.
    pub fn mark_sent(&mut self, at: &str) {
        for reply in &self.replies {
            if let Some(review) = self.reviews.get_mut(&reply.id) {
                review.mark_sent(at);
                self.sent.insert(reply.id.clone(), at.to_owned());
            }
        }
    }

    /// The id of the reply on the screen.
    pub fn shown_reply_id(&self) -> Option<&str> {
        self.shown_id.as_deref()
    }

    /// The newest send time of the documents, when a send has nothing to take. A general note counts, as in the
    /// send question.
    pub fn shown_sent(&self) -> Option<&str> {
        if self.send_counts().0 > 0 {
            return None;
        }
        self.replies.iter().filter_map(|reply| self.sent.get(&reply.id)).max().map(String::as_str)
    }

    /// The numbers (1 is the newest) of the replies with annotations that no send has covered.
    pub fn unsent_replies(&self) -> Vec<usize> {
        self.replies
            .iter()
            .enumerate()
            .filter(|(_, reply)| {
                !self.files.contains_key(&reply.id)
                    && self.reviews.get(&reply.id).is_some_and(Review::has_unsent)
            })
            .map(|(index, _)| index + 1)
            .collect()
    }

    /// Handle one key.
    /// Text that the terminal pasted. It goes into the open editor as text. Without an editor,
    /// it does nothing, so a paste never works as a list of commands.
    pub fn handle_paste(&mut self, text: &str) -> Effect {
        let Some(editor) = &mut self.editor else { return Effect::None };
        self.toast = None;
        editor.insert_str(&sanitize(text));
        Effect::SaveDraft
    }

    pub fn handle_key(&mut self, key: KeyEvent) -> Effect {
        if key.kind != KeyEventKind::Press {
            return Effect::None;
        }
        // A key brings the views that the wheel scrolled back to their focus.
        self.scroll = Scroll::default();
        // Any key closes the toast. The key still does its normal action.
        self.toast = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            // Like `q`: an open editor closes first, the first press asks about unsent notes, the
            // second press quits. The draft stays on disk.
            if self.editor.is_some() {
                self.editor = None;
                self.editing_id = None;
                return Effect::SaveDraft;
            }
            if self.confirm == Some(Confirm::Quit) {
                return Effect::Quit;
            }
            self.confirm = None;
            self.file_dialog = false;
            self.note_menu = None;
            return self.request_quit();
        }
        if self.focus != Focus::Rail {
            self.rail_scope = None;
        }
        if !matches!(self.action_of(key), Some(Action::Up | Action::Down)) {
            self.rail_hint = None;
        }
        if self.editor.is_some() {
            return self.editor_key(key);
        }
        if let Some(what) = self.confirm {
            return self.confirm_key(key, what);
        }
        if self.find_input.is_some() {
            self.find_key(key);
            return Effect::None;
        }
        if self.note_menu.is_some() {
            return self.note_menu_key(key);
        }
        if self.file_dialog {
            return self.file_dialog_key(key);
        }
        if self.help_open {
            self.help_open = false;
            return Effect::None;
        }
        // The footer shows the bound keys, so the two screens accept them next to the fixed keys.
        let action = self.action_of(key);
        match &self.screen {
            Screen::Error(_) => match plain(key) {
                KeyCode::Char('r') => Effect::Reload,
                KeyCode::Char('q') => Effect::Quit,
                _ => match action {
                    Some(Action::Reload) => Effect::Reload,
                    Some(Action::Quit) => Effect::Quit,
                    _ => Effect::None,
                },
            },
            Screen::Picker(candidates) => {
                let count = candidates.len();
                let code = match action {
                    Some(Action::Down) => KeyCode::Char('j'),
                    Some(Action::Up) => KeyCode::Char('k'),
                    Some(Action::Quit) => KeyCode::Char('q'),
                    _ => plain(key),
                };
                match code {
                    KeyCode::Char('j') | KeyCode::Down => {
                        self.picker_index = (self.picker_index + 1).min(count.saturating_sub(1));
                        Effect::None
                    }
                    KeyCode::Char('k') | KeyCode::Up => {
                        self.picker_index = self.picker_index.saturating_sub(1);
                        Effect::None
                    }
                    KeyCode::Enter if count > 0 => Effect::PickSession(self.picker_index),
                    KeyCode::Char('q') => Effect::Quit,
                    _ => Effect::None,
                }
            }
            Screen::Viewer => match self.focus {
                Focus::Tree => self.tree_key(key),
                // The menu key opens the note menu wherever a note key can act: with a document.
                Focus::Doc if action == Some(Action::NoteMenu) && self.shown_id.is_some() => {
                    self.note_menu = Some(0);
                    Effect::None
                }
                Focus::Doc => self.doc_key(key),
                Focus::Rail => self.rail_key(key),
                Focus::Box => self.box_key(key),
            },
        }
    }

    /// The action of a key. The arrow keys always move, whatever the config says.
    pub(super) fn action_of(&self, key: KeyEvent) -> Option<Action> {
        match key.code {
            KeyCode::Down => Some(Action::Down),
            KeyCode::Up => Some(Action::Up),
            KeyCode::Left => Some(Action::Left),
            KeyCode::Right => Some(Action::Right),
            _ => self.config.keys.action(key),
        }
    }

    #[allow(clippy::too_many_lines, reason = "one match over the actions of the document")]
    fn doc_key(&mut self, key: KeyEvent) -> Effect {
        // Each key closes the action strip: a move, `esc`, a note key, and a key that opens a part.
        // The keys that end a selection open it again. The help screen only covers it.
        let strip_was_open = std::mem::take(&mut self.bar_open);
        if self.action_of(key) == Some(Action::Help) {
            self.bar_open = strip_was_open;
        }
        // `esc` with nothing selected and nothing focused is the top level: it quits, like `q`.
        if key.code == KeyCode::Esc && self.mode == Mode::Browse && !strip_was_open {
            return self.request_quit();
        }
        if self.in_block_mode() && self.block_key(key) {
            return Effect::None;
        }
        let half = signed((self.page / 2).max(1));
        match key.code {
            KeyCode::PageDown => self.move_cursor(signed(self.page.max(1))),
            KeyCode::PageUp => self.move_cursor(-signed(self.page.max(1))),
            KeyCode::Home => self.set_cursor_line(0),
            KeyCode::End => self.set_cursor_line(self.doc.lines.len().saturating_sub(1)),
            KeyCode::Tab => self.cycle_focus(),
            KeyCode::Esc => self.escape(),
            _ => match self.action_of(key) {
                Some(Action::Quit) => return self.request_quit(),
                Some(Action::Reload) => {
                    self.reload_shown();
                    return Effect::Reload;
                }
                Some(Action::Down) => self.move_cursor(1),
                Some(Action::Up) => self.move_cursor(-1),
                Some(Action::Left) => self.step(false),
                Some(Action::Right) => self.step(true),
                Some(Action::WordNext) => self.word(true),
                Some(Action::WordPrev) => self.word(false),
                Some(Action::LineStart) => self.line_edge(false),
                Some(Action::LineEnd) => self.line_edge(true),
                Some(Action::HalfPageDown) => self.move_cursor(half),
                Some(Action::HalfPageUp) => self.move_cursor(-half),
                Some(Action::Top) => self.set_cursor_line(0),
                Some(Action::Bottom) => self.set_cursor_line(self.doc.lines.len().saturating_sub(1)),
                Some(Action::Find) => self.find_input = Some(String::new()),
                Some(Action::Help) => self.help_open = true,
                Some(Action::FindNext) => self.find_next(true, false),
                Some(Action::FindPrev) => self.find_next(false, false),
                Some(Action::Replies) => self.toggle_box(BoxView::Replies),
                Some(Action::Annotations) => self.toggle_list(),
                Some(Action::PrevFile) if self.root.is_some() => self.step_file(false),
                Some(Action::NextFile) if self.root.is_some() => self.step_file(true),
                Some(Action::CloseFile) if self.shown_file().is_some() => self.begin_close(),
                Some(Action::Tree) if self.root.is_some() => self.toggle_tree(),
                Some(Action::FindFile) if self.root.is_some() => self.toggle_box(BoxView::Finder),
                Some(Action::Select) => self.toggle_selection(false, strip_was_open),
                Some(Action::SelectLines) => self.toggle_selection(true, strip_was_open),
                Some(Action::Comment) => return self.begin_new(Kind::Comment),
                Some(Action::LooksGood) => return self.add_looks_good(),
                Some(Action::Delete) => return self.add_instant(Kind::Delete),
                Some(Action::Replace) => return self.begin_new(Kind::Replace),
                Some(Action::FileNote) => self.begin_file_note(),
                Some(Action::Label) => return self.begin_label(),
                Some(Action::Edit) => return self.note_here(false),
                Some(Action::Remove) => return self.note_here(true),
                Some(action @ (Action::Send | Action::Paste | Action::Copy)) => {
                    return self.send_key(action).unwrap_or(Effect::None);
                }
                Some(Action::SendWithNote) => return self.begin_note(),
                Some(Action::Discard)
                    if self.review().is_some_and(|review| !review.is_empty())
                        || self.save_error.is_some() =>
                {
                    self.confirm = Some(Confirm::Discard);
                }
                _ => {}
            },
        }
        Effect::None
    }

    /// The parts that `tab` moves through, in order: the tree, the document, and the rail. A part
    /// counts when the last frame showed it, or when it has the focus.
    fn focus_parts(&self) -> Vec<Focus> {
        let mut parts = Vec::new();
        if self.root.is_some() && (self.docked.tree || self.focus == Focus::Tree) {
            parts.push(Focus::Tree);
        }
        parts.push(Focus::Doc);
        if self.docked.rail || self.focus == Focus::Rail {
            parts.push(Focus::Rail);
        }
        parts
    }

    /// `tab`: give the focus to the next part on the screen.
    fn cycle_focus(&mut self) {
        let parts = self.focus_parts();
        let at = parts.iter().position(|&part| part == self.focus).unwrap_or(0);
        match parts.get((at + 1) % parts.len()).copied().unwrap_or(Focus::Doc) {
            Focus::Tree => self.focus_tree(),
            other => self.focus = other,
        }
    }

    /// The tree key: hide the tree on the left, close the tree over the document, or show the tree
    /// with the focus.
    fn toggle_tree(&mut self) {
        if self.docked.tree {
            self.tree_open = false;
            if self.focus == Focus::Tree {
                self.focus = Focus::Doc;
            }
        } else if self.focus == Focus::Tree {
            self.focus = Focus::Doc;
            // In the last-reply view, a closed tree stays closed in a wider window too.
            if self.start_view == StartView::Last {
                self.tree_open = false;
            }
        } else {
            self.open_tree();
        }
    }

    /// The annotation key: the focus goes to the card rail or to the annotation list, or back to the
    /// document. Where the window has no rail, the list opens and closes.
    fn toggle_list(&mut self) {
        let beside = self.list_open && self.docked.rail && !self.docked.cards;
        if self.focus == Focus::Rail || beside {
            self.list_open = false;
            if self.focus == Focus::Rail {
                self.focus = Focus::Doc;
            }
            return;
        }
        // Start at the first note at the focus of the document, else keep the place.
        self.open_rail(self.notes_here().first().copied());
    }

    /// Give the focus to the card rail or to the annotation list, with the cursor on the note `at`.
    /// Without that note, the cursor keeps its place.
    fn open_rail(&mut self, at: Option<u64>) {
        self.rail_scope = None;
        self.list_open = true;
        self.close_box_only();
        self.focus = Focus::Rail;
        self.list_at(at);
    }

    /// Put the cursor of the annotation list on the note `at`. Without that note, the cursor keeps its place.
    fn list_at(&mut self, at: Option<u64>) {
        let order: Vec<u64> =
            self.review().map(|r| r.in_order().iter().map(|a| a.id).collect()).unwrap_or_default();
        match at.and_then(|id| order.iter().position(|&other| other == id)) {
            Some(index) => self.annotation_index = index,
            None => self.annotation_index = self.annotation_index.min(order.len().saturating_sub(1)),
        }
    }

    /// Open the box, or close it when it shows the same view.
    fn toggle_box(&mut self, view: BoxView) {
        if self.boxed == Some(view) {
            // `p` acts like `esc`: only `enter` keeps a preview.
            self.cancel_box();
            return;
        }
        self.boxed = Some(view);
        self.start_box = false;
        self.focus = Focus::Box;
        match view {
            BoxView::Replies => {
                self.panel_index = self.selected;
                self.reply_at_open = self.replies.get(self.selected).map(|reply| reply.id.clone());
                self.place_at_open = Some(ViewPlace {
                    cursor: self.cursor,
                    top: self.top,
                    mode: self.mode,
                    selection: self.selection,
                });
            }
            BoxView::Finder => self.finder = Finder::new(self.tree.file_paths()),
        }
    }

    pub(super) fn close_box(&mut self) {
        self.close_box_only();
        self.focus = Focus::Doc;
    }

    /// Remove the box and forget that it was the start list.
    fn close_box_only(&mut self) {
        self.boxed = None;
        self.start_box = false;
        self.place_at_open = None;
        self.restore_parked();
    }

    /// The keys that work the same in the tree, the rail, and the reply list. `None` when the key is
    /// not one of them.
    fn common_key(&mut self, action: Option<Action>) -> Option<Effect> {
        let action = action?;
        if let Some(effect) = self.send_key(action) {
            return Some(effect);
        }
        match action {
            Action::Quit => return Some(self.request_quit()),
            Action::Help => self.help_open = true,
            Action::Reload => {
                self.reload_shown();
                return Some(Effect::Reload);
            }
            Action::Replies => self.toggle_box(BoxView::Replies),
            Action::Annotations => self.toggle_list(),
            Action::Tree if self.root.is_some() => self.toggle_tree(),
            Action::FindFile if self.root.is_some() => self.toggle_box(BoxView::Finder),
            _ => return None,
        }
        Some(Effect::None)
    }

    /// The finder is a text field: letters go into the query.
    fn finder_key(&mut self, key: KeyEvent) -> Effect {
        let control = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => self.close_box(),
            KeyCode::Enter => {
                if let Some(path) = self.finder.selected().map(PathBuf::from) {
                    self.close_box();
                    return self.open_path(&path);
                }
            }
            KeyCode::Down => self.finder.move_by(1),
            KeyCode::Up => self.finder.move_by(-1),
            KeyCode::Char('n') if control => self.finder.move_by(1),
            KeyCode::Char('p') if control => self.finder.move_by(-1),
            KeyCode::Backspace => self.finder.backspace(),
            KeyCode::Char(c) if !control => self.finder.type_char(c),
            _ => {}
        }
        Effect::None
    }

    /// The filter of the tree is a text field too, until esc or enter.
    fn tree_filter_key(&mut self, key: KeyEvent) -> Effect {
        match key.code {
            KeyCode::Esc => self.tree.stop_filter(),
            KeyCode::Enter => return self.tree_enter(),
            KeyCode::Down => self.tree.move_by(1),
            KeyCode::Up => self.tree.move_by(-1),
            KeyCode::Backspace => self.tree.backspace(),
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => self.tree.type_char(c),
            _ => {}
        }
        Effect::None
    }

    /// `enter` in the tree: open a file, or open or close a directory.
    pub(super) fn tree_enter(&mut self) -> Effect {
        let Some(entry) = self.tree.selected() else { return Effect::None };
        if entry.is_dir {
            self.tree.toggle();
        } else {
            let path = entry.path.clone();
            self.tree.stop_filter();
            self.focus = Focus::Doc;
            return self.open_path(&path);
        }
        Effect::None
    }

    /// Show or hide the names that start with a dot, and scan again.
    fn toggle_hidden(&mut self) {
        self.show_hidden = !self.show_hidden;
        self.start_scan();
        let text = if self.show_hidden { "hidden files shown" } else { "hidden files hidden" };
        self.notify(Level::Info, text);
    }

    fn tree_key(&mut self, key: KeyEvent) -> Effect {
        if self.tree.filter().is_some() {
            return self.tree_filter_key(key);
        }
        match key.code {
            KeyCode::Enter => return self.tree_enter(),
            // With no document on the screen the tree is the top level, so `esc` quits.
            KeyCode::Esc if self.shown_file().is_none() && self.shown_id.is_none() => {
                return self.request_quit();
            }
            KeyCode::Esc => self.focus = Focus::Doc,
            KeyCode::Tab => self.cycle_focus(),
            _ => {
                let action = self.action_of(key);
                match action {
                    Some(Action::Left) => self.tree.collapse(),
                    Some(Action::Right) => self.tree.expand(),
                    Some(Action::Find) => self.tree.start_filter(),
                    Some(Action::Hidden) => self.toggle_hidden(),
                    Some(Action::Down) => self.tree.move_by(1),
                    Some(Action::Up) => self.tree.move_by(-1),
                    _ => return self.common_key(action).unwrap_or(Effect::None),
                }
            }
        }
        Effect::None
    }

    /// The keys of the card rail and of the annotation list.
    fn rail_key(&mut self, key: KeyEvent) -> Effect {
        match key.code {
            KeyCode::Enter => self.rail_enter(),
            KeyCode::Esc => self.leave_rail(),
            KeyCode::Tab => self.cycle_focus(),
            _ => {
                let action = self.action_of(key);
                match action {
                    Some(Action::Down) => self.rail_move(1),
                    Some(Action::Up) => self.rail_move(-1),
                    Some(Action::Edit) => {
                        if let Some(id) = self.listed_annotation() {
                            self.list_open = false;
                            self.focus = Focus::Doc;
                            return self.begin_edit(id);
                        }
                    }
                    Some(Action::Remove) => self.confirm = self.listed_annotation().map(Confirm::Annotation),
                    _ => return self.common_key(action).unwrap_or(Effect::None),
                }
            }
        }
        Effect::None
    }

    /// Give the focus back to the document. The list stays open only where it stands beside the document.
    fn leave_rail(&mut self) {
        self.rail_scope = None;
        if !self.docked.rail || self.docked.cards {
            self.list_open = false;
        }
        self.focus = Focus::Doc;
    }

    /// Move in the annotation list. On the card rail, the document shows the note of the focused card.
    fn rail_move(&mut self, delta: isize) {
        if let Some(scope) = &self.rail_scope {
            let order = self.review().map(|r| r.in_order().iter().map(|a| a.id).collect::<Vec<u64>>());
            let order: Vec<u64> =
                order.unwrap_or_default().into_iter().filter(|id| scope.contains(id)).collect();
            let at = self.listed_annotation().and_then(|id| order.iter().position(|&other| other == id));
            let to = at.unwrap_or(0).saturating_add_signed(delta).min(order.len().saturating_sub(1));
            self.list_at(order.get(to).copied());
        } else {
            let last = self.review().map_or(0, |review| review.annotations.len()).saturating_sub(1);
            self.annotation_index = self.annotation_index.saturating_add_signed(delta).min(last);
        }
        self.show_listed();
    }

    /// On the card rail, the document shows the note under the cursor of the annotation list.
    fn show_listed(&mut self) {
        if self.docked.cards
            && let Some(start) = self.listed_place()
        {
            self.cursor = start;
            self.snap_cursor();
            self.focus_near(start);
        }
    }

    /// The start of the note under the cursor of the annotation list. `None` for a detached note.
    fn listed_place(&self) -> Option<usize> {
        let id = self.listed_annotation()?;
        let annotation = self.review()?.annotations.iter().find(|a| a.id == id)?;
        (!annotation.detached).then_some(annotation.range.start)
    }

    /// The keys of the centered box.
    fn box_key(&mut self, key: KeyEvent) -> Effect {
        let Some(view) = self.boxed else {
            self.focus = Focus::Doc;
            return self.doc_key(key);
        };
        if view == BoxView::Finder {
            return self.finder_key(key);
        }
        match key.code {
            KeyCode::Enter => return self.replies_enter(),
            // The start list is the way in: `esc` there ends the session.
            KeyCode::Esc if self.start_box => return self.request_quit(),
            KeyCode::Esc => self.cancel_box(),
            KeyCode::Tab => {}
            _ => {
                let action = self.action_of(key);
                match action {
                    Some(Action::Down) => self.replies_move(1),
                    Some(Action::Up) => self.replies_move(-1),
                    // The box takes the send keys, so that they do nothing here.
                    Some(Action::Send | Action::Paste | Action::Copy) => {}
                    _ => return self.common_key(action).unwrap_or(Effect::None),
                }
            }
        }
        Effect::None
    }

    fn replies_move(&mut self, delta: isize) {
        if let ReplySource::Pick(candidates) = &self.reply_source {
            let last = candidates.len().saturating_sub(1);
            self.picker_index = self.picker_index.saturating_add_signed(delta).min(last);
            return;
        }
        let last = self.replies.len().saturating_sub(1);
        self.panel_index = self.panel_index.saturating_add_signed(delta).min(last);
        // The document behind the box shows the highlighted reply at once.
        self.show_reply(self.panel_index);
    }

    /// Close the box without a choice. The reply list restores the reply from the open.
    pub(super) fn cancel_box(&mut self) {
        if self.boxed == Some(BoxView::Replies) && !matches!(self.reply_source, ReplySource::Pick(_)) {
            let at_open = self.reply_at_open.take();
            let index = at_open.and_then(|id| self.replies.iter().position(|reply| reply.id == id));
            if let Some(index) = index.filter(|&index| index != self.selected) {
                self.show_reply(index);
            }
            self.restore_place(index);
        }
        self.close_box();
    }

    /// Put the place from the open of the reply list back, when the reply `index` is on the screen
    /// and its text still fits the place.
    fn restore_place(&mut self, index: Option<usize>) {
        let place = self.place_at_open.take();
        let (Some(place), Some(index)) = (place, index) else { return };
        let fits = self.selected == index
            && place.cursor <= self.doc.source.len()
            && place.top < self.doc.lines.len().max(1)
            && place.selection.is_none_or(|selection| match selection {
                Selection::Chars { anchor } | Selection::Lines { anchor } => anchor <= self.doc.source.len(),
            });
        if fits {
            (self.cursor, self.top, self.mode, self.selection) =
                (place.cursor, place.top, place.mode, place.selection);
        }
    }

    /// The id of the annotation under the cursor of the annotation list.
    pub(super) fn listed_annotation(&self) -> Option<u64> {
        self.review()?.in_order().get(self.annotation_index).map(|annotation| annotation.id)
    }

    /// `enter` in the reply list: show the reply, or choose the session.
    pub(super) fn replies_enter(&mut self) -> Effect {
        if let ReplySource::Pick(candidates) = &self.reply_source {
            return if candidates.is_empty() { Effect::None } else { Effect::PickSession(self.picker_index) };
        }
        self.show_reply(self.panel_index);
        self.close_box();
        Effect::None
    }

    /// `enter` on the rail or in the annotation list: go to the note in the document.
    fn rail_enter(&mut self) {
        if self.listed_annotation().is_none() {
            return;
        }
        match self.listed_place() {
            None => self.notify(Level::Warning, "the text of this annotation was not found"),
            Some(start) => {
                self.cursor = start;
                self.snap_cursor();
                self.focus_near(start);
                self.list_open = false;
                self.focus = Focus::Doc;
            }
        }
    }

    pub(super) fn confirm_key(&mut self, key: KeyEvent, what: Confirm) -> Effect {
        let code = plain(key);
        match what {
            Confirm::Quit => match code {
                KeyCode::Char('s') => {
                    self.confirm = None;
                    self.quit_after = true;
                    let effect = self.request_send(DeliveryMode::Send);
                    if effect == Effect::None {
                        self.quit_after = false;
                    }
                    effect
                }
                // With an unreadable draft the notes are not on disk, so "keep" would be false.
                KeyCode::Char('k') if self.save_error.is_none() => {
                    self.confirm = None;
                    Effect::Quit
                }
                KeyCode::Char('d') => {
                    self.confirm = None;
                    self.quit_after = true;
                    self.discard_review(true)
                }
                KeyCode::Esc => {
                    self.confirm = None;
                    Effect::None
                }
                _ => Effect::None,
            },
            Confirm::Annotation(id) => {
                self.confirm = None;
                if code != KeyCode::Char('y') {
                    self.notify(Level::Info, "kept");
                    return Effect::None;
                }
                let Some(reply) = self.shown_id.clone() else { return Effect::None };
                let here = match (&self.rail_scope, self.focus == Focus::Rail) {
                    (Some(scope), true) => self.in_document_order(scope),
                    (None, true) => self.notes_here(),
                    _ => Vec::new(),
                };
                if let Some(review) = self.reviews.get_mut(&reply) {
                    review.remove(id);
                }
                self.sent.remove(&reply);
                let count = self.review().map_or(0, |review| review.annotations.len());
                self.annotation_index = self.annotation_index.min(count.saturating_sub(1));
                // A removal from the rail at the focus of the document: the rail goes to the next note of
                // that place, else the focus goes back to the document.
                if let Some(at) = here.iter().position(|&other| other == id) {
                    match here.get(at + 1).or_else(|| at.checked_sub(1).and_then(|before| here.get(before))) {
                        Some(&next) => {
                            if let Some(scope) = &mut self.rail_scope {
                                scope.retain(|&other| other != id);
                            }
                            self.list_at(Some(next));
                            self.show_listed();
                        }
                        None => self.leave_rail(),
                    }
                }
                Effect::SaveDraft
            }
            Confirm::Discard => {
                self.confirm = None;
                if code == KeyCode::Char('y') { self.discard_review(false) } else { Effect::None }
            }
            Confirm::CloseFile => {
                self.confirm = None;
                if code == KeyCode::Char('y') {
                    self.close_shown();
                }
                Effect::None
            }
            Confirm::Paste => {
                self.confirm = None;
                if code == KeyCode::Char('y') {
                    self.request_send(DeliveryMode::PasteOnly)
                } else {
                    Effect::None
                }
            }
            Confirm::Send => {
                self.confirm = None;
                // `ask_send` opened the question only with something to send, and the question holds every
                // key and click until its answer. So the export is not empty here.
                if code == KeyCode::Char('y') {
                    Effect::Send(DeliveryMode::Send)
                } else {
                    self.notify(Level::Info, "not sent");
                    Effect::None
                }
            }
        }
    }

    /// Remove the review of the reply on the screen. The caller removes the draft file.
    fn discard_review(&mut self, all_files: bool) -> Effect {
        let ids: Vec<String> = if all_files {
            self.replies
                .iter()
                .filter(|reply| self.reviews.get(&reply.id).is_some_and(Review::has_unsent))
                .map(|reply| reply.id.clone())
                .collect()
        } else {
            self.shown_id.clone().into_iter().collect()
        };
        for id in ids {
            self.reviews.remove(&id);
            self.sent.remove(&id);
            self.discarded.push(id);
        }
        self.selection = None;
        self.annotation_index = 0;
        // The viewer clears the save error after it saved the drafts of the other documents.
        Effect::Discard
    }

    /// `q` and `esc` at the top level: quit, but ask first when the reply on the screen has notes that no send covered.
    fn request_quit(&mut self) -> Effect {
        self.help_open = false;
        if self.unsent_file_count() > 0 {
            self.confirm = Some(Confirm::Quit);
            Effect::None
        } else {
            Effect::Quit
        }
    }

    /// The number of open files (not replies) with notes that no send took.
    pub fn unsent_open_files(&self) -> usize {
        self.replies
            .iter()
            .filter(|reply| {
                self.files.contains_key(&reply.id)
                    && self.reviews.get(&reply.id).is_some_and(Review::has_unsent)
            })
            .count()
    }

    /// Show no document: the files view starts so when no file is open. A reply opens from the list.
    pub fn show_no_document(&mut self) {
        self.shown_id = None;
        self.doc = Doc::parse("");
        self.cache.clear();
        self.top = 0;
        self.cursor = 0;
        self.mode = Mode::Browse;
        self.selection = None;
        self.annotation_index = 0;
    }

    /// The number of open files with notes that no send took.
    pub fn unsent_file_count(&self) -> usize {
        self.replies
            .iter()
            .filter(|reply| self.reviews.get(&reply.id).is_some_and(Review::has_unsent))
            .count()
    }

    /// The send keys: `S` sends, `P` asks and then pastes without Enter, and `Y` copies. The document,
    /// the tree, and the rail use them. `None` for each other action.
    fn send_key(&mut self, action: Action) -> Option<Effect> {
        Some(match action {
            Action::Send => self.ask_send(),
            Action::Paste if self.export().is_empty() => {
                self.notify(Level::Warning, self.nothing_to_send());
                Effect::None
            }
            Action::Paste => {
                self.confirm = Some(Confirm::Paste);
                Effect::None
            }
            Action::Copy => Effect::Copy,
            _ => return None,
        })
    }

    /// `S`, the send button, and `M` with Enter: ask first, when there is something to send.
    pub(super) fn ask_send(&mut self) -> Effect {
        if self.export().is_empty() {
            self.notify(Level::Warning, self.nothing_to_send());
        } else {
            self.confirm = Some(Confirm::Send);
        }
        Effect::None
    }

    /// The number of notes that a send takes, and the number of documents that have them. A general
    /// note counts as one note.
    pub(super) fn send_counts(&self) -> (usize, usize) {
        let mut notes = 0;
        let mut documents = 0;
        for review in self.replies.iter().filter_map(|reply| self.reviews.get(&reply.id)) {
            let here = review.unsent().len() + usize::from(!review.note.trim().is_empty());
            notes += here;
            documents += usize::from(here > 0);
        }
        (notes, documents)
    }

    /// Send or paste the export, when there is something to send.
    pub(super) fn request_send(&mut self, mode: DeliveryMode) -> Effect {
        if self.export().is_empty() {
            self.notify(Level::Warning, self.nothing_to_send());
            return Effect::None;
        }
        Effect::Send(mode)
    }

    /// `M`: write the general note. The note goes first in the export.
    fn begin_note(&mut self) -> Effect {
        let Some(id) = self.shown_id.clone() else { return Effect::None };
        let note = self.reviews.get(&id).map(|review| review.note.clone()).unwrap_or_default();
        self.editor = Some(Editor::general(note));
        self.editing_id = None;
        Effect::SaveDraft
    }

    /// Why there is nothing to send.
    fn nothing_to_send(&self) -> String {
        let any_notes =
            self.replies.iter().filter_map(|r| self.reviews.get(&r.id)).any(|review| !review.is_empty());
        if any_notes {
            "Nothing new to send. Press Y to copy all notes.".to_owned()
        } else {
            "Nothing to send: no annotations yet.".to_owned()
        }
    }

    /// The number of annotations that no send took, in all documents.
    pub fn unsent_count(&self) -> usize {
        self.replies
            .iter()
            .filter_map(|reply| self.reviews.get(&reply.id))
            .map(|review| review.unsent().len())
            .sum()
    }

    /// The number of annotations of the reply on the screen.
    pub fn annotation_count(&self) -> usize {
        self.replies
            .iter()
            .filter_map(|reply| self.reviews.get(&reply.id))
            .map(|review| review.annotations.len())
            .sum()
    }

    /// The Markdown that a send gives the agent: the general note, then the annotations that no
    /// send took yet. Empty when there is nothing to send.
    pub fn export(&self) -> String {
        self.export_of(false)
    }

    /// The Markdown of all annotations, also the ones that a send took. `Y` copies this.
    pub fn export_all(&self) -> String {
        self.export_of(true)
    }

    /// One message for all documents: the general notes, then one section for each document with
    /// notes: the replies (newest first), then the files in the order in which they were opened.
    fn export_of(&self, all: bool) -> String {
        struct Part<'a> {
            name: String,
            source: String,
            annotations: Vec<&'a Annotation>,
        }
        let mut notes: Vec<&str> = Vec::new();
        let mut parts: Vec<Part<'_>> = Vec::new();
        for reply in &self.replies {
            let Some(review) = self.reviews.get(&reply.id) else { continue };
            let note = review.note.trim();
            if !note.is_empty() {
                notes.push(note);
            }
            let annotations = if all { review.in_order() } else { review.unsent() };
            if annotations.is_empty() {
                continue;
            }
            let name = self.name_of(&reply.id);
            let source = if self.shown_id.as_deref() == Some(reply.id.as_str()) {
                self.doc.source.clone()
            } else {
                sanitize(&reply.text)
            };
            parts.push(Part { name, source, annotations });
        }
        let line_ofs: Vec<Box<dyn Fn(usize) -> usize + '_>> = parts
            .iter()
            .map(|part| {
                let source = part.source.as_str();
                Box::new(move |offset: usize| {
                    source
                        .as_bytes()
                        .iter()
                        .take(offset.min(source.len()))
                        .filter(|&&byte| byte == b'\n')
                        .count()
                        + 1
                }) as Box<dyn Fn(usize) -> usize + '_>
            })
            .collect();
        let sections: Vec<Section<'_>> = parts
            .iter()
            .zip(&line_ofs)
            .map(|(part, line_of)| Section {
                name: &part.name,
                source: &part.source,
                line_of: line_of.as_ref(),
                annotations: part.annotations.clone(),
            })
            .collect();
        crate::review::export(&notes.join("\n\n"), &sections)
    }

    /// The name of a document in the export and in its draft: the relative path of a file, `last reply`
    /// for the newest reply, else `earlier reply (HH:MM)` in the local time.
    fn name_of(&self, id: &str) -> String {
        if let Some(file) = self.files.get(id) {
            return file.relative.display().to_string();
        }
        let Some(position) = self.replies.iter().position(|reply| reply.id == id) else {
            return id.to_owned();
        };
        let time = self
            .replies
            .get(position)
            .and_then(|reply| reply.at.as_deref())
            .and_then(|at| at.parse::<jiff::Timestamp>().ok())
            .map(|time| time.to_zoned_datetime(self.zone.clone()).strftime("%H:%M").to_string());
        match (position, time) {
            (0, _) => "last reply".to_owned(),
            (_, Some(time)) => format!("earlier reply ({time})"),
            (_, None) => "earlier reply".to_owned(),
        }
    }

    /// A successful send closes Annorex. The caller saves the drafts first.
    pub fn close_after_send(&mut self) {
        self.exit = true;
    }

    /// The reply counts as sent at `at`, and the general note is used up.
    pub fn finish_send(&mut self, at: &str) {
        for reply in &self.replies {
            if let Some(review) = self.reviews.get_mut(&reply.id) {
                review.note.clear();
                review.mark_sent(at);
                self.sent.insert(reply.id.clone(), at.to_owned());
            }
        }
    }

    /// The ids of the documents whose notes the last discard removed. The caller removes their drafts.
    pub fn take_discarded(&mut self) -> Vec<String> {
        std::mem::take(&mut self.discarded)
    }

    /// End the viewer after the send or the discard that the quit question started.
    pub fn quit_if_pending(&mut self) {
        if self.quit_after {
            self.exit = true;
        }
    }

    /// The send failed: stay in the viewer.
    pub fn cancel_pending_quit(&mut self) {
        self.quit_after = false;
    }

    /// True when the viewer must end now.
    pub fn should_exit(&self) -> bool {
        self.exit
    }

    /// `v` and `V`: start a selection. When the same kind is on, the key ends it and opens the action
    /// strip. When the strip was open already, the key removes the selection.
    fn toggle_selection(&mut self, lines: bool, strip_was_open: bool) {
        let anchor = self.cursor;
        self.selection = match (self.selection, lines) {
            // The key of the selection ends it: the selection stays, and the action strip opens. A
            // press with the strip already open removes the selection.
            (Some(selection @ Selection::Chars { .. }), false)
            | (Some(selection @ Selection::Lines { .. }), true)
                if !strip_was_open =>
            {
                self.bar_open = true;
                Some(selection)
            }
            (Some(Selection::Chars { .. }), false) | (Some(Selection::Lines { .. }), true) => None,
            (_, false) => Some(Selection::Chars { anchor }),
            (_, true) => Some(Selection::Lines { anchor }),
        };
    }

    /// The bytes of the selection, or `None` without a selection.
    pub(crate) fn selection_range(&self) -> Option<Range<usize>> {
        match self.selection? {
            Selection::Chars { anchor } => {
                let (low, high) = (anchor.min(self.cursor), anchor.max(self.cursor));
                Some(low..self.doc.char_end(high))
            }
            Selection::Lines { anchor } => {
                let (a, b) = (self.doc.locate(anchor).0, self.cursor_line());
                let (first, last) = (a.min(b), a.max(b));
                Some(self.doc.lines.get(first)?.source.start..self.doc.lines.get(last)?.source.end)
            }
        }
    }

    /// The range of an annotation: the focused block in block mode; in text mode the selection, else
    /// the `DocLine` of the cursor.
    pub(crate) fn action_range(&self) -> Option<Range<usize>> {
        match self.mode {
            Mode::Block(index) => return self.doc.blocks.get(index).map(|block| block.range.clone()),
            Mode::Browse => return None,
            Mode::Text => {}
        }
        self.selection_range()
            .or_else(|| self.doc.lines.get(self.cursor_line()).map(|line| line.source.clone()))
    }

    /// The toast message when a note key finds no range: ask for a block when there are blocks
    /// but none has the focus.
    fn no_range_message(&self) -> &'static str {
        if self.mode == Mode::Browse && !self.doc.blocks.is_empty() {
            CHOOSE_A_BLOCK
        } else {
            NOTHING_TO_ANNOTATE
        }
    }

    /// True, with the toast message, when block mode has no focus and the keys of a note cannot act.
    fn needs_a_block(&mut self) -> bool {
        let needs = self.mode == Mode::Browse && !self.doc.blocks.is_empty();
        if needs {
            self.notify(Level::Warning, CHOOSE_A_BLOCK);
        }
        needs
    }

    /// The whole-file key: open the dialog for a whole-file note. Without a file on the screen, the
    /// toast says why not.
    fn begin_file_note(&mut self) {
        if self.shown_file().is_some() {
            self.file_dialog = true;
        } else {
            self.notify(Level::Warning, FILE_NOTES_ONLY);
        }
    }

    /// A key while the whole-file dialog shows. The keys of looks good and remove save the note,
    /// and the comment key opens the editor. Each other key only closes the dialog.
    fn file_dialog_key(&mut self, key: KeyEvent) -> Effect {
        let effect = match self.action_of(key) {
            Some(Action::LooksGood) => self.add_instant(Kind::LooksGood),
            Some(Action::Delete) => self.add_instant(Kind::Delete),
            Some(Action::Comment) => self.begin_new(Kind::Comment),
            _ => Effect::None,
        };
        self.file_dialog = false;
        effect
    }

    /// A note key or a strip item: open the editor of a new note. With the file dialog, the note is
    /// on the whole file, and a replace does nothing.
    pub(super) fn begin_new(&mut self, kind: Kind) -> Effect {
        if self.shown_id.is_none() {
            return Effect::None;
        }
        if std::mem::take(&mut self.file_dialog) {
            if kind == Kind::Replace {
                return Effect::None;
            }
            self.editor = Some(Editor::for_file(kind));
            self.editing_id = None;
            return Effect::SaveDraft;
        }
        let Some(range) = self.action_range().filter(|range| !range.is_empty()) else {
            self.notify(Level::Warning, self.no_range_message());
            return Effect::None;
        };
        self.editor = Some(Editor::new(kind, range));
        self.editing_id = None;
        Effect::SaveDraft
    }

    /// `f`: a "looks good" note on the current range. No editor opens.
    pub fn add_looks_good(&mut self) -> Effect {
        self.add_instant(Kind::LooksGood)
    }

    /// `f` and `d`: a note without text on the current range. It is saved at once and no box opens.
    /// A note of the same kind that is there already, also one with a comment, stays as it is.
    /// The strip closes and the selection ends.
    /// With the file dialog, the note is on the whole file.
    pub(super) fn add_instant(&mut self, kind: Kind) -> Effect {
        let Some(reply) = self.shown_id.clone() else { return Effect::None };
        let scope = if std::mem::take(&mut self.file_dialog) { Scope::File } else { Scope::Range };
        let range = match scope {
            Scope::File => 0..0,
            Scope::Range => {
                let Some(range) = self.action_range().filter(|range| !range.is_empty()) else {
                    self.notify(Level::Warning, self.no_range_message());
                    return Effect::None;
                };
                range
            }
        };
        let review = self.reviews.entry(reply.clone()).or_default();
        if review.annotations.iter().any(|a| {
            a.sent_at.is_none() && a.kind == kind && a.scope == scope && a.range == range && a.label.is_none()
        }) {
            self.notify(Level::Warning, "Already saved.");
        } else {
            match scope {
                Scope::File => review.add_file(kind),
                Scope::Range => review.add(&self.doc.source, kind, range),
            };
            self.sent.remove(&reply);
        }
        self.bar_open = false;
        self.selection = None;
        Effect::SaveDraft
    }

    /// `L`: the editor of the annotation at the cursor, else a new comment.
    fn begin_label(&mut self) -> Effect {
        if self.needs_a_block() {
            return Effect::None;
        }
        let id = self.review().and_then(|review| {
            review.at(self.cursor).into_iter().map(|a| a.id).find(|id| self.takes_text(*id))
        });
        match id {
            Some(id) => self.begin_edit(id),
            None => self.begin_new(Kind::Comment),
        }
    }

    /// The ids of the notes at the focus, in document order: the notes on the focused block in block
    /// mode, the notes at the cursor in text mode. Detached notes are left out.
    pub(super) fn notes_here(&self) -> Vec<u64> {
        let Some(review) = self.review() else { return Vec::new() };
        let block = self.focus_range();
        if self.mode == Mode::Browse {
            return Vec::new();
        }
        review
            .in_order()
            .into_iter()
            .filter(|a| !a.detached)
            .filter(|a| match &block {
                Some(block) => overlaps(&a.range, block),
                None => a.range.contains(&self.cursor),
            })
            .map(|a| a.id)
            .collect()
    }

    /// The active note: with the rail focus, the note under the rail cursor. With the document focus, the first
    /// note at the focus in document order. With no note at the focus, there is none.
    pub(super) fn active_note(&self) -> Option<u64> {
        if self.focus == Focus::Rail {
            return self.listed_annotation();
        }
        self.notes_here().first().copied()
    }

    /// The edit or the remove key in the document: act on the note at the focus. With several
    /// notes, the focus goes to the rail on the first of them, and the footer says how to choose.
    fn note_here(&mut self, remove: bool) -> Effect {
        if self.needs_a_block() {
            return Effect::None;
        }
        let mut ids = self.notes_here();
        if !remove {
            // The edit key prefers the notes that need text. Without one, it takes the others.
            let wordy: Vec<u64> = ids.iter().copied().filter(|id| self.takes_text(*id)).collect();
            if !wordy.is_empty() {
                ids = wordy;
            }
        }
        match ids.as_slice() {
            [] => self.notify(Level::Warning, "no note here"),
            [id] => return self.act_on_note(*id, remove),
            [first, ..] => {
                self.open_rail(Some(*first));
                self.rail_hint = Some((ids.len(), remove));
                self.rail_scope = Some(ids);
            }
        }
        Effect::None
    }

    /// Edit a note, or ask before its removal.
    pub(super) fn act_on_note(&mut self, id: u64, remove: bool) -> Effect {
        if remove {
            self.confirm = Some(Confirm::Annotation(id));
            Effect::None
        } else {
            self.begin_edit(id)
        }
    }

    /// These ids of notes, in document order.
    fn in_document_order(&self, ids: &[u64]) -> Vec<u64> {
        let order = self.review().map(|r| r.in_order().iter().map(|a| a.id).collect::<Vec<u64>>());
        order.unwrap_or_default().into_iter().filter(|id| ids.contains(id)).collect()
    }

    /// Whether the note with this id needs text: a comment or a replace.
    fn takes_text(&self, id: u64) -> bool {
        self.review()
            .and_then(|review| review.annotations.iter().find(|a| a.id == id))
            .is_some_and(|a| matches!(a.kind, Kind::Comment | Kind::Replace))
    }

    /// Open the note box on a note. A note that saved at once gets a comment there.
    pub(super) fn begin_edit(&mut self, id: u64) -> Effect {
        let Some(annotation) =
            self.review().and_then(|review| review.annotations.iter().find(|a| a.id == id))
        else {
            return Effect::None;
        };
        let text = if annotation.kind == Kind::Replace {
            annotation.replacement.clone().unwrap_or_default()
        } else {
            annotation.note.clone()
        };
        let scope = annotation.scope;
        self.editor = Some(Editor {
            scope,
            ..Editor::with_text(
                annotation.kind,
                annotation.range.clone(),
                text,
                annotation.label.clone(),
                false,
            )
        });
        self.editing_id = Some(id);
        Effect::SaveDraft
    }

    fn editor_key(&mut self, key: KeyEvent) -> Effect {
        let Some(editor) = &mut self.editor else { return Effect::None };
        let result = editor.handle_key(key);
        self.editor_done(result)
    }

    /// Act on the result of the editor: a key, or a click on `save` or `cancel`.
    pub(super) fn editor_done(&mut self, result: EditorResult) -> Effect {
        let Some(editor) = &self.editor else { return Effect::None };
        match result {
            EditorResult::Editing => Effect::SaveDraft,
            EditorResult::Cancel => {
                self.editor = None;
                self.editing_id = None;
                Effect::SaveDraft
            }
            EditorResult::Save => {
                if let Some(problem) = editor.problem() {
                    self.notify(Level::Warning, problem);
                    return Effect::None;
                }
                if editor.general {
                    return self.commit_note();
                }
                self.commit_editor();
                Effect::SaveDraft
            }
        }
    }

    /// Store the general note, save it, and ask for the send.
    fn commit_note(&mut self) -> Effect {
        let (Some(editor), Some(reply)) = (self.editor.take(), self.shown_id.clone()) else {
            return Effect::None;
        };
        let review = self.reviews.entry(reply.clone()).or_default();
        editor.text.trim().clone_into(&mut review.note);
        self.sent.remove(&reply);
        self.ask_send();
        Effect::SaveDraft
    }

    /// Put the editor into the review: a new annotation, or the change of an old one.
    fn commit_editor(&mut self) {
        let (Some(editor), Some(reply)) = (self.editor.take(), self.shown_id.clone()) else {
            return;
        };
        let review = self.reviews.entry(reply.clone()).or_default();
        let existing = self.editing_id.take().filter(|id| review.annotations.iter().any(|a| a.id == *id));
        // A new note, or an edit, that makes an exact copy of another unsent note is refused.
        let same_text = |a: &Annotation| {
            if editor.kind == Kind::Replace {
                a.replacement.as_ref() == Some(&editor.text)
            } else {
                a.note == editor.text
            }
        };
        if review.annotations.iter().any(|a| {
            Some(a.id) != existing
                && a.sent_at.is_none()
                && a.kind == editor.kind
                && a.scope == editor.scope
                && a.range == editor.range
                && a.label == editor.label
                && same_text(a)
        }) {
            if existing.is_some() {
                // An edit: keep the editor and its text, so the user can change it.
                self.notify(Level::Warning, "Another note has this text.");
                self.editor = Some(editor);
                self.editing_id = existing;
            } else {
                self.notify(Level::Warning, "Already saved.");
                self.selection = None;
            }
            return;
        }
        let Editor { kind, range, text, label, scope, .. } = editor;
        let id = existing.unwrap_or_else(|| match scope {
            Scope::File => review.add_file(kind),
            Scope::Range => review.add(&self.doc.source, kind, range),
        });
        review.update(id, |annotation: &mut Annotation| {
            annotation.label = label;
            if annotation.kind == Kind::Replace {
                annotation.replacement = Some(text);
            } else {
                annotation.note = text;
            }
        });
        self.sent.remove(&reply);
        self.selection = None;
    }

    fn find_key(&mut self, key: KeyEvent) {
        let Some(input) = &mut self.find_input else { return };
        match key.code {
            KeyCode::Esc => self.find_input = None,
            KeyCode::Enter => {
                let query = std::mem::take(input);
                self.find_input = None;
                if !query.is_empty() {
                    self.query = Some(query);
                    self.find_next(true, true);
                }
            }
            KeyCode::Backspace => {
                input.pop();
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => input.push(c),
            _ => {}
        }
    }

    /// Move the cursor to the next (or previous) line that contains the query. The search wraps.
    /// A new search also looks at the line of the cursor.
    fn find_next(&mut self, forward: bool, new_search: bool) {
        let Some(query) = self.query.clone() else { return };
        let count = self.doc.lines.len();
        if count == 0 {
            self.notify(Level::Warning, "no match");
            return;
        }
        let start = self.cursor_line();
        let found = (0..count)
            .map(|step| {
                let step = if new_search { step } else { step + 1 };
                if forward { (start + step) % count } else { (start + count * 2 - step) % count }
            })
            .find(|&index| {
                self.doc.lines.get(index).is_some_and(|line| contains_ignore_case(&line.plain(), &query))
            });
        match found {
            Some(index) => self.find_at(index, &query),
            None => self.notify(Level::Warning, "no match"),
        }
    }

    /// Put the cursor on the first match of `query` in the `DocLine` `index`, in text mode.
    fn find_at(&mut self, index: usize, query: &str) {
        let plain = self.doc.lines.get(index).map(crate::doc::DocLine::plain).unwrap_or_default();
        let first = match_ranges(&plain, query).first().map_or(0, |range| range.start);
        let column = plain.chars().take(first).filter_map(unicode_width::UnicodeWidthChar::width).sum();
        if let Some(stop) = self.doc.stop_near(index, column).or_else(|| self.line_start(index)) {
            self.cursor = stop;
            self.mode = Mode::Text;
        }
    }

    fn set_cursor_line(&mut self, index: usize) {
        if let Some(start) = self.line_start(index) {
            self.cursor = start;
        }
    }

    /// Move the cursor to the previous or next stop of its line.
    fn step(&mut self, forward: bool) {
        let stops = self.doc.stops(self.cursor_line());
        let Some(at) = stops.iter().position(|&stop| stop == self.cursor) else { return };
        let target = if forward { at + 1 } else { at.wrapping_sub(1) };
        if let Some(&stop) = stops.get(target) {
            self.cursor = stop;
        }
    }

    /// Move the cursor to the first or the last stop of its line.
    fn line_edge(&mut self, last: bool) {
        let stops = self.doc.stops(self.cursor_line());
        if let Some(&stop) = if last { stops.last() } else { stops.first() } {
            self.cursor = stop;
        }
    }

    /// Move the cursor to the next word start, or to the start of this word or the word before.
    fn word(&mut self, forward: bool) {
        let mut starts = Vec::new();
        for line in 0..self.doc.lines.len() {
            let mut in_word = false;
            for stop in self.doc.stops(line) {
                let word =
                    self.doc.source.get(stop..).and_then(|rest| rest.chars().next()).is_some_and(is_word);
                if word && !in_word {
                    starts.push(stop);
                }
                in_word = word;
            }
        }
        let target = if forward {
            starts.iter().find(|&&start| start > self.cursor)
        } else {
            starts.iter().rev().find(|&&start| start < self.cursor)
        };
        if let Some(&start) = target {
            self.cursor = start;
        }
    }

    /// Move the cursor by `delta` text lines, to the same display column. Blank lines and lines of
    /// display text only do not count.
    fn move_cursor(&mut self, delta: isize) {
        let text: Vec<usize> = self
            .doc
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| !line.is_blank() && !line.is_display_only())
            .map(|(i, _)| i)
            .collect();
        let (line, column) = self.doc.locate(self.cursor);
        let Some(position) = text.iter().position(|&index| index == line) else { return };
        let target = position.saturating_add_signed(delta).min(text.len().saturating_sub(1));
        let Some(&index) = text.get(target) else { return };
        if let Some(stop) = self.doc.stop_near(index, column).or_else(|| self.line_start(index)) {
            self.cursor = stop;
        }
    }
}

/// True when two source ranges share a byte.
fn overlaps(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// A character of a word: a letter, a digit, or an underscore.
pub(super) fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn signed(value: usize) -> isize {
    isize::try_from(value).unwrap_or(isize::MAX)
}

/// The key code for a question or a small screen. A key with ctrl or alt gives `KeyCode::Null`, so
/// `ctrl+d` does not answer a question as `d` does.
fn plain(key: KeyEvent) -> KeyCode {
    if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) { KeyCode::Null } else { key.code }
}

/// Case-insensitive search, character by character.
pub(crate) fn contains_ignore_case(text: &str, query: &str) -> bool {
    !match_ranges(text, query).is_empty()
}

/// The character ranges of each match of `query` in `text`, without overlap.
pub(crate) fn match_ranges(text: &str, query: &str) -> Vec<Range<usize>> {
    let fold = |c: char| c.to_lowercase().next().unwrap_or(c);
    let text: Vec<char> = text.chars().map(fold).collect();
    let query: Vec<char> = query.chars().map(fold).collect();
    let mut out = Vec::new();
    if query.is_empty() || query.len() > text.len() {
        return out;
    }
    let mut index = 0;
    while index + query.len() <= text.len() {
        if text.get(index..index + query.len()) == Some(query.as_slice()) {
            out.push(index..index + query.len());
            index += query.len();
        } else {
            index += 1;
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "tests assert by panicking")]
mod tests {
    use super::*;
    use crate::ui::{AgentState, Screen};

    const NOTICE: &str = "Annorex 9.9.9 is available. Run: annorex update";

    fn app() -> App {
        let state = AgentState { agent: None, safety: Safety::Clear { state: None } };
        App::new(state, Screen::Viewer, Vec::new(), &Config::default())
    }

    fn notice_sent(app: &mut App) {
        let (sender, receiver) = std::sync::mpsc::channel();
        sender.send(NOTICE.to_owned()).expect("send");
        app.start_update_check(receiver);
        assert!(app.poll_background(), "the notice changes the screen");
    }

    /// Draw at 120x40, then press and release the left button on the first cell of `text`.
    fn click_on(app: &mut App, text: &str) {
        use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).expect("terminal");
        terminal.draw(|frame| crate::ui::draw(frame, app)).expect("draw");
        let buffer = terminal.backend().buffer();
        let rows: Vec<String> =
            (0..40).map(|y| (0..120).map(|x| buffer[(x, y)].symbol().to_owned()).collect()).collect();
        let (row, column) = rows
            .iter()
            .enumerate()
            .find_map(|(row, line)| line.find(text).map(|at| (row, line[..at].chars().count())))
            .expect("text on the screen");
        let (row, column) = (u16::try_from(row).expect("row"), u16::try_from(column).expect("column"));
        for kind in [MouseEventKind::Down(MouseButton::Left), MouseEventKind::Up(MouseButton::Left)] {
            app.handle_mouse(MouseEvent { kind, column, row, modifiers: KeyModifiers::NONE });
        }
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

    #[test]
    fn dropping_the_reply_notes_keeps_the_notes_of_the_files() {
        let mut app = app().with_root(PathBuf::from("/work"));
        app.set_replies(vec![Reply { id: "1".into(), text: "reply\n".into(), at: None }]);
        app.open_file(loaded("a.md", "file\n"));
        let file = file_id(Path::new("a.md"));
        app.reviews.entry("1".to_owned()).or_default().note = "reply note".to_owned();
        app.reviews.entry(file.clone()).or_default().note = "file note".to_owned();
        app.sent.insert("1".to_owned(), "t".to_owned());
        app.set_save_error(Some("disk full".to_owned()));
        assert!(app.has_unsaved_reply_notes());
        app.drop_reply_notes();
        assert!(!app.has_review("1") && !app.sent.contains_key("1"));
        assert!(app.has_review(&file), "the notes of a file stay");
        assert!(!app.has_unsaved_reply_notes());
    }

    #[test]
    fn brackets_step_only_between_files() {
        let mut app = app().with_root(PathBuf::from("/work"));
        app.set_replies(vec![Reply { id: "r1".to_owned(), text: "alpha\n".to_owned(), at: None }]);
        app.open_file(loaded("a.txt", "one\n"));
        app.open_file(loaded("b.txt", "two\n"));
        // The list holds the reply and the two files. Put a reply between the files.
        let reply = app.replies.remove(0);
        app.replies.insert(1, reply);
        let ids: Vec<String> = app.replies.iter().map(|reply| reply.id.clone()).collect();
        assert_eq!(ids, ["file:a.txt", "r1", "file:b.txt"]);
        app.show_reply(0);
        app.step_file(true);
        assert_eq!(app.shown_id.as_deref(), Some("file:b.txt"), "] skips the reply");
        app.step_file(true);
        assert_eq!(app.shown_id.as_deref(), Some("file:b.txt"), "] at the last file: no move");
        app.step_file(false);
        assert_eq!(app.shown_id.as_deref(), Some("file:a.txt"), "[ skips the reply");
        app.step_file(false);
        assert_eq!(app.shown_id.as_deref(), Some("file:a.txt"), "[ at the first file: no move");
    }

    #[test]
    fn brackets_do_nothing_in_a_reply_without_a_file() {
        let mut app = app().with_root(PathBuf::from("/work"));
        app.set_replies(vec![
            Reply { id: "r1".to_owned(), text: "alpha\n".to_owned(), at: None },
            Reply { id: "r2".to_owned(), text: "beta\n".to_owned(), at: None },
        ]);
        app.show_reply(0);
        app.step_file(true);
        assert_eq!(app.shown_id.as_deref(), Some("r1"));
        app.show_reply(1);
        app.step_file(false);
        assert_eq!(app.shown_id.as_deref(), Some("r2"));
    }

    #[test]
    fn a_source_file_gets_its_colors_once_at_load() {
        let runs = || crate::highlight::RUNS.with(std::cell::Cell::get);
        let mut app = app().with_root(PathBuf::from("/work"));
        let text = "fn main() {\r\n\tlet x = \"é\";\r\n}\r\n";
        let start = runs();
        app.open_file(loaded("main.rs", text));
        assert_eq!(runs() - start, 1, "the open colors the file");
        app.open_file(loaded("notes.txt", "plain\n"));
        // The file comes back on the screen three times: by `open`, by `[`, and by a redraw.
        app.open_file(loaded("main.rs", text));
        app.show_reply(1);
        app.step_file(false);
        app.show_reply(0);
        assert_eq!(app.shown_id.as_deref(), Some("file:main.rs"));
        assert_eq!(runs() - start, 1, "a second show reuses the colors");
        let spans: Vec<&crate::doc::DocSpan> = app.doc.lines.iter().flat_map(|line| &line.spans).collect();
        assert!(spans.iter().any(|span| span.style.syntax.is_some_and(|style| style.fg.is_some())));
        for span in spans {
            let source = span.source.as_ref().expect("a file span has a source");
            if source.exact {
                assert_eq!(app.doc.source.get(source.range.clone()), Some(span.text.as_str()));
            }
        }
        app.reload_file("file:main.rs", loaded("main.rs", "fn other() {}\n"));
        assert_eq!(runs() - start, 2, "a reload colors the new text once");
        // A Markdown file shows as Markdown: only its code blocks get colors, not the whole file.
        app.open_file(loaded("a.md", "# Title\n\ntext\n"));
        assert_eq!(runs() - start, 2, "a Markdown file is not colored as a source");
    }

    /// A Rust file above the limit for colors at the open.
    fn large_source(name: &str) -> String {
        let line = |n: usize| format!("fn {name}_{n}() -> &'static str {{ \"a long enough text\" }}\n");
        let text: String = (0..400).map(line).collect();
        assert!(text.len() > COLOR_NOW_LIMIT);
        text
    }

    fn wait_for_colors(app: &mut App) {
        let deadline = Instant::now() + std::time::Duration::from_secs(20);
        while app.waits_for_colors() {
            assert!(Instant::now() < deadline, "no colors");
            app.poll_background();
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
    }

    fn has_colors(app: &App) -> bool {
        app.doc.lines.iter().flat_map(|line| &line.spans).any(|span| span.style.syntax.is_some())
    }

    #[test]
    fn a_large_source_file_shows_its_text_first_and_gets_the_same_colors_later() {
        let mut app = app().with_root(PathBuf::from("/work"));
        let text = large_source("one");
        app.open_file(loaded("main.rs", &text));
        assert!(app.waits_for_colors());
        assert!(!has_colors(&app));
        assert_eq!(app.doc.source, text);
        for _ in 0..30 {
            app.handle_key(KeyEvent::new(KeyCode::Char('j'), KeyModifiers::NONE));
        }
        let place = |app: &mut App| (app.cursor, app.top, app.top_row, app.cache.get(&app.doc, 40).len());
        let before = place(&mut app);
        wait_for_colors(&mut app);
        assert_eq!(place(&mut app), before, "the colors move nothing");
        let language = language_for_path(Path::new("main.rs"), "").expect("Rust");
        let styles = highlight(&language, &text).expect("colors");
        let expected = Doc::plain(&text).with_styles(Some(&styles));
        let spans = |doc: &Doc| -> Vec<_> { doc.lines.iter().map(|line| line.spans.clone()).collect() };
        assert_eq!(spans(&app.doc), spans(&expected));
    }

    #[test]
    fn old_colors_do_not_reach_a_newer_text_or_another_file() {
        let mut app = app().with_root(PathBuf::from("/work"));
        app.open_file(loaded("main.rs", &large_source("one")));
        app.reload_file("file:main.rs", loaded("main.rs", "plain words\n"));
        assert!(!app.waits_for_colors(), "the reload drops the old colors");
        app.reload_file("file:main.rs", loaded("main.rs", &large_source("two")));
        app.open_file(loaded("notes.txt", "fn plain\n"));
        wait_for_colors(&mut app);
        assert_eq!(app.shown_id.as_deref(), Some("file:notes.txt"));
        assert!(!has_colors(&app), "a text file on the screen gets no colors of another file");
        app.step_file(false);
        assert_eq!(app.shown_id.as_deref(), Some("file:main.rs"));
        assert!(has_colors(&app));
        assert!(app.doc.source.contains("two_0"));
    }

    #[test]
    fn a_click_on_a_question_button_clears_the_rail_hint_as_its_key_does() {
        let state = |by_click: bool| {
            let mut app = app();
            app.set_replies(vec![Reply { id: "r1".to_owned(), text: "alpha beta\n".to_owned(), at: None }]);
            for keys in ["jcfirst", "cmiddle", "cthird"] {
                for c in keys.chars() {
                    app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
                }
                app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            }
            app.handle_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
            assert_eq!(app.rail_hint, Some((3, true)));
            // The remove button of the card asks. A click does not go through the keys.
            click_on(&mut app, "x remove");
            assert!(app.confirm.is_some());
            if by_click {
                click_on(&mut app, "[y] Remove");
            } else {
                app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
            }
            assert!(app.confirm.is_none());
            (app.rail_hint, app.rail_scope.clone(), app.focus)
        };
        let by_key = state(false);
        assert_eq!(by_key.0, None, "the key clears the rail hint");
        assert_eq!(state(true), by_key, "a click and a key give the same state");
    }

    #[test]
    fn a_poll_keeps_the_rail_scope_of_an_unchanged_reply() {
        let reply = |text: &str| Reply { id: "r1".to_owned(), text: text.to_owned(), at: None };
        let mut app = app();
        app.set_replies(vec![reply("alpha\n")]);
        app.rail_hint = Some((2, true));
        app.rail_scope = Some(vec![1, 2]);
        app.set_replies(vec![reply("alpha\n")]);
        assert_eq!(app.rail_hint, Some((2, true)));
        assert_eq!(app.rail_scope, Some(vec![1, 2]));
        app.set_replies(vec![reply("beta\n")]);
        assert_eq!((app.rail_hint, app.rail_scope.clone()), (None, None));
    }

    #[test]
    fn the_update_notice_shows_in_the_banner() {
        let mut app = app();
        assert_eq!(app.banner(), None);
        notice_sent(&mut app);
        assert_eq!(app.banner().as_deref(), Some(NOTICE));
    }

    #[test]
    fn the_update_notice_comes_last_after_the_file_banner() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("a.txt"), "alpha\n").expect("write");
        let mut app = app().with_root(dir.path().to_path_buf());
        app.open_file(crate::files::load(dir.path(), Path::new("a.txt")).expect("load"));
        std::fs::write(dir.path().join("a.txt"), "changed\n").expect("change");
        app.file_changed(&Change { path: PathBuf::from("a.txt"), kind: ChangeKind::Modified });
        notice_sent(&mut app);
        assert_eq!(
            app.banner().as_deref(),
            Some(format!("a.txt changed on disk. Press r to read it again.  |  {NOTICE}").as_str())
        );
    }

    #[test]
    fn a_new_app_keeps_the_update_check_of_the_old_app() {
        let mut old = app();
        notice_sent(&mut old);
        let mut fresh = app();
        fresh.keep_update_check(&mut old);
        assert_eq!(fresh.banner().as_deref(), Some(NOTICE));
    }

    #[test]
    fn an_annotation_that_ends_on_a_multibyte_character_keeps_its_line() {
        let mut app = app();
        let source = "x\n".repeat(43) + "中文\nnext";
        app.set_replies(vec![Reply { id: "r".to_owned(), text: source.clone(), at: None }]);
        let start = source.find('中').expect("the Chinese text");
        let review = app.reviews.entry("r".to_owned()).or_default();
        review.add(&source, Kind::LooksGood, start..start + "中文".len());
        let export = app.export();
        assert!(export.contains("## Annotation 1 (line 44)"), "{export}");
    }
}
