#!/usr/bin/env python3
"""Drive persisted paste scenarios through the real macOS GUI and native keys.

Invoked by nav_probe_run_macos.sh. API calls only create fixtures and read back
state; all editing, selection, focus transfer and pasting use native events.
"""

from __future__ import annotations

import argparse
from collections.abc import Callable
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from types import FrameType
from typing import Any

from nav_probe_common import (
    read_frames, paste_rows_equal, read_api, read_api_endpoint, read_pastes, wait_for,
    wait_for_paste_target, wait_for_window_focus,
)


def snapshot_query_overlay(
    snapshot_frontmost: Callable[[], list[dict[str, Any]]], expected_text: str,
) -> list[dict[str, Any]]:
    """Give AX time to report focus when the exact pasted query is already visible."""
    deadline = time.monotonic() + 2
    while True:
        rows = snapshot_frontmost()
        if any(row.get("focused") for row in rows):
            return rows
        if not any(row.get("role") == "AXTextField" and row.get("value") == expected_text
                   for row in rows):
            return rows
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            return rows
        time.sleep(min(0.05, remaining))


def main() -> None:
    """Run one native paste scenario against an isolated GUI and append its result to the log."""
    def terminate(signum: int, _frame: FrameType | None) -> None:
        """Exit with 128 plus the signal number so the cleanup in finally still runs."""
        signal.signal(signal.SIGTERM, signal.SIG_IGN)
        signal.signal(signal.SIGINT, signal.SIG_IGN)
        raise SystemExit(128 + signum)
    signal.signal(signal.SIGTERM, terminate)
    signal.signal(signal.SIGINT, terminate)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scenario", required=True)
    parser.add_argument("--spec", type=Path, required=True)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--exe", type=Path, required=True)
    parser.add_argument("--driver", type=Path, required=True)
    parser.add_argument("--key-delay-ms", type=int, default=80)
    parser.add_argument("--capture", action="store_true")
    args = parser.parse_args()
    scenario = next(s for s in json.loads(args.spec.read_text())["scenarios"] if s["id"] == args.scenario)
    config = scenario["driver"]["macos"]["paste"]
    mode = config["mode"]
    clipboard = config["clipboard"]
    scratch = Path(tempfile.mkdtemp(prefix="localpaste-paste-"))
    db_path = scratch / "db"
    address_file = db_path / ".api-addr"
    endpoint = ""
    env = dict(os.environ, DB_PATH=str(db_path), BIND="127.0.0.1:0", ALLOW_PUBLIC_ACCESS="0",
               LOCALPASTE_NAV_PROBE_LOG=str(args.log), LOCALPASTE_NAV_PROBE_SCENARIO=args.scenario)
    # A real persisted fixture must not be replaced by the navigation-only seed.
    for key in list(env):
        if key.startswith("LOCALPASTE_NAV_PROBE_SEED_") or key in (
                "LOCALPASTE_NAV_PROBE_FOCUS_EDITOR", "LOCALPASTE_NAV_PROBE_CLEAR_SELECTION"):
            env.pop(key)
    process = None
    source = None
    saved_clipboard = False
    backup = scratch / "clipboard.json"
    stdout_path = args.log.parent / f"{args.scenario}.stdout.log"

    def driver(command: str, *rest: object, pid: int | None = None) -> str:
        """Run a native driver subcommand, optionally targeting a pid, and return its stdout."""
        command_args = [str(args.driver), command]
        if pid is not None:
            command_args += ["--pid", str(pid)]
        return subprocess.check_output(command_args + list(map(str, rest)), env=env, text=True, timeout=15)

    def key(code: int, *modifiers: str, pid: int | None = None, delay_ms: int = 80) -> None:
        """Press a native chord, holding setup keys reliably unless testing a specific delay."""
        driver("key", "--key-code", code, "--modifiers", ",".join(modifiers),
               "--key-delay-ms", delay_ms, pid=pid or process.pid)
        time.sleep(0.12)

    def native_text(text: str, pid: int | None = None) -> None:
        """Type text natively into the target process (default: the GUI) and pause briefly."""
        driver("type", "--text", text, pid=pid or process.pid)
        time.sleep(0.2)

    def start(restart: bool = False, clear_selection: bool = False) -> None:
        """Launch the GUI on the isolated database and wait for its API and native window.

        restart logs under the scenario id suffixed with __restart, and clear_selection starts the
        GUI with no paste selected.
        """
        nonlocal process, endpoint
        address_file.unlink(missing_ok=True)
        launch_env = dict(env)
        if restart:
            launch_env["LOCALPASTE_NAV_PROBE_SCENARIO"] += "__restart"
        if clear_selection:
            launch_env["LOCALPASTE_NAV_PROBE_CLEAR_SELECTION"] = "1"
        with stdout_path.open("ab") as stdout:
            process = subprocess.Popen([str(args.exe)], env=launch_env, stdout=stdout, stderr=stdout)
        endpoint = wait_for(lambda: read_api_endpoint(process, address_file), "isolated GUI API")
        def native_ready(command: str) -> bool:
            """Poll window visibility before trying to activate the GUI."""
            if process.poll() is not None:
                raise RuntimeError(f"GUI exited before {command} with status {process.returncode}")
            return subprocess.run([str(args.driver), command, "--pid", str(process.pid)],
                                  env=env, capture_output=True).returncode == 0
        wait_for(lambda: native_ready("visible"), "visible GUI window")
        wait_for(lambda: native_ready("activate"), "native window activation")
        time.sleep(0.5)

    def stop() -> None:
        """Terminate the GUI process if one is running and wait for it to exit."""
        nonlocal process
        if process is not None:
            if process.poll() is None:
                process.terminate()
            process.wait(timeout=10)
            process = None

    def stop_source() -> None:
        """Stop only the clipboard fixture process created for this scenario."""
        nonlocal source
        if source is not None:
            if source.poll() is None:
                source.terminate()
            source.wait(timeout=10)
            source = None

    def restore_clipboard() -> None:
        """Restore the saved representations when the fixture still owns the clipboard."""
        nonlocal saved_clipboard
        if saved_clipboard:
            driver("clipboard-restore", "--path", backup)
            saved_clipboard = False

    def snapshot(*, require_frontmost: bool = False) -> list[dict[str, Any]]:
        """Return the native accessibility snapshot rows of the GUI window."""
        if require_frontmost:
            driver("frontmost", pid=process.pid)
        rows = json.loads(driver("snapshot", pid=process.pid))
        if require_frontmost:
            driver("frontmost", pid=process.pid)
        return rows

    def latest() -> dict[str, Any]:
        """Return the most recent logged frame for this scenario."""
        return read_frames(args.log, args.scenario, event="nav_probe_frame")[-1]

    def capture_result(result: dict[str, Any]) -> None:
        """Under --capture, write result for a screenshot and wait for the resume marker."""
        if not args.capture:
            return
        capture = args.log.with_suffix(".capture.json")
        resume = args.log.with_suffix(".continue")
        resume.unlink(missing_ok=True)
        capture.write_text(json.dumps({"scenario": args.scenario, "pid": process.pid, **result}, indent=2))
        wait_for(resume.exists, "computer-use screenshot capture", timeout=180)
        capture.unlink()
        resume.unlink()

    try:
        start()
        original = read_api(endpoint, "/api/paste", {"content": scenario["seed"]["text"], "name": "Paste probe original",
                                      "language": "markdown", "language_is_manual": True, "tags": ["probe"]})
        # Refresh through the picker and open the actual stored body.
        key(40, "command", "shift")
        native_text(original["name"])
        # A picker row's accessible title joins the paste name and its language label.
        fixture_row = f'{original["name"]} markdown'
        wait_for(lambda: any(row.get("title") == fixture_row for row in snapshot()), "picker fixture result")
        key(36)
        wait_for(lambda: latest().get("focus", {}).get("virtual_editor"), "editor focus")
        key(126, "command")
        offset = 9 if mode == "markdown" and config["selection_chars"] == 24 else (0 if mode == "markdown" else 5)
        for _ in range(offset):
            key(124)
        if mode not in ("markdown", "no_open"):
            native_text("X")
        for _ in range(config["selection_chars"]):
            key(124, "shift")
        key(1, "command")  # Save the typed original before testing the paste.
        time.sleep(0.5)
        target = config["target"]
        if target == "title":
            driver("click", "--label", original["name"], pid=process.pid)
        elif target in ("search", "unfocused"):
            key(3, "command")
            if target == "unfocused":
                wait_for(lambda: latest()["focus"]["sidebar_search"], "sidebar search focus")
                key(53)  # Escape releases search without returning to the editor.
        elif target in ("palette", "picker", "help"):
            if target == "help":
                key(122)
            else:
                key(40, "command", *(("shift",) if target == "picker" else ()))
                key(0, "command")  # Replace a retained picker query.
                key(51)
        time.sleep(0.3)

        driver("clipboard-save", "--path", backup)
        saved_clipboard = True
        switched_away = switched_back = False
        if config["external_copy"]:
            source = subprocess.Popen(
                [str(args.driver), "clipboard-source", "--path", str(backup), "--text", clipboard],
                env=env,
            )

            def source_ready() -> bool:
                if source.poll() is not None:
                    raise RuntimeError("clipboard fixture process exited")
                return subprocess.run([str(args.driver), "activate", "--pid", str(source.pid)],
                                      env=env, capture_output=True).returncode == 0

            wait_for(source_ready, "clipboard fixture window")
            driver("activate", pid=process.pid)
            leaving = wait_for_paste_target(latest, target)
            key(48, "command")  # Cmd+Tab out; verify actual native foreground.
            driver("frontmost", pid=source.pid)
            wait_for_window_focus(args.log, args.scenario, leaving["frame_index"], False)
            switched_away = True
            key(8, "command", pid=source.pid)
            driver("clipboard-check", "--path", backup, "--text", clipboard)
            before_return = latest()["frame_index"]
            key(48, "command", pid=source.pid)
            driver("frontmost", pid=process.pid)
            wait_for_window_focus(args.log, args.scenario, before_return, True)
            before = wait_for_paste_target(latest, target)
            switched_back = True
        else:
            driver("clipboard-set", "--path", backup, "--text", clipboard)
            before = latest()

        precondition = None
        if mode == "no_open":
            # Startup normally opens the top row. The gated probe setup clears
            # that selection once, without changing native paste handling.
            stop()
            start(clear_selection=True)
            wait_for(lambda: latest()["app"]["selected_id"] is None
                     and any(row.get("value") == "Select a paste from the sidebar."
                             for row in snapshot()), "native no-open editor")
            before = latest()
            if before["app"]["selected_id"] is not None:
                precondition = "Native startup automatically opens the top sidebar paste; no deselect action is exposed."
            capture_result({"stage": "before_paste", "before_selected": before["app"]["selected_id"],
                            "db_path": env["DB_PATH"], "endpoint": endpoint, "native_ui": snapshot()})
        if precondition is None:
            for chord in scenario["driver"]["macos"]["keys"]:
                key(chord["key_code"], *chord["modifiers"], delay_ms=args.key_delay_ms)
            if mode in ("insert", "markdown", "no_open"):
                key(1, "command")
        time.sleep(1.5)
        if mode == "overlay":
            ui = snapshot_query_overlay(lambda: snapshot(require_frontmost=True), clipboard)
        else:
            ui = snapshot()
        observed = latest()
        rows = read_pastes(endpoint)
        current_original = next(row for row in rows if row["id"] == original["id"])
        focused_fields = [row.get("value", "") for row in ui if row.get("role") == "AXTextField" and row.get("focused")]
        result = {
            "original_content": current_original["content"], "original_name": current_original["name"],
            "original_tags": current_original["tags"], "count": len(rows),
            "other_contents": sorted(row["content"] for row in rows if row["id"] != original["id"]),
            "editor_focused": observed["focus"]["virtual_editor"],
            "query": focused_fields[0] if focused_fields else None,
            "before_selected": before["app"]["selected_id"],
            "before_editor_focused": before["focus"]["virtual_editor"],
            "before_frame_index": before["frame_index"],
            "switched_away_seen": switched_away, "switched_back_seen": switched_back,
            "precondition_failure": precondition, "db_path": env["DB_PATH"], "endpoint": endpoint,
            "key_delay_ms": args.key_delay_ms, "api_rows": rows, "native_ui": ui,
        }
        capture_result(result)
        restore_clipboard()
        stop_source()
        result["clipboard_restored"] = True
        stop()
        start(restart=True)
        restored = read_pastes(endpoint)
        result["restart_equal"] = paste_rows_equal(rows, restored, include_timestamps=False)
        observed.update(event="nav_probe_paste_result", paste=result)
        with args.log.open("a") as log:
            log.write(json.dumps(observed) + "\n")
        print(f"paste probe: {args.scenario}; count={len(rows)}; restart_equal={result['restart_equal']}"
              + (f"; precondition_failure={precondition}" if precondition else ""), flush=True)
    finally:
        try:
            restore_clipboard()
        finally:
            if saved_clipboard:
                print(f"Private clipboard backup retained at {backup}", file=sys.stderr)
            try:
                stop_source()
            finally:
                stop()
                if not saved_clipboard:
                    shutil.rmtree(scratch)


if __name__ == "__main__":
    main()
