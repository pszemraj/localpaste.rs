# LocalPaste documentation

## Using LocalPaste

- [Quick start and source installation](../README.md#quick-start), [install a GUI release](release-gui.md) or [upgrade to v0.5.3](releases/v0.5.3.md)
- [Connect the CLI](cli-gui-workflows.md), [capture a file or recover piped input](cli-gui-workflows.md#capture-a-file), [compare and recover versions](cli-gui-workflows.md#compare-and-recover-versions) or [export pastes](cli-gui-workflows.md#scripted-export-of-pastes)
- [Editor shortcuts](dev/gui-notes.md#keyboard-and-navigation-contract), [search and paste picker](dev/gui-notes.md#search-and-paste-picker), [Find](dev/gui-notes.md#find) and [Diff](dev/gui-notes.md#diff)
- [Recover an unsaved draft](dev/gui-notes.md#status-and-notifications), [close with pending edits](dev/gui-notes.md#closing-the-window) or [restore a saved version in History](dev/gui-notes.md#history)
- [Choose or migrate a database](storage.md#choosing-a-database), [check history limits](storage.md#version-history-storage), [undo a deletion](storage.md#delete-undo-staging), [take a backup](deployment.md#backups) or [restore one](deployment.md#restore-a-backup)
- [Run a background service](deployment.md) and [control API access](security.md)
- [Environment settings](config_reference.env) and [example configuration](../.env.example)
- [Language detection](language-detection.md) and [search behavior](language-detection.md#filter-and-search-semantics)

## Developing

- [Build and validate](dev/devlog.md), [test restart persistence](dev/devlog.md#server-and-cli-smoke-test) and [run the repository checks](dev/devlog.md#tooling-cli-contracts)
- [Architecture](architecture.md), [paste routes](architecture.md#paste-routes), [version and comparison requests](architecture.md#versions-and-comparisons), [storage](storage.md) and [locking](dev/locking-model.md)
- [GUI behavior](dev/gui-notes.md), [runtime flags](dev/gui-notes.md#runtime-flags) and [performance measurements](dev/gui-perf-protocol.md)
- [Syntax highlighting](dev/highlighting.md) and [UI palette](dev/ui-palette.md)
- [Human-language support](dev/devlog.md#human-language-support-and-review-scope), [release builds](dev/release-pipeline.md) and [backlog](dev/backlog.md)
