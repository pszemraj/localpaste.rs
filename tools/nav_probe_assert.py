#!/usr/bin/env python3
"""Assert LocalPaste navigation-probe NDJSON against a compact JSON spec."""

from __future__ import annotations

import argparse
import json
import platform
import re
import sys
from pathlib import Path, PureWindowsPath
from typing import Any

from nav_probe_common import read_frames, select_scenarios

WINDOWS_SEND_KEY_NAMES = (
    "LEFT",
    "RIGHT",
    "UP",
    "DOWN",
    "HOME",
    "END",
    "PGUP",
    "PGDN",
    "BACKSPACE",
    "DEL",
)
WINDOWS_SEND_KEY_RE = re.compile(
    rf"^(?:\^)?(?:\+)?\{{({'|'.join(WINDOWS_SEND_KEY_NAMES)})\}}$"
)
WINDOWS_RUNNER_SWITCH_RE = re.compile(r'^\s*"([A-Z0-9_]+)"\s*\{', re.MULTILINE)
MACOS_ALLOWED_MODIFIERS = {"command", "option", "shift", "control"}
# Find and help regressions type queries and "x", with Cmd+K, F1, Return, and Escape.
MACOS_KNOWN_KEY_CODES = {
    2, 3, 6, 7, 9, 14, 34, 36, 37, 40, 45, 48, 51, 53,
    115, 116, 117, 119, 121, 122, 123, 124, 125, 126,
}


def host() -> str:
    """Return the host platform name, mapping Darwin to macos."""
    return {"darwin": "macos"}.get(platform.system().lower(), platform.system().lower())


def dotted(value: Any, path: str) -> Any:
    """Look up a dot-separated key path in nested dicts, raising KeyError when absent."""
    cur = value
    for part in path.split("."):
        if not isinstance(cur, dict) or part not in cur:
            raise KeyError(path)
        cur = cur[part]
    return cur


def matches_subset(value: Any, expected: dict[str, Any]) -> bool:
    """Return whether every dotted key in expected is present in value with an equal value."""
    for key, expected_value in expected.items():
        try:
            actual = dotted(value, key)
        except KeyError:
            return False
        if actual != expected_value:
            return False
    return True


def selected_frames(
    matching: list[dict[str, Any]],
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Pick the frame that carries the key event and the final state frame to assert on."""
    state_frame = matching[-1]
    applied = [frame for frame in matching if frame.get("applied_commands")]
    candidates = [
        frame
        for frame in matching
        if frame.get("candidate_commands_if_editor_focused")
    ]
    raw = [frame for frame in matching if frame.get("raw_events")]
    if applied:
        event_frame = applied[-1]
    elif candidates:
        event_frame = candidates[-1]
    elif raw:
        event_frame = raw[-1]
    else:
        event_frame = state_frame
    event_index = next(
        (index for index, frame in enumerate(matching) if frame is event_frame),
        len(matching) - 1,
    )
    # Native runners may log a final WindowFocused(false) while tearing down
    # the scenario process. Assert the post-key state before that blur marker.
    post_event = []
    for frame in matching[event_index:]:
        if frame is not event_frame and frame_has_window_blur(frame):
            break
        post_event.append(frame)
    if post_event:
        state_frame = post_event[-1]
    return event_frame, state_frame


def frame_has_window_blur(frame: dict[str, Any]) -> bool:
    """Return whether the frame logged a WindowFocused(false) raw event."""
    raw_events = frame.get("raw_events")
    if not isinstance(raw_events, list):
        return False
    return any(event.get("kind") == "WindowFocused(false)" for event in raw_events)


def modifier_names(modifiers: Any) -> list[str]:
    """Return the names of the modifier flags set in a raw key event's modifiers dict."""
    if not isinstance(modifiers, dict):
        return []
    names = []
    for key in ("ctrl", "shift", "alt", "command", "mac_cmd"):
        if modifiers.get(key):
            names.append(key)
    return names


def key_event_summary(frame: dict[str, Any]) -> str:
    """Summarize the pressed key events of a frame as event=mods+key,..."""
    raw_events = frame.get("raw_events")
    if not isinstance(raw_events, list):
        return "event=?"
    pressed_keys = [
        event
        for event in raw_events
        if event.get("kind") == "key" and event.get("pressed") is True
    ]
    if not pressed_keys:
        return "event=?"
    parts = []
    for event in pressed_keys:
        modifiers = "+".join(modifier_names(event.get("modifiers")))
        key = event.get("key") or "?"
        parts.append(f"{modifiers}+{key}" if modifiers else str(key))
    return "event=" + ",".join(parts)


def focus_summary(frame: dict[str, Any]) -> str:
    """Summarize which UI surfaces hold focus in a frame as focus=a|b or focus=none."""
    focus = frame.get("focus")
    if not isinstance(focus, dict):
        return "focus=?"
    owners = [
        key
        for key in (
            "virtual_editor",
            "sidebar_search",
            "editor_title",
            "editor_find",
            "command_palette_query",
            "properties_name",
            "properties_tags",
            "diff_query",
        )
        if focus.get(key)
    ]
    return "focus=" + ("|".join(owners) if owners else "none")


def cursor_summary(frame: dict[str, Any]) -> str:
    """Summarize a frame's cursor as cursor=line:col@char_index/buffer_len_chars."""
    cursor = frame.get("cursor")
    if not isinstance(cursor, dict):
        return "cursor=?"
    return "cursor={}:{}@{}/{}".format(
        cursor.get("line", "?"),
        cursor.get("col", "?"),
        cursor.get("char_index", "?"),
        cursor.get("buffer_len_chars", "?"),
    )


def selection_summary(frame: dict[str, Any]) -> str:
    """Summarize a frame's selection as selection=start..end, null, or ?."""
    selection = frame.get("selection")
    if selection is None:
        return "selection=null"
    if not isinstance(selection, dict):
        return "selection=?"
    return "selection={}..{}".format(selection.get("start", "?"), selection.get("end", "?"))


def command_summary(frame: dict[str, Any], key: str) -> str:
    """Summarize the command list stored under key in a frame as key=a;b, none, or ?."""
    commands = frame.get(key)
    if not isinstance(commands, list):
        return f"{key}=?"
    if not commands:
        return f"{key}=none"
    return f"{key}=" + ";".join(str(command) for command in commands)


def scenario_summary(
    scenario_id: str,
    event_frame: dict[str, Any],
    state_frame: dict[str, Any],
) -> str:
    """Build the one-line evidence summary for a scenario from its event and state frames."""
    return " | ".join(
        [
            scenario_id,
            key_event_summary(event_frame),
            command_summary(event_frame, "candidate_commands_if_editor_focused"),
            command_summary(event_frame, "applied_commands"),
            focus_summary(state_frame),
            cursor_summary(state_frame),
            "caret_visible=" + str(state_frame.get("editor", {}).get("caret_visible", "?")),
            selection_summary(state_frame),
        ]
    )


def parse_scenario_aliases(values: list[str]) -> dict[str, str]:
    """Parse SPEC_ID=LOG_ID alias arguments into a dict, rejecting malformed or duplicates."""
    aliases = {}
    for value in values:
        if "=" not in value:
            raise ValueError(f"scenario alias must use SPEC_ID=LOG_ID, got {value!r}")
        spec_id, log_id = value.split("=", 1)
        spec_id = spec_id.strip()
        log_id = log_id.strip()
        if not spec_id or not log_id:
            raise ValueError(f"scenario alias must use non-empty SPEC_ID=LOG_ID, got {value!r}")
        if spec_id in aliases:
            raise ValueError(f"duplicate scenario alias for {spec_id!r}")
        aliases[spec_id] = log_id
    return aliases


def load_json_file(path: Path, label: str) -> Any:
    """Load a JSON file, printing an error and returning None when it is unreadable or invalid."""
    try:
        return json.loads(path.read_text("utf-8-sig"))
    except OSError as exc:
        print(f"failed to read navigation probe {label} {path}: {exc}", file=sys.stderr)
    except json.JSONDecodeError as exc:
        print(
            f"invalid navigation probe {label} JSON at {path}:{exc.lineno}:{exc.colno}: {exc.msg}",
            file=sys.stderr,
        )
    return None


def windows_send_key_name(chord: str) -> str | None:
    """Return the key name inside a supported Windows SendKeys chord, or None if unsupported."""
    match = WINDOWS_SEND_KEY_RE.fullmatch(chord)
    if match is None:
        return None
    return match.group(1)


def windows_runner_supported_keys(path: Path) -> set[str]:
    """Return the key names handled by the Send-NavChord switch in the Windows runner script."""
    return set(WINDOWS_RUNNER_SWITCH_RE.findall(path.read_text("utf-8")))


def validate_spec(spec: dict[str, Any], windows_runner: Path | None = None) -> list[str]:
    """Return failures for malformed scenarios or drivers and unimplemented Windows keys."""
    failures = []
    seen = set()
    used_windows_keys = set()
    for index, scenario in enumerate(spec.get("scenarios", [])):
        scenario_id = scenario.get("id")
        if not scenario_id:
            failures.append(f"scenario[{index}]: missing id")
            continue
        if scenario_id in seen:
            failures.append(f"{scenario_id}: duplicate scenario id")
        seen.add(scenario_id)
        platforms = scenario.get("platforms")
        if not isinstance(platforms, list) or not platforms:
            failures.append(f"{scenario_id}: platforms must be a non-empty list")
        driver = scenario.get("driver", {})
        if "windows" in (platforms or []):
            send_keys = driver.get("windows", {}).get("send_keys")
            if not isinstance(send_keys, list) or not send_keys:
                failures.append(f"{scenario_id}: missing driver.windows.send_keys")
            else:
                for key in send_keys:
                    if not isinstance(key, str):
                        failures.append(f"{scenario_id}: unsupported Windows send_keys chord {key!r}")
                        continue
                    key_name = windows_send_key_name(key)
                    if key_name is None:
                        failures.append(f"{scenario_id}: unsupported Windows send_keys chord {key!r}")
                        continue
                    used_windows_keys.add(key_name)
        if "linux" in (platforms or []):
            linux_keys = driver.get("linux_x11", {}).get("keys")
            if not isinstance(linux_keys, list) or not linux_keys:
                failures.append(f"{scenario_id}: missing driver.linux_x11.keys")
        if "macos" in (platforms or []):
            mac_keys = driver.get("macos", {}).get("keys")
            if not isinstance(mac_keys, list) or not mac_keys:
                failures.append(f"{scenario_id}: missing driver.macos.keys")
            else:
                for key_index, key in enumerate(mac_keys):
                    if not isinstance(key, dict):
                        failures.append(f"{scenario_id}: driver.macos.keys[{key_index}] must be an object")
                        continue
                    key_code = key.get("key_code")
                    if not isinstance(key_code, int) or key_code < 0:
                        failures.append(
                            f"{scenario_id}: driver.macos.keys[{key_index}].key_code must be a non-negative integer"
                        )
                    elif key_code not in MACOS_KNOWN_KEY_CODES:
                        failures.append(
                            f"{scenario_id}: driver.macos.keys[{key_index}].key_code {key_code} is not in the audited key-code set"
                        )
                    modifiers = key.get("modifiers")
                    if not isinstance(modifiers, list):
                        failures.append(f"{scenario_id}: driver.macos.keys[{key_index}].modifiers must be a list")
                    else:
                        for modifier in modifiers:
                            if modifier not in MACOS_ALLOWED_MODIFIERS:
                                failures.append(
                                    f"{scenario_id}: unsupported macOS modifier {modifier!r}"
                                )
    if windows_runner is not None:
        supported_windows_keys = windows_runner_supported_keys(windows_runner)
        missing = used_windows_keys - supported_windows_keys
        for key_name in sorted(missing):
            failures.append(
                f"{windows_runner}: Send-NavChord does not implement contract key {key_name}"
            )
    return failures


def validate_scenario_aliases(spec: dict[str, Any], aliases: dict[str, str]) -> list[str]:
    """Return failures for aliases whose spec scenario id does not exist."""
    scenario_ids = {
        scenario.get("id")
        for scenario in spec.get("scenarios", [])
        if isinstance(scenario.get("id"), str)
    }
    return [
        f"scenario alias references unknown spec scenario {scenario_id!r}"
        for scenario_id in sorted(set(aliases) - scenario_ids)
    ]


def validate_manifest(manifest: Any) -> list[str]:
    """Return failures for a Windows probe manifest that is not a complete, successful run."""
    failures = []
    if not isinstance(manifest, dict):
        return ["manifest must be a JSON object"]
    if manifest.get("event") != "nav_probe_windows_run":
        failures.append("manifest.event must be 'nav_probe_windows_run'")
    if manifest.get("platform") != "windows":
        failures.append("manifest.platform must be 'windows'")
    if manifest.get("status") != "assertions_passed":
        failures.append("manifest.status must be 'assertions_passed'")
    if manifest.get("assert_enabled") is not True:
        failures.append("manifest.assert_enabled must be true")
    shutdown_mode = manifest.get("shutdown_mode")
    if shutdown_mode is not None and shutdown_mode not in ("Kill", "CloseMainWindow"):
        failures.append("manifest.shutdown_mode must be 'Kill' or 'CloseMainWindow'")
    key_delay_ms = manifest.get("key_delay_ms")
    if key_delay_ms is not None and (not isinstance(key_delay_ms, int) or key_delay_ms < 0):
        failures.append("manifest.key_delay_ms must be a non-negative integer")
    only = manifest.get("only")
    if only is not None and (
        not isinstance(only, list) or any(not isinstance(item, str) for item in only)
    ):
        failures.append("manifest.only must be a list of strings")
    repeat_count = manifest.get("repeat_count")
    if not isinstance(repeat_count, int) or repeat_count < 1:
        failures.append("manifest.repeat_count must be a positive integer")
    scenario_count = manifest.get("scenario_count")
    if not isinstance(scenario_count, int) or scenario_count < 1:
        failures.append("manifest.scenario_count must be a positive integer")
    runs = manifest.get("runs")
    if not isinstance(runs, list) or not runs:
        failures.append("manifest.runs must be a non-empty list")
        return failures
    run_count = manifest.get("run_count")
    if run_count != len(runs):
        failures.append(f"manifest.run_count expected {len(runs)!r}, got {run_count!r}")
    if isinstance(repeat_count, int) and isinstance(scenario_count, int):
        expected_run_count = repeat_count * scenario_count
        if len(runs) != expected_run_count:
            failures.append(
                f"manifest.runs expected {expected_run_count} entries, got {len(runs)}"
            )
    seen_log_ids = set()
    for index, run in enumerate(runs):
        if not isinstance(run, dict):
            failures.append(f"manifest.runs[{index}] must be an object")
            continue
        scenario_id = run.get("scenario_id")
        log_scenario_id = run.get("log_scenario_id")
        repeat_index = run.get("repeat_index")
        if not isinstance(scenario_id, str) or not scenario_id:
            failures.append(f"manifest.runs[{index}].scenario_id must be a non-empty string")
        if not isinstance(log_scenario_id, str) or not log_scenario_id:
            failures.append(f"manifest.runs[{index}].log_scenario_id must be a non-empty string")
        elif log_scenario_id in seen_log_ids:
            failures.append(f"manifest log scenario {log_scenario_id!r} is duplicated")
        else:
            seen_log_ids.add(log_scenario_id)
        if not isinstance(repeat_index, int) or repeat_index < 1:
            failures.append(f"manifest.runs[{index}].repeat_index must be a positive integer")
        elif isinstance(repeat_count, int) and repeat_index > repeat_count:
            failures.append(
                f"manifest.runs[{index}].repeat_index {repeat_index} exceeds repeat_count {repeat_count}"
            )
    if manifest.get("current_run") is not None:
        failures.append("manifest.current_run must be null for a successful run")
    completed_runs = manifest.get("completed_runs")
    if not isinstance(completed_runs, list):
        failures.append("manifest.completed_runs must be a list")
    elif not failures:
        expected = {
            (
                run.get("scenario_id"),
                run.get("log_scenario_id"),
                run.get("repeat_index"),
            )
            for run in runs
            if isinstance(run, dict)
        }
        actual = {
            (
                run.get("scenario_id"),
                run.get("log_scenario_id"),
                run.get("repeat_index"),
            )
            for run in completed_runs
            if isinstance(run, dict)
            and isinstance(run.get("scenario_id"), str)
            and isinstance(run.get("log_scenario_id"), str)
            and isinstance(run.get("repeat_index"), int)
        }
        if len(completed_runs) != len(runs) or actual != expected:
            failures.append("manifest.completed_runs must exactly match manifest.runs")
    return failures


def validate_manifest_selection(
    manifest: dict[str, Any],
    spec: dict[str, Any],
    *,
    require_full_windows_ctrl: bool,
    min_repeat_count: int | None,
) -> list[str]:
    """Check the requested scenarios, their coverage per repeat, and optional proof limits."""
    failures = []
    repeat_count = manifest["repeat_count"]
    if min_repeat_count is not None:
        if min_repeat_count < 1:
            failures.append("--min-repeat-count must be at least 1")
        elif repeat_count < min_repeat_count:
            failures.append(
                f"manifest.repeat_count must be at least {min_repeat_count} for this proof"
            )

    only = set(manifest.get("only") or ())
    ctrl_only = manifest.get("ctrl_only") is True
    if require_full_windows_ctrl:
        if not ctrl_only:
            failures.append("--require-full-windows-ctrl requires manifest.ctrl_only to be true")
        if only:
            failures.append("--require-full-windows-ctrl requires manifest.only to be empty")
        ctrl_only = True
        only = set()
    elif "only" not in manifest:
        # Older manifests did not record the requested selection.
        return failures

    known_windows = set(windows_scenario_ids(spec))
    expected = {scenario_id for scenario_id in known_windows
                if not ctrl_only or scenario_id.startswith("ctrl_")}
    if only:
        for scenario_id in sorted(only - expected):
            failures.append(
                f"manifest.only references unknown Windows scenario for this selection: {scenario_id!r}"
            )
        expected &= only
    if not expected:
        failures.append("manifest selection matched no Windows spec scenarios")
        return failures

    by_repeat = {}
    for run in manifest["runs"]:
        by_repeat.setdefault(run["repeat_index"], set()).add(run["scenario_id"])
    for repeat_index in range(1, repeat_count + 1):
        actual = by_repeat.get(repeat_index, set())
        if actual != expected:
            details = []
            if missing := expected - actual:
                details.append("missing " + ", ".join(sorted(missing)))
            if unexpected := actual - expected:
                details.append("unexpected " + ", ".join(sorted(unexpected)))
            failures.append(
                f"manifest repeat {repeat_index} does not exactly cover selected Windows scenarios: "
                + "; ".join(details)
            )
    return failures


def windows_scenario_ids(spec: dict[str, Any]) -> list[str]:
    """Return the ids of spec scenarios with a Windows driver."""
    return [
        scenario["id"] for scenario in spec.get("scenarios", [])
        if isinstance(scenario.get("id"), str)
        and "windows" in scenario.get("platforms", [])
        and scenario.get("driver", {}).get("windows")
    ]


def synthetic_windows_manifest(
    scenario_ids: list[str],
    repeat_count: int,
    *,
    ctrl_only: bool,
    only: list[str] | None = None,
) -> dict:
    """Build a passing Windows manifest covering scenario_ids repeated repeat_count times."""
    runs = [
        {
            "scenario_id": scenario_id,
            "log_scenario_id": f"{scenario_id}__repeat_{repeat_index}",
            "repeat_index": repeat_index,
        }
        for repeat_index in range(1, repeat_count + 1)
        for scenario_id in scenario_ids
    ]
    return {
        "event": "nav_probe_windows_run",
        "status": "assertions_passed",
        "platform": "windows",
        "assert_enabled": True,
        "ctrl_only": ctrl_only,
        "only": list(only or []),
        "repeat_count": repeat_count,
        "scenario_count": len(scenario_ids),
        "run_count": len(runs),
        "runs": runs,
        "current_run": None,
        "completed_runs": list(runs),
    }


def self_test_manifest_selection(spec: dict[str, Any]) -> list[str]:
    """Check that manifest validation rejects incomplete synthetic manifests."""
    failures = []
    all_ids = windows_scenario_ids(spec)
    ctrl_ids = [scenario_id for scenario_id in all_ids if scenario_id.startswith("ctrl_")]
    if not ctrl_ids:
        return ["self-test expected at least one Windows ctrl scenario"]
    complete = synthetic_windows_manifest(ctrl_ids, 2, ctrl_only=True)
    missing = {**complete, "runs": complete["runs"][:-1]}
    too_few_repeats = synthetic_windows_manifest(ctrl_ids, 1, ctrl_only=True)
    unknown = synthetic_windows_manifest([], 1, ctrl_only=False, only=["__missing__"])
    cases = [
        ("complete selection", complete, False, None, None),
        ("complete strict proof", complete, True, 2, None),
        ("missing scenario", missing, False, None, f"missing {ctrl_ids[-1]}"),
        ("too few repeats", too_few_repeats, True, 2, "repeat_count"),
        ("unknown filter", unknown, False, None, "__missing__"),
    ]

    non_ctrl_ids = [scenario_id for scenario_id in all_ids if not scenario_id.startswith("ctrl_")]
    if non_ctrl_ids:
        extra = non_ctrl_ids[0]
        unexpected = synthetic_windows_manifest([*ctrl_ids, extra], 1, ctrl_only=True)
        cases.extend([
            ("unexpected scenario", unexpected, False, None, f"unexpected {extra}"),
            ("unexpected scenario in strict proof", unexpected, True, 1, f"unexpected {extra}"),
        ])
        wrong_filter = synthetic_windows_manifest([ctrl_ids[0]], 1, ctrl_only=True,
                                                 only=[ctrl_ids[0], extra])
        cases.append(("non-ctrl id in ctrl-only filter", wrong_filter, False, None, extra))
    for description, manifest, strict, minimum, expected in cases:
        errors = validate_manifest_selection(
            manifest, spec, require_full_windows_ctrl=strict, min_repeat_count=minimum
        )
        if (expected is None and errors or expected is not None
                and all(expected not in error for error in errors)):
            failures.append(f"{description}: expected {expected!r}, got {errors!r}")
    return failures


def self_test_unix_selection(spec_path: Path, platform_name: str) -> list[str]:
    """Check clipboard opt-in, switch coverage and --only selections before launch."""
    navigation = list(select_scenarios(spec_path, platform_name, False, False, set()))
    paste = list(select_scenarios(spec_path, platform_name, False, True, set()))
    if not navigation or any(scenario["paste"] for scenario in navigation):
        return [f"default {platform_name} selection must contain only navigation cases"]
    if not paste or any(not scenario["paste"] for scenario in paste):
        return [f"{platform_name} --paste-only must contain only clipboard cases"]
    missing = {(target, shifted) for target in ("editor", "unfocused") for shifted in (False, True)}
    for scenario in paste:
        config = scenario["paste"]
        if not (config.get("switch_apps") or config.get("external_copy")):
            continue
        target = config.get("target")
        if scenario["expect"].get("paste.before_editor_focused") is not (target == "editor"):
            return [f"{scenario['id']}: pre-paste editor focus must match the switch target"]
        key = scenario["keys"][0]
        shifted = "shift" in (key["modifiers"] if platform_name == "macos" else key.split("+"))
        missing.discard((target, shifted))
    if missing:
        return [f"{platform_name} missing app-switch paste cases (target, shifted): {sorted(missing)}"]
    only = {paste[0]["id"]}
    if list(select_scenarios(spec_path, platform_name, False, False, only)) != paste[:1]:
        return [f"{platform_name} --only must be able to select one clipboard case"]
    try:
        next(select_scenarios(spec_path, platform_name, False, False, only | {"__missing__"}), None)
    except ValueError as error:
        if "__missing__" in str(error):
            return []
    return [f"{platform_name} --only must report unknown scenarios before yielding any cases"]


def resolve_manifest_path(
    manifest: dict[str, Any],
    key: str,
    manifest_path: Path,
    override: Path | None,
) -> tuple[Path | None, list[str]]:
    """Resolve a manifest file path to an existing local path, or return failures."""
    if override is not None:
        return override, []
    raw_path = manifest.get(key)
    if not isinstance(raw_path, str) or not raw_path.strip():
        return None, [f"manifest.{key} must be a non-empty string"]
    recorded = Path(raw_path)
    windows = PureWindowsPath(raw_path)
    candidates = [recorded]
    candidates.extend(manifest_path.parent / name for name in (windows.name, recorded.name) if name)
    for marker in ("docs", "target"):
        if marker in windows.parts:
            candidates.append(Path(*windows.parts[windows.parts.index(marker):]))
    candidates = list(dict.fromkeys(candidates))
    for candidate in candidates:
        if candidate.exists():
            return candidate, []
    joined = ", ".join(str(candidate) for candidate in candidates)
    return None, [f"manifest.{key} does not exist; tried {joined}"]


def assert_scenarios(
    frames: list[dict[str, Any]],
    spec: dict[str, Any],
    host_platform: str,
    scenario_filter: set[str],
    scenario_aliases: dict[str, str],
    include_summary: bool,
) -> tuple[list[str], list[str]]:
    """Check selected spec scenarios against their logged frames; return failures and summaries."""
    failures = []
    summaries = []
    matched_scenarios = set()
    for scenario in spec.get("scenarios", []):
        if scenario_filter and scenario.get("id") not in scenario_filter:
            continue
        platforms = scenario.get("platforms")
        if platforms and host_platform not in platforms:
            continue
        scenario_id = scenario["id"]
        matched_scenarios.add(scenario_id)
        log_scenario_id = scenario_aliases.get(scenario_id, scenario_id)
        matching = [frame for frame in frames if frame.get("scenario") == log_scenario_id]
        if not matching:
            failures.append(f"{scenario_id}: no frames for log scenario {log_scenario_id!r}")
            continue
        event_frame, state_frame = selected_frames(matching)
        driver_key = "linux_x11" if host_platform == "linux" else host_platform
        driver = scenario.get("driver", {}).get(driver_key, {})
        if driver.get("paste"):
            results = [frame for frame in matching if frame.get("event") == "nav_probe_paste_result"]
            if not results:
                failures.append(f"{scenario_id}: missing completed native paste result and restart check")
                continue
            state_frame = results[-1]
            before = state_frame["paste"].get("before_frame_index")
            if before is None:
                failures.append(f"{scenario_id}: missing pre-paste frame index")
                continue
            # Staging may remove Paste from the UI slice or replay it later.
            # Count only native input between setup and the persisted result.
            input_frames = [frame for frame in matching
                            if frame.get("event") == "nav_probe_frame"
                            and before < frame["frame_index"] <= state_frame["frame_index"]]
            arrivals = sum(frame.get("native_paste_count", 0) for frame in input_frames)
            expected_arrivals = len(driver["keys"])
            if arrivals != expected_arrivals:
                failures.append(f"{scenario_id}: expected {expected_arrivals} native paste events, got {arrivals}")
            # The V marker carrying the chord can reach the UI one slice
            # after its native payload, especially with immediate key release.
            event_frame = next((frame for frame in reversed(input_frames)
                                if any(event.get("key") == "V" and event.get("pressed")
                                       for event in frame["raw_events"])), state_frame)
        if include_summary:
            summary_id = (
                scenario_id
                if log_scenario_id == scenario_id
                else f"{scenario_id} as {log_scenario_id}"
            )
            summaries.append(scenario_summary(summary_id, event_frame, state_frame))
            if "paste" in state_frame:
                paste = state_frame["paste"]
                summaries.append(f"{summary_id}: pastes={paste['count']}, query={paste.get('query')!r}, "
                                 f"restart_equal={paste['restart_equal']}, precondition={paste.get('precondition_failure')!r}")
        if state_frame.get("paste", {}).get("precondition_failure"):
            failures.append(f"{scenario_id}: native precondition not reached: "
                            + state_frame["paste"]["precondition_failure"])
            continue
        for key, expected in scenario.get("expect", {}).items():
            try:
                actual = dotted(state_frame, key)
            except KeyError:
                failures.append(f"{scenario_id}: missing {key}")
                continue
            if actual != expected:
                failures.append(f"{scenario_id}: {key} expected {expected!r}, got {actual!r}")
        for key, expected_part in scenario.get("expect_contains", {}).items():
            try:
                actual = dotted(event_frame, key)
            except KeyError:
                failures.append(f"{scenario_id}: missing {key}")
                continue
            if not (
                isinstance(actual, list)
                and any(str(expected_part) in str(item) for item in actual)
            ):
                failures.append(
                    f"{scenario_id}: {key} did not contain {expected_part!r}; got {actual!r}"
                )
        for expected_event in scenario.get("expect_events", []):
            actual_events = event_frame.get("raw_events")
            if not isinstance(actual_events, list):
                failures.append(f"{scenario_id}: raw_events is not a list")
                continue
            if not any(matches_subset(event, expected_event) for event in actual_events):
                failures.append(
                    f"{scenario_id}: raw_events did not contain event subset {expected_event!r}; got {actual_events!r}"
                )
    unmatched = scenario_filter - matched_scenarios
    if unmatched:
        requested = ", ".join(sorted(str(scenario_id) for scenario_id in unmatched))
        failures.append(f"no spec scenarios matched selection: {requested}")
    elif not matched_scenarios:
        failures.append(f"no spec scenarios apply to {host_platform}")
    return failures, summaries


def self_test_paste_results() -> list[str]:
    """Require a completed persisted result, including after teardown frames."""
    native = {"scenario": "paste_test", "event": "nav_probe_frame", "frame_index": 2,
              "raw_events": [], "native_paste_count": 2}
    result = dict(native, event="nav_probe_paste_result",
                  paste={"count": 1, "restart_equal": True, "before_frame_index": 1,
                         "precondition_failure": None})

    def check_platform(platform_name: str, driver_key: str) -> list[str]:
        scenario = {"id": "paste_test", "platforms": [platform_name],
                    "driver": {driver_key: {"keys": ["v", "v"], "paste": {"mode": "insert"}}},
                    "expect": {"paste.count": 1, "paste.restart_equal": True}}
        spec = {"scenarios": [scenario]}
        failures = []

        def check(frames: list[dict[str, Any]]) -> list[str]:
            return assert_scenarios(frames, spec, platform_name, set(), {}, False)[0]

        if not check([native]):
            failures.append(f"{platform_name} paste self-test: native frames alone must not prove persistence")
        if check([native, result, dict(native, frame_index=3)]):
            failures.append(f"{platform_name} paste self-test: teardown must not replace the completed result")
        if not check([dict(native, frame_index=1), result]):
            failures.append(f"{platform_name} paste self-test: setup events must not prove a paste")
        for count in (1, 3):
            if not check([dict(native, native_paste_count=count), result]):
                failures.append(f"{platform_name} paste self-test: expected two native payloads, got {count}")
        if not check([native, dict(result, paste=dict(result["paste"], restart_equal=False))]):
            failures.append(f"{platform_name} paste self-test: a restart mismatch must fail")
        blocked = dict(result, paste=dict(result["paste"], precondition_failure="no native selection state"))
        if not check([native, blocked]):
            failures.append(f"{platform_name} paste self-test: an unmet native precondition must fail")
        return failures

    return check_platform("macos", "macos") + check_platform("linux", "linux_x11")


def main() -> int:
    """Run the CLI: validate the spec, self-test, or assert a probe log or manifest."""
    parser = argparse.ArgumentParser()
    parser.add_argument("log", type=Path, nargs="?")
    parser.add_argument("spec", type=Path, nargs="?")
    parser.add_argument("--platform", default=None, help="Override detected host platform")
    parser.add_argument(
        "--scenario",
        action="append",
        default=[],
        help="Only assert the named scenario; may be repeated",
    )
    parser.add_argument(
        "--scenario-alias",
        action="append",
        default=[],
        help="Map a spec scenario id to a different log scenario label; format SPEC_ID=LOG_ID",
    )
    parser.add_argument(
        "--check-spec",
        action="store_true",
        help="Validate the contract spec without reading a probe log",
    )
    parser.add_argument(
        "--self-test",
        action="store_true",
        help="Run verifier self-tests against the contract spec",
    )
    parser.add_argument(
        "--manifest",
        type=Path,
        help="Assert all runs listed in a Windows probe manifest",
    )
    parser.add_argument(
        "--require-full-windows-ctrl",
        action="store_true",
        help="Require a manifest proving every Windows ctrl scenario with no -Only filter",
    )
    parser.add_argument(
        "--min-repeat-count",
        type=int,
        default=None,
        help="Require at least this many manifest repeats",
    )
    parser.add_argument(
        "--summary",
        action="store_true",
        help="Print compact per-scenario evidence lines after selecting assertion frames",
    )
    parser.add_argument(
        "--windows-runner",
        type=Path,
        help="Validate Windows send_keys against a nav_probe_run_windows.ps1 Send-NavChord switch",
    )
    args = parser.parse_args()
    if args.require_full_windows_ctrl or args.min_repeat_count is not None:
        if args.manifest is None or args.check_spec or args.self_test:
            parser.error("Windows proof requirements need a --manifest assertion run")
        if args.platform not in (None, "windows"):
            parser.error("Windows proof requirements cannot override the platform to another OS")
    if args.require_full_windows_ctrl and args.scenario:
        parser.error("--require-full-windows-ctrl cannot be combined with --scenario")
    try:
        scenario_aliases = parse_scenario_aliases(args.scenario_alias)
    except ValueError as error:
        parser.error(str(error))

    if args.check_spec or args.self_test:
        spec_path = args.spec or args.log
        if spec_path is None:
            parser.error("--check-spec/--self-test requires a spec path")
        spec = json.loads(spec_path.read_text("utf-8"))
        failures = []
        if args.check_spec:
            failures.extend(validate_spec(spec, args.windows_runner))
            failures.extend(validate_scenario_aliases(spec, scenario_aliases))
        if args.self_test:
            failures.extend(self_test_manifest_selection(spec))
            failures.extend(self_test_paste_results())
            for platform_name in ("linux", "macos"):
                failures.extend(self_test_unix_selection(spec_path, platform_name))
        if failures:
            print("navigation probe validation failed:", file=sys.stderr)
            for failure in failures:
                print(f"- {failure}", file=sys.stderr)
            return 1
        if args.check_spec and args.self_test:
            print("navigation probe spec validation and self-test passed")
        elif args.self_test:
            print("navigation probe self-test passed")
        else:
            print("navigation probe spec validation passed")
        return 0

    manifest = None
    manifest_failures = []
    if args.manifest is not None:
        manifest = load_json_file(args.manifest, "manifest")
        if manifest is None:
            return 1
        manifest_failures = validate_manifest(manifest)
        if manifest_failures:
            print("navigation probe manifest validation failed:", file=sys.stderr)
            for failure in manifest_failures:
                print(f"- {failure}", file=sys.stderr)
            return 1

    if manifest is None and (args.log is None or args.spec is None):
        parser.error("log and spec are required unless --check-spec is used")

    if manifest is not None:
        log_path, path_failures = resolve_manifest_path(manifest, "log_path", args.manifest, args.log)
        manifest_failures.extend(path_failures)
        spec_path, path_failures = resolve_manifest_path(manifest, "spec_path", args.manifest, args.spec)
        manifest_failures.extend(path_failures)
        if log_path is None or spec_path is None:
            print("navigation probe manifest validation failed:", file=sys.stderr)
            for failure in manifest_failures:
                print(f"- {failure}", file=sys.stderr)
            return 1
    else:
        log_path = args.log
        spec_path = args.spec

    try:
        frames = read_frames(log_path)
    except OSError as exc:
        print(f"failed to read navigation probe log {log_path}: {exc}", file=sys.stderr)
        return 1
    except ValueError as exc:
        print(exc, file=sys.stderr)
        return 1
    if not frames:
        print(f"navigation probe log {log_path} contains no frames", file=sys.stderr)
        return 1
    spec = load_json_file(spec_path, "spec")
    if spec is None:
        return 1
    failures = validate_spec(spec, args.windows_runner)
    failures.extend(validate_scenario_aliases(spec, scenario_aliases))
    if manifest is not None:
        failures.extend(
            validate_manifest_selection(
                manifest,
                spec,
                require_full_windows_ctrl=args.require_full_windows_ctrl,
                min_repeat_count=args.min_repeat_count,
            )
        )
    summaries = []
    host_platform = args.platform or (manifest.get("platform") if manifest else None) or host()
    scenario_filter = set(args.scenario)

    if manifest is not None:
        selected_runs = [
            run
            for run in manifest.get("runs", [])
            if not scenario_filter
            or run.get("scenario_id") in scenario_filter
            or run.get("log_scenario_id") in scenario_filter
        ]
        if not selected_runs:
            failures.append("manifest selection matched no runs")
        for run in selected_runs:
            run_scenario_id = run.get("scenario_id")
            run_log_scenario_id = run.get("log_scenario_id")
            run_failures, run_summaries = assert_scenarios(
                frames,
                spec,
                host_platform,
                {run_scenario_id},
                {run_scenario_id: run_log_scenario_id},
                args.summary,
            )
            failures.extend(run_failures)
            summaries.extend(run_summaries)
    else:
        run_failures, run_summaries = assert_scenarios(
            frames,
            spec,
            host_platform,
            scenario_filter,
            scenario_aliases,
            args.summary,
        )
        failures.extend(run_failures)
        summaries.extend(run_summaries)

    if args.summary:
        print("navigation probe summary:")
        for summary in summaries:
            print(f"- {summary}")

    if failures:
        print("navigation probe assertions failed:", file=sys.stderr)
        for failure in failures:
            print(f"- {failure}", file=sys.stderr)
        return 1
    print(f"navigation probe assertions passed for {host_platform}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
