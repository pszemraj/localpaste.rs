# Running LocalPaste as a Background Service

Use the standalone server for scripts that need access while the desktop app is closed. Stop the service before opening the same database in the GUI.

## Quick start

Follow the [server installation steps](../README.md#server-and-cli). The examples use the default Cargo binary location on Unix-like systems, `$HOME/.cargo/bin/localpaste`.

Before exposing the server or pointing it at an existing store, see the [security defaults](security.md) and the [single-writer rule](storage.md#operational-expectations).

```bash
mkdir -p ~/.cache/localpaste
nohup "$HOME/.cargo/bin/localpaste" >> ~/.cache/localpaste/server.log 2>&1 &
echo $! > ~/.cache/localpaste/localpaste.pid
```

Run `lpaste --no-discovery list` to check the default server endpoint. See [CLI connection options](cli-gui-workflows.md#connect-to-the-running-gui) if another instance is running or you changed the address.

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

Backups capture pastes, folders and version history. Choose how to take one.

- In the GUI, save any draft, then press Ctrl+K (Cmd+K on macOS), choose **Backup database** and press Enter. **Open backup location** opens the destination in the file manager.
- From the terminal, stop the GUI or server using the store and run `DB_PATH="/path/to/store" localpaste --backup`. For a missing store, it reports `No existing database to backup` and exits successfully. If `DB_PATH` is unset and the active store is still in the old cache directory, the backup uses that store in place.
- Set `AUTO_BACKUP=true` to back up an existing database at standalone server startup. If the backup fails, the server logs a warning and continues. A [required repair backup](storage.md#startup-repair) can prevent startup if it fails.

Without either backup setting, snapshots accumulate beside `data.redb`. Set `LOCALPASTE_BACKUP_DIR` to keep them elsewhere, for example on another disk, or set `LOCALPASTE_BACKUP_RETENTION_LIMIT` to a positive count. Either setting puts snapshots in a `localpaste-<hash>` subdirectory under the backup directory or `DB_PATH`. The hash identifies the canonical store path, so moving the store starts a separate series. With retention enabled, the managed subdirectory must be a real directory. Pruning leaves previous adjacent backups, startup repair copies and other stores' snapshots alone.

LocalPaste stages each snapshot in the destination and publishes `data.redb.backup.<unix-timestamp>.redb` after the snapshot commits and closes. Filename collisions add a numeric field before `.redb`. Pruning runs after publication. A prune failure leaves the newly published file in place and logs a warning. Remove abandoned `.localpaste-backup-*` staging directories only when no backup is running.

To restore, stop the GUI or server that will use the restored database. Copy the snapshot alone into a fresh directory as `data.redb` and start LocalPaste with `DB_PATH` pointing at it.

```bash
restored_db="$HOME/localpaste-restored"
mkdir "$restored_db" &&
    cp path/to/snapshot.redb "$restored_db/data.redb" &&
    DB_PATH="$restored_db" localpaste
```

Launch the GUI with the same `DB_PATH` to inspect the copy there. Check the expected pastes and version history before using that directory permanently or setting the old directory aside and moving the copy into its place. A snapshot from an older build may require [startup repair](storage.md#startup-repair).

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

```bash
curl -fsS "http://127.0.0.1:38411/api/pastes/meta?limit=1" >/dev/null || echo "Service down"
```
