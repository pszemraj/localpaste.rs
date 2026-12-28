# GUI Release Pipeline

[GUI downloads and installation](../release-gui.md).

## Workflows

[`release-gui.yml`](../../.github/workflows/release-gui.yml) runs on GitHub Release publication or manual dispatch. It runs the [server and CLI smoke test](devlog.md#runtime-smoke-test-server-cli) on Linux, then packages and checks the GUI on Windows, Linux, and macOS in parallel. The [publish job](#source-modes) requires all three platform jobs to pass.

[`workflow-lint.yml`](../../.github/workflows/workflow-lint.yml) runs `validate_workflow.py` and the release helper tests on pull requests that change workflows or scripts, and on manual dispatch. Run the same [validation loop](devlog.md#validation-loop) locally. The validator checks YAML, embedded shell, job order, the platform matrix, permitted triggers, and signing and WiX rules.

The publish event uses the workflow from the tag's commit. The commit must contain the `release` trigger for GitHub to start a build.

## Source modes

In `release_tag` mode the tag must be an existing stable `vX.Y.Z` that matches `[workspace.package].version` at the tagged commit. Manual input accepts the version with or without the leading `v`. The smoke and build jobs check out the tag's commit. Packaging helpers come from `github.workflow_sha`, so a manual retry from an updated branch can use fixed helpers with the same tagged source.

In `current_ref` mode the run builds packages from the selected commit and keeps them as workflow artifacts. Artifact names keep the full workspace version, including any prerelease. The MSI uses `major.minor.patch` because WiX product versions allow only those components.

Release publication selects `release_tag` and uploads to that release. Manual runs default to `current_ref` with `dry_run` enabled. To publish manually, select `release_tag`, enter the tag, and disable `dry_run`.

## Cutting a release

1. Set the workspace version in `Cargo.toml`, build once to record it in `Cargo.lock`, and merge both. Release builds use `--locked`.
2. To rehearse, start `release-gui` manually on the branch with the defaults. Workflow artifacts are available for one day.
3. In GitHub Releases, choose **Draft a new release**, select or create the tag `vX.Y.Z` on the merged release commit, and write the notes. Save the draft if you need to return to it later.
4. Click **Publish release**. The workflow uploads the packages, archives, and `checksums.sha256` to that release.

If the build fails after publication, the release stays public without the new assets. Merge workflow or helper fixes and retry using the [manual publish settings](#source-modes) with the same tag. A retry replaces same-named assets. Rust source fixes need a new version.

## Packaging

Each platform job builds `localpaste-gui` in release mode and stages it as `localpaste` (`localpaste.exe` on Windows) next to the `LICENSE`. `release_gui_prepare.py` writes the effective packager config from `packaging/<platform>/packager.json` with the release version filled in, and `cargo-packager` produces the MSI, AppImage, or DMG and app bundle from it. `release_gui_collect.py` then names the assets, adds the ZIP or tarball of the staged binary (the app bundle on macOS), and the job uploads them.

Before upload the job checks its package: the MSI must contain `localpaste.exe` and its required Microsoft C++ runtime DLLs together after administrative extraction, the AppImage must report its runtime version and extract, and the DMG must pass `hdiutil verify`, plus a signature check of the app inside the DMG when the build is signed.

Windows binaries require the Microsoft C++ runtime used by ONNX Runtime. The prepare helper finds the x64 redistributable through `VCToolsRedistDir` or the installed Visual Studio C++ tools, stages its DLLs beside the executable, and maps them into the MSI's install directory. The ZIP contains the same DLLs. Both helpers reject a payload missing `msvcp140.dll`, `msvcp140_1.dll`, `vcruntime140.dll`, or `vcruntime140_1.dll`.

Windows packaging needs a WiX 3 toolchain. `release_gui_prepare.py` finds an installed one and asserts its major version, and the workflow installs WiX 3.14.1 from Chocolatey when no WiX 3 installation is found. That installation is only a preflight: `cargo-packager` ignores it and downloads its own WiX 3.11.2 into `WixTools` under `<cache-dir>/.cargo-packager`, as the pinned version's [WiX code](https://github.com/crabnebula-dev/cargo-packager/blob/cargo-packager-v0.11.8/crates/packager/src/package/wix/mod.rs) shows.

## macOS signing and notarization

Signing requires six repository secrets: `APPLE_SIGNING_CERT_BASE64`, `APPLE_SIGNING_CERT_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_APP_SPECIFIC_PASSWORD`, and `APPLE_TEAM_ID`. The effective config sets `macos.signingIdentity` and the workflow passes `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD`, and `APPLE_TEAM_ID` to cargo-packager. The packager signs, notarizes, and staples the app before putting it in the DMG, then signs the DMG. The workflow notarizes and staples the DMG and verifies the signature and staple of the mounted app. The mounted app stays unchanged.

Without all six secrets, packaging and publication can proceed unsigned. After asset upload, the publish job adds the [Gatekeeper instructions](../release-gui.md#macos-gatekeeper) to the release notes when it finds an unsigned DMG. A rerun updates only the generated instructions. Release-note errors produce a warning. Asset upload errors fail the job.

## Integrity controls

The workflows default to a read-only token, and only the publish job has `contents: write`. Every action is pinned to a full commit SHA with a trailing comment naming its release or branch, and `validate_workflow.py` rejects unpinned ones. `release-gui.yml` pins the Rust toolchain and `cargo-packager` versions; the toolchain is also pinned in `rust-toolchain.toml`, so change the two together.

## Where to change what

| To change | Edit |
| --- | --- |
| Runners, targets, job order, publishing, WiX installation | `.github/workflows/release-gui.yml` |
| Pinned toolchain and `cargo-packager` versions | `release-gui.yml`, `rust-toolchain.toml` |
| Package formats, product name, identifier, minimum macOS version | `packaging/<platform>/packager.json` |
| Version injection, staging, WiX version check | `.github/scripts/release_gui_prepare.py` |
| Microsoft C++ redistributable discovery and required DLLs | `.github/scripts/release_windows_runtime.py` |
| App icons | `assets/icons/desktop_icon.png` (Linux, and the source of the macOS `.icns` generated in the workflow), `packaging/windows/localpaste.ico` (also embedded in the executable by `crates/localpaste_gui/build.rs`) |
| Asset names and archive contents | `.github/scripts/release_gui_collect.py` |
| Tag and version rules | `.github/scripts/release_versioning.py`, `normalize_release_tag.sh`, `normalize_packaging_tag.py`, `workspace_version.sh` |
| Invariants enforced on pull requests | `.github/scripts/validate_workflow.py` |
