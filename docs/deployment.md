# Running LocalPaste as a Background Service

Run the headless `localpaste` server as a service and launch the desktop GUI manually.

## Quick Start

Follow the [server installation steps](../README.md#server-and-cli). The examples use the default Cargo binary location on Unix-like systems, `$HOME/.cargo/bin/localpaste`.

Before exposing the server or pointing it at an existing store, see the [security defaults](security.md) and the [single-writer rule](storage.md#operational-expectations).

```bash
mkdir -p ~/.cache/localpaste
nohup "$HOME/.cargo/bin/localpaste" >> ~/.cache/localpaste/server.log 2>&1 &
echo $! > ~/.cache/localpaste/localpaste.pid
```

Run `lpaste list` to check the default connection. See [CLI connection options](cli-gui-workflows.md#connect-to-the-running-gui) if another instance is running or you changed the address.

## Process Management

### Stopping LocalPaste Safely

```bash
# Preferred path: stop by recorded PID
if [ -f ~/.cache/localpaste/localpaste.pid ]; then
  kill -TERM "$(cat ~/.cache/localpaste/localpaste.pid)" 2>/dev/null || true
  rm -f ~/.cache/localpaste/localpaste.pid
fi

# Fallback: stop by process name
pkill -x localpaste || true

# Verify port release
lsof -i :38411

# Last resort:
# lsof -t -i :38411 | xargs kill -9 2>/dev/null
```

Use graceful shutdown first. Forced termination interrupts pending requests. Prefer the PID file when the GUI may be running, since the name-based fallback also matches a GUI installed from a release download.

### Lock Safety

If startup reports "already held by another LocalPaste writer," stop the GUI or server using that store or choose a different `DB_PATH`. The OS releases the lock on exit, including after forced termination. Leave `db.owner.lock` in place. Deleting it can let a second writer acquire a lock on a new file while the first still holds the original.

## Linux (systemd)

### System-wide Service

Create `/etc/systemd/system/localpaste.service`, replacing `username` and the binary path with your account and installation path:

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

### User Service (No root)

Create `~/.config/systemd/user/localpaste.service`:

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

Create `~/Library/LaunchAgents/rs.localpaste.plist`:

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
launchctl kickstart -k "gui/$(id -u)/rs.localpaste"
```

## Windows

### Task Scheduler

1. Open Task Scheduler.
2. Create Basic Task.
3. Trigger: `When I log on`.
4. Action: start `C:\Users\username\.cargo\bin\localpaste.exe`.

### PowerShell

```powershell
$Action = New-ScheduledTaskAction -Execute "$env:USERPROFILE\.cargo\bin\localpaste.exe"
$Trigger = New-ScheduledTaskTrigger -AtLogOn
Register-ScheduledTask -TaskName "LocalPaste" -Action $Action -Trigger $Trigger
```

## Common Patterns

### Backups

Backups capture pastes and their history. Save any draft, then press Ctrl+K (Cmd+K on macOS), choose **Backup database** and press Enter. **Open backup location** opens the folder in the system file manager. To use `localpaste --backup`, stop any GUI or server using that `DB_PATH` first. Setting `AUTO_BACKUP=true` takes a backup when the standalone server starts against an existing database. LocalPaste has no built-in backup schedule.

By default these snapshots accumulate beside `data.redb`. Set `LOCALPASTE_BACKUP_DIR` to keep them elsewhere, for example on another disk. Set `LOCALPASTE_BACKUP_RETENTION_LIMIT` to a positive count to prune older managed snapshots after a successful backup. Either setting puts new snapshots in a `localpaste-<hash>` subdirectory under the chosen directory or `DB_PATH`. The hash identifies the canonical store path, so moving a store starts a separate series. Adjacent backups, startup repair copies and other stores' snapshots are outside this limit.

LocalPaste stages each snapshot in the destination and publishes `data.redb.backup.<unix-timestamp>.redb` after the snapshot commits and closes. Backups taken in the same second use a numeric suffix. If a process stops during backup, it can leave a `.localpaste-backup-*` staging directory. You can remove that directory once no backup is running.

To restore, stop the GUI or server that will use the restored database. Copy the snapshot alone into a fresh directory as `data.redb` and start LocalPaste with `DB_PATH` pointing at it.

```bash
mkdir -p "$HOME/localpaste-restored"
cp path/to/snapshot.redb "$HOME/localpaste-restored/data.redb"
DB_PATH="$HOME/localpaste-restored" localpaste
```

Launch the GUI with the same `DB_PATH` to inspect the copy there. Check the expected pastes and version history before using that directory permanently or setting the old directory aside and moving the copy into its place. A snapshot from an older build may require [startup repair](storage.md#startup-repair).

### Auto-restart on Crash

With systemd:

```ini
Restart=always
RestartSec=5
```

With cron:

```bash
# Add to crontab
*/5 * * * * pgrep -x localpaste >/dev/null || nohup /path/to/localpaste >/dev/null 2>&1 &
```

### Log Rotation

The server keeps its log file open, so rotate it in place with `copytruncate`; with the default rename, the server keeps writing to the rotated file.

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

### Health Check

```bash
curl -fsS "http://127.0.0.1:38411/api/pastes/meta?limit=1" >/dev/null || echo "Service down"
```
