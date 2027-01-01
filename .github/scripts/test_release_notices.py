"""Regression coverage for dependency and asset license collection."""

from __future__ import annotations

import tempfile
import unittest
from pathlib import Path

import release_notices


class ReleaseNoticesTests(unittest.TestCase):
    def test_uses_resolved_runtime_graph_and_includes_declared_and_discovered_text(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            names = ("localpaste_gui", "localpaste_core", "library", "leaf", "test-only", "build-only")
            packages = []
            for name in names:
                path = root / name
                path.mkdir()
                packages.append({"id": name, "name": name, "version": "0.1.0",
                                 "license": "MIT", "license_file": None,
                                 "manifest_path": str(path / "Cargo.toml"), "repository": None})
            packages[2]["license_file"] = "terms.txt"
            (root / "library/terms.txt").write_text("library license from manifest")
            (root / "library/NOTICE").write_text("library standalone notice")
            (root / "leaf/LICENSE-MIT").write_text("leaf MIT license")
            graph = {
                "localpaste_gui": [("localpaste_core", None), ("test-only", "dev"), ("build-only", "build")],
                "localpaste_core": [("library", None)],
                "library": [("leaf", None)],
            }
            metadata = {
                "workspace_members": list(names[:2]),
                "packages": packages,
                "resolve": {"nodes": [
                    {"id": name, "deps": [{"pkg": dep, "dep_kinds": [{"kind": kind}]}
                                          for dep, kind in graph.get(name, [])]} for name in names]},
            }
            included = release_notices.cargo_packages(metadata)
            self.assertEqual([package["name"] for package in included], ["leaf", "library"])
            notice = release_notices.build_notices(included, root / "assets", "x86_64-pc-windows-msvc")
            for text in ("library license from manifest", "library standalone notice", "leaf MIT license",
                         "Microsoft Visual C++ Runtime DLLs"):
                self.assertIn(text, notice)

    def test_requires_license_for_each_bundled_font(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            packages = [{"name": "library", "version": "0.1.0", "license": "MIT",
                         "license_file": None, "manifest_path": str(root / "Cargo.toml"),
                         "repository": None}]
            assets = root / "assets"
            proto = assets / "fonts/0xProto"
            proto.mkdir(parents=True)
            (proto / "0xProto-Regular-NL.ttf").touch()
            (proto / "LICENSE").write_text("0xProto font license")
            target = "aarch64-apple-darwin"

            notice = release_notices.build_notices(packages, assets, target)
            self.assertIn("0xProto font license", notice)
            self.assertNotIn("NotoEmoji", notice)

            emoji = assets / "fonts/NotoEmoji"
            emoji.mkdir()
            (emoji / "NotoEmoji.ttf").touch()
            with self.assertRaises(FileNotFoundError) as error:
                release_notices.build_notices(packages, assets, target)
            self.assertEqual(error.exception.filename, str(emoji / "OFL.txt"))

            (emoji / "OFL.txt").write_text("emoji font license")
            notice = release_notices.build_notices(packages, assets, target)
            self.assertIn("0xProto font license", notice)
            self.assertIn("emoji font license", notice)

    def test_includes_required_nested_font_and_native_library_notices(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            extras = {
                "epaint_default_fonts": (
                    ("fonts/Hack-Regular.txt", "Hack font license"),
                    ("fonts/OFL.txt", "Noto Emoji font license"),
                    ("fonts/UFL.txt", "Ubuntu font license"),
                    ("fonts/emoji-icon-font-mit-license.txt", "Emoji icon font license"),
                ),
                "onig_sys": (("oniguruma/COPYING", "Oniguruma license"),),
            }
            packages = []
            for name, notices in extras.items():
                path = root / name
                packages.append({"name": name, "version": "0.1.0", "license": "MIT",
                                 "license_file": None, "manifest_path": str(path / "Cargo.toml"),
                                 "repository": None})
                for relative, contents in notices:
                    notice = path / relative
                    notice.parent.mkdir(parents=True, exist_ok=True)
                    notice.write_text(contents)
            assets, target = root / "assets", "aarch64-apple-darwin"
            report = release_notices.build_notices(packages, assets, target)
            for name, notices in extras.items():
                for relative, contents in notices:
                    self.assertIn(contents, report)
                    path = root / name / relative
                    path.unlink()
                    with self.assertRaisesRegex(ValueError, f"missing bundled notice for {name}"):
                        release_notices.build_notices(packages, assets, target)
                    path.write_text(contents)

    def test_pinned_onnx_notices_reject_runtime_version_mismatch(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "build.rs").write_text('const ONNXRUNTIME_VERSION: &str = "0.0.0";')
            with self.assertRaisesRegex(ValueError, "update the pinned ONNX Runtime"):
                release_notices.add_onnx_runtime([], {"manifest_path": str(root / "Cargo.toml")})
