# Running LocalPaste as a Background Service

Use the standalone server for scripts that need access while the desktop app is closed. Stop the service before opening the [same database in the GUI](storage.md#operational-expectations).

## Quick start

[Install the server and CLI](../README.md#server-and-cli) and review the [access policy](security.md). This Unix example uses the default Cargo binary directory and `lsof`.

```bash
mkdir -p ~/.cache/localpaste
BIND=127.0.0.1:38411 nohup "$HOME/.cargo/bin/localpaste" >> ~/.cache/localpaste/server.log 2>&1 &
localpaste_pid=$!
```

The server binds the socket before opening the database. In the same shell, confirm that the new process owns the socket and answers requests before saving its PID.

```bash
lsof -nP -a -p "$localpaste_pid" -iTCP@127.0.0.1:38411 -sTCP:LISTEN &&
    lpaste --server http://127.0.0.1:38411 list &&
    echo "$localpaste_pid" > ~/.cache/localpaste/localpaste.pid
```

If the check fails, inspect `~/.cache/localpaste/server.log`. If startup is still in progress, retry the check. For a port conflict, choose a free port for both commands. For other client settings, see [CLI connection options](cli-gui-workflows.md#connect-to-the-running-gui).

## Process management

### Stopping LocalPaste safely

For a managed service, stop the specific unit, agent or scheduled task in its service manager. For the `nohup` example, use the recorded PID to inspect the process first.

```bash
localpaste_pid="$(cat "$HOME/.cache/localpaste/localpaste.pid")"
ps -p "$localpaste_pid" -o pid,command
```

Check that the PID still belongs to the server you launched. An old PID can be reused, and a GUI release can use the same executable name. After confirming the process, send `SIGTERM` so the server can finish pending requests.

```bash
kill -TERM "$localpaste_pid"
lsof -nP -iTCP:38411 -sTCP:LISTEN
```

Remove the PID file once the server has exited. Use the configured port in `lsof` if it differs from the default.

### Lock safety

If startup reports "already held by another LocalPaste writer," stop the GUI or server using that store or choose a different `DB_PATH`. The OS releases the lock on exit, including after forced termination. Leave `db.owner.lock` in place. Deleting it can let a second writer acquire a lock on a new file while the first still holds the original.

## Linux (systemd)

### System-wide service

Save the unit as `/etc/systemd/system/localpaste.service`. Replace `username` and the executable path with your account and installation path.

```ini
[Unit]
Description=LocalPaste
After=network.target

[Service]
Type=simple
User=username
ExecStart=/home/username/.cargo/bin/localpaste
Restart=on-failure
Environment="RUST_LOG=info"

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable localpaste
sudo systemctl start localpaste
```

### User service (no root)

Save the unit as `~/.config/systemd/user/localpaste.service`.

```ini
[Unit]
Description=LocalPaste

[Service]
Type=simple
ExecStart=%h/.cargo/bin/localpaste
Restart=on-failure

[Install]
WantedBy=default.target
```

```bash
systemctl --user daemon-reload
systemctl --user enable localpaste
systemctl --user start localpaste
```

## macOS (launchd)

Save the following as `~/Library/LaunchAgents/rs.localpaste.plist`, replacing `username` with your account name.

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN"
  "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>rs.localpaste</string>
    <key>ProgramArguments</key>
    <array>
        <string>/Users/username/.cargo/bin/localpaste</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
</dict>
</plist>
```

```bash
launchctl bootstrap "gui/$(id -u)" ~/Library/LaunchAgents/rs.localpaste.plist
launchctl print "gui/$(id -u)/rs.localpaste"
```

## Windows

### Task Scheduler

1. Open Task Scheduler.
2. Create Basic Task.
3. Select **When I log on**.
4. Set the program to `C:\Users\username\.cargo\bin\localpaste.exe`.

### PowerShell

```powershell
$Action = New-ScheduledTaskAction -Execute "$env:USERPROFILE\.cargo\bin\localpaste.exe"
$Trigger = New-ScheduledTaskTrigger -AtLogOn
Register-ScheduledTask -TaskName "LocalPaste" -Action $Action -Trigger $Trigger
```

## Common patterns

### Backups

Backups capture saved pastes, folders and version history. The [GUI session file](dev/gui-notes.md#startup-and-styling) and unsaved edits are separate. Choose how to take a backup.

- In the GUI, save your draft and wait for any save or restore to finish. Then choose **Backup database** from the [command palette](dev/gui-notes.md#keyboard-and-navigation-contract). If a paste failed to open, [retry and save its queued edits](dev/gui-notes.md#recovering-queued-input) first. Check the backup path in the status bar. **Open backup location** creates the destination if necessary and opens it in the file manager.
- From the terminal, stop the GUI or server using the store and run `DB_PATH="/path/to/store" localpaste --backup`. The command opens the database, including any [startup repair](storage.md#startup-repair). A missing database, including a former cache location after migration, exits with an error and reports the attempted path.
  - With `DB_PATH` unset, `--backup` backs up an active store in the old cache directory without moving it. If an interrupted [migration](storage.md#choosing-a-database) has retired that store but left the new copy unpublished, the command stops with an error. Start LocalPaste normally to finish the migration, then stop it and retry the backup.
- Set `AUTO_BACKUP=true` to back up an existing database when the GUI or standalone server starts, including when startup finishes an interrupted migration. If the backup fails, LocalPaste logs a warning and continues.

#### Destination and retention

By default, snapshots accumulate beside `data.redb`. Keep a copy on a separate drive to protect against loss of the original drive. Configuring a [backup directory or retention limit](config_reference.env) starts a managed series under `localpaste-<hash>`. The hash identifies the canonical store path, so moving the store starts a separate series. If `DB_PATH` is a symlink, both GUI backup commands use the directory it pointed to when the database opened.

To take an offline backup and keep up to ten snapshots for this store, stop its writer and substitute your store and backup paths.

```bash
DB_PATH="/path/to/store" \
LOCALPASTE_BACKUP_DIR="/path/to/backups" \
LOCALPASTE_BACKUP_RETENTION_LIMIT=10 \
localpaste --backup
```

Check the printed path for the new snapshot. With retention enabled, the managed subdirectory must be a real directory. Pruning leaves previous adjacent backups, startup repair copies and other stores' snapshots alone. This limit controls whole-database backups. [Version retention](storage.md#version-history-storage) controls the history inside each paste.

Use the same settings on the service or GUI to put startup and manual backups in this series. For a systemd unit, add an `Environment=` entry for each setting in `[Service]`. For a launch agent, use its `EnvironmentVariables` dictionary. For Task Scheduler, use a PowerShell script that sets the variables and launches `localpaste.exe`. Use absolute paths writable by the service account and restart with the updated launch settings.

LocalPaste stages the snapshot in the destination. After committing and closing the snapshot, it [checks the source database](storage.md#durability-and-atomicity) before publishing `data.redb.backup.<unix-timestamp>.redb`. Filename collisions add a numeric field before `.redb`. Filesystems without exclusive rename, such as some exFAT mounts, use an empty reservation followed by a rename of the complete file. Retention ignores empty reservations. A prune failure leaves the newly published file in place and logs a warning. Remove abandoned `.localpaste-backup-*` staging directories or empty reservations only when no backup is running.

#### Restore a backup

Stop the GUI or server that will use the restored database. Copy the snapshot alone into a fresh directory as `data.redb` and start LocalPaste with `DB_PATH` pointing at it. This example requests a free port and enables the startup message that prints the URL.

```bash
restored_db="$HOME/localpaste-restored"
mkdir "$restored_db" &&
    cp path/to/snapshot.redb "$restored_db/data.redb" &&
    DB_PATH="$restored_db" BIND=127.0.0.1:0 RUST_LOG=info localpaste
```

In another terminal, use the URL printed by the restored server so [discovery](cli-gui-workflows.md#connect-to-the-running-gui) cannot point the check at a different store. Verify a known paste and its history.

```bash
lpaste --server "<restored-server-url>" list
lpaste --server "<restored-server-url>" get "<paste-id>"
lpaste --server "<restored-server-url>" versions "<paste-id>"
```

To inspect the copy in the GUI, stop the restored server first, then launch the GUI with the same `DB_PATH`. Keep the original directory until you have verified the copy. A snapshot from an older build may require [startup repair](storage.md#startup-repair).

### Auto-restart on crash

The systemd examples already restart the server after a failure. To restart after a clean exit as well, use these settings in the unit's `[Service]` section.

```ini
Restart=always
RestartSec=5
```

### Log rotation

The `nohup` example keeps the redirected log file open. Use `copytruncate` to rotate it in place.

```text
# /etc/logrotate.d/localpaste
/home/username/.cache/localpaste/*.log {
    daily
    rotate 7
    compress
    missingok
    notifempty
    copytruncate
}
```

### Health check

Use the [PID check](#quick-start) to identify the listener. For a periodic check, substitute the listening address below. A connection failure, a timeout or an HTTP error gives a nonzero exit status.

```bash
curl --noproxy '*' --max-time 5 -fsS "http://127.0.0.1:38411/api/pastes/meta?limit=1" >/dev/null
```
