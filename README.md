# LocalPaste.rs

LocalPaste stores technical text locally for editing, search, diff, and version recovery.

![LocalPaste Screenshot](assets/ui.jpg)

Save snippets, logs, stack traces, config fragments, prompts, queries, links or notes. The GUI [detects the language](docs/language-detection.md) and highlights supported formats. Search titles, metadata or body text, then narrow the list by language or a smart filter such as Today, Code or Logs.

`Ctrl/Cmd+K` opens the command palette. Use `Ctrl/Cmd+Shift+K` to find, open, copy or delete a paste. Use Diff to compare pastes. In History, preview an older version, restore it or duplicate it as a new paste. You can undo a deletion for a few seconds.

The desktop app exposes a localhost API for terminal capture and scripts. Use `lpaste` with an open GUI or run the standalone server when working without the desktop app.

## Quick start

Download LocalPaste from [GitHub Releases](https://github.com/pszemraj/localpaste.rs/releases) and follow the [installation steps for your platform](docs/release-gui.md).

Upgrading from a cache-based installation? Check [how LocalPaste moves the database on first launch](docs/storage.md#choosing-a-database) and [where to keep backups](docs/deployment.md#backups).

Source builds need Git, Rust with Cargo, and a native C/C++ build toolchain. With rustup, [rust-toolchain.toml](rust-toolchain.toml) selects Rust 1.95.0. Linux builds also need `pkg-config` and OpenSSL development headers (`libssl-dev` on Debian and Ubuntu, `openssl-devel` on Fedora).

```bash
git clone https://github.com/pszemraj/localpaste.rs.git
cd localpaste.rs
rustc --version
cargo --version
cargo run
```

Copy text, switch to LocalPaste and press `Ctrl/Cmd+V`. Unless the editor or another text field has focus, the clipboard becomes a new paste in the sidebar. `Ctrl/Cmd+Shift+V` adds the clipboard to the open paste. `Ctrl/Cmd+N` starts an empty paste. Press `F1` for keyboard shortcuts.

For a double-clickable macOS app that you can keep in the Dock, see [Build a local Mac app](docs/release-gui.md#build-a-local-mac-app).

Default GUI and server builds use Magika. See [detection build options](docs/language-detection.md#feature-topology) if ONNX Runtime is unavailable on your platform.

## Server and CLI

Release downloads contain the GUI. To install the standalone server and CLI, run these commands from the source checkout with Cargo's binary directory (`~/.cargo/bin` by default) on `PATH`.

```bash
cargo install --locked --path crates/localpaste_server --bin localpaste
cargo install --locked --path crates/localpaste_cli --bin lpaste
localpaste --help
lpaste --version
```

With the GUI open, use only the CLI commands in terminal B. The GUI and standalone server [cannot open the same database at once](docs/storage.md#operational-expectations). For a standalone session, run the server in terminal A first.

```bash
# Terminal A: serve on the default local endpoint, 127.0.0.1:38411
localpaste
```

```bash
# Terminal B: create and list pastes
echo "hello from quickstart" | lpaste new --name "quickstart"
lpaste list --limit 5
```

The list should show `quickstart` and its paste ID. Use the ID to [retrieve or restore a paste](docs/cli-gui-workflows.md). See also [running the server as a service](docs/deployment.md) and the [documentation map](docs/README.md).

## License

MIT
