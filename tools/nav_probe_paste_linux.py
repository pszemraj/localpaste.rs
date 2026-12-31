"""Drive one persisted Linux paste scenario inside the runner's private Xvfb display."""

import json
import os
import signal
import subprocess
import sys
import tempfile
from contextlib import ExitStack
from pathlib import Path


from nav_probe_common import (
    read_frames, paste_rows_equal, read_api, read_api_endpoint, read_pastes, wait_for,
    wait_for_paste_target, wait_for_window_focus,
)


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
    # Wait for the exact bodies in the contract. A window switch alone says
    # nothing about whether to insert, append or create.
    expected = scenario["expect"]
    created = expected.get("paste.other_contents", [])
    edited = created[0] if created else expected["paste.original_content"]
    undone = expected["paste.undo_editor_content"]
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

        endpoint = wait_for(lambda: read_api_endpoint(gui, address_file), "isolated GUI API")
        return gui

    def frame_where(predicate):
        records = read_frames(log, scenario_id)
        if records and predicate(records[-1]):
            return records[-1]
        return None

    def latest():
        return read_frames(log, scenario_id)[-1]

    def focused_body(content):
        expected_hash = buffer_hash(content)
        return wait_for(lambda: frame_where(lambda frame: frame["focus"]["virtual_editor"]
                        and frame["editor"]["buffer_hash"] == expected_hash),
                        f"focused editor containing {content!r}")

    def save(content, pasted_id):
        xdo("key", "ctrl+s")

        def saved():
            current = read_pastes(endpoint)
            bodies = {row["id"]: row["content"] for row in current}
            expected = {original_id: draft}
            expected[pasted_id] = content
            return current if bodies == expected else None

        return wait_for(saved, f"persisted {content!r}")

    seed_gui = start()
    original = read_api(endpoint, "/api/paste", {"content": seed, "name": "Paste probe original", "tags": ["probe"],
                                  "language": "markdown", "language_is_manual": True})
    original_id = original["id"]
    stop(seed_gui)

    # Pin the input-driving GUI and a competing process to one available CPU.
    os.sched_setaffinity(0, {min(os.sched_getaffinity(0))})
    gui = start(record=True)
    window = wait_for(lambda: find_window("--pid", str(gui.pid)), "localpaste-gui's X11 window")
    focus(window)
    # The startup focus request can precede native window activation by a frame.
    wait_for_window_focus(log, scenario_id, 0, True)
    focused_body(seed)
    xdo("key", "ctrl+End")
    xdo("type", "unsaved")
    focused_body(draft)
    if read_api(endpoint, "/api/paste/" + original_id)["content"] != seed:
        raise RuntimeError("the original paste was already saved before the clipboard test")

    if config["switch_apps"]:
        if config["target"] == "unfocused":
            xdo("key", "ctrl+f")
            wait_for(lambda: latest()["focus"]["sidebar_search"], "sidebar search focus")
            xdo("key", "Escape")
        else:
            # Leave a suffix after the caret so an append cannot pass as an insertion.
            xdo("key", "Home")
            wait_for(lambda: latest()["cursor"]["char_index"] == len(seed), "start of edited line")
        wait_for_paste_target(latest, config["target"])

    busy = subprocess.Popen(["sh", "-c", "while :; do :; done"])
    cleanup.callback(stop, busy)
    if config["switch_apps"]:
        before_blur = latest()["frame_index"]
        other = subprocess.Popen(["xmessage", "-title", "Paste probe clipboard source", "Clipboard source"],
                                 env=env)
        cleanup.callback(stop, other)
        focus(wait_for(lambda: find_window("--name", "^Paste probe clipboard source$"), "clipboard window"))
        wait_for_window_focus(log, scenario_id, before_blur, False)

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
        before_return = latest()["frame_index"]
        focus(window)
        wait_for_window_focus(log, scenario_id, before_return, True)
        wait_for_paste_target(latest, config["target"])

    if config["dismiss_help"]:
        xdo("key", "F1")
        wait_for(lambda: frame_where(lambda frame: frame["app"]["shortcut_help_open"]), "F1 help")

    # Send dismissal and paste in one native batch, with no hold or pause between chords.
    before = latest()
    xdo("key", "--delay", "0", *(["Escape"] if config["dismiss_help"] else []), *scenario["keys"])
    observed = focused_body(edited)
    pasted_id = observed["app"]["selected_id"]
    if not pasted_id or (pasted_id != original_id) != bool(created):
        raise RuntimeError("paste reached the wrong editor")
    stop(busy)

    save(edited, pasted_id)
    xdo("key", "ctrl+z")
    focused_body(undone)
    undo_rows = save(undone, pasted_id)
    xdo("key", "ctrl+y")
    observed = focused_body(edited)
    persisted = save(edited, pasted_id)

    stop(gui)
    start()
    restored = read_pastes(endpoint)
    original = next(row for row in persisted if row["id"] == original_id)
    observed.update(event="nav_probe_paste_result", paste={
        "original_content": original["content"],
        "original_name": original["name"],
        "original_tags": original["tags"],
        "original_language": original["language"],
        "original_language_is_manual": original["language_is_manual"],
        "count": len(persisted),
        "other_contents": sorted(row["content"] for row in persisted if row["id"] != original_id),
        "before_editor_focused": before["focus"]["virtual_editor"],
        "before_frame_index": before["frame_index"],
        "restart_equal": paste_rows_equal(persisted, restored, include_timestamps=True),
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
