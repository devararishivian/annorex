<div align="center">

<img src="docs/assets/logo/annorex-icon-256.png" alt="Annorex logo" width="128" height="128">

# Annorex

Annotate the replies and files of your coding agent in [Rex](https://www.superlogical.com/rex).\
Send every note back to the agent in one message.

[![CI](https://github.com/devararishivian/annorex/actions/workflows/ci.yml/badge.svg?branch=develop)](https://github.com/devararishivian/annorex/actions/workflows/ci.yml)
[![Latest release](https://img.shields.io/github/v/release/devararishivian/annorex)](https://github.com/devararishivian/annorex/releases/latest)
[![Release downloads](https://img.shields.io/github/downloads/devararishivian/annorex/total?label=release%20downloads)](#download-count)
[![Built for Rex](https://img.shields.io/badge/built%20for-Rex-ff4f9a)](https://www.superlogical.com/rex)
[![Platform: macOS](https://img.shields.io/badge/platform-macOS-lightgrey)](#install)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)

[Install](#install) · [Quick start](#quick-start) · [Keys](#keys) · [Guide](docs/guide.md) · [Changelog](CHANGELOG.md)

</div>

![Annorex: mark up the reply of your coding agent, then send every note back in one message](docs/assets/annorex-banner.png)

https://github.com/user-attachments/assets/63a9a025-44bc-4119-bdfb-341bf0ca886b

A reply of a coding agent is often long. In the chat box of the agent, it is hard to point at one line of that reply.
Annorex opens over the agent pane. You mark the exact text and write a note on it. Each note quotes its text, so the
agent knows which part you mean.

## Features

- Write notes on a block or on a part of a block. The note types are looks good, comment, replace, and remove.
- Annotate the last reply, an older reply, or the files in the work directory of the agent. The file tree puts the
  files that the agent changed at the top.
- Send the notes on all replies and files in one message with one key. A busy agent queues the message or uses it to
  steer the current task.
- Annorex sends only when the agent can take the message. If a send fails, Annorex keeps your notes.
- Annorex reads the agent sessions from disk and talks to Rex through the `rex` command. It never opens a network port.

Annorex works with Antigravity CLI, Claude Code, Codex CLI, OpenCode, Pi, and OhMyPi. See [Supported agents](#supported-agents).

## Install

You need Rex on macOS (Apple silicon or Intel) and a [supported agent](#supported-agents). Install the `annorex`
binary in one of these ways:

```sh
brew install devararishivian/tap/annorex
```

<details>
<summary>Other ways: the shell installer, or a build from source</summary>

The shell installer puts the binary in `$CARGO_HOME/bin`, else in `~/.cargo/bin`:

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/devararishivian/annorex/releases/latest/download/annorex-installer.sh | sh
```

A build from source needs Rust 1.99 or later:

```sh
cargo install --git https://github.com/devararishivian/annorex --locked annorex
```

</details>

Then add Annorex to Rex:

```sh
annorex rex install
```

This command writes the Lua module `annorex.lua` beside the `init.lua` of Rex. It adds these lines to `init.lua`,
checks the result with `rex config check`, and reloads Rex:

```lua
-- Added by `annorex rex install`. Remove these lines to remove Annorex.
require("annorex").setup{}
rex.bind("cmd+shift+a", "annorex_last")
rex.bind("cmd+shift+f", "annorex_files")
```

If `init.lua` already binds one of these keys, the command leaves that line out and tells you. To remove Annorex,
delete these lines and run `rex config reload`. The guide gives more install options: [Install](docs/guide.md#install).

### Download count

The badge "release downloads" counts all files of all [GitHub releases](https://github.com/devararishivian/annorex/releases):
the binary archives, the installer script, and the checksum files. Installs with Homebrew and upgrades are part of the
count. Installs with `cargo install` are not. The count is not a number of users.

## Quick start

1. Let the agent finish a reply in Rex.

2. Press <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>A</kbd>. Annorex opens over the window of the agent. Press <kbd>j</kbd> or
   <kbd>k</kbd> to choose a block, or press <kbd>v</kbd> to select a part of it. The action bar shows the four note
   types.

3. Press <kbd>c</kbd>, write the comment in the note box, and press <kbd>Enter</kbd>.

4. Press <kbd>T</kbd> to show the file tree. Open a file that the agent changed and write a note on it. To start with
   the files, press <kbd>⌘</kbd> <kbd>⇧</kbd> <kbd>F</kbd> in the agent pane.

5. Press <kbd>S</kbd>, then <kbd>y</kbd> to confirm. Annorex sends all notes in one message and closes. Each note
   quotes its text. The agent works on the notes.

<table>
<tr>
<td width="50%" valign="top">
<img src="docs/assets/annorex-shot-1-reply.png" alt="Annorex shows a reply of Claude Code with headings, two tables, a Rust code block with its language label and syntax colors, and a warning alert. A part of the alert is selected, and the action bar above it shows the four note types" width="100%">
<br><sub>Read the reply as rich Markdown and select any text</sub>
</td>
<td width="50%" valign="top">
<img src="docs/assets/annorex-shot-2-notes.png" alt="Annorex shows a reply with four notes: a replace with the new text, a remove on two code lines, looks good on a part of the warning alert, and a comment on a list item. The note cards are in the right margin" width="100%">
<br><sub>Write precise notes in place</sub>
</td>
</tr>
<tr>
<td width="50%" valign="top">
<img src="docs/assets/annorex-shot-3-files.png" alt="Annorex shows the file tree with the legend box and the files that the agent changed, and src/lib.rs with syntax colors. The header row gives the path, language, lines, size, and changed. A comment card is on line 20" width="100%">
<br><sub>Review the files that the agent changed</sub>
</td>
<td width="50%" valign="top">
<img src="docs/assets/annorex-shot-4-markdown-file.png" alt="Annorex shows PLAN.md, a file that the agent wrote, as Markdown: headings, a numbered list, a table, a bash code block, and a note alert. A comment card is on an open point" width="100%">
<br><sub>Read plans and docs as Markdown</sub>
</td>
</tr>
<tr>
<td width="50%" valign="top">
<img src="docs/assets/annorex-shot-5-sent.png" alt="Claude Code shows the message from Annorex: notes on the last reply, on an earlier reply, on src/lib.rs, and on PLAN.md, each with the text that it quotes. The agent starts to work" width="100%">
<br><sub>Send all notes to the agent in one message</sub>
</td>
<td width="50%" valign="top">
<img src="docs/assets/annorex-shot-6-replies.png" alt="Annorex shows the Documents list over the viewer. The Replies section has five replies of the session, and the Files section has two open files. A dot marks each document with unsent notes, M marks each file that the agent changed, and the note count shows in words. A legend row explains the marks" width="100%">
<br><sub>Open each reply and file from one list. Each keeps its notes</sub>
</td>
</tr>
</table>

If the focused pane runs no supported agent, Annorex asks which agent pane to open.

> [!WARNING]
> Do not send notes while Antigravity CLI, Claude Code, or Codex CLI asks whether you trust a new folder. Annorex cannot
> always see this question, and it can paste the notes into it. The guide lists all limits: [Known limits](docs/guide.md#known-limits).

## Supported agents

| Agent           | Minimum version                          | Checked with        |
|-----------------|------------------------------------------|---------------------|
| Antigravity CLI | 1.5.25                                   | 1.6.4               |
| Claude Code     | 2.1.319                                  | 2.1.358             |
| Codex CLI       | 0.158.0[^codex]                          | 0.180.0             |
| OpenCode        | 2.3.2                                    | 2.6.7               |
| Pi              | 0.31.0                                   | 1.11.0              |
| OhMyPi          | 19.1.1[^ohmypi]                          | Not checked live    |
| Rex             | Stable channel (Rex.app and Rex Server)  | Rex Server 1.0.1    |

Annorex supports the Stable channel of Rex, for Rex.app and Rex Server. Other channels can work, but they are not
supported.

Annorex does not check these versions at run time.

Antigravity CLI keeps its data in `~/.gemini/antigravity-cli`. Set `ANTIGRAVITY_APP_DATA_DIR` to read another folder.
The guide gives the details: [Antigravity CLI](docs/guide.md#antigravity-cli).

[^codex]: Threads from before Codex CLI 0.158.0 miss prompts and changed files.
[^ohmypi]: Support for OhMyPi is best effort. Annorex reads the default profile only. Set
`paste.largeMenuThreshold: 0` in OhMyPi. The guide gives the details: [OhMyPi](docs/guide.md#ohmypi).

## Keys

Press <kbd>?</kbd> in Annorex to see all keys. These are the main keys.

| Key                                    | Function                                         |
|----------------------------------------|--------------------------------------------------|
| <kbd>j</kbd> <kbd>k</kbd>              | Go to the next or the previous block             |
| <kbd>v</kbd> <kbd>V</kbd>              | Select characters or lines                       |
| <kbd>f</kbd> <kbd>d</kbd>              | Note: looks good or remove. Both save at once    |
| <kbd>c</kbd> <kbd>s</kbd>              | Note: comment or replace. Both open the note box |
| <kbd>F</kbd>                           | Note on the whole file                           |
| <kbd>e</kbd> <kbd>x</kbd>              | Edit or remove the note at the focus             |
| <kbd>S</kbd>                           | Send the notes to the agent. Annorex asks first  |
| <kbd>P</kbd> <kbd>Y</kbd>              | Paste the notes without Enter, or copy them      |
| <kbd>p</kbd>                           | Open the Documents list                          |
| <kbd>T</kbd> <kbd>⌃</kbd> <kbd>P</kbd> | Show the file tree, or find a file by name       |
| <kbd>q</kbd> <kbd>Esc</kbd>            | Quit. With unsent notes, Annorex asks first      |

You can change the keys in `config.toml`. The guide lists all keys, the mouse actions, and the configuration file:
[The configuration file](docs/guide.md#the-configuration-file).

## Configuration

Annorex tells you about a newer release in one banner line. It checks at most once each 24 hours. Run
`annorex update` to upgrade. The command also refreshes the Rex module `annorex.lua`. Read
[Update](docs/guide.md#update) for the details.

`setup{}` in `init.lua` takes three options:

```lua
require("annorex").setup{
  bin = "/path/to/annorex", -- the binary, if the module cannot find it
  update_check = false,     -- turn off the check for a newer release
  remote_bin = "annorex",   -- the binary on the host of a remote session
}
```

Rex runs actions with a short `PATH`, so the module looks for the binary in known places. Read
[Lua options](docs/guide.md#lua-options) for the search order. The environment variable `ANNOREX_NO_UPDATE_CHECK=1`
also turns off the check when you start Annorex from a shell.

For a session on another host, install Annorex on that host too. This needs Rex Server 1.0.2-preview.1 or later,
which is not on the Stable channel yet. Read [Sessions on another host](docs/guide.md#sessions-on-another-host).

## Documentation

- [docs/guide.md](docs/guide.md): all keys, layouts, commands, configuration, and troubleshooting.
- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md): the design of Annorex. A Lua module adds the actions to Rex. A Rust
  binary does all other work.
- [CONTRIBUTING.md](CONTRIBUTING.md): how to build, test, and send a pull request.

> [!TIP]
> If Annorex helps you, give the repository a star. A star helps other Rex users find Annorex.

## Acknowledgements

- [Plannotator](https://github.com/backnotprop/plannotator) by backnotprop started the "annotate, then send back to
  the agent" review method.
- [herdr-annotate](https://github.com/plannotator/herdr-annotate) and
  [plannotator-tui](https://github.com/plannotator/plannotator-tui) by Plannotator and Michael Ramos do the same review
  in a terminal. Annorex uses the transcript readers of plannotator-tui.
- [memex](https://github.com/nicosuave/memex) by Nico Ritschel shows how to connect a Rust tool to Rex. Annorex uses
  its rule for Claude Code project folder names.
- [OhMyPi](https://github.com/can1357/oh-my-pi) by Can Bölük. Annorex uses its rule for session folder names.
- [Ratatui](https://github.com/ratatui/ratatui) and [crossterm](https://github.com/crossterm-rs/crossterm) draw the
  interface and read the keys. [Rex](https://www.superlogical.com/rex) runs Annorex and gives the `rex` command.

The code from other projects is under the MIT License. See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

OpenCode is a project of the OpenCode team. Annorex is not built by the OpenCode team and is not affiliated with it.

Annorex is an independent project. The makers of Rex, Antigravity CLI, Claude Code, Codex CLI, OpenCode, Pi, and OhMyPi do not make,
support, or endorse it. Their names identify the programs that Annorex works with. The names belong to their owners.

## License

Annorex is available under the [MIT License](LICENSE). The licenses of the code from other projects are in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). The licenses of the Rust dependencies are in
[DEPENDENCY_LICENSES.md](DEPENDENCY_LICENSES.md). Each release archive contains both files.
