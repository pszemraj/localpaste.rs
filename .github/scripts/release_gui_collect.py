#!/usr/bin/env python3
"""Collect and rename GUI release assets from cargo-packager outputs.

This script intentionally does a small amount of normalization to avoid
platform-specific and tool-specific churn (filename casing, extension
variants, etc.).
"""

from __future__ import annotations

import json
import shutil
import sys
import tarfile
import zipfile
from pathlib import Path

from release_gui_assets import asset_names
from release_notices import NOTICE_NAME
from release_versioning import VersionValidationError, fail, packaging_parser, parse_packaging_version
from release_windows_runtime import runtime_dlls


def find_first(root: Path, patterns: tuple[str, ...], *, directories: bool = False) -> Path:
    """Select the first sorted match under root, trying patterns in their given order."""
    if not root.exists():
        fail(f"packager output directory does not exist: {root}")

    matches_type = Path.is_dir if directories else Path.is_file
    for pattern in patterns:
        for candidate in sorted(root.rglob(pattern)):
            if matches_type(candidate):
                return candidate

    entry_type = "directory" if directories else "file"
    fail(f"failed to find {entry_type} matching {', '.join(patterns)} under {root}")


def ensure_non_empty(path: Path) -> None:
    if not path.is_file():
        fail(f"expected file is missing: {path}")
    if path.stat().st_size <= 0:
        fail(f"expected file is empty: {path}")


def collect_windows(
    tag: str,
    asset_suffix: str,
    packager_out: Path,
    release_dir: Path,
    stage_dir: Path,
) -> list[str]:
    # Be tolerant to filename casing changes.
    installer, archive_name = asset_names(tag, asset_suffix, "Windows")
    msi_source = find_first(packager_out, ("*.msi", "*.MSI"))
    msi_target = release_dir / installer
    shutil.copy2(msi_source, msi_target)

    stage_binary = stage_dir / "localpaste.exe"
    stage_license = stage_dir / "LICENSE"
    notices = stage_dir / NOTICE_NAME
    ensure_non_empty(stage_binary)
    ensure_non_empty(stage_license)
    ensure_non_empty(notices)

    try:
        dlls = runtime_dlls(stage_dir)
    except ValueError as exc:
        fail(str(exc))

    zip_path = release_dir / archive_name
    with zipfile.ZipFile(zip_path, "w", compression=zipfile.ZIP_DEFLATED) as archive:
        archive.write(stage_binary, arcname="localpaste.exe")
        archive.write(stage_license, arcname="LICENSE")
        archive.write(notices, arcname=NOTICE_NAME)
        for dll in dlls:
            archive.write(dll, arcname=dll.name)

    ensure_non_empty(msi_target)
    ensure_non_empty(zip_path)
    return [msi_target.name, zip_path.name]


def collect_linux(
    tag: str,
    asset_suffix: str,
    packager_out: Path,
    release_dir: Path,
    stage_dir: Path,
) -> list[str]:
    # cargo-packager historically produced ".AppImage" (capital A/I) but this has
    # changed in other tooling ecosystems. Be resilient.
    installer, archive_name = asset_names(tag, asset_suffix, "Linux")
    appimage_source = find_first(packager_out, ("*.AppImage", "*.appimage"))
    appimage_target = release_dir / installer
    shutil.copy2(appimage_source, appimage_target)

    stage_binary = stage_dir / "localpaste"
    stage_license = stage_dir / "LICENSE"
    notices = stage_dir / NOTICE_NAME
    ensure_non_empty(stage_binary)
    ensure_non_empty(stage_license)
    ensure_non_empty(notices)

    tar_path = release_dir / archive_name
    with tarfile.open(tar_path, "w:gz") as archive:
        archive.add(stage_binary, arcname="localpaste")
        archive.add(stage_license, arcname="LICENSE")
        archive.add(notices, arcname=NOTICE_NAME)

    ensure_non_empty(appimage_target)
    ensure_non_empty(tar_path)
    return [appimage_target.name, tar_path.name]


def collect_macos(tag: str, asset_suffix: str, packager_out: Path, release_dir: Path) -> list[str]:
    installer, archive_name = asset_names(tag, asset_suffix, "macOS")
    dmg_source = find_first(packager_out, ("*.dmg", "*.DMG"))
    app_bundle = find_first(packager_out, ("*.app",), directories=True)
    ensure_non_empty(app_bundle / "Contents" / "Resources" / NOTICE_NAME)

    dmg_target = release_dir / installer
    shutil.copy2(dmg_source, dmg_target)

    app_tar = release_dir / archive_name
    with tarfile.open(app_tar, "w:gz") as archive:
        archive.add(app_bundle, arcname=app_bundle.name)

    ensure_non_empty(dmg_target)
    ensure_non_empty(app_tar)
    return [dmg_target.name, app_tar.name]


def main() -> int:
    args = packaging_parser(__doc__).parse_args()
    try:
        version, _ = parse_packaging_version(args.tag)
    except VersionValidationError as exc:
        fail(str(exc))
    tag = f"v{version}"

    runner_os = args.runner_os.strip()
    asset_suffix = args.asset_suffix.strip()

    packager_out = Path("dist") / "packager" / asset_suffix
    release_dir = Path("dist") / "release" / asset_suffix
    stage_dir = Path("dist") / "stage" / asset_suffix
    release_dir.mkdir(parents=True, exist_ok=True)

    artifacts: list[str]
    if runner_os == "Windows":
        artifacts = collect_windows(tag, asset_suffix, packager_out, release_dir, stage_dir)
    elif runner_os == "Linux":
        artifacts = collect_linux(tag, asset_suffix, packager_out, release_dir, stage_dir)
    elif runner_os == "macOS":
        artifacts = collect_macos(tag, asset_suffix, packager_out, release_dir)
    else:
        fail(f"unsupported runner OS: {runner_os}")

    manifest = {
        "tag": tag,
        "asset_suffix": asset_suffix,
        "runner_os": runner_os,
        "artifacts": artifacts,
    }
    (release_dir / "manifest.json").write_text(
        json.dumps(manifest, indent=2) + "\n",
        encoding="utf-8",
    )

    print(f"collected release assets under {release_dir}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
