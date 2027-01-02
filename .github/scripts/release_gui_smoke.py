"""Verify that a packaged LocalPaste executable reaches a GUI frame and serves its API."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path
from urllib.error import URLError
from urllib.parse import urlsplit
from urllib.request import ProxyHandler, build_opener


STARTUP_STABILITY_SECONDS = 2


def first_frame(log: Path) -> bool:
    """Check complete records because the GUI writes while the probe reads."""
    try:
        records = log.read_bytes().split(b"\n")[:-1]
    except FileNotFoundError:
        return False
    return any(json.loads(record)["event"] == "nav_probe_frame" for record in records)


def check_api(db: Path) -> bool:
    """Wait for the packaged app's isolated loopback API to serve its empty store."""
    try:
        endpoint = (db / ".api-addr").read_text(encoding="utf-8").strip()
    except FileNotFoundError:
        return False
    if not endpoint:
        return False
    url = urlsplit(endpoint)
    if url.scheme != "http" or url.netloc != f"127.0.0.1:{url.port}" or not url.port:
        raise RuntimeError("GUI advertised an unexpected API address")
    opener = build_opener(ProxyHandler({}))
    try:
        with opener.open(f"http://127.0.0.1:{url.port}/api/pastes/meta?limit=1", timeout=2) as response:
            if response.headers.get("x-localpaste-server") != "1" or json.load(response) != []:
                raise RuntimeError("GUI API did not return the expected empty list")
    except (TimeoutError, URLError):
        return False
    return True


def wait_for_startup(process: subprocess.Popen, db: Path, frames: Path, timeout: float) -> None:
    """Wait for GUI and API readiness, then check for immediate startup crashes."""
    deadline = time.monotonic() + timeout
    seen_frame = False
    while time.monotonic() < deadline:
        if process.poll() is not None:
            raise RuntimeError(f"GUI exited during startup ({process.returncode})")
        seen_frame = seen_frame or first_frame(frames)
        if seen_frame and check_api(db):
            break
        time.sleep(0.1)
    else:
        raise RuntimeError(f"GUI startup timed out waiting for {'the API' if seen_frame else 'a GUI frame'}")

    # A process can render and answer once before its startup work finishes.
    try:
        process.wait(timeout=STARTUP_STABILITY_SECONDS)
    except subprocess.TimeoutExpired:
        pass
    else:
        raise RuntimeError(f"GUI exited shortly after startup ({process.returncode})")
    if not check_api(db) or process.poll() is not None:
        raise RuntimeError("GUI or API stopped responding after startup")


def smoke(exe: Path, timeout: float) -> None:
    """Start a packaged executable with a fresh database and terminate it after checking."""
    with tempfile.TemporaryDirectory(prefix="localpaste-release-smoke-") as directory:
        scratch = Path(directory)
        db = scratch / "db"
        frames = scratch / "frames.ndjson"
        env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith("LOCALPASTE_")
        }
        env.update(
            DB_PATH=str(db),
            PORT="0",
            LP_SERVER="http://127.0.0.1:0",
            BIND="127.0.0.1:0",
            ALLOW_PUBLIC_ACCESS="false",
            AUTO_BACKUP="false",
            LOCALPASTE_LINUX_DESKTOP_ENTRY="off",
            LOCALPASTE_NAV_PROBE_LOG=str(frames),
            LOCALPASTE_LOG_FILE=str(scratch / "gui.log"),
        )
        with (scratch / "process.log").open("w+b") as output:
            exe = exe.absolute()
            process = subprocess.Popen(
                [str(exe)], cwd=exe.parent, env=env,
                stdin=subprocess.DEVNULL, stdout=output, stderr=subprocess.STDOUT,
            )
            try:
                wait_for_startup(process, db, frames, timeout)
            except Exception:
                for log in ("gui.log", "process.log"):
                    path = scratch / log
                    if path.is_file():
                        print(f"{log}:\n{path.read_text(errors='replace')[-8000:]}")
                raise
            finally:
                if process.poll() is None:
                    process.terminate()
                process.wait(timeout=10)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executable", type=Path)
    args = parser.parse_args()
    smoke(args.executable, timeout=45)
    print("Packaged LocalPaste rendered a GUI frame and kept its loopback API running through startup.")


if __name__ == "__main__":
    main()
