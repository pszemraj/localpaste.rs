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
            font = root / "assets/fonts/0xProto"
            font.mkdir(parents=True)
            (font / "LICENSE").write_text("fixture font license")
            emoji = font.parent / "NotoEmoji"
            emoji.mkdir()
            (emoji / "OFL.txt").write_text("emoji font license")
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
                         "fixture font license", "emoji font license", "Microsoft Visual C++ Runtime DLLs"):
                self.assertIn(text, notice)

    def test_pinned_onnx_notices_reject_runtime_version_mismatch(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "build.rs").write_text('const ONNXRUNTIME_VERSION: &str = "0.0.0";')
            with self.assertRaisesRegex(ValueError, "update the pinned ONNX Runtime"):
                release_notices.add_onnx_runtime([], {"manifest_path": str(root / "Cargo.toml")})
