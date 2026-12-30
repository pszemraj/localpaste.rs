# LocalPaste.rs

LocalPaste stores technical text locally for editing, search, diff, and version recovery.

![LocalPaste editing a Rust snippet beside pastes grouped by date, with Auto language detection and sidebar filters](assets/ui.jpg)

Save snippets, logs, stack traces, config fragments, prompts, queries, links or notes. The GUI [detects the language](docs/language-detection.md) and highlights supported formats. Search titles, metadata or body text, then narrow the list by language or a smart filter such as Today, Code or Logs.

Open the command palette with `Ctrl/Cmd+K` or use the [paste picker](docs/dev/gui-notes.md#search-and-paste-picker) with `Ctrl/Cmd+Shift+K` to find, open, copy or delete a paste across all collections. Use [Diff](docs/dev/gui-notes.md#diff) to compare pastes and [History](docs/dev/gui-notes.md#history) to recover a version. To reverse a GUI deletion, click [Undo](docs/storage.md#delete-undo-staging) while it appears. CLI and API deletes are permanent.

The desktop app exposes a [localhost API](docs/architecture.md#paste-routes) for terminal capture and scripts. Other local processes can [read and change pastes without signing in](docs/security.md). Use `lpaste` with an open GUI or run the standalone server when working without the desktop app.

## Quick start

Download LocalPaste from [GitHub Releases](https://github.com/pszemraj/localpaste.rs/releases) and follow the [installation steps for your platform](docs/release-gui.md).

If you use the CLI or standalone server, upgrade them alongside the GUI. Automatic discovery requires a GUI that supports [store-specific requests](docs/cli-gui-workflows.md#connect-to-the-running-gui). On Linux and macOS, older binaries can reopen the old cache location after [the database moves on first launch](docs/storage.md#choosing-a-database). Check [where to keep backups](docs/deployment.md#backups) before upgrading.

Source builds need Git, Rust with Cargo, and a native C/C++ build toolchain. With rustup, [rust-toolchain.toml](rust-toolchain.toml) selects Rust 1.95.0. Linux builds also need `pkg-config` and OpenSSL development headers (`libssl-dev` on Debian and Ubuntu, `openssl-devel` on Fedora).

```bash
git clone https://github.com/pszemraj/localpaste.rs.git
cd localpaste.rs
rustc --version
cargo --version
cargo run
```

Copy text, switch to LocalPaste and press `Ctrl/Cmd+V` with no text field focused. A new paste should appear in the sidebar. In the editor, both `Ctrl/Cmd+V` and `Ctrl/Cmd+Shift+V` insert at the caret. To append on a new line, click outside the editor and press `Ctrl/Cmd+Shift+V`. Use `Ctrl/Cmd+N` to start an empty paste or `F1` for [shortcuts](docs/dev/gui-notes.md#keyboard-and-navigation-contract).

Edits autosave after two seconds by default. Press `Ctrl/Cmd+S` to save immediately and look for **Saved** in the status bar. If a save fails, keep the draft open and [retry or copy the text](docs/dev/gui-notes.md#status-and-notifications) before closing.

For a double-clickable macOS app that you can keep in the Dock, see [Build a local Mac app](docs/release-gui.md#build-a-local-mac-app).

Default GUI and server builds use Magika. See [detection build options](docs/language-detection.md#feature-topology) if ONNX Runtime is unavailable on your platform.

## Server and CLI

Release downloads contain the GUI only. On Linux and Windows, the downloaded `localpaste` executable opens the GUI. The following commands install a **standalone server** with the same name and a separate `lpaste` CLI. Run them from the [source checkout](#quick-start) with Cargo's binary directory (`~/.cargo/bin` by default) on `PATH`.

```bash
cargo install --locked --path crates/localpaste_server --bin localpaste
cargo install --locked --path crates/localpaste_cli --bin lpaste
localpaste --help
lpaste --version
```

If the GUI is running, skip terminal A. The GUI already serves the API and the [database allows one writer](docs/storage.md#operational-expectations). Otherwise, start the server in terminal A and leave it running.

```bash
# Terminal A: serve on the default local endpoint, 127.0.0.1:38411
localpaste
```

For the standalone server, run the following command in terminal B, substituting the URL the server printed if it differs. For the GUI, skip this command and leave `LP_SERVER` unset so `lpaste` can [discover the running app](docs/cli-gui-workflows.md#connect-to-the-running-gui).

```bash
export LP_SERVER=http://127.0.0.1:38411
```

```bash
# Terminal B: create and list pastes
echo "hello from quickstart" | lpaste new --name "quickstart"
lpaste list --limit 5
```

The list should show `quickstart` and its paste ID. Use the ID to [retrieve a paste](docs/cli-gui-workflows.md#search-and-retrieve-pastes) or [restore a version](docs/cli-gui-workflows.md#restore-or-duplicate). See also [running the server as a service](docs/deployment.md) and the [documentation map](docs/README.md).

## Configuration

Defaults work without a config file. LocalPaste reads [environment variables](docs/config_reference.env) and does not load `.env` automatically. To try the GUI with a separate database under `./data/localpaste`, close the first instance and run this from the checkout in Bash or Zsh.

```bash
(set -a; . ./.env.example && cargo run)
```

The [example](.env.example) applies only to that launch. The data stays in the checkout. From a second terminal in the same directory, check the example store with `(unset LP_SERVER; DB_PATH=./data/localpaste lpaste list)`. An [explicit API address](docs/cli-gui-workflows.md#connect-to-the-running-gui) takes precedence over the database directory.

## License

[MIT](LICENSE)
