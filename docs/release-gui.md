# GUI Releases

Download the desktop GUI from [GitHub Releases](https://github.com/pszemraj/localpaste.rs/releases). Replace `<tag>` in the filenames with the release tag.

| Platform | Package | Archive |
| --- | --- | --- |
| Windows x86_64 | `localpaste-<tag>-windows-x86_64.msi` | `localpaste-<tag>-windows-x86_64.zip` |
| Linux x86_64 | `localpaste-<tag>-linux-x86_64.AppImage` | `localpaste-<tag>-linux-x86_64.tar.gz` |
| macOS 11+ on Apple Silicon | `localpaste-<tag>-macos-aarch64.dmg` | `localpaste-<tag>-macos-aarch64.app.tar.gz` |

## Install A Release

**Windows.** Run the MSI installer or extract the entire ZIP and run `localpaste.exe` with its bundled runtime DLLs beside it.

**Linux.** Make the AppImage executable and run it:

```bash
chmod +x localpaste-*.AppImage
./localpaste-*.AppImage
```

Alternatively, extract the `.tar.gz` and run `./localpaste`.

**macOS.** Open the DMG and drag `LocalPaste.app` to Applications. Alternatively, extract the `.app.tar.gz` and move the app bundle to Applications. If macOS refuses to open the app, see [macOS Gatekeeper](#macos-gatekeeper).

The archives use the name `localpaste` for the GUI. Install the standalone server and `lpaste` CLI from source. [Server and CLI installation](../README.md#server-and-cli)

## Build A Local Mac App

Build a committed Git ref from a source checkout on macOS.

```bash
bash tools/build-macos-app.sh v0.5.0
```

Omit the ref to build `HEAD`. The script archives the selected commit, including its manifest and lockfile, and uses the checkout's Cargo configuration and build cache. Each run prints a fresh path under `dist/macos/`. Drag `LocalPaste.app` from that directory into Applications, open it, and choose **Keep in Dock** from its Dock menu.

Use the Git, Rust, and native tools from the [Quick Start](../README.md#quick-start). Built-in macOS tools assemble and sign the app ad hoc without an Apple account.

## macOS Gatekeeper

> [!TIP]
> macOS packages are unsigned and unnotarized by default.
>
> If macOS blocks the installed app, run this in Terminal, then open the app again:
>
> ```sh
> xattr -dr com.apple.quarantine "/Applications/LocalPaste.app"
> ```
>
> If the downloaded DMG itself is blocked, remove its quarantine flag first, then reopen it (replace `<tag>` with the version you downloaded):
>
> ```sh
> xattr -d com.apple.quarantine "$HOME/Downloads/localpaste-<tag>-macos-aarch64.dmg"
> ```
>
> Adjust the paths if you downloaded or installed elsewhere. Alternatively, try opening the app once, then choose **Open Anyway** in **System Settings > Privacy & Security** ([Apple's instructions](https://support.apple.com/en-us/102445)).

## Verify A Download

Download the release's `checksums.sha256` next to the files you want to check. On Linux, run this in the download directory.

```bash
sha256sum --check --ignore-missing checksums.sha256
```

On macOS, use `shasum -a 256 <file>`. On Windows, use `Get-FileHash <file> -Algorithm SHA256`. Compare the output with the matching line in `checksums.sha256`.

## For Maintainers

[Build, verify, and publish GUI packages](dev/release-pipeline.md).
