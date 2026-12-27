# Changelog

All notable changes to Annorex are in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). This project follows
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- `space` opens the note menu: a list of the four notes of the action bar, each with a digit, its key, its icon, and
  its name. Press the digit or the key of a note, or move with `j`, `k`, or the arrows and press `enter`. A click on
  a row chooses it too. `esc` closes the menu. The action name is `note_menu`. A binding in `[keys]` that already
  uses `space` keeps its key.

## [0.9.3] - 2026-12-25

### Fixed

- A second `looks good` or `remove` on the same text adds no empty note when the first one has a comment. A toast says
  `Already saved.` Before, the agent got both notes.

## [0.9.2] - 2026-12-25

### Changed

- Annorex opens faster for Antigravity CLI, Codex CLI, OpenCode, and Pi. It no longer reads all sessions of the folder
  to find the newest one. With 20 sessions of 5 MB, the lookup takes 14 ms for Pi, not 256 ms.
- `annorex rex agents`, `annorex probe`, and the open from Rex run independent `rex` calls at the same time. With 6 panes,
  `annorex rex agents` takes 116 ms, not 394 ms.
- A source file of more than 16 KiB shows its text at once. Its colors come a moment later. Before, the viewer waited for
  the colors.
- The scan of a large file tree is faster.
- `e` on a `looks good` note or a `remove` note opens the note box for a comment on it. Before, it showed
  `Looks good has no text.` or `Remove has no text.` The cards of these notes have an `edit` button now. Thanks to
  @jspiro (#9).

### Fixed

- `annorex update` for a Homebrew install runs `brew upgrade annorex` also when the check for a new release fails, for
  example at the GitHub rate limit.

## [0.9.1] - 2026-12-21

### Changed

- The banner for a newer release and `annorex update --check` say `Run: annorex update` for a Homebrew install too.
  `annorex update` runs `brew upgrade annorex` and then refreshes the Rex module `annorex.lua`. A plain
  `brew upgrade annorex` refreshes the module only at the next open of Annorex from Rex. For a `cargo install`,
  `--check` still prints the `cargo install` command.
- The first line of `annorex.lua` and the guide give one rule for the refresh of the module. Before, the module said
  to run `annorex rex install` after each upgrade, and the guide said that this was not necessary.

### Fixed

- `annorex update` names the cause when the check for a new release fails, for example the GitHub rate limit, a
  timeout, or a network error. Before, it printed only `cannot check for a new release`. The check in the viewer stays
  silent.
- `annorex update` no longer says `Annorex is updated.` when the upgrade installed no new version. This can happen for
  some minutes after a release, before the Homebrew formula has the new version. Now the command says so, exits with
  code 1, and keeps the banner.

## [0.9.0] - 2026-12-21

### Added

- A scroll bar in each panel that scrolls: the document, the file tree, the list of notes, the Documents list, the file
  finder, the session picker, and the note box. A bar shows only when the content is taller than the view. It is for
  display only. The document keeps its last column for the bar, so its wrap width is one column less.

### Changed

- Annorex asks before each send. `S`, a click on the send button, and `M` with `enter` open the question `Send N notes
  to AGENT?`. Only `y` sends. Any other key or click cancels and a toast says `not sent`. `ctrl+c` cancels and asks to
  quit. The question at quit, `P`, `Y`, and `annorex deliver` do not change. No setting turns the question off.

### Fixed

- The viewer keeps a session only after you chose it in the session picker. Before, a new session in the same pane did
  not raise the new reply banner for Antigravity CLI, Codex CLI, OpenCode, Pi, and OhMyPi. `r` did not show it either.
  An example is a new folder in Antigravity CLI, or `/new` in Pi or OpenCode. Now the banner and `r` find the session
  of the pane again, as for Claude Code.
- Claude Code before the first prompt says that the agent has no reply yet. It no longer says that it found no session.
- The viewer no longer shows the replies of another Claude Code session when the session of the pane has no reply
  yet. A new session, or one whose agent had only called tools, was passed over for another session of the same
  directory or the newest session of a parent directory, often a closed one. The session that Claude Code registers
  for the process of the pane is now final: the viewer says that the agent has no reply yet.
- The viewer no longer shows a newer Claude Code session of the same directory that was closed, or that another pane
  left with `/clear`, in place of the session of the pane. Annorex took such a transcript for the session after
  `/clear`. Claude Code (checked with 2.1.353) writes the new session id to `sessions/<pid>.json` on `/clear`, so
  Annorex now trusts that file. Thanks to @jspiro (#8).
- The actions work for a session on another host. Rex for Mac runs an action on the Mac, so Annorex looked for the
  session on the server of the Mac and failed with "session ... not found". The Lua module now starts `annorex` on the
  host of the session with `rex.exec.session` when another server owns the session. Install Annorex on that host. The
  new Lua option `remote_bin` gives the binary there. This needs Rex Server 1.0.2-preview.1 or later, which is not on
  the Stable channel yet. Thanks to @jspiro (#7).

## [0.8.2] - 2026-12-16

### Changed

- Updated `rusqlite` to 0.44.0. It reads the OpenCode and Antigravity CLI databases and bundles SQLite 3.55.0.

### Security

- `serde_json` 1.0.157 fixes RUSTSEC-2026-0649, RUSTSEC-2026-0650, and RUSTSEC-2026-0659. Annorex does not use the
  affected parts, `RawValue` and maps with `bool` keys.

## [0.8.1] - 2026-12-08

### Fixed

- On Linux, Annorex reads `/proc/<pid>/exe` and `/proc/<pid>/cwd` to find the `rex` binary and the work directory of
  the agent. If a link cannot be read, the `lsof` and `ps` lookups apply. Linux is not officially supported. This
  fix is best effort. Thanks to @phyjswang (#5).

## [0.8.0] - 2026-12-06

### Added

- Antigravity CLI is a supported agent, checked with version 1.5.25. Annorex finds it in a pane, shows its replies, and
  lists the files that it changed. Annorex reads the folder in `ANTIGRAVITY_APP_DATA_DIR`, else `~/.gemini/antigravity-cli`.
- The live tests run Antigravity CLI when `ANNOREX_LIVE_ANTIGRAVITY_MODEL` is set.

### Changed

- The documents list has the title `Documents` in all modes. It has the sections `Replies` and `Files`, note counts in
  words, and a legend row. A file that changed on disk has the mark `≠`. The footer hint names it `documents`.
- Every list of agents uses one order: Antigravity CLI, Claude Code, Codex CLI, OpenCode, Pi, OhMyPi.
- The README shows a new banner and six new screenshots.

### Fixed

- The mouse wheel over a toast scrolls the view.
- Code colors stay right on a partly used tab.

## [0.7.0] - 2026-12-06

### Added

- Clear marks in the file tree: `▎` for the file on the screen, `●` for unsent notes, and `M` for a file that the agent
  changed. Open files have the normal color, and files that are not open are gray. A `Legend` box explains the marks.
- Syntax colors in the code blocks of Markdown and in whole source files. The colors are terminal palette colors. A file
  of more than 512 KiB, or with a line of more than 4000 bytes, has no colors. Its header says `no colors: large file`
  or `no colors: long line`.
- A row with the language above each code block.
- GitHub alerts (Note, Tip, Important, Warning, and Caution) with a colored bar and a label.
- A header row above each open file with its path, language, number of lines, size, and a mark when the agent changed it.
- A placeholder for a binary file and for an empty file. They take only a note on the whole file.
- The `↪` sign in the gutter marks each wrapped row of a file.

### Changed

- Annorex supports the Stable channel of Rex (Rex.app and Rex Server).
- A file of more than 1 MiB shows its first 1 MiB and a notice.
- The README shows six new screenshots of the main features.
- Updated `jiff` to 1.1 and `rusqlite` to 0.43. Added `syntect` and `two-face` for the colors.

### Fixed

- The footer always has one row. It leaves out the last hints when they do not fit, instead of a second row over the
  document. `? help` and `q quit` stay.
- `[` and `]` step only between open files. They skip the replies.
- Combining marks stay inside words in the note editor.
- Annorex reads the header of a hashline write as its file.
- The cursor and the scroll position come back after you preview a reply and press `esc`.
- Messages draw correctly under boxes, with an ellipsis, and in a narrow column.

## [0.6.1] - 2026-12-03

### Added

- `DEPENDENCY_LICENSES.md` lists the license of each Rust crate in the binary. CI checks that it matches `Cargo.lock`.
- The release archive and the Homebrew formula now contain `THIRD_PARTY_NOTICES.md` and `DEPENDENCY_LICENSES.md`.
- The Annorex logo in `docs/assets/logo/`: the app icon, and a one-color glyph for small sizes. Each has an SVG source
  and PNG files.

### Changed

- The README names the makers that do not endorse Annorex, and it no longer says that Rex has no plugin system.
- The README is shorter. It shows the logo, the features, and a quick start with the screenshots. The details are in
  the guide.

## [0.6.0] - 2026-12-01

### Added

- Notes on the whole file. Press `F` in file mode, or click the footer hint `F whole file`. A dialog opens with the
  buttons `[f] Looks good`, `[c] Comment`, `[d] Remove`, and `[esc] Cancel`. The note box of `c` opens in the center
  too. The export has the lines `## Annotation N (whole file)` and `Looks good: the whole file`,
  `Comment on: the whole file`, or `Remove: the whole file`.
- Messages show in a toast at the top right of the document column. An info or a warning closes after 3 seconds. An
  error stays until a key or a click. The warning that the agent held the Enter key stays too. Any key closes the toast
  and still acts. A click closes it.

### Changed

- The default key of `looks_good` is `f`. Before, it was `o`. Set `looks_good = "o"` in `[keys]` to keep the old key.
  A config that already uses `f` for another action keeps `o`.
- The five questions show in a box. The keys do not change. A click on a button does the same as its key.
- Floating boxes have rounded borders and bold titles. The part with the focus has a colored border.

## [0.5.1] - 2026-11-29

### Fixed

- Commands such as `annorex probe` and `annorex rex agents` find the Rex session again in Rex `0.1.0-preview.23` and
  later. Rex no longer sets `REX_SESSION` in new terminals, so Annorex reads `REX_BLOCK`.
- The heading of an exported note gives the correct line when the note ends on a multibyte character, such as
  Chinese text or an emoji. Before, it gave a range such as `lines 44–1`. Reported and fixed by @dofine (#2, #3).

## [0.5.0] - 2026-11-23

### Added

- OhMyPi (`omp`) is a supported agent, on a best-effort basis. Annorex finds OhMyPi in a pane, shows its replies, and
  lists the files that it changed. Annorex reads the default profile only.
- The README has a "Supported agents" table with the minimum version of each agent and the version that Annorex was
  checked with.
- The card rail marks one active note with a thick border and the sign `▸`. The cards that are not at the focus are dim.
  The margin dot of the active note is `◆`.
- The list of replies shows the selected reply while you move in it. `esc` and `p` show the earlier reply again.

### Changed

- When several notes share a place, the edit and remove keys move the focus to the card rail. The numbered pick is gone.
  The footer says `N notes here · ↑↓ choose · KEY remove · esc back`.
- The question to remove a note shows the kind and the text of the note: `Remove this comment? "TEXT" · y remove · n
  keep`. The other footer questions are clearer too.
- The agent name of Codex is "Codex CLI" everywhere.

### Fixed

- Annorex lists the files that an agent changed when the agent gives a path through a link to the real folder, for
  example `/tmp` instead of `/private/tmp`.

## [0.4.0] - 2026-11-23

### Added

- `annorex rex install` adds the setup block to `init.lua`. It creates the file when it is missing. It appends the
  block when `init.lua` does not load Annorex. It leaves out a `rex.bind` line for a key that `init.lua` already binds.
  It checks the new file with `rex config check` and does not write when the check fails. Then it runs
  `rex config reload`. The option `--no-init` writes the module only.
- `annorex update` runs `annorex rex install` after a successful upgrade.

### Changed

- When the focused pane runs no supported agent, the action always asks which agent pane to open, also when the
  session has only one. The title of the question gives the reason, for example "omp is not supported".
- Annorex runs once for each Rex tab, not once for each session. A second tab opens its own Annorex. The notice for
  another agent in the same tab now says that Annorex is already open in this tab.
- OpenCode 2.3.2 is the first supported OpenCode version.

### Fixed

- Annorex shows the replies and the changed files of OpenCode 2.3.0 and later. It reads them from the table
  `session_part`.
- Annorex finds the Claude Code project folder for paths over 200 characters and for characters outside the basic plane.

## [0.3.0] - 2026-11-21

### Added

- Codex CLI is a supported agent. Annorex finds Codex in a pane, shows the final answers of Codex, and lists the files
  that Codex changed. Codex needs no extension and no install step.
- Agent picker. If the focused pane is not an agent, the Rex actions find the agent panes of the session. With one agent
  pane, the action opens it. With two or more, the command palette asks which one to open.
- The command `annorex rex agents` prints the agent panes of a Rex session as JSON.

### Changed

- `annorex rex open` exits with code 5 when the target pane runs no agent. Before, it exited with code 3.

### Fixed

- A long status text no longer pushes `? help` and `q quit` out of the footer.
- `ctrl+esc` no longer closes the numbered list that picks one note.

## [0.2.3] - 2026-11-18

### Fixed

- The mouse wheel and `G` show the last rows of a reply that ends with a tall row, such as a table.
- A long list item or quote wraps under its text, not under the marker.
- `ctrl+d` and `ctrl+y` no longer answer a question by accident.
- Each `rex` call has a timeout of 8 seconds. `rex` can then report a connection problem with a clear message.

### Changed

- The file tree and the fuzzy find list the files that `.gitignore` hides. Press `.` in the tree to show or hide the
  files whose names start with a dot. Build and version-control folders never show.
- In a narrow pane, the footer hints use up to three rows. Below 16 rows, the footer has one row.

## [0.2.2] - 2026-11-16

### Added

- The note box has a caret. The arrow keys, `home`, `end`, `ctrl+a`, and `ctrl+e` move it. `ctrl+left` and
  `ctrl+right` move it by word. `ctrl+w`, `ctrl+u`, and `ctrl+k` delete text. A click in the text moves the caret.

### Changed

- `P` asks before it pastes the notes into the agent prompt without Enter. After the paste, Annorex closes.
- `S`, `P`, and `Y` work in the document, the file tree, and the list of notes. They do nothing while you write a note.
- The footer shows `S send`, `P paste`, and `Y copy`. In a narrow pane, the note keys and the send keys come first.

## [0.2.1] - 2026-11-15

### Fixed

- A note quotes the whole text of a list item, also when the item starts with bold text or holds a heading or a code
  block.
- A list with blank lines between its items keeps them in the viewer.
- Inline math such as `$\rightarrow$` and `$O(1)$` shows as `→` and `O(1)`. The note still quotes the original text.
- The card of a note on the last block shows when you scroll to the end.
- The layer header reads `Annorex review · block:<id>`. Layers from version 0.2.0 still work.

## [0.2.0] - 2026-11-14

### Added

- Update notice. The viewer shows one line when a newer release exists. Annorex checks GitHub at most once each 24
  hours, in the background.
- The command `annorex update` installs the newest release. `annorex update --check` only checks.
- The Lua option `update_check = false` and the variable `ANNOREX_NO_UPDATE_CHECK=1` turn off the check.
- After an upgrade, Annorex writes its own `annorex.lua` the next time it opens, and Rex loads it again.

### Fixed

- Annorex finds the agent when a login shell started it with `exec`.
- `h` and `l` move one character at a time inside inline code.
- The selection color stays visible over a find match.

## [0.1.0] - 2026-11-14

### Added

- The first release. Annorex opens over the full window of a Claude Code, Pi, or OpenCode pane in Rex on macOS.
- A viewer for the replies of the agent and for the files of its work directory, with a file tree and a fuzzy find.
- Notes on text: looks good, comment, remove, and replace. A mouse and a keyboard both work.
- `S` sends all notes to the agent in one message. `P` pastes the notes without Enter. `Y` copies them.
- Drafts. Annorex saves the notes to disk and deletes them only after a send that finished.
- The commands `annorex probe`, `annorex deliver`, `annorex last`, `annorex files`, `annorex rex install`, and
  `annorex rex open last|files`.
- Installers for Homebrew and for the shell, and a Lua module for Rex.

[Unreleased]: https://github.com/devararishivian/annorex/compare/v0.9.3...HEAD
[0.9.3]: https://github.com/devararishivian/annorex/compare/v0.9.2...v0.9.3
[0.9.2]: https://github.com/devararishivian/annorex/compare/v0.9.1...v0.9.2
[0.9.1]: https://github.com/devararishivian/annorex/compare/v0.9.0...v0.9.1
[0.9.0]: https://github.com/devararishivian/annorex/compare/v0.8.2...v0.9.0
[0.8.2]: https://github.com/devararishivian/annorex/compare/v0.8.1...v0.8.2
[0.8.1]: https://github.com/devararishivian/annorex/compare/v0.8.0...v0.8.1
[0.8.0]: https://github.com/devararishivian/annorex/compare/v0.7.0...v0.8.0
[0.7.0]: https://github.com/devararishivian/annorex/compare/v0.6.1...v0.7.0
[0.6.1]: https://github.com/devararishivian/annorex/compare/v0.6.0...v0.6.1
[0.6.0]: https://github.com/devararishivian/annorex/compare/v0.5.1...v0.6.0
[0.5.1]: https://github.com/devararishivian/annorex/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/devararishivian/annorex/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/devararishivian/annorex/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/devararishivian/annorex/compare/v0.2.3...v0.3.0
[0.2.3]: https://github.com/devararishivian/annorex/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/devararishivian/annorex/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/devararishivian/annorex/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/devararishivian/annorex/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/devararishivian/annorex/releases/tag/v0.1.0
