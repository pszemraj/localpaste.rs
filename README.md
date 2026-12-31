# LocalPaste.rs

LocalPaste stores technical text locally for editing, search, diff, and version recovery.

![LocalPaste editing a Rust snippet beside pastes grouped by date, with Auto language detection and sidebar filters](assets/ui.jpg)

Save snippets, logs, stack traces, config fragments, prompts, queries, links or notes. The GUI [detects the language](docs/language-detection.md) and highlights supported formats. Search titles, metadata or body text, then narrow the list by language or a smart filter such as Today, Code or Logs.

Use the [command palette](docs/dev/gui-notes.md#discovery-overlays-and-help) for actions and the [paste picker](docs/dev/gui-notes.md#search-and-paste-picker) to open, copy or delete a paste across collections. Compare pastes in [Diff](docs/dev/gui-notes.md#diff) or recover a version in [History](docs/dev/gui-notes.md#history). Only GUI deletions offer [Undo](docs/storage.md#delete-undo-staging).

The desktop app exposes a [localhost API](docs/architecture.md#paste-routes) for terminal capture and scripts. Other local processes can [read and change pastes without signing in](docs/security.md). Use `lpaste` with an open GUI or run the standalone server when working without the desktop app.

## Quick start

Download LocalPaste from [GitHub Releases](https://github.com/pszemraj/localpaste.rs/releases) and follow the [installation steps for your platform](docs/release-gui.md).

Upgrade the GUI, standalone server and `lpaste` together. Check your [backup location](docs/deployment.md#backups) before the [first launch on Linux or macOS](docs/storage.md#choosing-a-database).

Source builds need Git, Rust with Cargo, and a native C/C++ build toolchain. With rustup, [rust-toolchain.toml](rust-toolchain.toml) selects Rust 1.95.0. Linux builds also need `pkg-config` and OpenSSL development headers (`libssl-dev` on Debian and Ubuntu, `openssl-devel` on Fedora).

```bash
git clone https://github.com/pszemraj/localpaste.rs.git
cd localpaste.rs
rustc --version
cargo --version
cargo run
```

Press `Ctrl/Cmd+N` to start a new paste, then type or paste text into the editor. Press `F1` for shortcuts, including how to [create or append from the clipboard](docs/dev/gui-notes.md#keyboard-and-navigation-contract).

Press `Ctrl/Cmd+S` or wait for autosave. Look for **Saved** in the status bar. If a save fails, keep the draft open and [retry or copy the text](docs/dev/gui-notes.md#status-and-notifications) before closing.

For a double-clickable macOS app that you can keep in the Dock, see [Build a local Mac app](docs/release-gui.md#build-a-local-mac-app).

For builds without ONNX Runtime, see [detection build options](docs/language-detection.md#feature-topology).

## Server and CLI

Release downloads contain the GUI only. On Linux and Windows, the downloaded `localpaste` executable opens the GUI. The following commands install a **standalone server** with the same name and a separate `lpaste` CLI. Run them from the [source checkout](#quick-start) with Cargo's binary directory (`~/.cargo/bin` by default) on `PATH`.

```bash
cargo install --locked --path crates/localpaste_server --bin localpaste
cargo install --locked --path crates/localpaste_cli --bin lpaste
localpaste --help
lpaste --version
```

Skip terminal A if the GUI is running. Otherwise, start the [standalone server](docs/architecture.md#headless-topology) and leave it running.

```bash
# Terminal A: serve on the default local endpoint, 127.0.0.1:38411
localpaste
```

In terminal B, use the standalone server's [listening address](docs/cli-gui-workflows.md#connect-to-the-running-gui). For the GUI, leave `LP_SERVER` unset and skip this command.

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

The [example](.env.example) applies only to that launch. The data stays in the checkout. From a second terminal in the same directory, check the example store with `(unset LP_SERVER; DB_PATH=./data/localpaste lpaste list)`.

## License

[MIT](LICENSE)
