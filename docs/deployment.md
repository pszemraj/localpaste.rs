# Running LocalPaste as a Background Service

These instructions apply to the headless `localpaste` server. The desktop GUI (`localpaste-gui`) is intended to be launched manually.

---

- [Quick Start](#quick-start)
- [Process Management](#process-management)
- [Linux (systemd)](#linux-systemd)
- [macOS (launchd)](#macos-launchd)
- [Windows](#windows)
- [Common Patterns](#common-patterns)
- [Backups](#backups)

---

## Quick Start

Install the server with the `cargo install` commands in the [README](../README.md#server-and-cli). The examples below assume the server binary is available at `$HOME/.cargo/bin/localpaste` (the default `cargo install` location on Unix-like systems).

Before exposing the server or pointing it at an existing store, see the [security defaults](security.md) and the [single-writer rule](storage.md#operational-expectations).

```bash
mkdir -p ~/.cache/localpaste
nohup "$HOME/.cargo/bin/localpaste" >> ~/.cache/localpaste/server.log 2>&1 &
echo $! > ~/.cache/localpaste/localpaste.pid
```

The server listens on `127.0.0.1:38411` by default, which is also where `lpaste` looks when it finds no running GUI, so `lpaste list` reaches it without flags. If `PORT` or `BIND` changes the address, pass `--server` or set `LP_SERVER`; see [CLI workflows](cli-gui-workflows.md#connect-to-the-running-gui).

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

Use graceful shutdown first. Forced termination skips orderly request completion; the OS releases the database owner lock when the process exits. The name-based fallback also matches a GUI installed from any release download, whose executable is likewise named `localpaste`, so prefer the PID file when both may be running.

### Lock Safety

A start that fails with "already held by another LocalPaste writer" means another LocalPaste process, either the GUI or another server, has the same `DB_PATH` open. Stop that process, or give this one a different `DB_PATH`, and start again. The OS releases the lock whenever the owning process exits, even if it was killed, so a `db.owner.lock` file left on disk is normal and needs no cleanup. Do not delete it to get past the error: the lock is held on the open file, so deleting the file frees nothing and can let two writers open the same database. For semantics and error contracts, see [dev/locking-model.md](dev/locking-model.md) and [storage.md](storage.md).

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

With the GUI open, press Ctrl+K (Cmd+K on macOS), choose **Backup database** and press Enter. Save any draft first. **Open backup location** opens the folder in the system file manager. To use `localpaste --backup`, stop any GUI or server using that `DB_PATH` first. Setting `AUTO_BACKUP=true` takes a backup when the standalone server starts against an existing database.

By default these snapshots accumulate beside `data.redb`. Set `LOCALPASTE_BACKUP_DIR` to keep them elsewhere, for example on another disk. Set `LOCALPASTE_BACKUP_RETENTION_LIMIT` to a positive count to prune older managed snapshots after a successful backup. Either setting puts new snapshots in a `localpaste-<hash>` subdirectory under the chosen directory or `DB_PATH`. The hash identifies the canonical store path, so moving a store starts a separate series. Adjacent backups, startup repair copies and other stores' snapshots are outside this limit.

LocalPaste stages each snapshot in the destination and publishes `data.redb.backup.<unix-timestamp>.redb` after the snapshot commits and closes. Backups taken in the same second use a numeric suffix. If a process stops during backup, it can leave a `.localpaste-backup-*` staging directory. You can remove that directory once no backup is running.

To restore, work on a copy so the original database and the snapshot stay untouched:

1. Stop the GUI or server that will use the restored database.
2. Copy the snapshot into a new directory as `data.redb`. Nothing else needs copying: the owner lock and the GUI's `.api-addr` file are created again on start.
3. Start LocalPaste with `DB_PATH` pointing at that directory and check that the expected pastes and version history are present.

```bash
mkdir -p "$HOME/localpaste-restored"
cp path/to/snapshot.redb "$HOME/localpaste-restored/data.redb"
DB_PATH="$HOME/localpaste-restored" localpaste
```

To inspect the copy in the GUI instead, launch it with the same `DB_PATH`. Opening a snapshot from an older build can run a [startup repair](storage.md#startup-repair), which writes a backup of its own next to the copy. Once the contents look right, keep using the new directory as `DB_PATH`, or move it into the original location after setting the old directory aside.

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
