"""Shared navigation and persisted clipboard probe operations."""

from __future__ import annotations

import json
import signal
import subprocess
import sys
import time
import urllib.error
import urllib.request
from collections.abc import Callable, Iterator
from pathlib import Path
from types import FrameType
from typing import Any

DIRECT_HTTP = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def terminate(signum: int, _frame: FrameType | None) -> None:
    """Let cleanup finish even if the runner sends another signal."""
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    signal.signal(signal.SIGINT, signal.SIG_IGN)
    raise SystemExit(128 + signum)


def wait_for(predicate: Callable[[], Any], description: str, timeout: float = 15) -> Any:
    """Poll until the predicate is truthy or the deadline expires."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if value := predicate():
            return value
        time.sleep(0.05)
    raise RuntimeError(f"timed out waiting for {description}")


def read_api(endpoint: str, path: str = "/api/pastes", payload: dict | None = None) -> Any:
    """GET or POST JSON against the isolated GUI without using system proxies."""
    data = json.dumps(payload).encode() if payload is not None else None
    request = urllib.request.Request(endpoint + path, data=data,
                                     headers={"Content-Type": "application/json"})
    with DIRECT_HTTP.open(request, timeout=2) as response:
        return json.load(response)


def launch_paste_gui(executable: str | Path, stdout_path: Path, env: dict) -> subprocess.Popen:
    """Launch with no stale endpoint and return the process for cleanup before polling."""
    (Path(env["DB_PATH"]) / ".api-addr").unlink(missing_ok=True)
    with stdout_path.open("ab") as stdout:
        return subprocess.Popen([str(executable)], env=env, stdout=stdout, stderr=stdout)


def wait_for_api(process: subprocess.Popen, db_path: Path) -> str:
    """Wait for the published endpoint or fail if the GUI exits."""
    address_file = db_path / ".api-addr"

    def ready() -> str | None:
        if process.poll() is not None:
            raise RuntimeError(f"GUI exited before API readiness with status {process.returncode}")
        try:
            endpoint = address_file.read_text().strip()
            if endpoint and isinstance(read_api(endpoint), list):
                return endpoint
        except (FileNotFoundError, urllib.error.URLError):
            pass
        return None

    return wait_for(ready, "isolated GUI API")


def read_pastes(endpoint: str) -> list[dict]:
    """Fetch every full persisted record from the isolated API."""
    return [read_api(endpoint, "/api/paste/" + row["id"]) for row in read_api(endpoint)]


def seed_paste(endpoint: str, text: str) -> dict:
    """Create the original persisted Markdown paste."""
    return read_api(endpoint, "/api/paste", {
        "content": text, "name": "Paste probe original", "tags": ["probe"],
        "language": "markdown", "language_is_manual": True,
    })


def paste_result(rows: list[dict], original_id: str, before: dict) -> dict:
    """Describe persisted bodies and focus immediately before native paste."""
    original = next(row for row in rows if row["id"] == original_id)
    return {
        "original_content": original["content"],
        "original_name": original["name"],
        "original_tags": original["tags"],
        "original_language": original["language"],
        "original_language_is_manual": original["language_is_manual"],
        "count": len(rows),
        "other_contents": sorted(row["content"] for row in rows if row["id"] != original_id),
        "before_editor_focused": before["focus"]["virtual_editor"],
        "before_frame_index": before["frame_index"],
        "api_rows": rows,
    }


def log_paste_result(log: Path, observed: dict, result: dict, endpoint: str, *, include_timestamps: bool) -> None:
    """Compare records after restart and append the completed scenario to the log."""
    def ordered(rows: list[dict]) -> list[dict]:
        if not include_timestamps:
            rows = [{k: v for k, v in row.items() if k not in ("created_at", "updated_at")}
                    for row in rows]
        return sorted(rows, key=lambda row: row["id"])
    result["restart_equal"] = ordered(result["api_rows"]) == ordered(read_pastes(endpoint))
    with log.open("a") as stream:
        stream.write(json.dumps(dict(observed, event="nav_probe_paste_result", paste=result)) + "\n")


def read_frames(
    log: Path, live_scenario: str | None = None, *, event: str | None = None, tail: int | None = None
) -> list[dict]:
    """Read a finished log, or poll newline-complete records for a live scenario."""
    try:
        data = log.read_bytes()
    except FileNotFoundError:
        if live_scenario is None:
            raise
        return []
    records = data.split(b"\n")
    if live_scenario is not None:
        records.pop()
    frames = []
    start = max(0, len(records) - tail) if tail is not None else 0
    for line_no, line in enumerate(records[start:], start + 1):
        if not line.strip():
            continue
        try:
            frame = json.loads(line)
        except json.JSONDecodeError as exc:
            raise ValueError(
                f"invalid navigation probe NDJSON at {log}:{line_no}:{exc.colno}: {exc.msg}"
            ) from exc
        if live_scenario is not None and frame.get("scenario") != live_scenario:
            continue
        if event is None or frame.get("event") == event:
            frames.append(frame)
    return frames


def wait_for_window_focus(log: Path, scenario: str, after: int, focused: bool) -> None:
    """Require a native focus event from this switch, even if the editor already looks ready."""
    kind = f"WindowFocused({str(focused).lower()})"
    wait_for(lambda: any(event["kind"] == kind for frame in read_frames(log, scenario)
                         if frame["frame_index"] > after for event in frame["raw_events"]),
             kind)


def wait_for_paste_target(latest: Callable[[], dict], target: str) -> dict:
    """Check text ownership before leaving the app and again after native activation."""
    def ready() -> dict | None:
        frame = latest()
        focus = frame["focus"]
        if target == "editor":
            return frame if focus["virtual_editor"] else None
        if target == "unfocused":
            return frame if not any(focus.values()) else None
        raise ValueError(f"unknown app-switch paste target: {target!r}")

    return wait_for(ready, f"{target} paste target")


def select_scenarios(
    spec: Path, platform: str, ctrl_only: bool, paste_only: bool, only: set[str]
) -> Iterator[dict]:
    """Yield the selected platform's normalized shell runner inputs."""
    driver_key = "linux_x11" if platform == "linux" else platform
    scenarios = json.loads(spec.read_text("utf-8")).get("scenarios", [])
    supported = [
        (scenario, driver)
        for scenario in scenarios
        if platform in scenario.get("platforms", [])
        and (driver := scenario.get("driver", {}).get(driver_key))
    ]
    missing = sorted(only - {scenario["id"] for scenario, _ in supported})
    if missing:
        label = "macOS" if platform == "macos" else platform.capitalize()
        raise ValueError(f"unknown {label} scenario(s): {', '.join(missing)}")
    for scenario, driver in supported:
        scenario_id = scenario["id"]
        paste = driver.get("paste")
        if (only and scenario_id not in only
                or ctrl_only and not scenario_id.startswith("ctrl_")
                or platform in ("linux", "macos") and (
                    paste_only and not paste or paste and not (paste_only or only)
                )):
            continue
        seed = scenario.get("seed", {})
        text = seed.get("text", "alpha beta\ngamma delta\nepsilon zeta\n")
        yield {
            "id": scenario_id,
            "seed_text": text,
            "seed_cursor": seed.get("cursor"),
            "seed_len": len(text),
            "keys": driver.get("keys", []),
            "paste": paste,
            "expect": scenario.get("expect", {}),
        }


if __name__ == "__main__":
    command, *args = sys.argv[1:]
    if command == "scenarios":
        spec, platform, ctrl_only, paste_only, *only = args
        try:
            for scenario in select_scenarios(Path(spec), platform, ctrl_only == "1",
                                             paste_only == "1", set(only)):
                print(json.dumps(scenario))
        except ValueError as error:
            print(error, file=sys.stderr)
            sys.exit(2)
    elif command == "ready":
        log, scenario, length = args
        frames = read_frames(Path(log), scenario, tail=80)
        if not frames:
            sys.exit(1)
        frame = frames[-1]
        focus = frame.get("focus", {})
        ready = (frame.get("app", {}).get("selected_id") == "__nav_probe__"
                 and frame.get("cursor", {}).get("buffer_len_chars") == int(length)
                 and focus.get("virtual_editor") is True
                 and focus.get("wants_keyboard_input") is True)
        sys.exit(0 if ready else 1)
    elif command == "seed":
        scenario, = args
        sys.stdout.write(json.loads(scenario)["seed_text"] + "__LOCALPASTE_NAV_PROBE_SENTINEL__")
    elif command == "field":
        record, field = args
        value = json.loads(record).get(field)
        if value is None:
            sys.exit(1)
        if isinstance(value, list):
            for item in value:
                print(json.dumps(item, separators=(",", ":")) if isinstance(item, (dict, list)) else item)
        else:
            print(value)
    else:
        sys.exit(f"unknown navigation command: {command}")
