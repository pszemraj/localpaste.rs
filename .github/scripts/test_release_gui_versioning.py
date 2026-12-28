from __future__ import annotations

import io
import json
import os
import subprocess
import shutil
import tarfile
import unittest
import uuid
from contextlib import contextmanager, redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

import normalize_packaging_tag
import release_gui_collect
import release_gui_prepare
from release_windows_runtime import REQUIRED_DLLS
from release_versioning import VersionValidationError, parse_packaging_version


@contextmanager
def working_directory(path: Path):
    previous = Path.cwd()
    os.chdir(path)
    try:
        yield
    finally:
        os.chdir(previous)


@contextmanager
def workspace_tempdir():
    root = Path(".tmp") / "release-gui-tests"
    root.mkdir(parents=True, exist_ok=True)
    tempdir = root / uuid.uuid4().hex
    tempdir.mkdir()
    resolved = tempdir.resolve()
    try:
        yield resolved
    finally:
        shutil.rmtree(resolved, ignore_errors=True)


def create_packager_fixture(
    root: Path,
    platform: str,
    target: str,
) -> Path:
    is_windows = platform == "windows"
    binary_name = "localpaste-gui.exe" if is_windows else "localpaste-gui"
    icon_name = "localpaste.ico" if is_windows else "icon.png"
    formats = {"windows": ["wix"], "linux": ["appimage"], "macos": ["dmg", "app"]}[platform]

    config_dir = root / "packaging" / platform
    config_dir.mkdir(parents=True)

    (root / "LICENSE").write_text("MIT\n", encoding="utf-8")
    target_dir = root / "target" / target / "release"
    target_dir.mkdir(parents=True)
    (target_dir / binary_name).write_text("binary\n", encoding="utf-8")

    (config_dir / icon_name).write_text("icon\n", encoding="utf-8")
    if platform == "macos":
        icon_dir = root / "assets" / "icons"
        icon_dir.mkdir(parents=True)
        (icon_dir / "desktop_icon.icns").write_bytes(b"icns fixture")
    packager_config = config_dir / "packager.json"
    packager_config.write_text(
        json.dumps({"formats": formats, "icons": [icon_name]}),
        encoding="utf-8",
    )
    return packager_config


class ReleaseVersioningTests(unittest.TestCase):
    def test_packaging_version_validation_and_numeric_core(self) -> None:
        for tag, version in (
            ("v0.5.0-beta.1", "0.5.0-beta.1"),
            ("v0.5.0-beta.1+sha.abc123", "0.5.0-beta.1+sha.abc123"),
            ("0.5.0-beta.1", "0.5.0-beta.1"),
        ):
            with self.subTest(tag=tag):
                self.assertEqual(parse_packaging_version(tag), (version, "0.5.0"))
        for tag in ("0.5", "1١.2.3", "1.2.3-١a"):
            with self.subTest(tag=tag):
                with self.assertRaisesRegex(VersionValidationError, "Cargo semver"):
                    parse_packaging_version(tag)

    def test_packaging_tag_cli_preserves_suffixes(self) -> None:
        for tag in ("0.5.0-beta.1", "v0.5.0-beta.1+sha.abc123"):
            with self.subTest(tag=tag), mock.patch("sys.argv", ["normalize_packaging_tag.py", tag]):
                with redirect_stdout(io.StringIO()) as output:
                    self.assertEqual(normalize_packaging_tag.main(), 0)
                self.assertEqual(output.getvalue(), f"v{tag.removeprefix('v')}\n")


class ReleaseGuiPrepareTests(unittest.TestCase):
    def test_probe_wix_version_accepts_nonzero_help_exit_when_output_has_version(self) -> None:
        with workspace_tempdir() as wix_bin:
            (wix_bin / "candle.exe").write_text("", encoding="utf-8")
            (wix_bin / "light.exe").write_text("", encoding="utf-8")

            side_effect = [
                subprocess.CompletedProcess(
                    [str(wix_bin / "candle.exe"), "-?"],
                    1,
                    stdout="WiX Toolset Compiler version 3.14.1.8722\n",
                    stderr="",
                ),
                subprocess.CompletedProcess(
                    [str(wix_bin / "light.exe"), "-?"],
                    2,
                    stdout="",
                    stderr="WiX Toolset Linker version 3.14.1.8722\n",
                ),
            ]

            with mock.patch.object(
                release_gui_prepare.subprocess,
                "run",
                side_effect=side_effect,
            ):
                self.assertEqual(
                    release_gui_prepare.probe_wix_version(wix_bin),
                    "3.14.1.8722",
                )

    def test_prepare_accepts_prerelease_workspace_version(self) -> None:
        with workspace_tempdir() as root:
            target = "x86_64-unknown-linux-gnu"
            packager_config = create_packager_fixture(root, "linux", target)

            with working_directory(root):
                argv = [
                    "release_gui_prepare.py",
                    "--tag",
                    "0.5.0-beta.1",
                    "--target",
                    target,
                    "--asset-suffix",
                    "linux-x86_64",
                    "--packager-config",
                    str(packager_config),
                    "--runner-os",
                    "Linux",
                ]
                with mock.patch("sys.argv", argv):
                    self.assertEqual(release_gui_prepare.main(), 0)

            effective_config = packager_config.with_name("packager.effective.json")
            self.assertTrue(effective_config.is_file())
            self.assertEqual(
                json.loads(effective_config.read_text(encoding="utf-8"))["version"],
                "0.5.0-beta.1",
            )
            self.assertTrue((root / "dist" / "stage" / "linux-x86_64" / "localpaste").is_file())

    def test_prepare_windows_uses_numeric_version_for_prerelease_workspace_version(self) -> None:
        with workspace_tempdir() as root:
            target = "x86_64-pc-windows-msvc"
            packager_config = create_packager_fixture(root, "windows", target)
            runtime_dir = root / "crt"
            runtime_dir.mkdir()
            for name in REQUIRED_DLLS:
                (runtime_dir / name).write_bytes(b"runtime fixture")

            with working_directory(root):
                argv = [
                    "release_gui_prepare.py",
                    "--tag",
                    "0.5.0-beta.1",
                    "--target",
                    target,
                    "--asset-suffix",
                    "windows-x86_64",
                    "--packager-config",
                    str(packager_config),
                    "--runner-os",
                    "Windows",
                ]
                with (
                    mock.patch("sys.argv", argv),
                    mock.patch.object(
                        release_gui_prepare,
                        "discover_wix_bin",
                        return_value=(Path("C:/WiX/bin"), "3.14.1"),
                    ),
                    mock.patch.object(release_gui_prepare, "discover_vc_runtime", return_value=runtime_dir),
                ):
                    self.assertEqual(release_gui_prepare.main(), 0)

            effective_config = packager_config.with_name("packager.effective.json")
            self.assertTrue(effective_config.is_file())
            self.assertEqual(
                json.loads(effective_config.read_text(encoding="utf-8"))["version"],
                "0.5.0",
            )
            self.assertTrue(
                (root / "dist" / "stage" / "windows-x86_64" / "localpaste.exe").is_file()
            )


class ReleaseGuiCollectTests(unittest.TestCase):
    def test_collect_accepts_prerelease_packaging_tag(self) -> None:
        for appimage_extension in ("AppImage", "appimage"):
            with self.subTest(appimage_extension=appimage_extension):
                with workspace_tempdir() as root:
                    packager_out = root / "dist" / "packager" / "linux-x86_64"
                    packager_out.mkdir(parents=True)
                    (packager_out / "LocalPaste.appimage").write_text("appimage\n", encoding="utf-8")

                    stage_dir = root / "dist" / "stage" / "linux-x86_64"
                    stage_dir.mkdir(parents=True)
                    (stage_dir / "localpaste").write_text("binary\n", encoding="utf-8")
                    (stage_dir / "LICENSE").write_text("MIT\n", encoding="utf-8")

                    with working_directory(root):
                        argv = [
                            "release_gui_collect.py",
                            "--tag",
                            "v0.5.0-beta.1",
                            "--asset-suffix",
                            "linux-x86_64",
                            "--runner-os",
                            "Linux",
                        ]
                        with mock.patch("sys.argv", argv), redirect_stderr(io.StringIO()) as errors:
                            self.assertEqual(release_gui_collect.main(), 0)
                        self.assertEqual(errors.getvalue(), "")

                    release_dir = root / "dist" / "release" / "linux-x86_64"
                    appimage = release_dir / "localpaste-v0.5.0-beta.1-linux-x86_64.AppImage"
                    tarball = release_dir / "localpaste-v0.5.0-beta.1-linux-x86_64.tar.gz"
                    manifest = release_dir / "manifest.json"

                    self.assertTrue(appimage.is_file())
                    self.assertTrue(tarball.is_file())
                    self.assertTrue(manifest.is_file())
                    self.assertEqual(
                        json.loads(manifest.read_text(encoding="utf-8"))["tag"],
                        "v0.5.0-beta.1",
                    )

                    with tarfile.open(tarball, "r:gz") as archive:
                        names = sorted(archive.getnames())
                    self.assertEqual(names, ["LICENSE", "localpaste"])
