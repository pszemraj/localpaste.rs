#!/usr/bin/env python3
"""Stage a complete set of verified platform assets for a draft release."""

from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path

from release_versioning import fail, parse_packaging_version


PLATFORMS = {
    "Windows": ("windows-x86_64", "msi", "zip"),
    "Linux": ("linux-x86_64", "AppImage", "tar.gz"),
    "macOS": ("macos-aarch64", "dmg", "app.tar.gz"),
}


def asset_names(tag: str, suffix: str, runner_os: str) -> tuple[str, str]:
    """Return the installer and archive names for a packager output."""
    _, installer, archive = PLATFORMS[runner_os]
    prefix = f"localpaste-{tag}-{suffix}"
    return f"{prefix}.{installer}", f"{prefix}.{archive}"


def verify_assets(tag: str, downloads: Path) -> list[Path]:
    """Require each platform's manifest and both nonempty assets for this tag."""
    paths = []
    for runner_os, (suffix, _, _) in PLATFORMS.items():
        directory = downloads / f"release-assets-{suffix}"
        expected = list(asset_names(tag, suffix, runner_os))
        manifest_path = directory / "manifest.json"
        try:
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
        except (OSError, ValueError) as exc:
            raise ValueError(f"Cannot read release manifest {manifest_path}: {exc}") from exc
        if manifest != {
            "tag": tag,
            "asset_suffix": suffix,
            "runner_os": runner_os,
            "artifacts": expected,
        }:
            raise ValueError(f"Release manifest does not match {tag} and {suffix}: {manifest_path}")
        for name in expected:
            path = directory / name
            if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
                raise ValueError(f"Missing or empty release asset: {path}")
            paths.append(path)
    return paths


def stage_release(tag: str, downloads: Path, destination: Path) -> None:
    """Stage only the expected assets after validating every platform."""
    paths = verify_assets(tag, downloads)
    destination.mkdir()
    for path in paths:
        shutil.copyfile(path, destination / path.name)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--downloads", type=Path, required=True)
    parser.add_argument("--destination", type=Path, required=True)
    args = parser.parse_args()
    try:
        version, _ = parse_packaging_version(args.tag)
        stage_release(f"v{version}", args.downloads, args.destination)
    except (OSError, ValueError) as exc:
        fail(f"{exc}. Rebuild the full release if its workflow artifacts have expired.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
