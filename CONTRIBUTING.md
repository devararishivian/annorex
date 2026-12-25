# Contributing to Annorex

Annorex lets you annotate the replies and files of a coding agent in a Rex pane. Thank you for helping. This guide
lists what you need, the commands to run, and the steps for a pull request.

Everyone who takes part must follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## What you need

- Rust 1.99.1 or newer. The workspace sets `rust-version = "1.99"`, and CI builds with 1.99.1. The workspace uses the
  2024 edition.
- macOS, on Apple silicon or Intel. The release targets are `aarch64-apple-darwin` and `x86_64-apple-darwin`.
- The `rex` CLI from the Rex terminal. Install Rex from its own site.
- Optional, for the live tests only: Antigravity CLI, Claude Code, OpenCode, and Pi.

The workspace has two crates: `crates/annorex` (the program) and `crates/annorex-hosts` (the readers for the agents).

## Build

1. Clone the repository and open its root directory.
2. Run `cargo build --workspace`.

## Run the CI commands

CI runs these commands on every push to `develop` and every pull request. Run the same commands before you open a
pull request.

1. Format: `cargo fmt --all -- --check`
2. Lint: `cargo clippy --workspace --all-targets -- -D warnings`
3. Test: `cargo test --workspace`
4. Licenses: `cargo deny check licenses sources bans`
5. Dependency licenses:
   `cargo about generate --locked --fail -c packaging/licenses/about.toml packaging/licenses/about.hbs -o DEPENDENCY_LICENSES.md`

The fourth command needs `cargo-deny`. CI uses version 0.20.2. Install it with
`cargo install --locked cargo-deny --version 0.20.2`.

The fifth command needs `cargo-about`. CI uses version 0.9.3. Install it with
`cargo install --locked cargo-about --version 0.9.3 --features cli`. If `Cargo.lock` changes, run the command and
commit `DEPENDENCY_LICENSES.md`. CI fails when the file does not match `Cargo.lock`.

The workspace forbids `unsafe` code. Clippy runs with the `pedantic` lints, and `unwrap`, `expect`, `panic`, and
`print_stdout` produce warnings. CI turns each warning into an error.

## Live tests

The live tests are in `crates/annorex/tests/live_*.rs`. They are marked `#[ignore]`, so `cargo test --workspace` skips
them. They run real agents in a temporary Rex session.

Before you run a live test, make sure of these points:

1. Rex runs on your machine and the `rex` CLI works.
2. The agents that the test uses are installed. Some tests also make model calls. Read the comment at the top of the
   test file.
3. The environment variable `ANNOREX_LIVE=1` is set.
4. Optional: these environment variables choose the model of each agent. Without them, each agent uses its own default
   model.
    - `ANNOREX_LIVE_ANTIGRAVITY_MODEL` for Antigravity CLI. The Antigravity CLI cases skip when it is not set.
    - `ANNOREX_LIVE_CLAUDE_MODEL` for Claude Code.
    - `ANNOREX_LIVE_CODEX_MODEL` for Codex CLI. The Codex CLI cases skip when it is not set.
    - `ANNOREX_LIVE_OPENCODE_MODEL` for OpenCode.
    - `ANNOREX_LIVE_PI_MODEL` for Pi.
5. Optional: `ANNOREX_LIVE_CLAUDE_EFFORT` and `ANNOREX_LIVE_CODEX_EFFORT` set the effort. For OpenCode, add the variant
   to the model, for example `provider/model#low`.

Most tests run all agents at the same time, each in its own Rex session.

Run one live test with this command. Replace `live_layer` with the name of the test file.

```text
ANNOREX_LIVE=1 cargo test -p annorex --test live_layer -- --ignored --nocapture
```

Each test removes its Rex session and its temporary directories, also when it fails.

## Commit messages

Use conventional commits. Write the type, an optional scope in brackets, a colon, and a short summary in lowercase.

```text
fix(drafts): prune keeps empty drafts and removes old-name copies
feat(drafts): clear sent notes and keep work in progress
docs(architecture): describe the batch redraw and the strip position
```

The types in the history are `feat`, `fix`, `docs`, `test`, `perf`, `ci`, and `build`.

## Pull requests

1. Branch from `develop` and open the pull request against `develop`.
2. Add or change tests for each change in behavior.
3. Run the four commands in "Run the CI commands". All must pass.
4. Update the documentation that your change affects.
5. Fill in the pull request template.

Keep each pull request to one change. Explain what the change does and why.

## Releases

The release workflow builds the binaries when you push a version tag. It also updates the formula in the Homebrew
tap.

The source-build formula `packaging/homebrew/annorex.rb` does not change for each release. Update it only before a
homebrew-core submission:

1. Set `url` to the source archive of the new tag, for example
   `https://github.com/devararishivian/annorex/archive/refs/tags/v0.2.0.tar.gz`.
2. Get the checksum of that archive. Replace `URL` with the `url` from step 1:

   ```sh
   curl -sL URL | shasum -a 256
   ```

3. Set `sha256` to that checksum. Remove the comment above `sha256`.
4. Commit the change. CI checks the formula with `brew style`.

## Reports

To report a bug or ask for a feature, open an issue and use the form. To report a security problem, follow
[SECURITY.md](SECURITY.md). Do not open a public issue for it.
