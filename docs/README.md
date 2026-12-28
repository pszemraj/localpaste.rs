# Documentation Map

## Using LocalPaste

| Topic | Reference |
| --- | --- |
| Product overview, quick start, and installing the server and CLI | [../README.md](../README.md) |
| Installing the GUI from a release | [release-gui.md](release-gui.md) |
| Using `lpaste` alongside the GUI | [cli-gui-workflows.md](cli-gui-workflows.md) |
| Recovering a paste | [Restore or duplicate a version](cli-gui-workflows.md#restore-or-duplicate) or [undo a deletion](storage.md#delete-undo-staging) |
| Running a background service and recovering an entire database | [Deployment](deployment.md) and [backups](deployment.md#backups) |
| Environment settings and defaults | [Configuration reference](config_reference.env) and [example](../.env.example) |
| API access, request limits and exposure | [Security](security.md) |
| Choosing a data directory or upgrading an existing store | [Database selection and migration](storage.md#choosing-a-database) |
| Language detection, normalization, and highlighting | [language-detection.md](language-detection.md) |

## Developing

| Topic | Reference |
| --- | --- |
| System architecture, runtime topology, and endpoint discovery | [architecture.md](architecture.md) |
| Version history, diff and search | [Read and write paths](architecture.md#read-and-write-paths) and [HTTP routes](../crates/localpaste_server/src/lib.rs) |
| Lock semantics (`db.owner.lock`, paste edit locks, API `423`) | [dev/locking-model.md](dev/locking-model.md) |
| Build, run, and validation workflow | [dev/devlog.md](dev/devlog.md) |
| Human-language support and review scope | [Review scope](dev/devlog.md#human-language-support-and-review-scope) |
| Server and CLI smoke test, including restart persistence | [Smoke test](dev/devlog.md#server-and-cli-smoke-test) |
| Tooling CLI contracts (`check-loc`, `check-ast-dupes`) | [Tooling options](dev/devlog.md#tooling-cli-contracts) |
| GUI runtime flags, navigation probe, and interaction behavior | [dev/gui-notes.md](dev/gui-notes.md) |
| GUI highlight pipeline (requests, worker, staging, Markdown grammar) | [dev/highlighting.md](dev/highlighting.md) |
| GUI performance protocol and thresholds | [dev/gui-perf-protocol.md](dev/gui-perf-protocol.md) |
| GUI release workflows, packaging, and cutting a release | [dev/release-pipeline.md](dev/release-pipeline.md) |
| UI design tokens | [dev/ui-palette.md](dev/ui-palette.md) |
| Engineering backlog | [dev/backlog.md](dev/backlog.md) |
