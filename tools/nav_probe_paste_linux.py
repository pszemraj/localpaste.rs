"""Drive one persisted Linux paste scenario inside the runner's private Xvfb display."""

import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from contextlib import ExitStack
from operator import itemgetter
from pathlib import Path


def wait_for(predicate, description, timeout=15):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if value := predicate():
            return value
        time.sleep(0.05)
    raise RuntimeError(f"timed out waiting for {description}")


def stop(process):
    if process.poll() is None:
        process.terminate()
        try:
            process.wait(timeout=5)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def xdo(*args):
    return subprocess.check_output(["xdotool", *args], text=True, timeout=5).strip()


def focus(window):
    xdo("windowfocus", "--sync", window)
    if xdo("getwindowfocus") != window:
        raise RuntimeError(f"X11 focus did not move to window {window}")


def find_window(*args):
    search = subprocess.run(["xdotool", "search", "--onlyvisible", *args],
                            text=True, capture_output=True, timeout=5, check=False)
    return next(iter(search.stdout.splitlines()), None)


def buffer_hash(content):
    # Match the 64-bit FNV-1a hash in the navigation probe.
    value = 0xCBF29CE484222325
    for byte in content.encode():
        value = ((value ^ byte) * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return f"{value:016x}"


def run(scenario, log, executable, scratch, cleanup):
    scenario_id = scenario["id"]
    config = scenario["paste"]
    seed = scenario["seed_text"]
    clipboard = config["clipboard"]
    draft = seed + "unsaved"
    if config["create"]:
        edited = clipboard * len(scenario["keys"])
    elif config["switch_apps"]:
        edited = draft + "\n" + clipboard
    else:
        edited = draft + clipboard
    db_path = scratch / "db"
    address_file = db_path / ".api-addr"
    gui_log = log.with_suffix(f".{scenario_id}.stdout.log")
    env = {key: value for key, value in os.environ.items()
           if not key.startswith("LOCALPASTE_NAV_PROBE_")
           and key not in ("WAYLAND_DISPLAY", "WAYLAND_SOCKET", "EGUI_INSPECTION")}
    env.update(DB_PATH=str(db_path), BIND="127.0.0.1:0", ALLOW_PUBLIC_ACCESS="0",
               AUTO_SAVE_INTERVAL="90000", LOCALPASTE_LINUX_DESKTOP_ENTRY="off",
               LOCALPASTE_LOG_FILE="", XDG_SESSION_TYPE="x11",
               LIBGL_ALWAYS_SOFTWARE=os.environ.get("LIBGL_ALWAYS_SOFTWARE", "1"),
               WGPU_BACKEND=os.environ.get("WGPU_BACKEND", "gl"))
    for name in ("CONFIG", "CACHE", "DATA", "STATE"):
        env[f"XDG_{name}_HOME"] = str(scratch / name.lower())

    endpoint = None
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))

    def api(path="/api/pastes", payload=None):
        data = json.dumps(payload).encode() if payload is not None else None
        request = urllib.request.Request(endpoint + path, data=data,
                                         headers={"Content-Type": "application/json"})
        with opener.open(request, timeout=2) as response:
            return json.load(response)

    def start(record=False):
        nonlocal endpoint
        address_file.unlink(missing_ok=True)
        launch_env = dict(env)
        if record:
            launch_env.update(LOCALPASTE_NAV_PROBE_LOG=str(log),
                              LOCALPASTE_NAV_PROBE_SCENARIO=scenario_id,
                              LOCALPASTE_NAV_PROBE_FOCUS_EDITOR="1")
        with gui_log.open("ab") as stdout:
            gui = subprocess.Popen([executable], env=launch_env, stdout=stdout, stderr=stdout)
        cleanup.callback(stop, gui)

        def ready():
            nonlocal endpoint
            if gui.poll() is not None:
                raise RuntimeError(f"GUI exited with status {gui.returncode}")
            try:
                endpoint = address_file.read_text().strip()
                return endpoint and isinstance(api(), list)
            except (FileNotFoundError, urllib.error.URLError):
                return False

        wait_for(ready, "isolated GUI API")
        return gui

    def frames():
        if not log.exists():
            return []
        # Each frame ends in a newline. The writer can be midway through the last frame.
        records = (json.loads(line) for line in log.read_bytes().split(b"\n")[:-1] if line)
        return [frame for frame in records if frame.get("scenario") == scenario_id]

    def frame_where(predicate):
        records = frames()
        if records and predicate(records[-1]):
            return records[-1]
        return None

    def events_after(index):
        return [event for frame in frames() if frame["frame_index"] > index for event in frame["raw_events"]]

    def focused_body(content):
        expected_hash = buffer_hash(content)
        return wait_for(lambda: frame_where(lambda frame: frame["focus"]["virtual_editor"]
                        and frame["editor"]["buffer_hash"] == expected_hash),
                        f"focused editor containing {content!r}")

    def rows():
        return [api("/api/paste/" + row["id"]) for row in api()]

    def save(content, pasted_id):
        xdo("key", "ctrl+s")

        def saved():
            current = rows()
            bodies = {row["id"]: row["content"] for row in current}
            expected = {original_id: draft}
            expected[pasted_id] = content
            return current if bodies == expected else None

        return wait_for(saved, f"persisted {content!r}")

    seed_gui = start()
    original = api("/api/paste", {"content": seed, "name": "Paste probe original", "tags": ["probe"],
                                  "language": "markdown", "language_is_manual": True})
    original_id = original["id"]
    stop(seed_gui)

    # Pin the input-driving GUI and a competing process to one available CPU.
    os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
    gui = start(record=True)
    window = wait_for(lambda: find_window("--pid", str(gui.pid)), "localpaste-gui's X11 window")
    focus(window)
    # The startup focus request can precede native window activation by a frame.
    wait_for(lambda: any(event["kind"] == "WindowFocused(true)" for event in events_after(0)),
             "initial native window focus")
    focused_body(seed)
    xdo("key", "ctrl+End")
    xdo("type", "unsaved")
    focused_body(draft)
    if api("/api/paste/" + original_id)["content"] != seed:
        raise RuntimeError("the original paste was already saved before the clipboard test")

    busy = subprocess.Popen(["sh", "-c", "while :; do :; done"])
    cleanup.callback(stop, busy)
    if config["switch_apps"]:
        other = subprocess.Popen(["xmessage", "-title", "Paste probe clipboard source", "Clipboard source"],
                                 env=env)
        cleanup.callback(stop, other)
        before_blur = frames()[-1]["frame_index"]
        focus(wait_for(lambda: find_window("--name", "^Paste probe clipboard source$"), "clipboard window"))
        wait_for(lambda: any(event["kind"] == "WindowFocused(false)"
                             for event in events_after(before_blur)), "GUI focus loss")

    owner = subprocess.Popen(["xclip", "-in", "-selection", "clipboard", "-quiet"],
                             stdin=subprocess.PIPE, stderr=subprocess.DEVNULL)
    cleanup.callback(stop, owner)
    owner.stdin.write(clipboard.encode())
    owner.stdin.close()

    def owns_clipboard():
        read = subprocess.run(["xclip", "-out", "-selection", "clipboard"], capture_output=True,
                              check=False, timeout=5)
        return read.returncode == 0 and read.stdout == clipboard.encode()

    wait_for(owns_clipboard, "X11 clipboard owner")
    if config["switch_apps"]:
        before_return = frames()[-1]["frame_index"]
        focus(window)
        wait_for(lambda: any(event["kind"] == "WindowFocused(true)"
                             for event in events_after(before_return)), "GUI focus return")
        wait_for(lambda: frame_where(lambda frame: not frame["focus"]["virtual_editor"]),
                 "unfocused editor after return")

    if config["dismiss_help"]:
        xdo("key", "F1")
        wait_for(lambda: frame_where(lambda frame: frame["app"]["shortcut_help_open"]), "F1 help")

    # Send dismissal and paste in one native batch, with no hold or pause between chords.
    before = frames()[-1]["frame_index"]
    xdo("key", "--delay", "0", *(["Escape"] if config["dismiss_help"] else []), *scenario["keys"])
    observed = focused_body(edited)
    pasted_id = observed["app"]["selected_id"]
    if not pasted_id or (pasted_id != original_id) != config["create"]:
        raise RuntimeError("paste reached the wrong editor")
    stop(busy)
    native_events = events_after(before)

    save(edited, pasted_id)
    undone = clipboard if config["create"] else draft
    xdo("key", "ctrl+z")
    focused_body(undone)
    undo_rows = save(undone, pasted_id)
    xdo("key", "ctrl+y")
    observed = focused_body(edited)
    persisted = save(edited, pasted_id)

    stop(gui)
    start()
    restored = rows()
    by_id = itemgetter("id")
    original = next(row for row in persisted if row["id"] == original_id)
    observed.update(event="nav_probe_paste_result", paste={
        "original_content": original["content"],
        "original_name": original["name"],
        "original_tags": original["tags"],
        "original_language": original["language"],
        "original_language_is_manual": original["language_is_manual"],
        "count": len(persisted),
        "other_contents": sorted(row["content"] for row in persisted if row["id"] != original_id),
        "native_paste_seen": any(event["kind"] == "paste" for event in native_events),
        "restart_equal": sorted(persisted, key=by_id) == sorted(restored, key=by_id),
        "api_rows": persisted,
        "undo_editor_content": next(row["content"] for row in undo_rows if row["id"] == pasted_id),
    })
    with log.open("a") as stream:
        stream.write(json.dumps(observed) + "\n")


def terminate(signum, _frame):
    # Run the child-process and temporary-directory cleanup on SIGTERM too.
    raise SystemExit(128 + signum)


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, terminate)
    scenario, log_arg, executable = sys.argv[1:]
    scenario = json.loads(scenario)
    log = Path(log_arg)
    try:
        with tempfile.TemporaryDirectory(prefix="nav-paste-") as scratch, ExitStack() as cleanup:
            run(scenario, log, executable, Path(scratch), cleanup)
    except RuntimeError as error:
        sys.exit(f"{scenario['id']}: {error}. See {log} and the scenario's stdout log.")
