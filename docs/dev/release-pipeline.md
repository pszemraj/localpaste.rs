# GUI Release Pipeline

[GUI downloads and installation](../release-gui.md).

## Workflows

[`release-gui.yml`](../../.github/workflows/release-gui.yml) runs on manual dispatch. It checks server and CLI operations and restart persistence on Linux, then packages and starts the GUI on three platforms in parallel. The [publish job](#source-modes) requires all three platform jobs to pass.

[`rust-tests.yml`](../../.github/workflows/rust-tests.yml) runs a single Linux workspace test job on pull requests that touch Rust, its build inputs, or the configuration reference checked by the tests. It also runs on manual dispatch. It uses the pinned toolchain and runs `cargo test --locked --workspace --all-features`. New commits cancel superseded runs for the same pull request.

[`workflow-lint.yml`](../../.github/workflows/workflow-lint.yml) runs on pull requests that touch workflows, release helpers, or the [navigation probe contract and checker](gui-notes.md#navigation-probe). It also runs on manual dispatch. The job checks workflow syntax and invariants, runs the release helper tests, and validates the navigation contract without launching the GUI. Run the [same checks locally](devlog.md#validation-loop) before submission.

## Source modes

In `release_tag` mode the tag must be an existing stable `vX.Y.Z` that matches `[workspace.package].version` at the tagged commit. Manual input accepts the version with or without the leading `v`. The smoke and build jobs check out the tag's commit. Packaging helpers come from `github.workflow_sha`, so a manual retry from an updated branch can use fixed helpers with the same tagged source.

In `current_ref` mode the run builds packages from the selected commit and keeps them as workflow artifacts. Artifact names keep the full workspace version, including any prerelease and build metadata. The prepare script passes only its numeric `major.minor.patch` to WiX.

Manual runs default to `current_ref` with `dry_run` enabled. To publish, select `release_tag`, enter the tag and disable `dry_run`. The publish job requires an existing draft release.

## Cutting a release

1. Set the workspace version in [`Cargo.toml`](../../Cargo.toml), build once to record it in [`Cargo.lock`](../../Cargo.lock), and merge both. Release builds use `--locked`.
2. [Verify a hosted rehearsal](#verify-a-hosted-rehearsal) on the branch before tagging.
3. Create and push the tag `vX.Y.Z` on the merged release commit. In GitHub Releases, choose **Draft a new release**, select that tag and save the draft with the release notes. When pasting [release notes](../releases/v0.5.3.md) into GitHub, replace relative links with permalinks to the tagged files.
4. Dispatch `release-gui` from the branch with the current workflow, using the [publish settings](#source-modes). The publish job verifies that the installer and archive for each platform are present, nonempty and match that platform's manifest for the tag. It uploads those assets and `checksums.sha256` to the draft before making it public.

If the build, verification or upload fails, the draft remains private. Merge workflow or helper fixes and retry using the same tag. If the workflow artifacts expire, start a fresh run to rebuild every platform. A retry replaces same-named draft assets. Rust source fixes need a new version.

### Verify a hosted rehearsal

Dispatch `release-gui` on the branch containing the workflow changes with the [default inputs](#source-modes). Check that the smoke job and all packaging jobs succeed. Download and verify the artifacts within one day. Replace `<run-id>` and `<resolved-tag>` with the run ID and the packaging tag in the workflow summary.

```bash
rehearsal=$(mktemp -d) &&
  gh run download "<run-id>" --pattern 'release-assets-*' --dir "$rehearsal/downloads" &&
  python3 .github/scripts/release_gui_assets.py --tag "<resolved-tag>" --downloads "$rehearsal/downloads" --destination "$rehearsal/verified"
```

## Packaging

Each job builds `localpaste-gui` in release mode. The prepare helper stages it as `localpaste` (`localpaste.exe` on Windows) beside the license and fills the release version into the platform's packager config. After `cargo-packager` builds the installer, the collect helper creates the archive and assigns the [release asset names](../release-gui.md).

The [notice generator](../../.github/scripts/release_notices.py) collects license texts and source links for the target's locked GUI dependencies. It includes the bundled font licenses from LocalPaste and egui, the Oniguruma license from `onig_sys`, and ONNX Runtime's upstream license and notices. The installer and archive both carry `THIRD-PARTY-NOTICES.txt`.

Before upload, the Windows job uses administrative extraction to check that the MSI places `localpaste.exe` beside the required runtime DLLs. The Linux job checks the AppImage runtime version, the extracted executable and the desktop entry. The macOS job verifies the DMG image and checks signing when enabled. Each runner launches the packaged payload with a disposable store, waits for a GUI frame and an embedded API response, and then verifies that the process stays alive and the API still responds after two seconds. Linux uses Xvfb.

Look in `dist/stage/<asset-suffix>` for the inputs, `dist/packager/<asset-suffix>` for packager output, and `dist/release/<asset-suffix>` for collected assets. The workflow summary lists the source commit, resolved version, and packager outputs to help match a failure to the relevant files.

Use the [Windows installer taskbar check](gui-notes.md#windows-installer-taskbar-check) for Start menu launching, pinning, and upgrades.

Windows binaries require the Microsoft C++ runtime used by ONNX Runtime. The prepare helper finds the x64 redistributable through `VCToolsRedistDir` or the installed Visual Studio C++ tools, stages its DLLs beside the executable, and maps them into the MSI's install directory. The ZIP contains the same DLLs. Discovery and collection both require nonempty copies of `msvcp140.dll`, `msvcp140_1.dll`, `vcruntime140.dll`, and `vcruntime140_1.dll`.

The workflow probes a local WiX installation and falls back to WiX 3.14.1 from Chocolatey. The prepare helper searches for a compatible WiX 3 installation during preflight. The [pinned `cargo-packager`](https://github.com/crabnebula-dev/cargo-packager/blob/cargo-packager-v0.11.8/crates/packager/src/package/wix/mod.rs) builds the MSI using WiX 3.11.2 from `.cargo-packager/WixTools` in the system cache.

## macOS signing and notarization

Both source modes enable signing when all six repository secrets are set. The effective config uses `APPLE_SIGNING_IDENTITY` for `macos.signingIdentity`. The other five secrets reach cargo-packager through these environment variables.

| Repository secret | Packager environment variable |
| --- | --- |
| `APPLE_SIGNING_CERT_BASE64` | `APPLE_CERTIFICATE` |
| `APPLE_SIGNING_CERT_PASSWORD` | `APPLE_CERTIFICATE_PASSWORD` |
| `APPLE_ID` | `APPLE_ID` |
| `APPLE_APP_SPECIFIC_PASSWORD` | `APPLE_PASSWORD` |
| `APPLE_TEAM_ID` | `APPLE_TEAM_ID` |

The packager signs, notarizes, and staples the app before putting it in the DMG, then signs the DMG. The workflow notarizes and staples the DMG and verifies the signature and staple of the mounted app. The mounted app stays unchanged.

Without all six secrets, packaging and publication can proceed unsigned. After uploading an unsigned DMG to the draft, the publish job adds the [Gatekeeper instructions](../release-gui.md#macos-gatekeeper) to the release notes. A rerun updates only the generated instructions. Release-note errors produce a warning. Asset upload errors fail the job before publication.

## Integrity controls

The workflows default to a read-only token, and only the publish job has `contents: write`. Every action is pinned to a full commit SHA with a trailing comment naming its release or branch, and `validate_workflow.py` rejects unpinned ones. Keep the Rust versions in `release-gui.yml` and `rust-tests.yml` aligned with `rust-toolchain.toml`. The release workflow also pins `cargo-packager`.

## Where to change what

| To change | Edit |
| --- | --- |
| Runners, targets, job order, publishing, WiX installation | [Release workflow](../../.github/workflows/release-gui.yml) |
| Pinned toolchain and `cargo-packager` versions | [Release workflow](../../.github/workflows/release-gui.yml), [Rust toolchain](../../rust-toolchain.toml) |
| Package formats, product name, identifier, minimum macOS version | [Windows](../../packaging/windows/packager.json), [Linux](../../packaging/linux/packager.json), and [macOS](../../packaging/macos/packager.json) package configs |
| Version injection, staging, WiX version check | [Prepare helper](../../.github/scripts/release_gui_prepare.py) |
| Microsoft C++ redistributable discovery and required DLLs | [Windows runtime helper](../../.github/scripts/release_windows_runtime.py) |
| App icons | [Linux icon and macOS icon source](../../assets/icons/desktop_icon.png), [Windows icon](../../packaging/windows/localpaste.ico) embedded by [the GUI build script](../../crates/localpaste_gui/build.rs) |
| Asset names and archive contents | [Collect helper](../../.github/scripts/release_gui_collect.py) |
| Tag and version rules | [Version helpers](../../.github/scripts/release_versioning.py), [release tag](../../.github/scripts/normalize_release_tag.sh), [packaging tag](../../.github/scripts/normalize_packaging_tag.py), and [workspace version](../../.github/scripts/workspace_version.sh) |
| Invariants enforced on pull requests | [Workflow validator](../../.github/scripts/validate_workflow.py) |
